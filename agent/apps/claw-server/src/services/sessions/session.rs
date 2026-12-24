use super::usage::{SessionUsageSnapshot, UsageTracker};
use crate::{
    identity::{ClientIdentity, ConversationIdentity},
    ids::{ConvoId, DispatchId, SessionId},
};
use browseros_core::TabId;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, MutexGuard, Notify, RwLock, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// Runtime state for one MCP transport session.
/// Its `SessionId` owns transport and audit lifetime; its `ConvoId` separately
/// keys tab ownership.
pub struct Session {
    id: SessionId,
    agent: ClientIdentity,
    identity: ConversationIdentity,
    usage: UsageTracker,
    // A matching saved profile can replace the declared name with an unrelated
    // slug. Retain its recognized product before that resolution, for display
    // only, and freeze it alongside the raw protocol client metadata.
    declared_client_product: Option<&'static str>,
    // The client version reported at mint, kept so a promoted session can record an
    // accurate start when its first real work arrives.
    client_version: String,
    // A handle-less pure-utility probe runs in an ephemeral session that is never
    // persisted to the audit, so such calls do not surface as standalone tasks. It is
    // promoted to a real task the moment the agent reuses its handle for real work.
    ephemeral: AtomicBool,
    dispatches: Mutex<DispatchState>,
    dispatches_drained: Notify,
    operator_stop_requested: AtomicBool,
    task_declared: AtomicBool,
    // Serialize the SDK label fallback and explicit summary through their audit commits.
    // This is independent of the once-per-session category event and native group writes.
    pub(crate) task_summary_declared: Mutex<bool>,
    sdk_name_version: AtomicU64,
    sdk_name_write: Mutex<()>,
    pursue_handed_back: AtomicBool,
    explicit_placements: Mutex<BTreeSet<TabId>>,
    // An overlapping script can count a new tab before its opener's worker runs.
    // Publish creation proof synchronously so either worker uses the same start.
    script_tabs: std::sync::Mutex<BTreeMap<TabId, ScriptTab>>,
    // Keep exclusions alive until any in-flight SDK snapshots have filtered them.
    pub(crate) script_census: RwLock<()>,
    cancel: CancellationToken,
    last_activity: Mutex<Instant>,
}

pub(crate) enum ScriptTab {
    Opened {
        started_at: i64,
        name_pending: Option<watch::Receiver<()>>,
    },
    // Cleanup is asynchronous. Other runs can still see this page after replay ends.
    Replay,
}

struct DispatchState {
    accepting: bool,
    active: BTreeMap<DispatchId, CancellationToken>,
    last_finished_at: Option<Instant>,
    pending_operator_audits: BTreeSet<DispatchId>,
}

impl DispatchState {
    fn finish(&mut self, dispatch_id: &DispatchId) {
        if self.active.remove(dispatch_id).is_some() {
            self.last_finished_at = Some(Instant::now());
        }
    }
}

impl Session {
    /// A declaration is ordered when the SDK makes it. Its worker can be
    /// delayed behind an earlier tab opening while a later run names the session.
    pub(crate) fn declare_sdk_name(&self) -> u64 {
        self.sdk_name_version.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) async fn begin_sdk_name_write(&self, version: u64) -> Option<MutexGuard<'_, ()>> {
        let guard = self.sdk_name_write.lock().await;
        (self.sdk_name_version.load(Ordering::Relaxed) == version).then_some(guard)
    }

    pub(crate) fn replay_tabs(&self) -> HashSet<i64> {
        self.script_tabs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|(tab, kind)| matches!(kind, ScriptTab::Replay).then_some(tab.0))
            .collect()
    }

    pub(crate) async fn replay_tab_closed(&self, tab: TabId) {
        let _guard = self.script_census.write().await;
        self.script_tabs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&tab);
    }

    pub(crate) fn remember_script_tab(&self, tab: TabId, kind: ScriptTab) {
        self.script_tabs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(tab)
            .or_insert(kind);
    }

    /// Called under the conversation's admission lock, once the tab is resolvable.
    pub(crate) fn take_script_tab(&self, tab: TabId) -> Option<ScriptTab> {
        let mut tabs = self
            .script_tabs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(tabs.get(&tab), Some(ScriptTab::Replay)) {
            return Some(ScriptTab::Replay);
        }
        tabs.remove(&tab)
    }

    /// A script can ungroup a tab before its first ownership census. A native
    /// group lookup cannot distinguish that choice from a newly opened tab.
    pub(crate) async fn record_explicit_placement(&self, tabs: &[TabId]) {
        self.explicit_placements.lock().await.extend(tabs);
    }

    pub(crate) async fn explicitly_placed(&self, tab: TabId) -> bool {
        self.explicit_placements.lock().await.contains(&tab)
    }

    #[must_use]
    pub fn new(
        id: SessionId,
        agent: ClientIdentity,
        identity: ConversationIdentity,
        client_name: String,
        now: Instant,
    ) -> Arc<Self> {
        Self::new_with_declared_product(
            id,
            agent,
            identity,
            client_name,
            String::new(),
            None,
            false,
            now,
        )
    }

    /// Creates a session with its declared product fallback already fixed, before
    /// the registry publishes it to concurrent dispatches. It never affects ownership.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_declared_product(
        id: SessionId,
        agent: ClientIdentity,
        identity: ConversationIdentity,
        client_name: String,
        client_version: String,
        declared_client_product: Option<&'static str>,
        ephemeral: bool,
        now: Instant,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            agent,
            identity,
            usage: UsageTracker::new(client_name),
            declared_client_product,
            client_version,
            ephemeral: AtomicBool::new(ephemeral),
            dispatches: Mutex::new(DispatchState {
                accepting: true,
                active: BTreeMap::new(),
                last_finished_at: None,
                pending_operator_audits: BTreeSet::new(),
            }),
            dispatches_drained: Notify::new(),
            operator_stop_requested: AtomicBool::new(false),
            task_declared: AtomicBool::new(false),
            task_summary_declared: Mutex::new(false),
            sdk_name_version: AtomicU64::new(0),
            sdk_name_write: Mutex::new(()),
            pursue_handed_back: AtomicBool::new(false),
            explicit_placements: Mutex::default(),
            script_tabs: std::sync::Mutex::default(),
            script_census: RwLock::new(()),
            cancel: CancellationToken::new(),
            last_activity: Mutex::new(now),
        })
    }

    #[must_use]
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    #[must_use]
    pub fn agent(&self) -> &ClientIdentity {
        &self.agent
    }

    #[must_use]
    pub fn convo_id(&self) -> &ConvoId {
        self.identity.convo_id()
    }

    #[must_use]
    pub fn generated_label(&self) -> &str {
        self.identity.generated_label()
    }

    #[must_use]
    pub fn client_name(&self) -> &str {
        self.usage.client_name()
    }

    #[must_use]
    pub fn declared_client_product(&self) -> Option<&'static str> {
        self.declared_client_product
    }

    #[must_use]
    pub fn client_version(&self) -> &str {
        &self.client_version
    }

    /// An ephemeral session executes a handle-less probe without ever being recorded
    /// as a task: the audit skips its start and its dispatches, so it leaves no row,
    /// until the agent reuses its handle for real work and it is promoted.
    #[must_use]
    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral.load(Ordering::Acquire)
    }

    /// Turns a probe's ephemeral session into a real task the first time real work reuses
    /// its handle. Returns true only for the call that performed the transition, so the
    /// caller records the session start exactly once even under concurrent reuse.
    pub fn promote(&self) -> bool {
        self.ephemeral
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn mark_used(&self) {
        self.usage.mark_used();
    }

    #[must_use]
    pub fn is_used(&self) -> bool {
        self.usage.is_used()
    }

    pub async fn record_tool_usage(
        &self,
        tool_name: &str,
        elapsed: Duration,
        concurrent_used_sessions: usize,
    ) {
        self.usage
            .record(tool_name, elapsed, concurrent_used_sessions)
            .await;
    }

    pub(crate) async fn usage_snapshot(&self) -> SessionUsageSnapshot {
        self.usage.snapshot().await
    }

    pub async fn label(&self) -> String {
        self.identity.label().await
    }

    /// The name an operator sees for this session. The generated label only identifies the
    /// conversation, so until the agent names the session the stored task title stands in.
    pub async fn display_name(&self, stored_title: &str) -> String {
        let label = self.label().await;
        if label == self.generated_label() && !stored_title.is_empty() {
            return stored_title.to_owned();
        }
        label
    }

    /// A new name is a new task, so pursue may take it even if it handed the last one back.
    pub async fn rename(&self, new_label: String) -> String {
        let old_label = self.identity.rename(new_label.clone()).await;
        if old_label != new_label {
            self.pursue_handed_back.store(false, Ordering::Release);
        }
        old_label
    }

    /// Task creation already reset the handoff. Applying a label after the script
    /// must preserve any handoff that happened later in the same script.
    pub(crate) async fn apply_sdk_label(&self, name: String) {
        self.identity.rename(name).await;
    }

    pub async fn take_rename_nudge(&self) -> Option<String> {
        self.identity.take_rename_nudge().await
    }

    pub async fn touch(&self, now: Instant) {
        *self.last_activity.lock().await = now;
    }

    pub async fn idle_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(*self.last_activity.lock().await)
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn try_register_dispatch(
        &self,
        dispatch_id: DispatchId,
        token: CancellationToken,
    ) -> bool {
        let mut state = self.dispatches.lock().await;
        if !state.accepting {
            token.cancel();
            return false;
        }
        state.active.insert(dispatch_id, token);
        true
    }

    pub fn request_operator_stop(&self) {
        self.operator_stop_requested.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn operator_stop_requested(&self) -> bool {
        self.operator_stop_requested.load(Ordering::Acquire)
    }

    /// True only on the first call, so a session declares its task category to
    /// analytics at most once even if the agent updates the description.
    #[must_use]
    pub fn try_mark_task_declared(&self) -> bool {
        self.task_declared
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Whether a pursue run in this task decided it could not go on and handed the task back.
    /// From then on the task carries on with run, until the session is named for a new task.
    #[must_use]
    pub fn pursue_handed_back(&self) -> bool {
        self.pursue_handed_back.load(Ordering::Acquire)
    }

    /// A newly created SDK task is fresh work even when its display label repeats.
    /// Ordinary touches of an existing task must keep an outstanding handback intact.
    pub fn reset_pursue_handoff(&self) {
        self.pursue_handed_back.store(false, Ordering::Release);
    }

    pub fn mark_pursue_handed_back(&self) {
        self.pursue_handed_back.store(true, Ordering::Release);
    }

    /// Keeps Stop-owned calls active until their effects finish and audit reconciliation is queued.
    pub async fn begin_finish_dispatch(&self, dispatch_id: &DispatchId) -> bool {
        let drained = {
            let mut state = self.dispatches.lock().await;
            if !state.accepting {
                return false;
            }
            state.finish(dispatch_id);
            state.active.is_empty()
        };
        if drained {
            self.dispatches_drained.notify_waiters();
        }
        true
    }

    pub async fn finish_interrupted_dispatch(&self, dispatch_id: &DispatchId) {
        let drained = {
            let mut state = self.dispatches.lock().await;
            state.finish(dispatch_id);
            if self.operator_stop_requested() {
                state.pending_operator_audits.insert(dispatch_id.clone());
            }
            state.active.is_empty()
        };
        if drained {
            self.dispatches_drained.notify_waiters();
        }
    }

    /// Returns true when completion linearized before teardown; false when teardown owns it.
    pub async fn finish_dispatch(&self, dispatch_id: &DispatchId) -> bool {
        let completed_before_stop = self.begin_finish_dispatch(dispatch_id).await;
        if !completed_before_stop {
            self.finish_interrupted_dispatch(dispatch_id).await;
        }
        completed_before_stop
    }

    /// Cancels one in-flight call without closing admission, so the session keeps working: the
    /// person took over the page the call was acting on.
    pub async fn interrupt_dispatch(&self, dispatch_id: &DispatchId) -> bool {
        let token = self
            .dispatches
            .lock()
            .await
            .active
            .get(dispatch_id)
            .cloned();
        token.is_some_and(|token| {
            token.cancel();
            true
        })
    }

    pub async fn active_dispatch_count(&self) -> usize {
        self.dispatches.lock().await.active.len()
    }

    /// Read both signals under the same lock so a poll cannot miss the transition
    /// from running to finished while the audit writer is still catching up.
    pub(crate) async fn has_dispatch_activity(&self, window: Duration) -> bool {
        let state = self.dispatches.lock().await;
        !state.active.is_empty()
            || state
                .last_finished_at
                .is_some_and(|at| at.elapsed() < window)
    }

    pub async fn stop_dispatches(&self) -> usize {
        let tokens = {
            let mut state = self.dispatches.lock().await;
            state.accepting = false;
            state.active.values().cloned().collect::<Vec<_>>()
        };
        for token in &tokens {
            token.cancel();
        }
        self.cancel.cancel();
        tokens.len()
    }

    pub async fn wait_for_dispatches(&self) {
        loop {
            let drained = self.dispatches_drained.notified();
            if self.dispatches.lock().await.active.is_empty() {
                return;
            }
            drained.await;
        }
    }

    pub async fn pending_operator_cancellation_audits(&self) -> Vec<DispatchId> {
        self.dispatches
            .lock()
            .await
            .pending_operator_audits
            .iter()
            .cloned()
            .collect()
    }

    pub async fn mark_operator_cancellation_audit_reconciled(&self, dispatch_id: &DispatchId) {
        self.dispatches
            .lock()
            .await
            .pending_operator_audits
            .remove(dispatch_id);
    }

    #[must_use]
    pub fn child_token(&self) -> CancellationToken {
        self.cancel.child_token()
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use crate::{
        identity::{ClientIdentity, ConversationIdentity},
        ids::{DispatchId, SessionId},
    };
    use tokio::time::{Duration, Instant, advance};
    use tokio_util::sync::CancellationToken;

    fn test_session(id: &str) -> std::sync::Arc<Session> {
        Session::new(
            SessionId::new(id),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "steady-otter".to_string()),
            "Codex".to_string(),
            Instant::now(),
        )
    }

    #[test]
    fn task_declared_marks_only_once() {
        let session = test_session("session-task");
        assert!(session.try_mark_task_declared());
        assert!(!session.try_mark_task_declared());
        assert!(!session.try_mark_task_declared());
    }

    #[tokio::test]
    async fn a_new_task_name_lets_pursue_take_the_session_again() {
        let session = test_session("session-pursue");
        session.rename("cart errand".to_string()).await;
        session.mark_pursue_handed_back();
        session.rename("cart errand".to_string()).await;
        assert!(
            session.pursue_handed_back(),
            "the same task keeps its hand back"
        );
        session.rename("flight search".to_string()).await;
        assert!(!session.pursue_handed_back(), "a new task starts fresh");
    }

    #[tokio::test]
    async fn only_an_agent_given_name_outranks_the_stored_title() {
        let session = test_session("session-display");
        assert_eq!(
            session.display_name("Browsed www.bbc.com").await,
            "Browsed www.bbc.com"
        );
        assert_eq!(session.display_name("").await, "steady-otter");
        session.rename("bbc-headlines".to_string()).await;
        assert_eq!(
            session.display_name("Browsed www.bbc.com").await,
            "bbc-headlines"
        );
    }

    #[tokio::test]
    async fn stop_cancels_registered_dispatch_and_rejects_late_registration() {
        let session = test_session("session-stop");
        let active = CancellationToken::new();
        assert!(
            session
                .try_register_dispatch(DispatchId::new(), active.clone())
                .await
        );

        assert_eq!(session.stop_dispatches().await, 1);
        assert!(active.is_cancelled());
        assert!(session.child_token().is_cancelled());

        let late = CancellationToken::new();
        assert!(
            !session
                .try_register_dispatch(DispatchId::new(), late.clone())
                .await
        );
        assert!(late.is_cancelled());
    }

    #[tokio::test]
    async fn stopping_idle_session_closes_future_dispatch_admission() {
        let session = test_session("session-idle");
        assert_eq!(session.stop_dispatches().await, 0);
        let late = CancellationToken::new();
        assert!(!session.try_register_dispatch(DispatchId::new(), late).await);
    }

    #[tokio::test(start_paused = true)]
    async fn dispatch_activity_lasts_until_one_window_after_the_last_call() {
        let session = test_session("overlapping-calls");
        let window = Duration::from_secs(60);
        let first = DispatchId::new();
        let last = DispatchId::new();
        assert!(!session.has_dispatch_activity(window).await);
        for id in [&first, &last] {
            assert!(
                session
                    .try_register_dispatch(id.clone(), CancellationToken::new())
                    .await
            );
        }
        assert!(session.finish_dispatch(&first).await);
        advance(window).await;
        assert!(session.has_dispatch_activity(window).await);

        assert!(session.interrupt_dispatch(&last).await);
        assert!(session.finish_dispatch(&last).await);
        advance(window - Duration::from_millis(1)).await;
        assert!(session.has_dispatch_activity(window).await);
        advance(Duration::from_millis(1)).await;
        assert!(!session.has_dispatch_activity(window).await);
    }

    #[tokio::test]
    async fn finish_linearizes_against_stop() {
        let completed = test_session("session-completed");
        let completed_id = DispatchId::new();
        assert!(
            completed
                .try_register_dispatch(completed_id.clone(), CancellationToken::new())
                .await
        );
        assert!(completed.finish_dispatch(&completed_id).await);
        assert_eq!(completed.stop_dispatches().await, 0);

        let interrupted = test_session("session-interrupted");
        let interrupted_id = DispatchId::new();
        assert!(
            interrupted
                .try_register_dispatch(interrupted_id.clone(), CancellationToken::new())
                .await
        );
        assert_eq!(interrupted.stop_dispatches().await, 1);
        assert!(!interrupted.finish_dispatch(&interrupted_id).await);
    }

    #[tokio::test]
    async fn operator_stop_keeps_late_audits_pending_until_reconciled() {
        let session = test_session("session-pending-audit");
        let dispatch_id = DispatchId::new();
        assert!(
            session
                .try_register_dispatch(dispatch_id.clone(), CancellationToken::new())
                .await
        );
        session.request_operator_stop();
        assert_eq!(session.stop_dispatches().await, 1);

        assert!(!session.begin_finish_dispatch(&dispatch_id).await);
        session.finish_interrupted_dispatch(&dispatch_id).await;
        assert_eq!(
            session.pending_operator_cancellation_audits().await,
            vec![dispatch_id.clone()]
        );
        session
            .mark_operator_cancellation_audit_reconciled(&dispatch_id)
            .await;
        assert!(
            session
                .pending_operator_cancellation_audits()
                .await
                .is_empty()
        );
    }
}
