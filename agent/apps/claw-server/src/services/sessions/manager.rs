use super::{PageOwnership, Session, TargetBindings, TransportLog};
use crate::{
    analytics::{AnalyticsSink, NoopAnalyticsSink, events},
    db::{AuditLog, SessionTabLedger},
    error::{AppError, AppResult},
    identity::{ClientIdentity, ClientInfo, ConversationIdentity, generate_fun_name},
    ids::{ConvoId, SessionId},
};
use futures_util::future::BoxFuture;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, RwLock},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use ulid::Ulid;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RetainedGroupAction {
    Collapse,
    Close,
}

pub type RetainedGroupHook = Arc<
    dyn Fn(Arc<PageOwnership>, ConvoId, RetainedGroupAction) -> BoxFuture<'static, bool>
        + Send
        + Sync,
>;

/// How long a continuing task waits for its predecessor's teardown before it gives up on
/// taking over the predecessor's tab group.
const HAND_OVER_WAIT: Duration = Duration::from_secs(5);

/// Default count caps for the session maps. Zero disables a cap, restoring the previous
/// time-bounded-only behaviour for rollback.
const DEFAULT_MAX_LIVE_SESSIONS: usize = 256;
const DEFAULT_MAX_RETIRED: usize = 4_096;
const DEFAULT_MAX_RETAINED: usize = 2_048;
const DEFAULT_MAX_RESERVED_KEYS: usize = 4_096;
const DEFAULT_MAX_ENDING: usize = 256;
const DEFAULT_MAX_CANCELLATION_TRANSITIONS: usize = 1_024;

fn env_cap(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(default)
}

/// Count caps for [`Sessions`] maps (see the `CLAW_SESSIONS_MAX_*` environment variables).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCaps {
    pub max_live_sessions: usize,
    pub max_retired: usize,
    pub max_retained: usize,
    pub max_reserved_keys: usize,
    pub max_ending: usize,
    pub max_cancellation_transitions: usize,
}

impl Default for SessionCaps {
    fn default() -> Self {
        Self::from_env()
    }
}

impl SessionCaps {
    fn from_env() -> Self {
        Self {
            max_live_sessions: env_cap("CLAW_SESSIONS_MAX_LIVE", DEFAULT_MAX_LIVE_SESSIONS),
            max_retired: env_cap("CLAW_SESSIONS_MAX_RETIRED", DEFAULT_MAX_RETIRED),
            max_retained: env_cap("CLAW_SESSIONS_MAX_RETAINED", DEFAULT_MAX_RETAINED),
            max_reserved_keys: env_cap(
                "CLAW_SESSIONS_MAX_RESERVED_KEYS",
                DEFAULT_MAX_RESERVED_KEYS,
            ),
            max_ending: env_cap("CLAW_SESSIONS_MAX_ENDING", DEFAULT_MAX_ENDING),
            max_cancellation_transitions: env_cap(
                "CLAW_SESSIONS_MAX_CANCELLATION_TRANSITIONS",
                DEFAULT_MAX_CANCELLATION_TRANSITIONS,
            ),
        }
    }

    /// Test/custom caps with every field set explicitly.
    #[must_use]
    pub fn new(
        max_live_sessions: usize,
        max_retired: usize,
        max_retained: usize,
        max_reserved_keys: usize,
        max_ending: usize,
        max_cancellation_transitions: usize,
    ) -> Self {
        Self {
            max_live_sessions,
            max_retired,
            max_retained,
            max_reserved_keys,
            max_ending,
            max_cancellation_transitions,
        }
    }
}

/// Removes an ending marker on every exit path, including a dropped teardown future.
struct EndingGuard {
    ending: Arc<StdMutex<HashMap<ConvoId, EndingEntry>>>,
    convo: ConvoId,
    notify: Arc<Notify>,
    /// Some while this teardown runs untracked because the ending-marker cap was already full.
    /// Its drop must not touch another teardown's marker, but it wakes waiters for untracked
    /// teardowns so a handover can observe the teardown's retained group.
    untracked: Option<Arc<UntrackedEndings>>,
}

impl Drop for EndingGuard {
    fn drop(&mut self) {
        if let Some(untracked) = &self.untracked {
            untracked.active.fetch_sub(1, Ordering::AcqRel);
            untracked.done.notify_waiters();
            return;
        }
        let removed = {
            let mut ending = self
                .ending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if ending
                .get(&self.convo)
                .is_some_and(|entry| Arc::ptr_eq(&entry.notify, &self.notify))
            {
                ending.remove(&self.convo);
                true
            } else {
                false
            }
        };
        if removed {
            self.notify.notify_waiters();
        }
    }
}

/// Serializes cancellation transitions for one session and releases its map slot on every
/// exit path (including cancellation while waiting for the transition lock).
struct CancellationTransitionGuard {
    transitions: Arc<StdMutex<HashMap<SessionId, Arc<Mutex<()>>>>>,
    session_id: SessionId,
    transition: Arc<Mutex<()>>,
}

impl Drop for CancellationTransitionGuard {
    fn drop(&mut self) {
        let mut transitions = self
            .transitions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if Arc::strong_count(&self.transition) == 2
            && transitions
                .get(&self.session_id)
                .is_some_and(|current| Arc::ptr_eq(current, &self.transition))
        {
            transitions.remove(&self.session_id);
        }
    }
}

/// Holds one retained-group reaping slot until the close attempt leaves, even if cancelled.
struct ReapingGuard {
    reaping: Arc<StdMutex<HashSet<ConvoId>>>,
    key: ConvoId,
}

impl Drop for ReapingGuard {
    fn drop(&mut self) {
        self.reaping
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

struct EndingEntry {
    notify: Arc<Notify>,
}

/// In-flight teardowns that began while the ending-marker cap was already full. They are not in
/// the capped marker map, so handovers wait on this bounded-memory completion signal instead.
#[derive(Default)]
struct UntrackedEndings {
    active: AtomicUsize,
    done: Notify,
}

/// Why a session teardown invoked the stop hook.
///
/// Human help ends on every teardown, whereas a connector `asked` request outlives a quiet
/// completion and ends early only when the person explicitly stops the task or the server shuts
/// down (design 7.4).
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum SessionStopReason {
    /// The person explicitly stopped the agent's task (e.g. Stop in the cockpit).
    OperatorStop,
    /// The server is shutting down.
    Shutdown,
    /// Quiet completion, idle timeout, transport close, or session replacement.
    Other,
}

pub type SessionStopHook =
    Arc<dyn Fn(SessionId, SessionStopReason) -> BoxFuture<'static, ()> + Send + Sync>;

/// Receives a session only after its end audit row is durable.
pub type SessionCompletionHook = Arc<dyn Fn(String) + Send + Sync>;

pub type SessionAuditFlushHook =
    Arc<dyn Fn(String) -> BoxFuture<'static, AppResult<()>> + Send + Sync>;

struct RetainedSession {
    ended_at: Instant,
}

/// Why a session handle stopped resolving.
///
/// The distinction is the whole point of the tombstone: an agent that presents a handle
/// the user deliberately stopped deserves a different answer from one whose session was
/// reaped out from under it.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RetirementCause {
    /// The user pressed Stop in the cockpit. A deliberate instruction, so it refuses.
    Cancelled,
    /// Idle sweep, transport close or shutdown. Nobody asked for it, so it redirects.
    Closed,
}

/// A handle that no longer resolves, kept just long enough to explain itself.
struct Retired {
    at: Instant,
    cause: RetirementCause,
    /// The successor minted for an agent that kept presenting this handle.
    ///
    /// Recorded once and then reused. The server already returns a fresh handle on every
    /// call and agents have been observed resending the dead one regardless, so a stubborn
    /// agent must land in one session rather than minting one per call.
    replacement: Option<SessionId>,
    /// What a successor takes over; absent for a handle this server never minted.
    origin: Option<RetiredOrigin>,
}

#[derive(Clone)]
struct RetiredOrigin {
    convo: ConvoId,
    /// The agent's own name for the task, if it gave one; a generated label is not carried.
    declared_name: Option<String>,
}

/**
 * Tracks sessions removed from the live map whose asynchronous teardown is still running. A
 * removal registers while holding the sessions write lock, so shutdown cannot observe an empty
 * map before the teardown it must await is visible here.
 */
#[derive(Default)]
struct TeardownTracker {
    active: AtomicUsize,
    idle: Notify,
}

impl TeardownTracker {
    fn begin(&self) -> TeardownPermit<'_> {
        self.active.fetch_add(1, Ordering::AcqRel);
        TeardownPermit { tracker: self }
    }

    async fn wait_until_idle(&self) {
        loop {
            let idle = self.idle.notified();
            if self.active.load(Ordering::Acquire) == 0 {
                return;
            }
            idle.await;
        }
    }
}

struct TeardownPermit<'a> {
    tracker: &'a TeardownTracker,
}

impl Drop for TeardownPermit<'_> {
    fn drop(&mut self) {
        if self.tracker.active.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.tracker.idle.notify_one();
        }
    }
}

/// Owns live MCP sessions and retained conversation state. Minting resolves identity and records
/// the audit start; teardown closes replay and audit state, then retains browser groups until a
/// later reap succeeds.
pub struct Sessions {
    sessions: RwLock<HashMap<SessionId, Arc<Session>>>,
    /// Handles that stopped resolving, and what to tell an agent still presenting one.
    /// Bounded by the same retention window as `retained` and reaped by the same sweep.
    retired: RwLock<HashMap<SessionId, Retired>>,
    ownership: Arc<PageOwnership>,
    audit_log: Arc<AuditLog>,
    session_tabs: Arc<SessionTabLedger>,
    analytics: Arc<dyn AnalyticsSink>,
    teardowns: TeardownTracker,
    // Conversation keys remain reserved through live use and retained browser-group cleanup.
    reserved_keys: Mutex<HashSet<ConvoId>>,
    retained: RwLock<HashMap<ConvoId, RetainedSession>>,
    // One retained-group close per key may be in flight; failed attempts remain retryable.
    reaping_keys: Arc<StdMutex<HashSet<ConvoId>>>,
    /// Test seam called after a retained-cap candidate is selected and before its reaping slot
    /// is claimed, so a regression test can simulate another task claiming it in that window.
    #[cfg(test)]
    claim_test_hook: OnceLock<Arc<dyn Fn(&ConvoId) + Send + Sync>>,
    /// Conversations whose task was removed but whose teardown has not yet left its tab group
    /// retained, so a successor arriving in that window can wait for it.
    ending: Arc<StdMutex<HashMap<ConvoId, EndingEntry>>>,
    ending_untracked: Arc<UntrackedEndings>,
    /// Serializes retries per session through terminal persistence without coupling unrelated Stops.
    cancellation_transitions: Arc<StdMutex<HashMap<SessionId, Arc<Mutex<()>>>>>,
    /// Serializes capacity admission for minting so the live/reserved caps are exact.
    mint_gate: Mutex<()>,
    caps: SessionCaps,
    rejected_mints: AtomicU64,
    capacity_refusals: AtomicU64,
    evicted_retired: AtomicU64,
    evicted_retained: AtomicU64,
    /// Retained for metric compatibility; running ending markers are never evicted.
    evicted_ending: AtomicU64,
    retained_group_hook: OnceLock<RetainedGroupHook>,
    audit_flush_hook: OnceLock<SessionAuditFlushHook>,
    completion_hook: OnceLock<SessionCompletionHook>,
    stop_hook: OnceLock<SessionStopHook>,
    target_bindings: OnceLock<Arc<TargetBindings>>,
    transports: TransportLog,
    idle_after: Duration,
    complete_after: Duration,
    retention: Duration,
    sweep_interval: Duration,
}

impl Sessions {
    #[must_use]
    pub fn new(
        audit_log: Arc<AuditLog>,
        session_tabs: Arc<SessionTabLedger>,
        idle_after: Duration,
        complete_after: Duration,
        retention: Duration,
        sweep_interval: Duration,
    ) -> Arc<Self> {
        Self::new_with_analytics(
            audit_log,
            session_tabs,
            idle_after,
            complete_after,
            retention,
            sweep_interval,
            Arc::new(NoopAnalyticsSink),
        )
    }

    #[must_use]
    pub fn new_with_analytics(
        audit_log: Arc<AuditLog>,
        session_tabs: Arc<SessionTabLedger>,
        idle_after: Duration,
        complete_after: Duration,
        retention: Duration,
        sweep_interval: Duration,
        analytics: Arc<dyn AnalyticsSink>,
    ) -> Arc<Self> {
        Self::new_with_analytics_and_caps(
            audit_log,
            session_tabs,
            idle_after,
            complete_after,
            retention,
            sweep_interval,
            analytics,
            SessionCaps::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_analytics_and_caps(
        audit_log: Arc<AuditLog>,
        session_tabs: Arc<SessionTabLedger>,
        idle_after: Duration,
        complete_after: Duration,
        retention: Duration,
        sweep_interval: Duration,
        analytics: Arc<dyn AnalyticsSink>,
        caps: SessionCaps,
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions: RwLock::new(HashMap::new()),
            retired: RwLock::new(HashMap::new()),
            ownership: Arc::new(PageOwnership::new()),
            audit_log,
            session_tabs,
            analytics,
            teardowns: TeardownTracker::default(),
            reserved_keys: Mutex::new(HashSet::new()),
            retained: RwLock::new(HashMap::new()),
            reaping_keys: Arc::new(StdMutex::new(HashSet::new())),
            #[cfg(test)]
            claim_test_hook: OnceLock::new(),
            ending: Arc::new(StdMutex::new(HashMap::new())),
            ending_untracked: Arc::new(UntrackedEndings::default()),
            cancellation_transitions: Arc::new(StdMutex::new(HashMap::new())),
            mint_gate: Mutex::new(()),
            caps,
            rejected_mints: AtomicU64::new(0),
            capacity_refusals: AtomicU64::new(0),
            evicted_retired: AtomicU64::new(0),
            evicted_retained: AtomicU64::new(0),
            evicted_ending: AtomicU64::new(0),
            retained_group_hook: OnceLock::new(),
            audit_flush_hook: OnceLock::new(),
            completion_hook: OnceLock::new(),
            stop_hook: OnceLock::new(),
            target_bindings: OnceLock::new(),
            transports: TransportLog::default(),
            idle_after,
            complete_after,
            retention,
            sweep_interval,
        })
    }

    /// Count caps currently enforced on this registry (zero means unlimited).
    #[must_use]
    pub fn caps(&self) -> SessionCaps {
        self.caps
    }

    fn capacity_error(&self, resource: &str, limit: usize) -> AppError {
        self.capacity_refusals.fetch_add(1, Ordering::Relaxed);
        AppError::unavailable(format!(
            "session capacity reached: {resource} limited to {limit}"
        ))
    }

    /// Live sessions in the map.
    pub async fn live_count(&self) -> usize {
        self.sessions.read().await.len()
    }

    /// Retired handle tombstones retained for redirects/refusals.
    pub async fn retired_count(&self) -> usize {
        self.retired.read().await.len()
    }

    /// Retained finished-task groups awaiting reap or collapose.
    pub async fn retained_count(&self) -> usize {
        self.retained.read().await.len()
    }

    /// Reserved conversation keys (live + retained + in-flight teardown).
    pub async fn reserved_key_count(&self) -> usize {
        self.reserved_keys.lock().await.len()
    }

    /// Conversations currently tracked as ending with an in-flight teardown. Additional
    /// teardowns that start at the cap run untracked without growing this map.
    pub fn ending_count(&self) -> usize {
        self.ending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Serialized cancellation transitions currently in flight.
    pub fn cancellation_transition_count(&self) -> usize {
        self.cancellation_transitions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Retained-group close attempts in flight.
    pub fn reaping_key_count(&self) -> usize {
        self.reaping_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Teardowns that have removed a session and not yet finished.
    pub fn active_teardown_count(&self) -> usize {
        self.teardowns.active.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn rejected_mints_total(&self) -> u64 {
        self.rejected_mints.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn capacity_refusals_total(&self) -> u64 {
        self.capacity_refusals.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn evicted_retired_total(&self) -> u64 {
        self.evicted_retired.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn evicted_retained_total(&self) -> u64 {
        self.evicted_retained.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn evicted_ending_total(&self) -> u64 {
        self.evicted_ending.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn ownership(&self) -> Arc<PageOwnership> {
        self.ownership.clone()
    }

    /// Legacy MCP transports, for telling an expired id from one never seen.
    #[must_use]
    pub fn transports(&self) -> &TransportLog {
        &self.transports
    }

    /// Installs browser-backed retained-group collapse and close operations.
    pub fn set_retained_group_hook(&self, hook: RetainedGroupHook) {
        let _ = self.retained_group_hook.set(hook);
    }

    /// Installs the non-blocking notification that follows durable session completion.
    pub fn set_completion_hook(&self, hook: SessionCompletionHook) {
        let _ = self.completion_hook.set(hook);
    }

    pub(crate) fn set_stop_hook(&self, hook: SessionStopHook) {
        let _ = self.stop_hook.set(hook);
    }

    pub fn set_audit_flush_hook(&self, hook: SessionAuditFlushHook) {
        let _ = self.audit_flush_hook.set(hook);
    }

    /// Connects lifecycle retirement to durable task intent without retaining BrowserViews.
    pub fn set_target_bindings(&self, targets: Arc<TargetBindings>) {
        let _ = self.target_bindings.set(targets);
    }

    pub async fn mint(
        self: &Arc<Self>,
        agent: ClientIdentity,
        client: ClientInfo,
    ) -> AppResult<Arc<Session>> {
        let id = SessionId::new(Ulid::new().to_string());
        self.mint_with_id(id, agent, client, None, true).await
    }

    /// Publishes ownership and client presentation together. `declared_product`
    /// comes from the unmodified agentName, before a saved profile rewrites its slug.
    ///
    /// `persist` records the session start to the audit and captures analytics. A
    /// handle-less pure-utility probe mints with `persist` false: it runs in the live
    /// map so the tool can execute and idle sweeping can reap it, but leaves no audit
    /// start and, paired with the audit skipping its dispatches, never becomes a task.
    pub async fn mint_with_id(
        self: &Arc<Self>,
        id: SessionId,
        agent: ClientIdentity,
        client: ClientInfo,
        declared_product: Option<&'static str>,
        persist: bool,
    ) -> AppResult<Arc<Session>> {
        let _mint = self.mint_gate.lock().await;
        if self.caps.max_live_sessions > 0
            && self.sessions.read().await.len() >= self.caps.max_live_sessions
        {
            self.rejected_mints.fetch_add(1, Ordering::Relaxed);
            return Err(self.capacity_error("live sessions", self.caps.max_live_sessions));
        }
        let identity = {
            let mut reserved_keys = self.reserved_keys.lock().await;
            if self.caps.max_reserved_keys > 0 && reserved_keys.len() >= self.caps.max_reserved_keys
            {
                self.rejected_mints.fetch_add(1, Ordering::Relaxed);
                return Err(
                    self.capacity_error("reserved conversation keys", self.caps.max_reserved_keys)
                );
            }
            let generated_label = generate_fun_name(rand::random::<f64>, |label| {
                !reserved_keys.contains(&ConvoId::new(format!("{}-{label}", agent.slug())))
            })
            .map_err(|error| AppError::Internal(error.to_string()))?;
            let identity = ConversationIdentity::new(agent.slug(), generated_label);
            reserved_keys.insert(identity.convo_id().clone());
            identity
        };
        let session = Session::new_with_declared_product(
            id.clone(),
            agent,
            identity,
            client.name.clone(),
            client.version.clone(),
            declared_product,
            !persist,
            Instant::now(),
        );
        if !persist {
            self.sessions.write().await.insert(id, session.clone());
            return Ok(session);
        }
        // Admit the live slot before writing the durable start row. If a concurrent insertion
        // filled the cap after the pre-check above, the mint is refused without ever recording
        // a start that would be left without a matching end.
        let over_cap = {
            let mut sessions = self.sessions.write().await;
            if self.caps.max_live_sessions > 0 && sessions.len() >= self.caps.max_live_sessions {
                true
            } else {
                sessions.insert(id.clone(), session.clone());
                false
            }
        };
        if over_cap {
            self.reserved_keys.lock().await.remove(session.convo_id());
            self.rejected_mints.fetch_add(1, Ordering::Relaxed);
            return Err(self.capacity_error("live sessions", self.caps.max_live_sessions));
        }
        let audit_result = self
            .audit_log
            .record_session_start(
                id.as_str(),
                session.convo_id().as_str(),
                session.agent().slug(),
                session.agent().label(),
                client.name.as_str(),
                client.version.as_str(),
            )
            .await;
        self.finish_mint(id, session, audit_result).await
    }

    /// Commits a mint already admitted to the live map. A failed start audit rolls the live
    /// entry and reserved key back so a refused mint leaves no durable start row.
    async fn finish_mint(
        &self,
        id: SessionId,
        session: Arc<Session>,
        audit_result: AppResult<()>,
    ) -> AppResult<Arc<Session>> {
        if let Err(error) = audit_result {
            self.sessions.write().await.remove(&id);
            self.reserved_keys.lock().await.remove(session.convo_id());
            return Err(error);
        }
        self.analytics.capture(
            events::AGENT_SESSION_STARTED,
            json!({ "client_name": session.client_name() }),
        );
        Ok(session)
    }

    pub async fn insert_for_testing(&self, session: Arc<Session>) {
        self.reserved_keys
            .lock()
            .await
            .insert(session.convo_id().clone());
        self.sessions
            .write()
            .await
            .insert(session.id().clone(), session);
    }

    pub async fn lookup(&self, id: &SessionId) -> Option<Arc<Session>> {
        self.sessions.read().await.get(id).cloned()
    }

    pub async fn contains(&self, id: &SessionId) -> bool {
        self.sessions.read().await.contains_key(id)
    }

    /// Why a handle stopped resolving, for a caller deciding what to tell the agent.
    ///
    /// `None` means the server genuinely has no memory of it: never minted, or retired
    /// long enough ago to have been reaped.
    pub async fn retirement_of(&self, id: &SessionId) -> Option<RetirementCause> {
        self.retired.read().await.get(id).map(|entry| entry.cause)
    }

    /// The successor already bound to a retired handle, if one is.
    ///
    /// Lets a caller take the settled answer without minting a session it would only have
    /// to discard, which is the common case: the race happens once, the resends follow.
    pub async fn replacement_of(&self, retired: &SessionId) -> Option<SessionId> {
        self.retired.read().await.get(retired)?.replacement.clone()
    }

    /// Binds one substitute to a handle that does not resolve live, and returns the
    /// substitute that won.
    ///
    /// Records the handle if it was not recorded already, because the case that matters
    /// most is a handle this server has no memory of at all. Both maps live in memory, so
    /// a restart makes every handle its agents are holding unrecognised at once. Without a
    /// binding those mint per call, and an agent faithfully resending one handle collects a
    /// session and a tab for every call it makes. Observed in the wild: one handle, seven
    /// calls, seven sessions.
    ///
    /// Compare-and-set under a single write lock, so concurrent calls presenting the same
    /// handle converge on one session instead of racing to two. A caller whose `candidate`
    /// loses is responsible for discarding it.
    ///
    /// The bound session is always server-minted; a presented handle is only ever a map
    /// key, so a caller still cannot choose or seed a session id.
    pub async fn adopt_replacement(&self, handle: &SessionId, candidate: SessionId) -> SessionId {
        let mut entries = self.retired.write().await;
        if !entries.contains_key(handle) {
            self.make_retired_room(&mut entries, Some(handle));
        }
        let entry = entries.entry(handle.clone()).or_insert_with(|| Retired {
            at: Instant::now(),
            cause: RetirementCause::Closed,
            replacement: None,
            origin: None,
        });
        entry.replacement.get_or_insert(candidate).clone()
    }

    async fn retire(&self, session: &Session, cause: RetirementCause) {
        let label = session.label().await;
        let origin = RetiredOrigin {
            convo: session.convo_id().clone(),
            declared_name: (label != session.generated_label()).then_some(label),
        };
        let mut entries = self.retired.write().await;
        self.make_retired_room(&mut entries, Some(session.id()));
        entries.insert(
            session.id().clone(),
            Retired {
                at: Instant::now(),
                cause,
                replacement: None,
                origin: Some(origin),
            },
        );
    }

    fn make_retired_room(
        &self,
        entries: &mut HashMap<SessionId, Retired>,
        keep: Option<&SessionId>,
    ) {
        if self.caps.max_retired == 0 {
            return;
        }
        while entries.len() >= self.caps.max_retired {
            // A deliberate Stop (Cancelled) must keep refusing for as long as possible, so
            // prefer evicting an unrequested Closed tombstone; age only breaks ties within a
            // cause, and all-Cancelled maps still evict their oldest to preserve the cap.
            let Some(victim) = entries
                .iter()
                .filter(|(id, _)| keep.is_none_or(|keep| *id != keep))
                .min_by_key(|(_, entry)| {
                    let rank = match entry.cause {
                        RetirementCause::Closed => 0u8,
                        RetirementCause::Cancelled => 1u8,
                    };
                    (rank, entry.at)
                })
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            entries.remove(&victim);
            self.evicted_retired.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Lets the task that continues a finished one, on the same legacy transport session or
    /// the same stateless handle, keep its predecessor's tab group, still-open tabs and the
    /// name its agent gave it. Without this, every pause past `complete_after` left one
    /// conversation with one more tab group. A call without either never comes here.
    pub async fn hand_over(&self, retired: &SessionId, successor: &Session) {
        let origin = self
            .retired
            .read()
            .await
            .get(retired)
            .and_then(|entry| entry.origin.clone());
        let Some(origin) = origin else {
            return;
        };
        if &origin.convo == successor.convo_id() {
            return;
        }
        // A call can land between the predecessor's removal and the end of its teardown; its
        // group is only retained, and so only handed over, once that teardown has finished.
        // Recheck the retained map after waiting: an untracked teardown (ending cap full) or a
        // failed teardown has no marker to wait on, and must not be taken as a completed handover.
        if !self.retained.read().await.contains_key(&origin.convo) {
            let ended = self.wait_until_ended(&origin.convo).await;
            if !ended || !self.retained.read().await.contains_key(&origin.convo) {
                warn!(
                    from = %retired.fingerprint(),
                    to = %successor.id().fingerprint(),
                    "the task being continued has no retained tab group to hand over; it stays with the predecessor"
                );
                return;
            }
        }
        {
            // Claim the key's reaping slot for the move: a close already under way keeps the
            // group, and one that starts afterwards finds nothing left under the old key. The
            // guard releases the claim on every exit, including a dropped future.
            let handover = {
                let mut reaping = self
                    .reaping_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !reaping.insert(origin.convo.clone()) {
                    return;
                }
                ReapingGuard {
                    reaping: Arc::clone(&self.reaping_keys),
                    key: origin.convo.clone(),
                }
            };
            let group_lock = self.ownership.group_operation_lock(&origin.convo).await;
            let _group = group_lock.lock().await;
            if self.retained.write().await.remove(&origin.convo).is_none() {
                drop(handover);
                return;
            }
            self.ownership
                .transfer(&origin.convo, successor.convo_id())
                .await;
            drop(handover);
        }
        self.reserved_keys.lock().await.remove(&origin.convo);
        self.session_tabs.enqueue_hand_over_tabs(
            retired.as_str().to_string(),
            successor.id().as_str().to_string(),
            successor.convo_id().as_str().to_string(),
        );
        if let Some(name) = origin.declared_name
            && successor.label().await == successor.generated_label()
        {
            successor.rename(name).await;
        }
        info!(
            from = %retired.fingerprint(),
            to = %successor.id().fingerprint(),
            "a continuing task took over its predecessor's tab group"
        );
    }

    async fn reap_retired(&self, now: Instant) -> usize {
        let mut entries = self.retired.write().await;
        let before = entries.len();
        entries.retain(|_, entry| now.duration_since(entry.at) < self.retention);
        before - entries.len()
    }

    /// Returns the current live sessions in stable id order for read-side joins.
    pub async fn snapshot(&self) -> Vec<Arc<Session>> {
        let mut sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        sessions.sort_by(|left, right| left.id().cmp(right.id()));
        sessions
    }

    pub async fn touch(&self, id: &SessionId) -> bool {
        let Some(session) = self.lookup(id).await else {
            return false;
        };
        session.touch(Instant::now()).await;
        true
    }

    pub async fn count(&self) -> usize {
        self.sessions.read().await.len()
    }

    pub async fn used_count(&self) -> usize {
        self.sessions
            .read()
            .await
            .values()
            .filter(|session| session.is_used())
            .count()
    }

    /// Removes the live entry before teardown so transport requests cannot resolve it again.
    pub async fn cancel_by_session(&self, session_id: &SessionId) -> AppResult<Option<usize>> {
        let transition = self.cancellation_transition(session_id)?;
        let result = {
            let _transition = transition.transition.lock().await;
            self.cancel_by_session_serialized(session_id).await
        };
        result
    }

    async fn cancel_by_session_serialized(
        &self,
        session_id: &SessionId,
    ) -> AppResult<Option<usize>> {
        // The tombstone is written in the same critical section as the removal, not after
        // teardown. Teardown waits on in-flight dispatches and can take seconds, and that
        // gap is exactly the window in which an agent's next call would mint a session.
        // The moment a handle stops resolving is the moment it must start explaining itself.
        let session = {
            let mut sessions = self.sessions.write().await;
            if sessions.contains_key(session_id)
                && let Some(targets) = self.target_bindings.get()
            {
                // Persist Stop before removing the live handle. A restart in teardown
                // must still refuse every alias instead of adopting an unbound successor.
                targets.forget(session_id).await?;
            }
            let removed = sessions
                .remove(session_id)
                .map(|session| (session, self.teardowns.begin()));
            if let Some((session, _)) = &removed {
                self.retire(session, RetirementCause::Cancelled).await;
            }
            removed
        };
        let Some((session, _teardown)) = session else {
            return Ok(None);
        };
        session.request_operator_stop();
        match self
            .teardown(
                session.clone(),
                "cancelled",
                Some("operator requested stop"),
                SessionStopReason::OperatorStop,
            )
            .await
        {
            Ok(cancelled_dispatches) => Ok(Some(cancelled_dispatches)),
            Err(error) => {
                self.restore_pending_operator_stop(session_id, session)
                    .await;
                Err(error)
            }
        }
    }

    fn cancellation_transition(
        &self,
        session_id: &SessionId,
    ) -> AppResult<CancellationTransitionGuard> {
        let mut transitions = self
            .cancellation_transitions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !transitions.contains_key(session_id)
            && self.caps.max_cancellation_transitions > 0
            && transitions.len() >= self.caps.max_cancellation_transitions
        {
            return Err(self.capacity_error(
                "cancellation transitions",
                self.caps.max_cancellation_transitions,
            ));
        }
        let transition = transitions
            .entry(session_id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        Ok(CancellationTransitionGuard {
            transitions: Arc::clone(&self.cancellation_transitions),
            session_id: session_id.clone(),
            transition,
        })
    }

    fn begin_ending(&self, convo_id: ConvoId) -> EndingGuard {
        let notify = Arc::new(Notify::new());
        let mut ending = self
            .ending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Every entry here is a still-running teardown: evicting the oldest and notifying its
        // waiters would look like completion and let a handover skip the predecessor's tabs.
        // At the cap keep every running marker and leave this teardown untracked (the map
        // stays bounded); completion is still observable through the untracked counter/notify.
        let untracked = if self.caps.max_ending > 0 && ending.len() >= self.caps.max_ending {
            self.ending_untracked.active.fetch_add(1, Ordering::AcqRel);
            Some(Arc::clone(&self.ending_untracked))
        } else {
            ending.insert(
                convo_id.clone(),
                EndingEntry {
                    notify: Arc::clone(&notify),
                },
            );
            None
        };
        EndingGuard {
            ending: Arc::clone(&self.ending),
            convo: convo_id,
            notify,
            untracked,
        }
    }

    pub async fn owner_of_page(&self, page_id: &browseros_core::PageId) -> Option<ConvoId> {
        self.ownership.owner_of_page(page_id).await
    }

    pub async fn remove(
        &self,
        id: &SessionId,
        kind: &str,
        reason: Option<&str>,
    ) -> AppResult<bool> {
        let mut ending_guard = None;
        let session = {
            let mut sessions = self.sessions.write().await;
            let removed = sessions
                .remove(id)
                .map(|session| (session, self.teardowns.begin()));
            if let Some((session, _)) = &removed {
                self.retire(session, RetirementCause::Closed).await;
                ending_guard = Some(self.begin_ending(session.convo_id().clone()));
            }
            removed
        };
        if let Some((session, _teardown)) = session {
            let stop_reason = if session.operator_stop_requested() || kind == "cancelled" {
                SessionStopReason::OperatorStop
            } else {
                SessionStopReason::Other
            };
            let result = self
                .teardown(session.clone(), kind, reason, stop_reason)
                .await;
            drop(ending_guard);
            return match result {
                Ok(_) => Ok(true),
                Err(error) => {
                    self.restore_pending_operator_stop(id, session).await;
                    Err(error)
                }
            };
        }
        drop(ending_guard);
        Ok(false)
    }

    /// Waits, at most [`HAND_OVER_WAIT`], for a removed task whose teardown is still running,
    /// which is what leaves its tab group retained and ready to hand over. False if it is
    /// still ending after the wait.
    async fn wait_until_ended(&self, convo: &ConvoId) -> bool {
        let ending = {
            let ending = self
                .ending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ending.get(convo).map(|entry| Arc::clone(&entry.notify))
        };
        if let Some(ending) = ending {
            let ended = ending.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            let still_same = self
                .ending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(convo)
                .is_some_and(|entry| Arc::ptr_eq(&entry.notify, &ending));
            if !still_same {
                return true;
            }
            return tokio::time::timeout(HAND_OVER_WAIT, ended).await.is_ok();
        }
        // No marker: either nothing is ending, or the teardown ran untracked because the marker
        // cap was full. Wait for untracked completions, checking this convo's retained group,
        // instead of reporting an immediate end while the teardown is still running.
        let wait = async {
            loop {
                let done = self.ending_untracked.done.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                if self.ending_untracked.active.load(Ordering::Acquire) == 0
                    || self.retained.read().await.contains_key(convo)
                {
                    return true;
                }
                done.await;
            }
        };
        tokio::time::timeout(HAND_OVER_WAIT, wait)
            .await
            .unwrap_or(false)
    }

    async fn restore_pending_operator_stop(&self, id: &SessionId, session: Arc<Session>) {
        if session.operator_stop_requested() {
            self.sessions
                .write()
                .await
                .entry(id.clone())
                .or_insert(session);
            // The handle resolves again, so the tombstone would be answering for a live
            // session.
            self.retired.write().await.remove(id);
        }
    }

    pub async fn sweep_idle(&self) -> AppResult<usize> {
        let now = Instant::now();
        let sessions: Vec<(SessionId, Arc<Session>)> = self
            .sessions
            .read()
            .await
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        let mut expired: Vec<(SessionId, &'static str)> = Vec::new();
        for (id, session) in sessions {
            let idle = session.idle_for(now).await;
            if idle >= self.idle_after {
                expired.push((id, "idle timeout"));
            } else if idle >= self.complete_after && session.active_dispatch_count().await == 0 {
                // Per-session completion: this task's own dispatches went quiet and nothing is in
                // flight, so it finished. teardown's stop_dispatches is the authority; this
                // active-count check is a best-effort filter, like the idle-timeout path beside it.
                expired.push((id, "completed"));
            }
        }
        let mut removed = 0;
        for (id, reason) in expired {
            if self.remove(&id, "closed", Some(reason)).await? {
                removed += 1;
            }
        }
        self.reap_retained(now).await;
        self.reap_retired(now).await;
        if let Some(targets) = self.target_bindings.get() {
            targets.sweep(crate::clock::now_epoch_ms()).await?;
        }
        Ok(removed)
    }

    pub async fn shutdown(&self) -> AppResult<usize> {
        let sessions = {
            let mut guard = self.sessions.write().await;
            std::mem::take(&mut *guard)
        };
        let result = teardown_all(sessions.into_values(), |session| {
            self.teardown(
                session,
                "closed",
                Some("server shutdown"),
                SessionStopReason::Shutdown,
            )
        })
        .await;
        self.teardowns.wait_until_idle().await;
        result
    }

    pub fn spawn_idle_sweeper(self: Arc<Self>, cancel: CancellationToken) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = interval(self.sweep_interval);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    _ = ticker.tick() => {
                        match self.sweep_idle().await {
                            Ok(count) if count > 0 => debug!(count, "swept idle sessions"),
                            Ok(_) => {}
                            Err(err) => warn!(error = %err, "session idle sweep failed"),
                        }
                    }
                }
            }
        })
    }

    async fn teardown(
        &self,
        session: Arc<Session>,
        kind: &str,
        reason: Option<&str>,
        stop_reason: SessionStopReason,
    ) -> AppResult<usize> {
        let operator_stop_requested = session.operator_stop_requested();
        let (kind, reason, stop_reason) = if operator_stop_requested {
            (
                "cancelled",
                Some("operator requested stop"),
                SessionStopReason::OperatorStop,
            )
        } else {
            (kind, reason, stop_reason)
        };
        let cancelled_dispatches = session.stop_dispatches().await;
        if let Some(hook) = self.stop_hook.get() {
            hook(session.id().clone(), stop_reason).await;
        }
        session.wait_for_dispatches().await;
        if let Some(hook) = self.audit_flush_hook.get() {
            hook(session.id().as_str().to_string()).await?;
        }
        if operator_stop_requested {
            for dispatch_id in session.pending_operator_cancellation_audits().await {
                self.audit_log
                    .mark_dispatch_operator_cancelled(&dispatch_id)
                    .await?;
                session
                    .mark_operator_cancellation_audit_reconciled(&dispatch_id)
                    .await;
            }
        }
        self.session_tabs
            .enqueue_release_claims_for_session(session.id().as_str().to_string());
        info!(
            session = %session.id().fingerprint(),
            kind,
            reason = reason.unwrap_or_default(),
            "claw session ended"
        );
        let audit_result = self
            .audit_log
            .record_session_end(session.id().as_str(), kind, reason)
            .await;
        self.finish_teardown(session, kind, audit_result).await?;
        Ok(cancelled_dispatches)
    }

    async fn finish_teardown(
        &self,
        session: Arc<Session>,
        kind: &str,
        audit_result: AppResult<()>,
    ) -> AppResult<()> {
        if audit_result.is_ok()
            && let Some(hook) = self.completion_hook.get()
        {
            hook(session.id().as_str().to_owned());
        }
        let usage = session.usage_snapshot().await;
        let key = session.convo_id().clone();
        self.retained.write().await.insert(
            key.clone(),
            RetainedSession {
                ended_at: Instant::now(),
            },
        );
        if let Some(hook) = self.retained_group_hook.get() {
            hook(self.ownership.clone(), key, RetainedGroupAction::Collapse).await;
        }
        self.enforce_retained_cap().await;
        // An ephemeral probe skipped its start analytics at mint, so it emits no task-level
        // end analytics either; its non-analytics teardown (tab-claim release, group collapse)
        // still runs above. A promoted session is no longer ephemeral and pairs normally.
        if !session.is_ephemeral() {
            for tool in usage.tools.iter().filter(|tool| tool.dispatch_count > 0) {
                self.analytics.capture(
                    events::AGENT_SESSION_TOOL_USAGE,
                    json!({
                        "client_name": usage.client_name.as_str(),
                        "tool_name": tool.tool_name.as_str(),
                        "dispatch_count": tool.dispatch_count,
                        "total_duration_ms": tool.total_duration_ms,
                        "max_duration_ms": tool.max_duration_ms,
                    }),
                );
            }
            self.analytics.capture(
                events::AGENT_SESSION_ENDED,
                json!({
                    "kind": kind,
                    "client_name": usage.client_name.as_str(),
                    "dispatch_count": usage.dispatch_count,
                    "distinct_tool_count": usage.distinct_tool_count,
                    "max_concurrent_used_sessions": usage.max_concurrent_used_sessions,
                }),
            );
        }
        audit_result?;
        Ok(())
    }

    async fn reap_retained(&self, now: Instant) -> usize {
        let retained: Vec<(ConvoId, Instant)> = self
            .retained
            .read()
            .await
            .iter()
            .map(|(key, retained)| (key.clone(), retained.ended_at))
            .collect();
        let mut expired = Vec::new();
        let mut active = Vec::new();
        let mut reaping_guards = Vec::new();
        {
            let mut reaping = self
                .reaping_keys
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (key, ended_at) in retained {
                if now.duration_since(ended_at) >= self.retention {
                    if reaping.insert(key.clone()) {
                        reaping_guards.push(ReapingGuard {
                            reaping: Arc::clone(&self.reaping_keys),
                            key: key.clone(),
                        });
                        expired.push(key);
                    }
                } else if !reaping.contains(&key) {
                    active.push(key);
                }
            }
        }
        if let Some(hook) = self.retained_group_hook.get() {
            for key in active {
                hook(self.ownership.clone(), key, RetainedGroupAction::Collapse).await;
            }
        }

        let mut reaped = 0;
        for key in expired {
            let had_groups = self
                .ownership
                .groups(&key)
                .await
                .iter()
                .any(|group| group.group_ref.is_some() && !group.borrowed);
            let closed = match self.retained_group_hook.get() {
                Some(hook) => {
                    hook(
                        self.ownership.clone(),
                        key.clone(),
                        RetainedGroupAction::Close,
                    )
                    .await
                }
                None => self.ownership.tab_group_ref(&key).await.is_none(),
            };
            if closed && self.retained.write().await.remove(&key).is_some() {
                if had_groups {
                    info!(convo = %key, "closed a finished task's tab group");
                }
                self.ownership.forget(&key).await;
                self.reserved_keys.lock().await.remove(&key);
                reaped += 1;
            }
        }
        drop(reaping_guards);
        reaped
    }

    /// Closes the oldest retained groups when the count cap is exceeded, reusing the same
    /// close/reap path as expiry so ownership and reserved keys are released together.
    async fn enforce_retained_cap(&self) {
        let cap = self.caps.max_retained;
        if cap == 0 {
            return;
        }
        loop {
            let over = self.retained.read().await.len() > cap;
            if !over {
                return;
            }
            let candidate = {
                let retained = self.retained.read().await;
                let reaping = self
                    .reaping_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                retained
                    .iter()
                    .filter(|(key, _)| !reaping.contains(*key))
                    .min_by_key(|(key, retained)| (retained.ended_at, key.clone()))
                    .map(|(key, _)| key.clone())
            };
            let Some(key) = candidate else {
                return;
            };
            #[cfg(test)]
            if let Some(hook) = self.claim_test_hook.get() {
                hook(&key);
            }
            let guard = {
                let mut reaping = self
                    .reaping_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !reaping.insert(key.clone()) {
                    // Another task claimed this key after candidate selection; try the next
                    // oldest group instead of abandoning the whole over-cap sweep.
                    continue;
                }
                ReapingGuard {
                    reaping: Arc::clone(&self.reaping_keys),
                    key: key.clone(),
                }
            };
            let had_groups = self
                .ownership
                .groups(&key)
                .await
                .iter()
                .any(|group| group.group_ref.is_some() && !group.borrowed);
            let closed = match self.retained_group_hook.get() {
                Some(hook) => {
                    hook(
                        self.ownership.clone(),
                        key.clone(),
                        RetainedGroupAction::Close,
                    )
                    .await
                }
                None => self.ownership.tab_group_ref(&key).await.is_none(),
            };
            if closed && self.retained.write().await.remove(&key).is_some() {
                if had_groups {
                    info!(convo = %key, "closed a retired task's tab group at the retained cap");
                }
                self.ownership.forget(&key).await;
                self.reserved_keys.lock().await.remove(&key);
                self.evicted_retained.fetch_add(1, Ordering::Relaxed);
            }
            drop(guard);
            if !closed {
                return;
            }
        }
    }
}

async fn teardown_all<T, I, F, Fut, R>(items: I, mut teardown: F) -> AppResult<usize>
where
    I: IntoIterator<Item = T>,
    F: FnMut(T) -> Fut,
    Fut: Future<Output = AppResult<R>>,
{
    let mut count = 0;
    let mut first_error = None;
    for item in items {
        count += 1;
        if let Err(error) = teardown(item).await
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(count),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RetainedGroupAction, RetainedSession, RetirementCause, Session, SessionCaps, Sessions,
        teardown_all,
    };
    use crate::{
        analytics::{AnalyticsSink, events},
        db::{AuditLog, DATABASE_FILENAME, Database, SessionTabLedger, audit_log::TaskStatus},
        identity::{ClientIdentity, ClientInfo, ConversationIdentity, generate_fun_name},
        ids::{ConvoId, DispatchId, SessionId},
    };
    use serde_json::{Value, json};
    use std::{
        sync::{
            Arc, Mutex as StdMutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tempfile::tempdir;
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    #[derive(Default)]
    struct RecordingAnalytics {
        events: StdMutex<Vec<(events::EventDefinition, Value)>>,
    }

    impl AnalyticsSink for RecordingAnalytics {
        fn capture(&self, event: events::EventDefinition, properties: Value) {
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((event, properties));
        }
    }

    impl RecordingAnalytics {
        fn snapshot(&self) -> Vec<(events::EventDefinition, Value)> {
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    async fn repositories(
        dir: &tempfile::TempDir,
    ) -> anyhow::Result<(Arc<AuditLog>, Arc<SessionTabLedger>)> {
        let database = Database::open(dir.path().join(DATABASE_FILENAME)).await?;
        Ok((
            Arc::new(AuditLog::new(database.clone())),
            Arc::new(SessionTabLedger::new(database)),
        ))
    }

    #[tokio::test]
    async fn sweep_removes_idle_sessions_and_writes_end_row() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log.clone(),
            session_tabs.clone(),
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = Session::new(
            SessionId::new("s1"),
            ClientIdentity::Ephemeral {
                slug: "a1".to_string(),
                label: "A1".to_string(),
            },
            ConversationIdentity::new("a1", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(session).await;
        // Resume before the sweep writes to SQLite; its worker runs on wall time.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::time::resume();
        assert_eq!(registry.sweep_idle().await?, 1);
        assert_eq!(registry.count().await, 0);
        let detail = audit_log.get_task("s1").await?;
        assert!(detail.is_none());
        Ok(())
    }

    fn test_session(id: &str) -> Arc<Session> {
        Session::new(
            SessionId::new(id),
            ClientIdentity::Ephemeral {
                slug: "a1".to_string(),
                label: "A1".to_string(),
            },
            ConversationIdentity::new("a1", format!("tombstone-{id}")),
            "Codex".to_string(),
            Instant::now(),
        )
    }

    /// A tombstone is a hint for an agent still holding a dead handle, not a permanent
    /// record. Once it expires the handle is genuinely unknown and mints as any other
    /// stranger would, so an agent that ignores the refusal is never locked out for good.
    #[tokio::test]
    async fn a_retirement_expires_with_the_retention_window() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(600),
            Duration::from_secs(600),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let id = SessionId::new("retiring");
        registry.insert_for_testing(test_session("retiring")).await;
        registry.cancel_by_session(&id).await?;
        assert_eq!(
            registry.retirement_of(&id).await,
            Some(RetirementCause::Cancelled)
        );

        let now = Instant::now();
        assert_eq!(
            registry.reap_retired(now + Duration::from_secs(59)).await,
            0
        );
        assert_eq!(
            registry.retirement_of(&id).await,
            Some(RetirementCause::Cancelled),
            "reaped before its retention elapsed"
        );
        assert_eq!(
            registry.reap_retired(now + Duration::from_secs(60)).await,
            1
        );
        assert_eq!(registry.retirement_of(&id).await, None);
        Ok(())
    }

    /// An idle sweep or a transport close is nobody's decision, so it retires as `Closed`
    /// and redirects. Only the cockpit Stop refuses.
    #[tokio::test]
    async fn an_unrequested_end_retires_as_closed_not_cancelled() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(600),
            Duration::from_secs(600),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let id = SessionId::new("swept");
        registry.insert_for_testing(test_session("swept")).await;
        registry.remove(&id, "closed", Some("idle timeout")).await?;
        assert_eq!(
            registry.retirement_of(&id).await,
            Some(RetirementCause::Closed)
        );
        Ok(())
    }

    /// One successor per dead handle, decided under a single lock. Without this, two calls
    /// arriving together would each mint, and the burst would simply move from sequential
    /// to concurrent.
    #[tokio::test]
    async fn a_replacement_is_bound_once_and_then_reused() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(600),
            Duration::from_secs(600),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let id = SessionId::new("closing");
        registry.insert_for_testing(test_session("closing")).await;
        registry
            .remove(&id, "closed", Some("transport closed"))
            .await?;

        let first = registry
            .adopt_replacement(&id, SessionId::new("first"))
            .await;
        let second = registry
            .adopt_replacement(&id, SessionId::new("second"))
            .await;
        assert_eq!(first.to_string(), "first");
        assert_eq!(
            second.to_string(),
            "first",
            "the second caller must adopt the first substitute, not its own"
        );

        // A handle the server has no record of binds just the same. This is the case a
        // restart creates for every handle at once, and leaving it unbound is what handed
        // one agent seven sessions for one handle.
        let stranger = SessionId::new("stranger");
        assert_eq!(
            registry
                .adopt_replacement(&stranger, SessionId::new("third"))
                .await
                .to_string(),
            "third"
        );
        assert_eq!(
            registry
                .adopt_replacement(&stranger, SessionId::new("fourth"))
                .await
                .to_string(),
            "third",
            "an unknown handle must bind once and then stay bound"
        );
        Ok(())
    }

    #[tokio::test]
    async fn session_teardown_releases_every_open_target_claim() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log.clone(),
            session_tabs.clone(),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = Session::new(
            SessionId::new("claim-session"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(session.clone()).await;
        session_tabs
            .claim_target_for_session("target-a", session.id().as_str(), "agent", 1)
            .await?;
        session_tabs
            .claim_target_for_session("target-b", session.id().as_str(), "agent", 2)
            .await?;

        assert!(registry.remove(session.id(), "closed", None).await?);

        for _ in 0..100 {
            if session_tabs
                .all_legacy_claims_released_for_session(session.id().as_str())
                .await?
            {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
        anyhow::bail!("session teardown left claims open")
    }

    #[tokio::test]
    async fn mint_registers_live_session() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        assert!(registry.lookup(session.id()).await.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn terminal_cancellation_removes_session_and_records_end() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log.clone(),
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        let token = CancellationToken::new();
        let dispatch_id = DispatchId::new();
        assert!(
            session
                .try_register_dispatch(dispatch_id.clone(), token.clone())
                .await
        );

        let first_registry = registry.clone();
        let first_session_id = session.id().clone();
        let first =
            tokio::spawn(async move { first_registry.cancel_by_session(&first_session_id).await });
        token.cancelled().await;

        let retry_registry = registry.clone();
        let retry_session_id = session.id().clone();
        let retry =
            tokio::spawn(async move { retry_registry.cancel_by_session(&retry_session_id).await });
        tokio::task::yield_now().await;
        assert!(!retry.is_finished());
        assert!(!session.finish_dispatch(&dispatch_id).await);

        assert_eq!(first.await??, Some(1));
        assert_eq!(retry.await??, None);
        assert!(registry.lookup(session.id()).await.is_none());
        let summary = audit_log
            .get_task_summary(session.id().as_str())
            .await?
            .ok_or_else(|| anyhow::anyhow!("cancelled summary missing"))?;
        assert_eq!(summary.status, TaskStatus::Cancelled);
        assert!(
            !registry
                .remove(session.id(), "closed", Some("transport closed"))
                .await?
        );
        Ok(())
    }

    #[tokio::test]
    async fn stopping_one_session_does_not_block_another_session() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let first = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        let second = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        let dispatch_id = DispatchId::new();
        let token = CancellationToken::new();
        assert!(
            first
                .try_register_dispatch(dispatch_id.clone(), token.clone())
                .await
        );

        let first_registry = registry.clone();
        let first_session_id = first.id().clone();
        let first_stop =
            tokio::spawn(async move { first_registry.cancel_by_session(&first_session_id).await });
        token.cancelled().await;

        let second_stop = tokio::time::timeout(
            Duration::from_secs(1),
            registry.cancel_by_session(second.id()),
        )
        .await;
        assert_eq!(second_stop??, Some(0));

        assert!(!first.finish_dispatch(&dispatch_id).await);
        assert_eq!(first_stop.await??, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn pending_operator_stop_survives_later_transport_close() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log.clone(),
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        session.request_operator_stop();

        assert!(
            registry
                .remove(session.id(), "closed", Some("transport closed"))
                .await?
        );
        let summary = audit_log
            .get_task_summary(session.id().as_str())
            .await?
            .ok_or_else(|| anyhow::anyhow!("cancelled summary missing"))?;
        assert_eq!(summary.status, TaskStatus::Cancelled);
        Ok(())
    }

    #[tokio::test]
    async fn restores_pending_operator_stop_for_teardown_retry() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = Session::new(
            SessionId::new("pending-stop"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        session.request_operator_stop();
        registry.retire(&session, RetirementCause::Cancelled).await;

        registry
            .restore_pending_operator_stop(session.id(), session.clone())
            .await;

        let restored = registry
            .lookup(session.id())
            .await
            .ok_or_else(|| anyhow::anyhow!("pending operator stop was not restored"))?;
        assert!(Arc::ptr_eq(&restored, &session));
        // The handle resolves again, so a tombstone left behind would refuse calls to a
        // session that is demonstrably alive.
        assert_eq!(registry.retirement_of(session.id()).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn used_count_excludes_initialize_only_sessions() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let first = Session::new(
            SessionId::new("first"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "first-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        let second = Session::new(
            SessionId::new("second"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "second-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(first.clone()).await;
        registry.insert_for_testing(second.clone()).await;

        assert_eq!(registry.used_count().await, 0);
        first.mark_used();
        assert_eq!(registry.used_count().await, 1);
        second.mark_used();
        assert_eq!(registry.used_count().await, 2);
        Ok(())
    }

    #[tokio::test]
    async fn session_lifecycle_emits_once_at_successful_state_transitions() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Claude Code".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        assert!(registry.remove(session.id(), "closed", None).await?);
        assert!(!registry.remove(session.id(), "closed", None).await?);

        assert_eq!(
            analytics.snapshot(),
            vec![
                (
                    events::AGENT_SESSION_STARTED,
                    json!({ "client_name": "Claude Code" }),
                ),
                (
                    events::AGENT_SESSION_ENDED,
                    json!({
                        "kind": "closed",
                        "client_name": "Claude Code",
                        "dispatch_count": 0,
                        "distinct_tool_count": 0,
                        "max_concurrent_used_sessions": 0,
                    }),
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn used_session_emits_sorted_tool_summaries_before_its_end_event() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        let session = Session::new(
            SessionId::new("used-session"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "used-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        session
            .record_tool_usage("navigate", Duration::from_millis(100), 1)
            .await;
        session
            .record_tool_usage("tabs", Duration::from_millis(20), 2)
            .await;
        session
            .record_tool_usage("navigate", Duration::from_millis(50), 2)
            .await;
        registry.insert_for_testing(session.clone()).await;

        assert!(registry.remove(session.id(), "closed", None).await?);
        assert!(!registry.remove(session.id(), "closed", None).await?);
        assert_eq!(
            analytics.snapshot(),
            vec![
                (
                    events::AGENT_SESSION_TOOL_USAGE,
                    json!({
                        "client_name": "Codex",
                        "tool_name": "navigate",
                        "dispatch_count": 2,
                        "total_duration_ms": 150,
                        "max_duration_ms": 100,
                    }),
                ),
                (
                    events::AGENT_SESSION_TOOL_USAGE,
                    json!({
                        "client_name": "Codex",
                        "tool_name": "tabs",
                        "dispatch_count": 1,
                        "total_duration_ms": 20,
                        "max_duration_ms": 20,
                    }),
                ),
                (
                    events::AGENT_SESSION_ENDED,
                    json!({
                        "kind": "closed",
                        "client_name": "Codex",
                        "dispatch_count": 3,
                        "distinct_tool_count": 2,
                        "max_concurrent_used_sessions": 2,
                    }),
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn failed_start_audit_emits_nothing_and_failed_end_audit_still_emits()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        let failed_start = Session::new(
            SessionId::new("failed-start"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "failed-start-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(failed_start.clone()).await;
        assert!(
            registry
                .finish_mint(
                    failed_start.id().clone(),
                    failed_start.clone(),
                    Err(crate::error::AppError::Internal("audit failed".to_string())),
                )
                .await
                .is_err()
        );
        assert!(registry.lookup(failed_start.id()).await.is_none());
        assert_eq!(registry.reserved_key_count().await, 0);
        assert!(analytics.snapshot().is_empty());

        let failed_end = Session::new(
            SessionId::new("failed-end"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "failed-end-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        assert!(
            registry
                .finish_teardown(
                    failed_end,
                    "errored",
                    Err(crate::error::AppError::Internal("audit failed".to_string())),
                )
                .await
                .is_err()
        );
        assert_eq!(
            analytics.snapshot(),
            vec![(
                events::AGENT_SESSION_ENDED,
                json!({
                    "kind": "errored",
                    "client_name": "Codex",
                    "dispatch_count": 0,
                    "distinct_tool_count": 0,
                    "max_concurrent_used_sessions": 0,
                }),
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_mint_refused_by_the_live_cap_leaves_no_start_audit_row() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new_with_analytics_and_caps(
            audit_log.clone(),
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            Arc::new(RecordingAnalytics::default()),
            SessionCaps::new(1, 0, 0, 0, 0, 0),
        );
        // Hold the single database connection so the filler can fill the live cap while a mint
        // is between its pre-check and its audit admission, deterministically reaching the race.
        let pause = audit_log.hold_writes().await?;
        let mint = tokio::spawn({
            let registry = registry.clone();
            async move {
                registry
                    .mint_with_id(
                        SessionId::new("mint-race"),
                        ClientIdentity::Ephemeral {
                            slug: "a1".to_string(),
                            label: "A1".to_string(),
                        },
                        ClientInfo {
                            name: "Codex".to_string(),
                            version: "1".to_string(),
                            title: None,
                        },
                        None,
                        true,
                    )
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while registry.reserved_key_count().await == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        registry.insert_for_testing(test_session("filler")).await;
        drop(pause);
        let outcome = mint.await?;
        match outcome {
            Ok(session) => {
                assert!(registry.lookup(session.id()).await.is_some());
                assert!(
                    audit_log
                        .get_task_summary(session.id().as_str())
                        .await?
                        .is_some(),
                    "an admitted mint records its start row"
                );
            }
            Err(error) => {
                assert!(
                    audit_log.get_task_summary("mint-race").await?.is_none(),
                    "a mint refused by the live cap must not leave a start audit row: {error}"
                );
                assert!(
                    registry
                        .lookup(&SessionId::new("mint-race"))
                        .await
                        .is_none()
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_ephemeral_session_teardown_emits_no_task_analytics() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        let ephemeral = Session::new_with_declared_product(
            SessionId::new("ephemeral-probe"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "ephemeral-label".to_string()),
            "Codex".to_string(),
            "1".to_string(),
            None,
            true,
            Instant::now(),
        );
        ephemeral
            .record_tool_usage("tabs", Duration::from_millis(10), 1)
            .await;
        registry.insert_for_testing(ephemeral.clone()).await;

        assert!(registry.remove(ephemeral.id(), "closed", None).await?);
        assert!(
            analytics.snapshot().is_empty(),
            "an ephemeral probe skips start analytics at mint, so its teardown emits no end analytics"
        );
        Ok(())
    }

    #[tokio::test]
    async fn completion_hook_runs_only_after_a_durable_end() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let completed = Arc::new(StdMutex::new(Vec::new()));
        registry.set_completion_hook(Arc::new({
            let completed = completed.clone();
            move |session_id| {
                completed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(session_id);
            }
        }));

        let session = |id: &'static str| {
            Session::new(
                SessionId::new(id),
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ConversationIdentity::new("agent", format!("{id}-label")),
                "Codex".to_string(),
                Instant::now(),
            )
        };
        assert!(
            registry
                .finish_teardown(
                    session("failed"),
                    "errored",
                    Err(crate::error::AppError::Internal("audit failed".to_string())),
                )
                .await
                .is_err()
        );
        registry
            .finish_teardown(session("durable"), "closed", Ok(()))
            .await?;

        assert_eq!(
            *completed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            vec!["durable".to_string()]
        );
        Ok(())
    }

    #[tokio::test]
    async fn durable_completion_hook_precedes_retained_group_work() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let collapse_entered = Arc::new(tokio::sync::Notify::new());
        let release_collapse = Arc::new(tokio::sync::Notify::new());
        registry.set_retained_group_hook(Arc::new({
            let collapse_entered = collapse_entered.clone();
            let release_collapse = release_collapse.clone();
            move |_, _, _| {
                let collapse_entered = collapse_entered.clone();
                let release_collapse = release_collapse.clone();
                Box::pin(async move {
                    collapse_entered.notify_one();
                    release_collapse.notified().await;
                    true
                })
            }
        }));
        let completion_called = Arc::new(AtomicBool::new(false));
        registry.set_completion_hook(Arc::new({
            let completion_called = completion_called.clone();
            move |_| completion_called.store(true, Ordering::SeqCst)
        }));
        let session = Session::new(
            SessionId::new("durable-before-collapse"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "durable-before-collapse-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );

        let teardown = tokio::spawn({
            let registry = registry.clone();
            async move { registry.finish_teardown(session, "closed", Ok(())).await }
        });
        tokio::time::timeout(Duration::from_secs(1), collapse_entered.notified()).await?;
        assert!(completion_called.load(Ordering::SeqCst));
        assert!(!teardown.is_finished());
        release_collapse.notify_one();
        teardown.await??;
        Ok(())
    }

    #[tokio::test]
    async fn idle_sweep_and_shutdown_emit_for_every_removed_session() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        for id in ["idle-1", "idle-2"] {
            registry
                .insert_for_testing(Session::new(
                    SessionId::new(id),
                    ClientIdentity::Ephemeral {
                        slug: "agent".to_string(),
                        label: "Agent".to_string(),
                    },
                    ConversationIdentity::new("agent", format!("{id}-label")),
                    "Codex".to_string(),
                    Instant::now(),
                ))
                .await;
        }
        assert_eq!(registry.sweep_idle().await?, 2);

        registry
            .insert_for_testing(Session::new(
                SessionId::new("shutdown"),
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ConversationIdentity::new("agent", "shutdown-label".to_string()),
                "Codex".to_string(),
                Instant::now(),
            ))
            .await;
        assert_eq!(registry.shutdown().await?, 1);
        assert_eq!(
            analytics
                .snapshot()
                .into_iter()
                .filter(|(event, _)| *event == events::AGENT_SESSION_ENDED)
                .count(),
            3
        );
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_teardown_continues_after_the_first_error() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let result = teardown_all([0, 1, 2], {
            let attempts = attempts.clone();
            move |index| {
                attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    if index == 0 {
                        Err(crate::error::AppError::Internal(
                            "first teardown failed".to_string(),
                        ))
                    } else {
                        Ok(())
                    }
                }
            }
        })
        .await;

        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn shutdown_waits_for_a_session_removed_by_transport_close() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let registry = Sessions::new_with_analytics(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
            analytics.clone(),
        );
        let teardown_entered = Arc::new(tokio::sync::Semaphore::new(0));
        let teardown_release = Arc::new(tokio::sync::Semaphore::new(0));
        let hook_entered = teardown_entered.clone();
        let hook_release = teardown_release.clone();
        registry.set_retained_group_hook(Arc::new(move |_, _, action| {
            let hook_entered = hook_entered.clone();
            let hook_release = hook_release.clone();
            Box::pin(async move {
                if matches!(action, RetainedGroupAction::Collapse) {
                    hook_entered.add_permits(1);
                    let Ok(permit) = hook_release.acquire().await else {
                        return false;
                    };
                    permit.forget();
                }
                true
            })
        }));
        let session = Session::new(
            SessionId::new("transport-close"),
            ClientIdentity::Ephemeral {
                slug: "agent".to_string(),
                label: "Agent".to_string(),
            },
            ConversationIdentity::new("agent", "transport-close-label".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(session.clone()).await;

        let remove_registry = registry.clone();
        let session_id = session.id().clone();
        let remove_task = tokio::spawn(async move {
            remove_registry
                .remove(&session_id, "closed", Some("transport closed"))
                .await
        });
        let entered = teardown_entered
            .acquire()
            .await
            .map_err(|_| anyhow::anyhow!("teardown semaphore closed"))?;
        entered.forget();

        let shutdown_registry = registry.clone();
        let mut shutdown_task = tokio::spawn(async move { shutdown_registry.shutdown().await });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut shutdown_task)
                .await
                .is_err()
        );

        teardown_release.add_permits(1);
        assert!(remove_task.await??);
        assert_eq!(shutdown_task.await??, 0);
        assert_eq!(
            analytics.snapshot(),
            vec![(
                events::AGENT_SESSION_ENDED,
                json!({
                    "kind": "closed",
                    "client_name": "Codex",
                    "dispatch_count": 0,
                    "distinct_tool_count": 0,
                    "max_concurrent_used_sessions": 0,
                }),
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn same_client_sessions_get_distinct_identity_and_ownership() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let client = ClientInfo {
            name: "Codex".to_string(),
            version: "1".to_string(),
            title: None,
        };
        let agent = ClientIdentity::Ephemeral {
            slug: "codex".to_string(),
            label: "Codex".to_string(),
        };
        let session1 = registry.mint(agent.clone(), client.clone()).await?;
        let key1 = session1.convo_id().clone();
        registry
            .ownership()
            .claim_page(key1.clone(), browseros_core::PageId(1))
            .await;
        let session2 = registry.mint(agent, client).await?;
        let key2 = session2.convo_id().clone();
        registry
            .ownership()
            .claim_page(key2.clone(), browseros_core::PageId(2))
            .await;

        assert_ne!(key1, key2);
        assert_eq!(
            registry
                .ownership()
                .owned_pages(&key1)
                .await
                .into_iter()
                .collect::<Vec<_>>(),
            vec![browseros_core::PageId(1)]
        );
        assert!(Arc::ptr_eq(
            &registry
                .lookup(session1.id())
                .await
                .ok_or_else(|| anyhow::anyhow!("session missing"))?,
            &session1
        ));
        assert_eq!(
            registry.ownership().owned_pages(&key2).await,
            std::collections::BTreeSet::from([browseros_core::PageId(2)])
        );
        Ok(())
    }

    #[tokio::test]
    async fn retained_session_collapses_then_closes_and_forgets_after_expiry() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
        );
        let actions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook_actions = actions.clone();
        registry.set_retained_group_hook(Arc::new(move |_, _, action| {
            let hook_actions = hook_actions.clone();
            Box::pin(async move {
                hook_actions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(action);
                true
            })
        }));
        let session_id = SessionId::new("s1");
        let session = Session::new(
            session_id.clone(),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        let key = session.convo_id().clone();
        registry.insert_for_testing(session.clone()).await;
        registry
            .ownership()
            .claim_page(key.clone(), browseros_core::PageId(4))
            .await;
        registry
            .ownership()
            .set_tab_group_ref(key.clone(), Some("group-4".to_string()))
            .await;

        assert!(registry.remove(&session_id, "closed", None).await?);
        let retained_at = registry
            .retained
            .read()
            .await
            .get(&key)
            .map(|retained| retained.ended_at)
            .ok_or_else(|| anyhow::anyhow!("retained session missing"))?;
        assert_eq!(registry.retained.read().await.len(), 1);
        assert_eq!(
            actions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_slice(),
            &[RetainedGroupAction::Collapse]
        );
        assert_eq!(
            registry
                .ownership()
                .owner_of_page(&browseros_core::PageId(4))
                .await,
            Some(key.clone())
        );

        assert_eq!(
            registry
                .reap_retained(retained_at + Duration::from_secs(9))
                .await,
            0
        );
        assert_eq!(registry.retained.read().await.len(), 1);
        assert_eq!(
            registry
                .reap_retained(retained_at + Duration::from_secs(10))
                .await,
            1
        );
        assert_eq!(registry.retained.read().await.len(), 0);
        assert_eq!(registry.ownership().tab_group_ref(&key).await, None);
        assert!(!registry.reserved_keys.lock().await.contains(&key));
        assert_eq!(
            actions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_slice(),
            &[
                RetainedGroupAction::Collapse,
                RetainedGroupAction::Collapse,
                RetainedGroupAction::Close
            ]
        );
        Ok(())
    }

    fn codex_session(id: &str, label: &str) -> Arc<Session> {
        Session::new(
            SessionId::new(id),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", label.to_string()),
            "Codex".to_string(),
            Instant::now(),
        )
    }

    async fn registry_recording_closes(
        dir: &tempfile::TempDir,
    ) -> anyhow::Result<(
        Arc<Sessions>,
        Arc<StdMutex<Vec<(ConvoId, RetainedGroupAction)>>>,
    )> {
        let (audit_log, session_tabs) = repositories(dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
        );
        let actions = Arc::new(StdMutex::new(Vec::new()));
        let hook_actions = actions.clone();
        registry.set_retained_group_hook(Arc::new(move |ownership, key, action| {
            let hook_actions = hook_actions.clone();
            Box::pin(async move {
                if action == RetainedGroupAction::Close {
                    ownership.forget(&key).await;
                }
                hook_actions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((key, action));
                true
            })
        }));
        Ok((registry, actions))
    }

    #[tokio::test]
    async fn a_handed_over_group_is_never_closed_by_its_predecessors_retention()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (registry, actions) = registry_recording_closes(&dir).await?;
        let first = codex_session("s1", "agile-alpaca");
        let first_key = first.convo_id().clone();
        registry.insert_for_testing(first.clone()).await;
        first.rename("bbc-headlines".to_string()).await;
        registry
            .ownership()
            .claim_page(first_key.clone(), browseros_core::PageId(4))
            .await;
        registry
            .ownership()
            .set_tab_group_ref(first_key.clone(), Some("group-4".to_string()))
            .await;
        assert!(
            registry
                .remove(first.id(), "closed", Some("completed"))
                .await?
        );

        let successor = codex_session("s2", "witty-dolphin");
        registry.insert_for_testing(successor.clone()).await;
        registry.hand_over(first.id(), &successor).await;

        let ownership = registry.ownership();
        assert_eq!(
            ownership
                .tab_group_ref(successor.convo_id())
                .await
                .as_deref(),
            Some("group-4")
        );
        assert_eq!(
            ownership.owner_of_page(&browseros_core::PageId(4)).await,
            Some(successor.convo_id().clone())
        );
        assert_eq!(successor.label().await, "bbc-headlines");

        // Well past the predecessor's retention: nothing of its is left to close.
        registry
            .reap_retained(Instant::now() + Duration::from_secs(60))
            .await;
        let closes: Vec<_> = actions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, action)| *action == RetainedGroupAction::Close)
            .cloned()
            .collect();
        assert!(closes.is_empty(), "closed {closes:?}");
        assert_eq!(
            ownership
                .tab_group_ref(successor.convo_id())
                .await
                .as_deref(),
            Some("group-4")
        );
        Ok(())
    }

    #[tokio::test]
    async fn ending_cap_keeps_a_running_marker_and_handover_waits_for_it() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new_with_analytics_and_caps(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
            Arc::new(RecordingAnalytics::default()),
            SessionCaps::new(0, 0, 0, 0, 1, 0),
        );
        let release = Arc::new(tokio::sync::Notify::new());
        let release_hook = release.clone();
        registry.set_audit_flush_hook(Arc::new(move |session| {
            if session.as_str() == "s1" {
                let release_hook = release_hook.clone();
                Box::pin(async move {
                    release_hook.notified().await;
                    Ok(())
                })
            } else {
                Box::pin(async { Ok(()) })
            }
        }));
        let first = codex_session("s1", "agile-alpaca");
        let first_key = first.convo_id().clone();
        registry.insert_for_testing(first.clone()).await;
        registry
            .ownership()
            .set_tab_group_ref(first_key.clone(), Some("group-4".to_string()))
            .await;
        let removing = tokio::spawn({
            let registry = registry.clone();
            let id = first.id().clone();
            async move { registry.remove(&id, "closed", Some("completed")).await }
        });
        while registry.contains(first.id()).await {
            tokio::task::yield_now().await;
        }
        assert_eq!(registry.ending_count(), 1);
        // Fill the ending cap with a second teardown while the first is still running.
        let second = codex_session("s2", "witty-dolphin");
        registry.insert_for_testing(second.clone()).await;
        assert!(
            registry
                .remove(second.id(), "closed", Some("completed"))
                .await?
        );
        assert_eq!(
            registry.ending_count(),
            1,
            "the running marker must stay tracked at the cap"
        );
        assert_eq!(registry.evicted_ending_total(), 0);

        let successor = codex_session("s3", "brave-otter");
        registry.insert_for_testing(successor.clone()).await;
        let handing = tokio::spawn({
            let registry = registry.clone();
            let retired = first.id().clone();
            let successor = successor.clone();
            async move { registry.hand_over(&retired, &successor).await }
        });
        let waited_while_running = tokio::time::timeout(
            Duration::from_millis(50),
            registry.wait_until_ended(&first_key),
        )
        .await;
        release.notify_one();
        assert!(removing.await??);
        handing.await?;
        assert!(
            waited_while_running.is_err(),
            "an evicted running teardown must not report completion to its waiters"
        );
        assert_eq!(
            registry
                .ownership()
                .tab_group_ref(successor.convo_id())
                .await
                .as_deref(),
            Some("group-4"),
            "the handover must wait for the predecessor's teardown and inherit its group"
        );
        assert_eq!(registry.ending_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn handover_waits_for_an_untracked_teardown_started_at_the_ending_cap()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new_with_analytics_and_caps(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
            Arc::new(RecordingAnalytics::default()),
            SessionCaps::new(0, 0, 0, 0, 1, 0),
        );
        let release_blocker = Arc::new(tokio::sync::Notify::new());
        let release_predecessor = Arc::new(tokio::sync::Notify::new());
        let blocker_hook = release_blocker.clone();
        let predecessor_hook = release_predecessor.clone();
        registry.set_audit_flush_hook(Arc::new(move |session| {
            if session.as_str() == "s0" {
                let blocker_hook = blocker_hook.clone();
                Box::pin(async move {
                    blocker_hook.notified().await;
                    Ok(())
                })
            } else if session.as_str() == "s1" {
                let predecessor_hook = predecessor_hook.clone();
                Box::pin(async move {
                    predecessor_hook.notified().await;
                    Ok(())
                })
            } else {
                Box::pin(async { Ok(()) })
            }
        }));

        let blocker = codex_session("s0", "calm-otter");
        registry.insert_for_testing(blocker.clone()).await;
        let blocker_removing = tokio::spawn({
            let registry = registry.clone();
            let id = blocker.id().clone();
            async move { registry.remove(&id, "closed", Some("completed")).await }
        });
        while registry.contains(blocker.id()).await {
            tokio::task::yield_now().await;
        }
        assert_eq!(registry.ending_count(), 1);

        let predecessor = codex_session("s1", "agile-alpaca");
        let predecessor_key = predecessor.convo_id().clone();
        registry.insert_for_testing(predecessor.clone()).await;
        registry
            .ownership()
            .set_tab_group_ref(predecessor_key.clone(), Some("group-4".to_string()))
            .await;
        let predecessor_removing = tokio::spawn({
            let registry = registry.clone();
            let id = predecessor.id().clone();
            async move { registry.remove(&id, "closed", Some("completed")).await }
        });
        while registry.contains(predecessor.id()).await {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            registry.ending_count(),
            1,
            "the predecessor ran untracked because the cap was full"
        );
        assert_eq!(registry.ending_untracked.active.load(Ordering::Acquire), 1);

        let successor = codex_session("s2", "witty-dolphin");
        registry.insert_for_testing(successor.clone()).await;
        let handing = tokio::spawn({
            let registry = registry.clone();
            let retired = predecessor.id().clone();
            let successor = successor.clone();
            async move { registry.hand_over(&retired, &successor).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !handing.is_finished(),
            "handover must wait for the untracked predecessor teardown"
        );
        assert_eq!(
            registry
                .ownership()
                .tab_group_ref(successor.convo_id())
                .await,
            None
        );

        release_predecessor.notify_one();
        assert!(predecessor_removing.await??);
        handing.await?;
        assert_eq!(
            registry
                .ownership()
                .tab_group_ref(successor.convo_id())
                .await
                .as_deref(),
            Some("group-4")
        );
        assert_eq!(registry.ending_untracked.active.load(Ordering::Acquire), 0);

        release_blocker.notify_one();
        assert!(blocker_removing.await??);
        assert_eq!(registry.ending_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_hand_over_during_the_predecessors_teardown_waits_for_it() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (registry, _actions) = registry_recording_closes(&dir).await?;
        // Holds the predecessor's teardown open, as a slow audit flush would.
        let release = Arc::new(tokio::sync::Notify::new());
        let hook_release = release.clone();
        registry.set_audit_flush_hook(Arc::new(move |_| {
            let hook_release = hook_release.clone();
            Box::pin(async move {
                hook_release.notified().await;
                Ok(())
            })
        }));
        let first = codex_session("s1", "agile-alpaca");
        registry.insert_for_testing(first.clone()).await;
        registry
            .ownership()
            .set_tab_group_ref(first.convo_id().clone(), Some("group-4".to_string()))
            .await;
        let removing = tokio::spawn({
            let registry = registry.clone();
            let id = first.id().clone();
            async move { registry.remove(&id, "closed", Some("completed")).await }
        });
        while registry.contains(first.id()).await {
            tokio::task::yield_now().await;
        }

        let successor = codex_session("s2", "witty-dolphin");
        registry.insert_for_testing(successor.clone()).await;
        let handing = tokio::spawn({
            let registry = registry.clone();
            let retired = first.id().clone();
            let successor = successor.clone();
            async move { registry.hand_over(&retired, &successor).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        release.notify_one();
        handing.await?;
        assert!(removing.await??);
        assert_eq!(
            registry
                .ownership()
                .tab_group_ref(successor.convo_id())
                .await
                .as_deref(),
            Some("group-4")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_hand_over_after_the_group_closed_takes_nothing() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (registry, _actions) = registry_recording_closes(&dir).await?;
        let first = codex_session("s1", "agile-alpaca");
        let first_key = first.convo_id().clone();
        registry.insert_for_testing(first.clone()).await;
        registry
            .ownership()
            .set_tab_group_ref(first_key.clone(), Some("group-4".to_string()))
            .await;
        assert!(
            registry
                .remove(first.id(), "closed", Some("completed"))
                .await?
        );
        assert_eq!(
            registry
                .reap_retained(Instant::now() + Duration::from_secs(60))
                .await,
            1
        );

        let successor = codex_session("s2", "witty-dolphin");
        registry.insert_for_testing(successor.clone()).await;
        registry.hand_over(first.id(), &successor).await;
        assert_eq!(
            registry
                .ownership()
                .tab_group_ref(successor.convo_id())
                .await,
            None
        );
        assert_eq!(successor.label().await, "witty-dolphin");
        Ok(())
    }

    #[tokio::test]
    async fn failed_or_disconnected_close_retries_without_forgetting_state() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
        );
        let close_allowed = Arc::new(AtomicBool::new(false));
        let close_attempts = Arc::new(AtomicUsize::new(0));
        let hook_allowed = close_allowed.clone();
        let hook_attempts = close_attempts.clone();
        registry.set_retained_group_hook(Arc::new(move |_, _, action| {
            let hook_allowed = hook_allowed.clone();
            let hook_attempts = hook_attempts.clone();
            Box::pin(async move {
                if matches!(action, RetainedGroupAction::Close) {
                    hook_attempts.fetch_add(1, Ordering::SeqCst);
                    return hook_allowed.load(Ordering::SeqCst);
                }
                false
            })
        }));
        let session = Session::new(
            SessionId::new("s1"),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        let key = session.convo_id().clone();
        registry.insert_for_testing(session.clone()).await;
        registry
            .ownership()
            .claim_page(key.clone(), browseros_core::PageId(7))
            .await;
        registry
            .ownership()
            .set_tab_group_ref(key.clone(), Some("group-7".to_string()))
            .await;
        registry.remove(session.id(), "closed", None).await?;
        let expired_at = Instant::now() + Duration::from_secs(10);

        assert_eq!(registry.reap_retained(expired_at).await, 0);
        assert_eq!(close_attempts.load(Ordering::SeqCst), 1);
        assert_eq!(registry.retained.read().await.len(), 1);
        assert_eq!(
            registry
                .ownership()
                .owner_of_page(&browseros_core::PageId(7))
                .await,
            Some(key.clone())
        );

        close_allowed.store(true, Ordering::SeqCst);
        assert_eq!(registry.reap_retained(expired_at).await, 1);
        assert_eq!(close_attempts.load(Ordering::SeqCst), 2);
        assert_eq!(registry.retained.read().await.len(), 0);
        assert_eq!(
            registry
                .ownership()
                .owner_of_page(&browseros_core::PageId(7))
                .await,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn generated_key_stays_reserved_until_retained_cleanup() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
        );
        let session = Session::new(
            SessionId::new("s1"),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(session.clone()).await;
        registry.remove(session.id(), "closed", None).await?;
        let expired_at = Instant::now() + Duration::from_secs(10);

        let candidate_while_retained = {
            let reserved = registry.reserved_keys.lock().await;
            generate_fun_name(
                || 0.0,
                |label| !reserved.contains(&ConvoId::new(format!("codex-{label}"))),
            )?
        };
        assert_eq!(candidate_while_retained, "agile-alpaca-2");

        assert_eq!(registry.reap_retained(expired_at).await, 1);
        let candidate_after_cleanup = {
            let reserved = registry.reserved_keys.lock().await;
            generate_fun_name(
                || 0.0,
                |label| !reserved.contains(&ConvoId::new(format!("codex-{label}"))),
            )?
        };
        assert_eq!(candidate_after_cleanup, "agile-alpaca");
        Ok(())
    }

    #[tokio::test]
    async fn overlapping_retained_sweeps_issue_one_close() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(10),
            Duration::from_secs(1),
        );
        let close_attempts = Arc::new(AtomicUsize::new(0));
        let close_entered = Arc::new(tokio::sync::Notify::new());
        let close_release = Arc::new(tokio::sync::Notify::new());
        let hook_attempts = close_attempts.clone();
        let hook_entered = close_entered.clone();
        let hook_release = close_release.clone();
        registry.set_retained_group_hook(Arc::new(move |_, _, action| {
            let hook_attempts = hook_attempts.clone();
            let hook_entered = hook_entered.clone();
            let hook_release = hook_release.clone();
            Box::pin(async move {
                if matches!(action, RetainedGroupAction::Close) {
                    hook_attempts.fetch_add(1, Ordering::SeqCst);
                    hook_entered.notify_one();
                    hook_release.notified().await;
                }
                true
            })
        }));
        let session = Session::new(
            SessionId::new("s1"),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "agile-alpaca".to_string()),
            "Codex".to_string(),
            Instant::now(),
        );
        registry.insert_for_testing(session.clone()).await;
        registry.remove(session.id(), "closed", None).await?;
        let now = Instant::now() + Duration::from_secs(10);
        let entered = close_entered.notified();
        let first_registry = registry.clone();
        let first = tokio::spawn(async move { first_registry.reap_retained(now).await });
        entered.await;

        assert_eq!(registry.reap_retained(now).await, 0);
        assert_eq!(close_attempts.load(Ordering::SeqCst), 1);
        close_release.notify_one();
        assert_eq!(first.await?, 1);
        assert_eq!(registry.reap_retained(now).await, 0);
        assert_eq!(close_attempts.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn sweep_completes_idle_session_with_no_active_dispatch() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log.clone(),
            session_tabs,
            Duration::from_secs(600),
            Duration::from_millis(1),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        let id = session.id().clone();
        assert_eq!(session.active_dispatch_count().await, 0);
        // Idle past complete_after but well below idle_after, so completion owns the removal.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::resume();
        assert_eq!(registry.sweep_idle().await?, 1);
        assert!(registry.lookup(&id).await.is_none());
        let summary = audit_log
            .get_task_summary(id.as_str())
            .await?
            .ok_or_else(|| anyhow::anyhow!("completed summary missing"))?;
        assert_eq!(summary.status, TaskStatus::Done);
        Ok(())
    }

    #[tokio::test]
    async fn sweep_keeps_idle_session_with_active_dispatch() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (audit_log, session_tabs) = repositories(&dir).await?;
        let registry = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(600),
            Duration::from_millis(1),
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let session = registry
            .mint(
                ClientIdentity::Ephemeral {
                    slug: "agent".to_string(),
                    label: "Agent".to_string(),
                },
                ClientInfo {
                    name: "Agent".to_string(),
                    version: "1".to_string(),
                    title: None,
                },
            )
            .await?;
        let id = session.id().clone();
        let token = CancellationToken::new();
        let dispatch_id = DispatchId::new();
        assert!(
            session
                .try_register_dispatch(dispatch_id.clone(), token.clone())
                .await
        );
        // Idle past complete_after, but an in-flight dispatch means the task is still working.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::resume();
        assert_eq!(registry.sweep_idle().await?, 0);
        assert!(registry.lookup(&id).await.is_some());
        Ok(())
    }

    async fn registry_with_caps(
        dir: &tempfile::TempDir,
        caps: SessionCaps,
    ) -> anyhow::Result<Arc<Sessions>> {
        let (audit_log, session_tabs) = repositories(dir).await?;
        Ok(Sessions::new_with_analytics_and_caps(
            audit_log,
            session_tabs,
            Duration::from_secs(600),
            Duration::from_secs(600),
            Duration::from_secs(600),
            Duration::from_secs(1),
            Arc::new(RecordingAnalytics::default()),
            caps,
        ))
    }

    #[tokio::test]
    async fn session_caps_reject_over_cap_mints() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(1, 0, 0, 0, 0, 0)).await?;
        let agent = ClientIdentity::Ephemeral {
            slug: "a1".to_string(),
            label: "A1".to_string(),
        };
        let client = ClientInfo {
            name: "Codex".to_string(),
            version: "1".to_string(),
            title: None,
        };
        let first = registry.mint(agent.clone(), client.clone()).await?;
        assert_eq!(registry.live_count().await, 1);
        let refused = registry.mint(agent, client).await;
        assert!(refused.is_err());
        assert_eq!(registry.rejected_mints_total(), 1);
        assert_eq!(registry.live_count().await, 1);
        assert_eq!(registry.reserved_key_count().await, 1);
        assert!(registry.remove(first.id(), "closed", None).await?);
        assert_eq!(registry.live_count().await, 0);
        assert_eq!(registry.ending_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn session_reserved_key_cap_is_enforced_at_mint() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(4, 4, 4, 1, 0, 0)).await?;
        let agent = ClientIdentity::Ephemeral {
            slug: "a1".to_string(),
            label: "A1".to_string(),
        };
        let client = ClientInfo {
            name: "Codex".to_string(),
            version: "1".to_string(),
            title: None,
        };
        let first = registry.mint(agent.clone(), client.clone()).await?;
        let refused = registry.mint(agent, client).await;
        assert!(refused.is_err());
        assert_eq!(registry.rejected_mints_total(), 1);
        assert_eq!(registry.reserved_key_count().await, 1);
        registry.cancel_by_session(first.id()).await?;
        assert_eq!(registry.live_count().await, 0);
        assert_eq!(registry.cancellation_transition_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn retired_tombstones_are_capped_evicting_oldest() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 2, 0, 0, 0, 0)).await?;
        for id in ["r1", "r2", "r3"] {
            let session = test_session(id);
            registry.retire(&session, RetirementCause::Closed).await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(registry.retired_count().await, 2);
        assert_eq!(registry.evicted_retired_total(), 1);
        assert_eq!(registry.retirement_of(&SessionId::new("r1")).await, None);
        assert_eq!(
            registry.retirement_of(&SessionId::new("r3")).await,
            Some(RetirementCause::Closed)
        );
        Ok(())
    }

    #[tokio::test]
    async fn retired_capacity_evicts_closed_before_cancelled_tombstones() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 2, 0, 0, 0, 0)).await?;
        let cancelled = test_session("cancelled-old");
        registry
            .retire(&cancelled, RetirementCause::Cancelled)
            .await;
        tokio::time::sleep(Duration::from_millis(2)).await;
        let closed = test_session("closed-new");
        registry.retire(&closed, RetirementCause::Closed).await;
        tokio::time::sleep(Duration::from_millis(2)).await;
        let admitted = test_session("new-closed");
        registry.retire(&admitted, RetirementCause::Closed).await;

        assert_eq!(registry.retired_count().await, 2);
        assert_eq!(registry.evicted_retired_total(), 1);
        assert_eq!(
            registry.retirement_of(cancelled.id()).await,
            Some(RetirementCause::Cancelled),
            "a deliberate stop must keep refusing instead of aging out before a Closed tombstone"
        );
        assert_eq!(registry.retirement_of(closed.id()).await, None);
        assert_eq!(
            registry.retirement_of(admitted.id()).await,
            Some(RetirementCause::Closed)
        );
        Ok(())
    }

    #[tokio::test]
    async fn retired_capacity_stays_bounded_when_all_tombstones_are_cancelled() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 1, 0, 0, 0, 0)).await?;
        let older = test_session("older-cancelled");
        registry.retire(&older, RetirementCause::Cancelled).await;
        tokio::time::sleep(Duration::from_millis(2)).await;
        let newer = test_session("newer-cancelled");
        registry.retire(&newer, RetirementCause::Cancelled).await;

        assert_eq!(registry.retired_count().await, 1);
        assert_eq!(registry.evicted_retired_total(), 1);
        assert_eq!(registry.retirement_of(older.id()).await, None);
        assert_eq!(
            registry.retirement_of(newer.id()).await,
            Some(RetirementCause::Cancelled)
        );
        Ok(())
    }

    #[tokio::test]
    async fn retained_cap_continues_past_a_candidate_claimed_during_selection() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 8, 1, 8, 0, 0)).await?;
        let now = Instant::now();
        let oldest = ConvoId::new("oldest-retained");
        let next = ConvoId::new("next-retained");
        {
            let mut retained = registry.retained.write().await;
            retained.insert(oldest.clone(), RetainedSession { ended_at: now });
            retained.insert(
                next.clone(),
                RetainedSession {
                    ended_at: now + Duration::from_millis(1),
                },
            );
        }
        {
            let mut reserved = registry.reserved_keys.lock().await;
            reserved.insert(oldest.clone());
            reserved.insert(next.clone());
        }
        let reaping = Arc::clone(&registry.reaping_keys);
        let claimed_key = oldest.clone();
        let _ = registry.claim_test_hook.set(Arc::new(move |key: &ConvoId| {
            if key == &claimed_key {
                reaping
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(claimed_key.clone());
            }
        }));

        registry.enforce_retained_cap().await;

        assert_eq!(registry.retained_count().await, 1);
        assert!(registry.retained.read().await.contains_key(&oldest));
        assert!(!registry.retained.read().await.contains_key(&next));
        assert_eq!(registry.evicted_retained_total(), 1);
        assert_eq!(registry.reserved_key_count().await, 1);
        assert!(registry.reserved_keys.lock().await.contains(&oldest));
        Ok(())
    }

    #[tokio::test]
    async fn retained_groups_are_capped_by_closing_the_oldest() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 8, 1, 0, 0, 0)).await?;
        let first = test_session("retain-1");
        let first_id = first.id().clone();
        registry.insert_for_testing(first).await;
        registry.remove(&first_id, "closed", None).await?;
        assert_eq!(registry.retained_count().await, 1);
        tokio::time::sleep(Duration::from_millis(2)).await;

        let second = test_session("retain-2");
        let second_id = second.id().clone();
        registry.insert_for_testing(second).await;
        registry.remove(&second_id, "closed", None).await?;
        assert_eq!(registry.retained_count().await, 1);
        assert_eq!(registry.evicted_retained_total(), 1);
        assert_eq!(registry.reserved_key_count().await, 1);
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_transition_guard_releases_and_caps() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 0, 0, 0, 0, 1)).await?;
        let first = SessionId::new("transition-1");
        let second = SessionId::new("transition-2");
        let guard = registry.cancellation_transition(&first).unwrap();
        assert_eq!(registry.cancellation_transition_count(), 1);
        assert!(registry.cancellation_transition(&second).is_err());
        assert_eq!(registry.capacity_refusals_total(), 1);
        drop(guard);
        assert_eq!(registry.cancellation_transition_count(), 0);
        let guard = registry.cancellation_transition(&second).unwrap();
        assert_eq!(registry.cancellation_transition_count(), 1);
        drop(guard);
        assert_eq!(registry.cancellation_transition_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn ending_guards_clean_up_and_respect_the_cap() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let registry = registry_with_caps(&dir, SessionCaps::new(0, 0, 0, 0, 1, 0)).await?;
        let first = registry.begin_ending(ConvoId::new("convo-1"));
        assert_eq!(registry.ending_count(), 1);
        let second = registry.begin_ending(ConvoId::new("convo-2"));
        assert_eq!(
            registry.ending_count(),
            1,
            "the cap never evicts a running marker"
        );
        assert_eq!(registry.evicted_ending_total(), 0);
        drop(second);
        assert_eq!(
            registry.ending_count(),
            1,
            "dropping an untracked teardown must not remove another marker"
        );
        drop(first);
        assert_eq!(registry.ending_count(), 0);

        let convo4 = ConvoId::new("convo-4");
        let _tracked = registry.begin_ending(ConvoId::new("convo-3"));
        let untracked = registry.begin_ending(convo4.clone());
        let waited = tokio::time::timeout(
            Duration::from_millis(20),
            registry.wait_until_ended(&convo4),
        )
        .await;
        assert!(
            waited.is_err(),
            "an untracked running teardown must not report an immediate end"
        );
        drop(untracked);
        let ended =
            tokio::time::timeout(Duration::from_secs(1), registry.wait_until_ended(&convo4))
                .await?;
        assert!(ended);
        assert_eq!(registry.ending_count(), 1);
        Ok(())
    }
}
