//! Server-side concurrency cap for browser target creation (Issue 7), integrated
//! with the Issue 1 creation serialization in `pages.rs`.
//!
//! # Layered gates (read this before wiring a new creation path)
//!
//! Two independent mechanisms guard creation, always acquired in this order:
//!
//! 1. **This gate (outer)** — a fair semaphore (`NEO_MAX_CONCURRENT_OPENS`,
//!    default 3) with per-session sublimits and a bounded queue wait. Holders
//!    are capped *across all views/agents sharing the one browser*; excess
//!    opens wait, then fail with a typed, retryable `queue_timeout` instead of
//!    piling unbounded onto the inner lock and surfacing as opaque
//!    `page_target_changed`/504s. No target is created for a timed-out call,
//!    so there is no handle to orphan.
//! 2. **`PageManager::creation_lock` (inner)** — a plain mutex serializing the
//!    native create -> register -> readback sequence itself (agent05, Issue 1).
//!    This is a *correctness* serialization: with cap 3 the outer gate alone
//!    would still allow three interleaving creations on the shared registry.
//!
//! Lock order is therefore always: open-gate permit -> creation lock -> page
//! state. **Never acquire a permit while holding the creation lock or the page
//! state** (inversion would deadlock once the cap is saturated: permit holders
//! waiting for the creation lock while the creation holder waits for a permit).
//! **Never acquire twice for one logical open** (an outer permit held across a
//! call that acquires again self-deadlocks at cap 1): `new_page_info` acquires
//! for unbound creation, and the bound branch of `BrowserView::open_page`
//! acquires for its inline `Browser.createTab`; neither calls the other while
//! holding a permit. Validation that may list tabs happens *before* the permit
//! so listings stay free-running (kept safe by `fresh_as_of` numbering).
//!
//! Config (env, all optional):
//!   NEO_MAX_CONCURRENT_OPENS    default 3; 0 = unlimited (pre-fix behaviour;
//!                               the inner creation lock still serializes)
//!   NEO_OPEN_QUEUE_TIMEOUT_MS   default 30000; 0 = fail fast when full
//!   NEO_MAX_OPENS_PER_SESSION   default ceil(cap/2); see fairness note below
//!
//! Fairness: while other sessions are waiting, a session may hold at most
//! `per_session_limit` slots; freed slots go round-robin across waiting
//! sessions (oldest waiter first). A lone session may borrow the full cap
//! (work-conserving), so single-agent sequential and single-agent
//! `Promise.all` fan-out are unchanged in outcome.
//!
//! Session key: core has no transport-session identity. Unbound creation keys
//! on `"default"` (one shared bucket: global cap + timeout still apply,
//! fairness degenerates to FIFO); bound creation keys on the profile id.
//! Threading the real transport session id from the claw-server layer is a
//! follow-up; `snapshot()` (cap/active/waiting/granted/timeouts) is exposed
//! for that layer's diagnostics.
//!
//! Invariant: state is only mutated under a short-lived std Mutex, never
//! across an await, so `active <= cap` holds at all times. If a waiter's
//! receiver is dropped (timeout/cancel) after a grant was sent, the send
//! fails and the slot is immediately recycled in the same scheduling pass.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

#[derive(Debug, Clone)]
pub struct OpenGateConfig {
    /// 0 = unlimited (old behaviour).
    pub max_concurrent: usize,
    pub queue_timeout: Duration,
    /// Derived as ceil(cap/2) when unset; ignored when cap == 0.
    pub per_session_limit: usize,
}

impl Default for OpenGateConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 3,
            queue_timeout: Duration::from_millis(30_000),
            per_session_limit: 2,
        }
    }
}

impl OpenGateConfig {
    pub fn from_env() -> Self {
        Self::from_env_with(|key| std::env::var(key).ok())
    }

    fn from_env_with(read: impl Fn(&str) -> Option<String>) -> Self {
        let mut cfg = OpenGateConfig::default();
        if let Some(raw) = read("NEO_MAX_CONCURRENT_OPENS") {
            match raw.trim().parse::<usize>() {
                Ok(v) => cfg.max_concurrent = v,
                Err(_) => {
                    tracing::warn!(
                        value = %raw,
                        "open_gate: NEO_MAX_CONCURRENT_OPENS invalid; using default 3"
                    );
                }
            }
        }
        if let Some(raw) = read("NEO_OPEN_QUEUE_TIMEOUT_MS") {
            // Negative/invalid input fails the u64 parse and keeps the default.
            match raw.trim().parse::<u64>() {
                Ok(v) => cfg.queue_timeout = Duration::from_millis(v),
                Err(_) => {
                    tracing::warn!(
                        value = %raw,
                        "open_gate: NEO_OPEN_QUEUE_TIMEOUT_MS invalid; using default 30000"
                    );
                }
            }
        }
        if cfg.max_concurrent == 0 {
            cfg.per_session_limit = usize::MAX;
        } else {
            cfg.per_session_limit = cfg.max_concurrent.div_ceil(2).max(1);
            if let Some(raw) = read("NEO_MAX_OPENS_PER_SESSION") {
                match raw.trim().parse::<usize>() {
                    Ok(v) if v >= 1 => cfg.per_session_limit = v.min(cfg.max_concurrent),
                    _ => {
                        tracing::warn!(
                            value = %raw,
                            "open_gate: NEO_MAX_OPENS_PER_SESSION invalid; using derived value"
                        );
                    }
                }
            }
        }
        cfg
    }
}

/// Typed, retryable queue-timeout error. Its Display text keeps the existing
/// `page_target_changed: ...; retry the call` style; the MCP layer should map
/// it to `{code:"queue_timeout", retryable:true, ...}` (the core wiring in
/// `pages.rs` currently carries it as a `CoreError::Message`).
#[derive(Debug, Clone)]
pub struct QueueTimeoutError {
    pub session_id: String,
    pub waited_ms: u128,
    pub timeout_ms: u128,
    pub queue_depth: usize,
    pub cap: usize,
    pub suggested_retry_after_ms: u64,
}

impl fmt::Display for QueueTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "queue_timeout: waited {}ms for an open slot (cap={}, queue_depth={}); retry the call",
            self.waited_ms, self.cap, self.queue_depth
        )
    }
}
impl std::error::Error for QueueTimeoutError {}

#[derive(Debug, Clone)]
pub struct GateSnapshot {
    pub cap: usize,
    pub unlimited: bool,
    pub per_session_limit: usize,
    pub active: usize,
    pub active_by_session: HashMap<String, usize>,
    pub waiting: usize,
    pub waiting_by_session: HashMap<String, usize>,
    pub granted_total: u64,
    pub queue_timeouts_total: u64,
    pub max_active_observed: usize,
}

#[derive(Debug)]
struct Token {
    id: u64,
    session_id: String,
}

struct Waiter {
    seq: u64,
    session_id: String,
    tx: oneshot::Sender<Token>,
    #[allow(dead_code)]
    enqueued_at: Instant,
}

/// Removes a queued waiter when the acquiring future is dropped (task abort /
/// run cancellation) before a grant or timeout cleanup runs. Without this a
/// cancelled waiter's entry would linger in the queue until a later grant
/// attempt recycled it, inflating `waiting` in snapshots indefinitely.
struct WaiterCleanup {
    gate: Arc<OpenGate>,
    seq: u64,
    session_id: String,
    armed: bool,
}

impl Drop for WaiterCleanup {
    fn drop(&mut self) {
        if self.armed {
            let mut st = self.gate.lock_state();
            st.waiters.retain(|w| w.seq != self.seq);
            OpenGate::forget_session_if_idle(&mut st, &self.session_id);
        }
    }
}

#[derive(Default)]
struct State {
    active: usize,
    active_by_session: HashMap<String, usize>,
    waiters: VecDeque<Waiter>,
    session_order: Vec<String>,
    last_granted_session: Option<String>,
    next_token_id: u64,
    next_waiter_seq: u64,
    granted: u64,
    queue_timeouts: u64,
    max_active_observed: usize,
}

pub struct OpenGate {
    cfg: OpenGateConfig,
    state: Mutex<State>,
}

pub struct GatePermit {
    gate: Arc<OpenGate>,
    token: Token,
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        // The permit owns its token uniquely; release on the gate side is
        // idempotent per token id.
        let token = Token {
            id: self.token.id,
            session_id: self.token.session_id.clone(),
        };
        self.gate.release(token);
    }
}

impl OpenGate {
    pub fn new(mut cfg: OpenGateConfig) -> Arc<Self> {
        // Constructor validation (port of the Python prototype): a zero
        // per-session limit would starve every waiter, so derive it.
        if cfg.max_concurrent == 0 {
            cfg.per_session_limit = usize::MAX;
        } else if cfg.per_session_limit == 0 {
            cfg.per_session_limit = cfg.max_concurrent.div_ceil(2).max(1);
        }
        Arc::new(Self {
            cfg,
            state: Mutex::new(State::default()),
        })
    }

    pub fn from_env() -> Arc<Self> {
        Self::new(OpenGateConfig::from_env())
    }

    pub fn config(&self) -> &OpenGateConfig {
        &self.cfg
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned gate mutex must not wedge creation forever: the counters
        // are reconstructible, so recover the inner state.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn note_session(st: &mut State, session_id: &str) {
        if !st.session_order.iter().any(|s| s == session_id) {
            st.session_order.push(session_id.to_string());
        }
    }

    fn grant_locked(st: &mut State, session_id: &str) -> Token {
        st.next_token_id += 1;
        let token = Token {
            id: st.next_token_id,
            session_id: session_id.to_string(),
        };
        st.active += 1;
        *st.active_by_session
            .entry(session_id.to_string())
            .or_insert(0) += 1;
        st.last_granted_session = Some(session_id.to_string());
        st.granted += 1;
        st.max_active_observed = st.max_active_observed.max(st.active);
        Self::note_session(st, session_id);
        token
    }

    fn forget_session_if_idle(st: &mut State, session_id: &str) {
        let idle = st.active_by_session.get(session_id).copied().unwrap_or(0) == 0
            && !st.waiters.iter().any(|w| w.session_id == session_id);
        if idle {
            st.active_by_session.remove(session_id);
            st.session_order.retain(|s| s != session_id);
            if st.last_granted_session.as_deref() == Some(session_id) {
                st.last_granted_session = None;
            }
        }
    }

    fn pick_next_with_limit(st: &State, limit: usize) -> Option<usize> {
        if st.waiters.is_empty() {
            return None;
        }
        let mut waiting_sessions: Vec<String> = Vec::new();
        for s in &st.session_order {
            if st.waiters.iter().any(|w| &w.session_id == s) {
                waiting_sessions.push(s.clone());
            }
        }
        for w in &st.waiters {
            if !waiting_sessions.iter().any(|s| s == &w.session_id) {
                waiting_sessions.push(w.session_id.clone());
            }
        }
        if let Some(i) = st
            .last_granted_session
            .as_ref()
            .and_then(|last| waiting_sessions.iter().position(|s| s == last))
        {
            waiting_sessions.rotate_left(i + 1);
        }
        for s in &waiting_sessions {
            let active = st.active_by_session.get(s).copied().unwrap_or(0);
            if active < limit {
                return st.waiters.iter().position(|w| &w.session_id == s);
            }
        }
        let first = &waiting_sessions[0];
        st.waiters.iter().position(|w| &w.session_id == first)
    }

    fn try_schedule_locked(st: &mut State, cfg: &OpenGateConfig) {
        if cfg.max_concurrent == 0 {
            return;
        }
        while st.active < cfg.max_concurrent {
            let Some(idx) = Self::pick_next_with_limit(st, cfg.per_session_limit) else {
                return;
            };
            let Some(waiter) = st.waiters.remove(idx) else {
                return;
            };
            let sid = waiter.session_id.clone();
            let token = Self::grant_locked(st, &sid);
            if waiter.tx.send(token).is_err() {
                // Receiver dropped (timeout/cancel raced the grant):
                // recycle the slot immediately and keep scheduling.
                st.active -= 1;
                if let Some(v) = st.active_by_session.get_mut(&sid) {
                    *v = v.saturating_sub(1);
                    if *v == 0 {
                        st.active_by_session.remove(&sid);
                    }
                }
                Self::forget_session_if_idle(st, &sid);
            }
        }
    }

    fn release(&self, token: Token) {
        let mut st = self.lock_state();
        st.active = st.active.saturating_sub(1);
        if let Some(v) = st.active_by_session.get_mut(&token.session_id) {
            *v = v.saturating_sub(1);
            if *v == 0 {
                st.active_by_session.remove(&token.session_id);
            }
        }
        Self::try_schedule_locked(&mut st, &self.cfg);
        Self::forget_session_if_idle(&mut st, &token.session_id);
    }

    /// Acquire a slot for `session_id`, waiting up to the configured
    /// queue timeout (or `timeout_override` if given; `Duration::ZERO`
    /// = fail immediately when full).
    pub async fn acquire(
        self: &Arc<Self>,
        session_id: &str,
        timeout_override: Option<Duration>,
    ) -> Result<GatePermit, QueueTimeoutError> {
        let timeout = timeout_override.unwrap_or(self.cfg.queue_timeout);
        let (tx, rx) = oneshot::channel::<Token>();
        let enqueued_at = Instant::now();
        let my_seq = {
            let mut st = self.lock_state();
            if self.cfg.max_concurrent == 0 {
                let token = Self::grant_locked(&mut st, session_id);
                return Ok(GatePermit {
                    gate: self.clone(),
                    token,
                });
            }
            let my_active = st.active_by_session.get(session_id).copied().unwrap_or(0);
            // Fast path: free slot and (below sublimit OR nobody waiting
            // -> work-conserving borrow for a lone session).
            if st.active < self.cfg.max_concurrent
                && (my_active < self.cfg.per_session_limit || st.waiters.is_empty())
            {
                let token = Self::grant_locked(&mut st, session_id);
                return Ok(GatePermit {
                    gate: self.clone(),
                    token,
                });
            }
            st.next_waiter_seq += 1;
            let seq = st.next_waiter_seq;
            st.waiters.push_back(Waiter {
                seq,
                session_id: session_id.to_string(),
                tx,
                enqueued_at,
            });
            Self::note_session(&mut st, session_id);
            Self::try_schedule_locked(&mut st, &self.cfg);
            seq
        };
        // If this future is dropped while waiting (abort/cancellation), the
        // cleanup guard dequeues us; grant/timeout paths disarm it below.
        let mut cleanup = WaiterCleanup {
            gate: self.clone(),
            seq: my_seq,
            session_id: session_id.to_string(),
            armed: true,
        };
        // Wait without holding the mutex. A zero timeout still honours a
        // grant already delivered by try_schedule above.
        let waited = enqueued_at.elapsed();
        let remaining = timeout.checked_sub(waited).unwrap_or(Duration::ZERO);
        match tokio::time::timeout(remaining, rx).await {
            Ok(Ok(token)) => {
                cleanup.armed = false;
                Ok(GatePermit {
                    gate: self.clone(),
                    token,
                })
            }
            Ok(Err(_)) | Err(_) => {
                // Timed out or dropped: remove our waiter if still queued
                // and count the timeout, in one lock scope. (If
                // try_schedule already granted us, the send fails on its
                // side and the slot is recycled there -- see above.)
                let depth = {
                    let mut st = self.lock_state();
                    st.waiters.retain(|w| w.seq != my_seq);
                    Self::forget_session_if_idle(&mut st, session_id);
                    st.queue_timeouts += 1;
                    st.waiters.len() + 1 // depth including self at timeout
                };
                cleanup.armed = false;
                Err(QueueTimeoutError {
                    session_id: session_id.to_string(),
                    waited_ms: enqueued_at.elapsed().as_millis(),
                    timeout_ms: timeout.as_millis(),
                    queue_depth: depth,
                    cap: self.cfg.max_concurrent,
                    suggested_retry_after_ms: timeout.as_millis().clamp(250, 5_000) as u64,
                })
            }
        }
    }

    pub fn snapshot(&self) -> GateSnapshot {
        let st = self.lock_state();
        let mut waiting_by_session: HashMap<String, usize> = HashMap::new();
        for w in &st.waiters {
            *waiting_by_session.entry(w.session_id.clone()).or_insert(0) += 1;
        }
        GateSnapshot {
            cap: self.cfg.max_concurrent,
            unlimited: self.cfg.max_concurrent == 0,
            per_session_limit: self.cfg.per_session_limit,
            active: st.active,
            active_by_session: st.active_by_session.clone(),
            waiting: st.waiters.len(),
            waiting_by_session,
            granted_total: st.granted,
            queue_timeouts_total: st.queue_timeouts,
            max_active_observed: st.max_active_observed,
        }
    }
}

#[cfg(test)]
mod tests {
    // The ported Python suite asserts with expect-style helpers; the
    // workspace denies `expect_used` elsewhere, so scope the allow here.
    #![allow(clippy::expect_used)]
    //! Port of agent17's Python suite (`test_open_gate.py`, 14 tests) to the
    //! Rust module: cap/unlimited/sequential, typed timeout (+ fail-fast,
    //! long-override, cancelled waiter), fairness (greedy vs victim, lone
    //! borrower), and config (defaults, env override, invalid fallback,
    //! zero-limit validation).

    use super::{OpenGate, OpenGateConfig};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;

    fn config(cap: usize, per_session: usize) -> OpenGateConfig {
        OpenGateConfig {
            max_concurrent: cap,
            queue_timeout: Duration::from_secs(5),
            per_session_limit: per_session,
        }
    }

    async fn wait_until(mut check: impl FnMut() -> bool) {
        for _ in 0..200 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("condition not met within 1s");
    }

    #[tokio::test]
    async fn ten_concurrent_opens_cap2_max_simultaneous_2_all_complete() {
        let gate = OpenGate::new(config(2, 1));
        let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for i in 0..10 {
            let gate = gate.clone();
            let in_flight = in_flight.clone();
            let max_seen = max_seen.clone();
            handles.push(tokio::spawn(async move {
                let _permit = gate.acquire(&format!("sess-{}", i % 3), None).await;
                let now = in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                max_seen.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                i
            }));
        }
        let mut done = Vec::new();
        for h in handles {
            done.push(h.await.expect("spawned open task"));
        }
        assert_eq!(done.len(), 10);
        assert_eq!(
            max_seen.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "cap=2 must bound simultaneous opens"
        );
        assert_eq!(gate.snapshot().max_active_observed, 2);
        assert_eq!(gate.snapshot().waiting, 0);
        assert_eq!(gate.snapshot().active, 0);
    }

    #[tokio::test]
    async fn unlimited_cap0_old_behaviour() {
        let gate = OpenGate::new(config(0, usize::MAX));
        let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..10 {
            let gate = gate.clone();
            let in_flight = in_flight.clone();
            let max_seen = max_seen.clone();
            handles.push(tokio::spawn(async move {
                let _permit = gate.acquire("s", None).await;
                let now = in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                max_seen.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.await.expect("spawned open task");
        }
        assert_eq!(
            max_seen.load(std::sync::atomic::Ordering::SeqCst),
            10,
            "cap=0 reproduces pre-fix behaviour"
        );
        assert!(gate.snapshot().unlimited);
    }

    #[tokio::test]
    async fn sequential_single_agent_unchanged() {
        let gate = OpenGate::new(OpenGateConfig::default());
        for _ in 0..5 {
            let _permit = gate.acquire("only-agent", None).await;
        }
        let snap = gate.snapshot();
        assert_eq!(snap.max_active_observed, 1);
        assert_eq!(snap.granted_total, 5);
        assert_eq!(snap.queue_timeouts_total, 0);
    }

    #[tokio::test]
    async fn timeout_is_typed_and_holder_unaffected() {
        let gate = OpenGate::new(config(1, 1));
        let _holder = gate.acquire("holder", None).await;
        let err = gate
            .acquire("waiter", Some(Duration::from_millis(50)))
            .await
            .err()
            .expect("waiter must time out");
        assert!(err.to_string().contains("queue_timeout"), "{err}");
        assert!(err.waited_ms >= 40, "waited {}ms", err.waited_ms);
        assert_eq!(err.cap, 1);
        assert_eq!(err.queue_depth, 1);
        assert_eq!(err.suggested_retry_after_ms, 250);
        let snap = gate.snapshot();
        assert_eq!(snap.active, 1, "holder still valid");
        assert_eq!(snap.waiting, 0, "waiter left no residue");
        drop(_holder);
        // Immediate retry after release succeeds (no target was created).
        let _retry = gate
            .acquire("waiter", Some(Duration::from_secs(1)))
            .await
            .expect("retry after release");
    }

    #[tokio::test]
    async fn zero_timeout_fails_fast_when_full() {
        let gate = OpenGate::new(config(1, 1));
        let _holder = gate.acquire("a", None).await;
        assert!(
            gate.acquire("b", Some(Duration::ZERO)).await.is_err(),
            "zero timeout must fail fast when full"
        );
    }

    #[tokio::test]
    async fn long_timeout_override_outlives_short_default() {
        let mut cfg = config(1, 1);
        cfg.queue_timeout = Duration::from_millis(10);
        let gate = OpenGate::new(cfg);
        let _holder = gate.acquire("a", None).await;
        let waiter = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.acquire("b", Some(Duration::from_secs(5))).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "override, not default, applies");
        drop(_holder);
        let _permit = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter finishes")
            .expect("waiter task")
            .expect("waiter granted after release");
    }

    #[tokio::test]
    async fn cancelled_waiter_removed() {
        let gate = OpenGate::new(config(1, 1));
        let _holder = gate.acquire("a", None).await;
        let waiter = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.acquire("b", None).await })
        };
        wait_until(|| gate.snapshot().waiting == 1).await;
        waiter.abort();
        wait_until(|| gate.snapshot().waiting == 0).await;
        drop(_holder);
        let _permit = gate
            .acquire("c", Some(Duration::from_secs(1)))
            .await
            .expect("gate usable after cancel");
    }

    #[tokio::test]
    async fn greedy_session_cannot_starve_victim() {
        // cap=2, per-session sublimit=1: greedy floods 8 slow opens,
        // victim arrives later with 1. Round-robin must hand victim a
        // freed slot promptly instead of letting greedy's queue drain first.
        let gate = OpenGate::new(config(2, 1));
        let order = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
        let mut handles = Vec::new();
        for i in 0..8 {
            let gate = gate.clone();
            let order = order.clone();
            handles.push(tokio::spawn(async move {
                let _permit = gate.acquire("greedy", None).await;
                tokio::time::sleep(Duration::from_millis(60)).await;
                order.lock().await.push(format!("greedy-{i}"));
            }));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        {
            let gate = gate.clone();
            let order = order.clone();
            handles.push(tokio::spawn(async move {
                let _permit = gate.acquire("victim", None).await;
                tokio::time::sleep(Duration::from_millis(60)).await;
                order.lock().await.push("victim-0".to_string());
            }));
        }
        for h in handles {
            h.await.expect("spawned task");
        }
        let order = order.lock().await.clone();
        let pos = order
            .iter()
            .position(|s| s == "victim-0")
            .expect("victim completed");
        assert!(pos < 4, "victim starved: position {pos} in {order:?}");
        assert_eq!(gate.snapshot().max_active_observed, 2);
    }

    #[tokio::test]
    async fn lone_session_may_borrow_full_cap() {
        // Work-conserving: with no other session waiting, one session can
        // use the whole cap (single-agent Promise.all pattern still works).
        let gate = OpenGate::new(OpenGateConfig {
            max_concurrent: 3,
            queue_timeout: Duration::from_secs(5),
            per_session_limit: 2,
        });
        let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..6 {
            let gate = gate.clone();
            let in_flight = in_flight.clone();
            let max_seen = max_seen.clone();
            handles.push(tokio::spawn(async move {
                let _permit = gate.acquire("solo", None).await;
                let now = in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                max_seen.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.await.expect("spawned task");
        }
        assert_eq!(
            max_seen.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "lone session borrows the full cap"
        );
    }

    #[test]
    fn config_defaults() {
        let cfg = OpenGateConfig::from_env_with(|_| None);
        assert_eq!(cfg.max_concurrent, 3);
        assert_eq!(cfg.queue_timeout, Duration::from_millis(30_000));
        assert_eq!(cfg.per_session_limit, 2);
    }

    #[test]
    fn config_env_overrides_and_unlimited() {
        let mut env: HashMap<&str, &str> = HashMap::new();
        env.insert("NEO_MAX_CONCURRENT_OPENS", "0");
        let cfg = OpenGateConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(cfg.max_concurrent, 0);
        assert_eq!(cfg.per_session_limit, usize::MAX);

        let mut env: HashMap<&str, &str> = HashMap::new();
        env.insert("NEO_MAX_CONCURRENT_OPENS", "2");
        env.insert("NEO_OPEN_QUEUE_TIMEOUT_MS", "500");
        let cfg = OpenGateConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(
            (cfg.max_concurrent, cfg.queue_timeout),
            (2, Duration::from_millis(500))
        );
        assert_eq!(cfg.per_session_limit, 1);
    }

    #[test]
    fn config_invalid_env_falls_back_with_warning() {
        let mut env: HashMap<&str, &str> = HashMap::new();
        env.insert("NEO_MAX_CONCURRENT_OPENS", "banana");
        env.insert("NEO_OPEN_QUEUE_TIMEOUT_MS", "-5");
        let cfg = OpenGateConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(cfg.max_concurrent, 3);
        assert_eq!(cfg.queue_timeout, Duration::from_millis(30_000));
    }

    #[test]
    fn constructor_validation_zero_per_session_derives() {
        let gate = OpenGate::new(OpenGateConfig {
            max_concurrent: 4,
            queue_timeout: Duration::from_secs(1),
            per_session_limit: 0,
        });
        assert_eq!(gate.config().per_session_limit, 2);
        let gate = OpenGate::new(OpenGateConfig {
            max_concurrent: 0,
            queue_timeout: Duration::from_secs(1),
            per_session_limit: 0,
        });
        assert_eq!(gate.config().per_session_limit, usize::MAX);
    }
}
