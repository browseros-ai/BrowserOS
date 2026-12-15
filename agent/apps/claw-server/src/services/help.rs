//! Request ids survive MCP reconnects. The owner session still selects the cockpit
//! takeover and the default wait. Only a waiter consumes a terminal result.
use crate::{
    db::audit_log::RecordToolDispatchInput,
    ids::{DispatchId, SessionId},
    services::audit::{AuditEvent, AuditWorker},
};
use claw_api::models::{HelpRequest, HelpRequestKind};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Mutex, watch},
    time::Instant,
};

/// How long a finished request waits for a waiter to collect its result before it is dropped.
/// Without this, a request nobody waits on again would stay in memory for the server's lifetime.
pub const FINISHED_RETENTION: Duration = Duration::from_secs(10 * 60);

/// What the agent said when it opened the request, plus the tab it was blocked on, captured at
/// request time so takeover targets the exact page even if the agent has several tabs open.
pub struct HelpOpenParams {
    pub request_id: String,
    pub reason: String,
    pub details: Option<String>,
    pub resume_hint: Option<String>,
    pub kind: Option<HelpRequestKind>,
    pub browser_tab_id: Option<i64>,
    pub url: Option<String>,
    pub title: Option<String>,
}

/// The outcome the agent observes after waiting a chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelpWaitOutcome {
    Resolved {
        note: Option<String>,
    },
    Waiting {
        elapsed_seconds: i64,
    },
    /// Cockpit Stop notifies all waiters.
    Cancelled,
    /// This wait call was cancelled by the client (its own timeout or a disconnect). The request
    /// is preserved so the agent's next wait call reattaches instead of losing the request.
    Interrupted,
    TimedOut,
}

pub struct HelpEntry {
    request_id: String,
    reason: String,
    details: Option<String>,
    resume_hint: Option<String>,
    kind: Option<HelpRequestKind>,
    browser_tab_id: Option<i64>,
    url: Option<String>,
    title: Option<String>,
    requested_at_ms: i64,
    created: Instant,
    owner: SessionId,
    page: Option<i64>,
    outcome: watch::Sender<Option<HelpWaitOutcome>>,
    finished_at: OnceLock<Instant>,
    audit: Option<(Arc<AuditWorker>, RecordToolDispatchInput)>,
}

impl HelpEntry {
    async fn record(&self, event: &str) {
        tracing::info!(request_id=%self.request_id, session_id=%self.owner, event, "human help");
        if let Some((worker, template)) = &self.audit {
            // Retain only attribution, never the session, help text or hand-back note.
            let mut input = template.clone();
            input.created_at = Some(now_ms());
            input.dispatch_id = DispatchId::new();
            input.args_json = json!({"requestId":self.request_id,"event":event}).to_string();
            if let Err(error) = worker.submit(AuditEvent::without_preview(input)).await {
                tracing::warn!(%error,"human help audit submission failed");
            }
        }
    }

    pub fn page(&self, native: bool) -> Option<i64> {
        if native {
            self.browser_tab_id
        } else {
            self.page
        }
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    fn is_waiting(&self, max_wait: Duration) -> bool {
        self.outcome.borrow().is_none() && self.created.elapsed() < max_wait
    }

    fn is_stale(&self) -> bool {
        self.finished_at
            .get()
            .is_some_and(|at| at.elapsed() >= FINISHED_RETENTION)
    }

    /// The original native tab stays available after resolution so an MCP wait
    /// reply can identify the same tab even when the cockpit no longer shows it.
    #[must_use]
    pub fn browser_tab_id(&self) -> Option<i64> {
        self.browser_tab_id
    }
}

pub struct HelpRegistry {
    max_wait: Duration,
    entries: Mutex<HashMap<String, Arc<HelpEntry>>>,
    /// Bumped whenever what the cockpit would show changes, so a listener can re-read instead of
    /// polling: a request opened, resolved, removed, or reaching its cap.
    changes: Arc<watch::Sender<u64>>,
}

impl HelpRegistry {
    #[must_use]
    pub fn new(max_wait: Duration) -> Self {
        Self {
            max_wait,
            entries: Mutex::new(HashMap::new()),
            changes: Arc::new(watch::Sender::new(0)),
        }
    }

    /// A receiver whose value changes whenever the open help requests may have changed.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn announce_change(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    #[must_use]
    pub fn max_wait(&self) -> Duration {
        self.max_wait
    }

    pub async fn open(&self, session: &SessionId, params: HelpOpenParams) -> Arc<HelpEntry> {
        self.open_on_page(session, params, None, None).await
    }

    pub(crate) async fn open_on_page(
        &self,
        session: &SessionId,
        params: HelpOpenParams,
        page: Option<i64>,
        audit: Option<(Arc<AuditWorker>, RecordToolDispatchInput)>,
    ) -> Arc<HelpEntry> {
        let mut entries = self.entries.lock().await;
        prune(&mut entries);
        if let Some(existing) = entries.values().find(|e| {
            &e.owner == session
                && e.outcome.borrow().is_none()
                && e.created.elapsed() < self.max_wait
        }) {
            return existing.clone();
        }
        let entry = Arc::new(HelpEntry {
            request_id: params.request_id,
            reason: params.reason,
            details: params.details,
            resume_hint: params.resume_hint,
            kind: params.kind,
            browser_tab_id: params.browser_tab_id,
            url: params.url,
            title: params.title,
            requested_at_ms: now_ms(),
            created: Instant::now(),
            owner: session.clone(),
            page,
            audit,
            outcome: watch::channel(None).0,
            finished_at: OnceLock::new(),
        });
        entries.insert(entry.request_id.clone(), entry.clone());
        drop(entries);
        self.announce_change();
        let changes = self.changes.clone();
        let weak = Arc::downgrade(&entry);
        let deadline = entry.created + self.max_wait;
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(entry) = weak.upgrade() {
                Self::finish(&entry, HelpWaitOutcome::TimedOut, &changes).await;
            }
        });
        entry.record("open").await;
        entry
    }

    // The timer, Stop and hand-back can race. Publish exactly one terminal
    // transition, even to waiters which have not yet started polling.
    async fn finish(
        entry: &HelpEntry,
        outcome: HelpWaitOutcome,
        changes: &watch::Sender<u64>,
    ) -> bool {
        let event = match outcome {
            HelpWaitOutcome::Resolved { .. } => "resolve",
            HelpWaitOutcome::Cancelled => "cancel",
            HelpWaitOutcome::TimedOut => "expire",
            _ => return false,
        };
        if !entry.outcome.send_if_modified(|slot| {
            if slot.is_some() {
                return false;
            }
            *slot = Some(outcome);
            true
        }) {
            return false;
        }
        let _ = entry.finished_at.set(Instant::now());
        changes.send_modify(|v| *v = v.wrapping_add(1));
        entry.record(event).await;
        true
    }

    async fn expire(&self, entry: &HelpEntry) {
        if entry.created.elapsed() >= self.max_wait {
            Self::finish(entry, HelpWaitOutcome::TimedOut, &self.changes).await;
        }
    }

    pub async fn by_id(&self, id: &str) -> Option<Arc<HelpEntry>> {
        let mut entries = self.entries.lock().await;
        prune(&mut entries);
        entries.get(id).cloned()
    }

    pub async fn get(&self, session: &SessionId) -> Option<Arc<HelpEntry>> {
        let mut entries = self.entries.lock().await;
        prune(&mut entries);
        entries
            .values()
            .filter(|e| &e.owner == session)
            .max_by_key(|e| (&e.created, &e.request_id))
            .cloned()
    }

    /// Sessions that still have a request waiting on a human, connected or not. The cockpit uses
    /// it to keep a request reachable after the agent that opened it has disconnected.
    pub async fn waiting_owners(&self) -> Vec<SessionId> {
        let mut entries = self.entries.lock().await;
        prune(&mut entries);
        let mut seen = HashSet::new();
        let mut owners: Vec<_> = entries
            .values()
            .filter(|entry| entry.is_waiting(self.max_wait))
            .filter(|entry| seen.insert(entry.owner.clone()))
            .map(|entry| entry.owner.clone())
            .collect();
        owners.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        owners
    }

    pub async fn list(&self, native: bool, page: Option<i64>) -> Vec<serde_json::Value> {
        self.list_visible_to(native, page, None).await
    }

    pub(crate) async fn list_visible_to(
        &self,
        native: bool,
        page: Option<i64>,
        viewer: Option<&SessionId>,
    ) -> Vec<serde_json::Value> {
        let mut locked = self.entries.lock().await;
        prune(&mut locked);
        let mut entries: Vec<_> = locked
            .values()
            .filter(|e| page.is_none() || e.page(native) == page)
            .cloned()
            .collect();
        drop(locked);
        entries.sort_by_key(|e| e.request_id.clone());
        let mut rows = Vec::new();
        for entry in entries {
            self.expire(&entry).await;
            let status = match entry.outcome.borrow().as_ref() {
                Some(HelpWaitOutcome::TimedOut) => "timed_out",
                Some(HelpWaitOutcome::Resolved { .. }) => "resolved",
                Some(HelpWaitOutcome::Cancelled) => "cancelled",
                _ => "waiting",
            };
            rows.push(json!({
                // A request ID is the credential for reattachment. Discovery
                // may show other requests' status without giving away that credential.
                "requestId": viewer.filter(|session| *session == &entry.owner)
                    .map(|_| entry.request_id()),
                "page": entry.page(native),
                "status": status,
                "kind": entry.kind,
                "requestedAtMs": entry.requested_at_ms,
            }));
        }
        rows
    }

    pub async fn resolve(&self, session: &SessionId, note: Option<String>) -> bool {
        let Some(entry) = self.get(session).await else {
            return false;
        };
        self.expire(&entry).await;
        Self::finish(&entry, HelpWaitOutcome::Resolved { note }, &self.changes).await
    }

    pub async fn cancel(&self, session: &SessionId) -> bool {
        let Some(entry) = self.get(session).await else {
            return false;
        };
        self.expire(&entry).await;
        Self::finish(&entry, HelpWaitOutcome::Cancelled, &self.changes).await
    }

    async fn remove_if_current(&self, entry: &Arc<HelpEntry>) -> bool {
        let mut entries = self.entries.lock().await;
        if entries
            .get(entry.request_id())
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            entries.remove(entry.request_id());
            self.announce_change();
            return true;
        }
        false
    }

    pub async fn wait_chunk(
        &self,
        session: &SessionId,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
        terminal_cancel: &tokio_util::sync::CancellationToken,
        call_cancel: &tokio_util::sync::CancellationToken,
    ) -> HelpWaitOutcome {
        tokio::select! {
            biased;
            () = terminal_cancel.cancelled() => {
                if &entry.owner != session {
                    return HelpWaitOutcome::Interrupted;
                }
                self.expire(entry).await;
                Self::finish(entry, HelpWaitOutcome::Cancelled, &self.changes).await;
                self.wait_request(entry, Duration::ZERO, call_cancel).await.unwrap_or(HelpWaitOutcome::TimedOut)
            }
            result = self.wait_request(entry, chunk, call_cancel) => result.unwrap_or(HelpWaitOutcome::TimedOut),
        }
    }

    pub(crate) async fn wait_request(
        &self,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
        call_cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<HelpWaitOutcome> {
        let mut outcome = entry.outcome.subscribe();
        self.expire(entry).await;
        if outcome.borrow_and_update().is_none() && !chunk.is_zero() {
            tokio::select! {
                biased;
                _ = outcome.changed() => {}
                () = call_cancel.cancelled() => return Some(HelpWaitOutcome::Interrupted),
                () = tokio::time::sleep(chunk) => {}
            }
        }
        self.expire(entry).await;
        let result = outcome.borrow().clone();
        if let Some(result) = result {
            let consumed = self.remove_if_current(entry).await;
            // Only a successful hand-back authorizes resuming. Stop and expiry
            // are shared outcomes for everyone already waiting on this entry.
            return (consumed || !matches!(result, HelpWaitOutcome::Resolved { .. }))
                .then_some(result);
        }
        Some(HelpWaitOutcome::Waiting {
            elapsed_seconds: entry.created.elapsed().as_secs() as i64,
        })
    }

    /// Build the cockpit wire view for a session, or None when there is nothing to show. A pure
    /// read: a resolved or expired entry is hidden but left in place for the agent's own wait call
    /// to consume, so a poll between wait calls cannot drop a hand-back note or mask a timeout.
    ///
    /// The tab pinned at request time wins; the `fallback_*` values (the poll-time most-active owned
    /// tab) only fill in when nothing was captured then, so takeover targets the blocked page even
    /// when the agent has several tabs open.
    pub async fn snapshot(
        &self,
        session: &SessionId,
        fallback_tab_id: Option<i64>,
        fallback_url: Option<String>,
        fallback_title: Option<String>,
    ) -> Option<HelpRequest> {
        let entry = self.get(session).await?;
        if entry.outcome.borrow().is_some() || entry.created.elapsed() >= self.max_wait {
            return None;
        }
        let tab = entry.browser_tab_id.or(fallback_tab_id)?;
        let mut wire = HelpRequest::new(
            entry.request_id.clone(),
            entry.reason.clone(),
            tab,
            entry.requested_at_ms,
        );
        wire.details = entry.details.clone();
        wire.resume_hint = entry.resume_hint.clone();
        wire.kind = entry.kind;
        wire.url = entry.url.clone().or(fallback_url);
        wire.title = entry.title.clone().or(fallback_title);
        Some(wire)
    }
}

/// Drops requests that finished more than `FINISHED_RETENTION` ago without a waiter collecting
/// them. Runs on every registry read, so the map stays bounded while anything uses it.
fn prune(entries: &mut HashMap<String, Arc<HelpEntry>>) {
    entries.retain(|_, entry| !entry.is_stale());
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn only_one_waiter_consumes_the_hand_back() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let owner = SessionId::new("owner");
        let entry = registry.open(&owner, params("single")).await;
        assert!(registry.resolve(&owner, Some("done".into())).await);
        let token = CancellationToken::new();
        let (first, second) = tokio::join!(
            registry.wait_request(&entry, Duration::ZERO, &token),
            registry.wait_request(&entry, Duration::ZERO, &token),
        );
        assert!(matches!(
            (first, second),
            (Some(HelpWaitOutcome::Resolved { .. }), None)
                | (None, Some(HelpWaitOutcome::Resolved { .. }))
        ));
    }

    #[tokio::test]
    async fn stop_reaches_every_waiter_with_the_entry() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let owner = SessionId::new("owner");
        let entry = registry.open(&owner, params("stopped")).await;
        assert!(registry.cancel(&owner).await);
        let (first, second) = tokio::join!(
            wait(&registry, &entry, Duration::ZERO),
            wait(&registry, &entry, Duration::ZERO),
        );
        assert_eq!(first, HelpWaitOutcome::Cancelled);
        assert_eq!(second, HelpWaitOutcome::Cancelled);
    }

    #[tokio::test]
    async fn listeners_hear_open_resolve_and_removal() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1".to_string());
        let mut changes = registry.subscribe();
        let start = *changes.borrow_and_update();

        let entry = registry.open(&session, params("r1")).await;
        assert!(changes.has_changed().is_ok_and(|changed| changed));
        assert_eq!(*changes.borrow_and_update(), start + 1);

        assert!(registry.resolve(&session, None).await);
        assert_eq!(*changes.borrow_and_update(), start + 2);

        let outcome = wait(&registry, &entry, Duration::from_millis(10)).await;
        assert_eq!(outcome, HelpWaitOutcome::Resolved { note: None });
        assert_eq!(*changes.borrow_and_update(), start + 3);
    }

    #[tokio::test(start_paused = true)]
    async fn listeners_hear_a_request_reach_its_cap() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1".to_string());
        let mut changes = registry.subscribe();
        registry.open(&session, params("r1")).await;
        changes.borrow_and_update();

        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(changes.has_changed().is_ok_and(|changed| changed));
    }

    fn params(id: &str) -> HelpOpenParams {
        HelpOpenParams {
            request_id: id.to_string(),
            reason: "Enter the code".to_string(),
            details: None,
            resume_hint: Some("resume at 15".to_string()),
            kind: Some(HelpRequestKind::Login),
            browser_tab_id: None,
            url: None,
            title: None,
        }
    }

    async fn wait(
        registry: &HelpRegistry,
        entry: &Arc<HelpEntry>,
        chunk: Duration,
    ) -> HelpWaitOutcome {
        registry
            .wait_request(entry, chunk, &CancellationToken::new())
            .await
            .unwrap_or(HelpWaitOutcome::TimedOut)
    }

    #[tokio::test]
    async fn open_reattaches_without_resetting_the_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let first = registry.open(&session, params("req-1")).await;
        let second = registry.open(&session, params("req-2")).await;
        assert_eq!(first.request_id(), "req-1");
        assert_eq!(second.request_id(), "req-1");
    }

    #[tokio::test]
    async fn resolve_makes_the_wait_return_resolved_with_the_note() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        assert!(
            registry
                .resolve(&session, Some("2fa done".to_string()))
                .await
        );
        let outcome = wait(&registry, &entry, Duration::from_secs(1)).await;
        assert_eq!(
            outcome,
            HelpWaitOutcome::Resolved {
                note: Some("2fa done".to_string())
            }
        );
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn chunk_returns_waiting_and_keeps_the_entry() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        let outcome = wait(&registry, &entry, Duration::from_millis(20)).await;
        assert!(matches!(outcome, HelpWaitOutcome::Waiting { .. }));
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn terminal_cancel_returns_cancelled_and_clears_the_entry() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        registry.cancel(&session).await;
        let outcome = wait(&registry, &entry, Duration::from_secs(1)).await;
        assert_eq!(outcome, HelpWaitOutcome::Cancelled);
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn per_call_cancel_interrupts_but_keeps_the_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        let call = CancellationToken::new();
        call.cancel();
        let outcome = registry
            .wait_request(&entry, Duration::from_secs(1), &call)
            .await;
        assert_eq!(outcome, Some(HelpWaitOutcome::Interrupted));
        // The request survives so the agent's next call reattaches.
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn chunk_past_the_cap_times_out_and_clears_the_entry() {
        let registry = HelpRegistry::new(Duration::from_millis(1));
        let session = SessionId::new("s1");
        let entry = registry.open(&session, params("req-1")).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        let outcome = wait(&registry, &entry, Duration::from_millis(5)).await;
        assert_eq!(outcome, HelpWaitOutcome::TimedOut);
        assert!(registry.get(&session).await.is_none());
    }

    #[tokio::test]
    async fn a_stale_waiter_does_not_delete_a_newer_request() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let first = registry.open(&session, params("req-1")).await;
        // First request is resolved and consumed by its waiter, which removes it.
        registry.resolve(&session, None).await;
        wait(&registry, &first, Duration::from_secs(1)).await;
        // A new request opens for the same session.
        let second = registry.open(&session, params("req-2")).await;
        assert_eq!(second.request_id(), "req-2");
        // A late cleanup from the first waiter must not delete the second.
        registry.remove_if_current(&first).await;
        let Some(current) = registry.get(&session).await else {
            panic!("the newer request must survive");
        };
        assert_eq!(current.request_id(), "req-2");
    }

    #[tokio::test]
    async fn snapshot_shows_then_hides_without_removing_for_the_agent() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        registry.open(&session, params("req-1")).await;
        let Some(wire) = registry
            .snapshot(&session, Some(42), Some("https://x".to_string()), None)
            .await
        else {
            panic!("a pending request");
        };
        assert_eq!(wire.browser_tab_id, 42);
        assert_eq!(wire.resume_hint.as_deref(), Some("resume at 15"));
        // No owned tab to take over -> nothing to show, entry untouched.
        assert!(
            registry
                .snapshot(&session, None, None, None)
                .await
                .is_none()
        );
        // Resolved -> hidden from the cockpit but kept so the agent's wait consumes the note.
        registry
            .resolve(&session, Some("2fa done".to_string()))
            .await;
        assert!(
            registry
                .snapshot(&session, Some(42), None, None)
                .await
                .is_none()
        );
        assert!(registry.get(&session).await.is_some());
    }

    #[tokio::test]
    async fn snapshot_prefers_the_tab_pinned_at_request_time() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let session = SessionId::new("s1");
        let mut pinned = params("req-1");
        pinned.browser_tab_id = Some(7);
        pinned.url = Some("https://blocked".to_string());
        registry.open(&session, pinned).await;
        // The poll-time fallback points at a different, more-active tab; the pinned tab wins.
        let Some(wire) = registry
            .snapshot(&session, Some(42), Some("https://other".to_string()), None)
            .await
        else {
            panic!("a pending request");
        };
        assert_eq!(wire.browser_tab_id, 7);
        assert_eq!(wire.url.as_deref(), Some("https://blocked"));
    }

    #[tokio::test]
    async fn stop_between_chunks_is_visible_to_a_successor() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let owner = SessionId::new("owner");
        let entry = registry.open(&owner, params("first")).await;
        registry.cancel(&owner).await;
        assert_eq!(registry.list(false, None).await[0]["status"], "cancelled");
        assert!(!registry.resolve(&owner, None).await);
        assert_eq!(
            wait(&registry, &entry, Duration::ZERO).await,
            HelpWaitOutcome::Cancelled
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_request_nobody_collects_is_dropped_after_retention() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let owner = SessionId::new("owner");
        registry.open(&owner, params("resolved")).await;
        assert!(registry.resolve(&owner, Some("done".into())).await);
        tokio::time::sleep(FINISHED_RETENTION - Duration::from_secs(1)).await;
        assert!(registry.by_id("resolved").await.is_some());
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(registry.by_id("resolved").await.is_none());

        // An expired request nobody waits on is dropped the same way.
        registry.open(&owner, params("expired")).await;
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert_eq!(registry.list(false, None).await[0]["status"], "timed_out");
        tokio::time::sleep(FINISHED_RETENTION).await;
        assert!(registry.list(false, None).await.is_empty());
    }

    #[tokio::test]
    async fn waiting_owners_names_only_sessions_still_waiting() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let waiting = SessionId::new("waiting");
        let done = SessionId::new("done");
        registry.open(&waiting, params("w")).await;
        registry.open(&done, params("d")).await;
        assert!(registry.resolve(&done, None).await);
        assert_eq!(registry.waiting_owners().await, vec![waiting]);
    }

    #[tokio::test(start_paused = true)]
    async fn expiry_wakes_waiters_and_survives_unrelated_opens() {
        let registry = HelpRegistry::new(Duration::from_secs(60));
        let owner = SessionId::new("owner");
        let other = SessionId::new("other");
        let entry = registry.open(&owner, params("first")).await;
        let orphan = registry.open(&other, params("second")).await;
        let start = Instant::now();
        assert_eq!(
            wait(&registry, &entry, Duration::from_secs(90)).await,
            HelpWaitOutcome::TimedOut
        );
        assert!(start.elapsed() < Duration::from_secs(90));
        registry.open(&owner, params("third")).await;
        assert_eq!(registry.list(false, None).await[0]["status"], "timed_out");
        assert!(!registry.resolve(&other, None).await);
        assert_eq!(
            wait(&registry, &orphan, Duration::ZERO).await,
            HelpWaitOutcome::TimedOut
        );
        assert!(registry.by_id("second").await.is_none());
    }
}
