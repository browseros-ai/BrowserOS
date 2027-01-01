//! The process-wide run memory governor (`P0-1`): effective memory limit discovery, JS heap
//! budget derivation, pressure hysteresis and FIFO admission queueing.
//!
//! `observe` (the default) derives and reports the budget and pressure state but never waits,
//! refuses or trims: every Fresh run is admitted at once, exactly as before. `enforce` admits
//! at most `C = floor(L * JS_POOL_FRACTION / heap_reservation)` runs at once (capped by an
//! explicit `NEO_RUN_MAX_CONCURRENT`), halves that under Watch, pauses fresh admission under
//! Pressure and refuses Critical immediately. `off` derives nothing and never changes behavior.
//! Without a discoverable limit, `enforce` falls back to `observe` with a warning, so developer
//! machines and tests without a cgroup limit can never be surprised by refusals.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use neo_telemetry::{AdmissionResult, MemoryLimitSource, PressureState};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::config::{MemoryConfig, MemoryPolicy};

/// The cgroup v1 "unlimited" convention is a page-aligned huge value (typically
/// `9223372036854771712`, just under 2^63); anything at or above 2^60 is treated as no ceiling.
pub(crate) const CGROUP_UNLIMITED_FLOOR: u64 = 1 << 60;
/// RSS ratio at which Critical applies even if the cgroup threshold was lowered.
const RSS_CRITICAL_PCT: u8 = 90;
/// Retry hint the admission refusal carries on the wire (`retryAfterMs`).
pub(crate) const ADMISSION_RETRY_AFTER_MS: u64 = 1000;

/// One sample of the process memory signals the pressure state machine reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct MemoryReading {
    /// Whole-process resident memory (`VmRSS`).
    pub(crate) rss_bytes: u64,
    /// Cgroup memory charge (`memory.current` / `memory.usage_in_bytes`), when readable.
    pub(crate) cgroup_current_bytes: Option<u64>,
    /// Bytes committed against the JS pool budget: active runs' reservations plus ready realms'
    /// measured heaps.
    pub(crate) js_committed_bytes: u64,
}

/// The effective budget and policy derived at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GovernorBudget {
    pub(crate) limit_bytes: Option<u64>,
    pub(crate) limit_source: MemoryLimitSource,
    pub(crate) js_pool_bytes: u64,
    /// Concurrent fresh runs allowed in Normal pressure; `None` when unbounded (observe/off or no
    /// limit).
    pub(crate) max_concurrent: Option<usize>,
    /// The policy actually in force (Enforce falls back to Observe without a limit).
    pub(crate) policy: MemoryPolicy,
}

impl GovernorBudget {
    /// Whether fresh-run admission is gated by the governor.
    pub(crate) fn enforces(&self) -> bool {
        self.policy == MemoryPolicy::Enforce && self.limit_bytes.is_some()
    }
}

/// A snapshot of governor state, read by the sampler into telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GovernorStats {
    pub(crate) budget: GovernorBudget,
    pub(crate) pressure_state: PressureState,
    /// Runs currently admitted and executing in QuickJS.
    pub(crate) active_runs: usize,
    /// Fresh runs waiting for an admission permit.
    pub(crate) queued_runs: usize,
}

/// A pressure state transition for telemetry and logging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PressureTransition {
    pub(crate) from: PressureState,
    pub(crate) to: PressureState,
}

/// Why admission refused a Fresh run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmissionDenial {
    /// The queue timed out under Normal/Watch/Pressure, or admission paused under Pressure.
    Busy,
    /// Memory was Critical and the run was refused immediately.
    ResourceExhausted,
}

impl AdmissionDenial {
    pub(crate) fn result(self) -> AdmissionResult {
        match self {
            Self::Busy => AdmissionResult::RefusedBusy,
            Self::ResourceExhausted => AdmissionResult::RefusedOom,
        }
    }
}

/// The result of one permit attempt.
pub(crate) struct AdmissionGrant {
    pub(crate) permit: AdmissionPermit,
    /// How long the run waited in the FIFO queue, when it queued and enforced admission.
    pub(crate) waited: Option<Duration>,
    /// Whether the run had to queue rather than take a free permit.
    pub(crate) queued: bool,
}

/// A run's claim on a concurrency slot; dropping it releases the slot and wakes the head waiter.
pub(crate) struct AdmissionPermit {
    governor: Arc<MemoryGovernor>,
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        {
            let mut gate = lock(&self.governor.gate);
            gate.active = gate.active.saturating_sub(1);
        }
        self.governor.notify.notify_waiters();
    }
}

/// Removes a queued ticket when its future is dropped before it is granted.
struct WaitGuard {
    governor: Arc<MemoryGovernor>,
    ticket: u64,
    armed: bool,
}

impl WaitGuard {
    fn disarm(&mut self) {
        if !std::mem::replace(&mut self.armed, false) {
            return;
        }
        self.governor.remove_waiter(self.ticket);
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if self.armed {
            self.governor.remove_waiter(self.ticket);
        }
    }
}

pub(crate) struct MemoryGovernor {
    config: MemoryConfig,
    budget: GovernorBudget,
    gate: Mutex<GateState>,
    pressure: Mutex<PressureMachine>,
    state_code: AtomicU8,
    notify: Notify,
    listeners: Mutex<Vec<Arc<dyn Fn(PressureTransition) + Send + Sync>>>,
    admissions: [AtomicU64; 4],
}

struct GateState {
    /// Runs holding a permit, in every policy (so gauges show active execution).
    active: usize,
    /// FIFO queue of waiting Fresh runs (enforce only).
    waiters: VecDeque<u64>,
    next_ticket: u64,
}

struct PressureMachine {
    state: PressureState,
    enter_streak: u32,
    exit_streak: u32,
}

impl MemoryGovernor {
    /// Builds the governor, using the smaller of the configured limit and any discovered cgroup
    /// ceiling.
    #[must_use]
    pub(crate) fn new(config: MemoryConfig) -> Arc<Self> {
        let (discovered, discovered_source) = discover_cgroup_limit();
        let (limit_bytes, limit_source) =
            effective_limit(config.limit_bytes, discovered, discovered_source);
        let mut effective_policy = config.policy;
        if effective_policy == MemoryPolicy::Enforce && limit_bytes.is_none() {
            tracing::warn!(
                "NEO_MEMORY_POLICY=enforce but no memory limit is configured or discoverable; \
                 falling back to observe"
            );
            effective_policy = MemoryPolicy::Observe;
        }
        let budget = GovernorBudget {
            limit_bytes,
            limit_source,
            js_pool_bytes: limit_bytes.map_or(0, |limit| config.js_pool_bytes(limit)),
            max_concurrent: if effective_policy == MemoryPolicy::Off {
                None
            } else {
                config.max_concurrent_for(limit_bytes)
            },
            policy: effective_policy,
        };
        if limit_bytes.is_none() && config.policy != MemoryPolicy::Off {
            tracing::debug!(
                "no cgroup or configured memory limit; memory governor is observe-only"
            );
        }
        Arc::new(Self {
            gate: Mutex::new(GateState {
                active: 0,
                waiters: VecDeque::new(),
                next_ticket: 0,
            }),
            pressure: Mutex::new(PressureMachine {
                state: PressureState::Normal,
                enter_streak: 0,
                exit_streak: 0,
            }),
            state_code: AtomicU8::new(PressureState::Normal.code() as u8),
            notify: Notify::new(),
            listeners: Mutex::default(),
            admissions: std::array::from_fn(|_| AtomicU64::new(0)),
            budget,
            config,
        })
    }

    /// Builds a governor with a fixed limit for tests, without reading cgroup files.
    #[cfg(test)]
    pub(crate) fn for_test(config: MemoryConfig, limit_bytes: Option<u64>) -> Arc<Self> {
        let mut config = config;
        if limit_bytes.is_some() {
            config.limit_bytes = limit_bytes;
        }
        let (limit, source) = match config.limit_bytes {
            Some(bytes) => (Some(bytes), MemoryLimitSource::Config),
            None => (None, MemoryLimitSource::None),
        };
        let mut effective_policy = config.policy;
        if effective_policy == MemoryPolicy::Enforce && limit.is_none() {
            effective_policy = MemoryPolicy::Observe;
        }
        let budget = GovernorBudget {
            limit_bytes: limit,
            limit_source: source,
            js_pool_bytes: limit.map_or(0, |l| config.js_pool_bytes(l)),
            max_concurrent: if effective_policy == MemoryPolicy::Off {
                None
            } else {
                config.max_concurrent_for(limit)
            },
            policy: effective_policy,
        };
        Arc::new(Self {
            gate: Mutex::new(GateState {
                active: 0,
                waiters: VecDeque::new(),
                next_ticket: 0,
            }),
            pressure: Mutex::new(PressureMachine {
                state: PressureState::Normal,
                enter_streak: 0,
                exit_streak: 0,
            }),
            state_code: AtomicU8::new(PressureState::Normal.code() as u8),
            notify: Notify::new(),
            listeners: Mutex::default(),
            admissions: std::array::from_fn(|_| AtomicU64::new(0)),
            budget,
            config,
        })
    }

    /// The derived budget (constant for the governor's life).
    #[must_use]
    pub(crate) fn budget(&self) -> GovernorBudget {
        self.budget
    }

    /// The startup configuration (interval, thresholds, reservation).
    #[must_use]
    pub(crate) fn config(&self) -> &MemoryConfig {
        &self.config
    }

    /// The JS heap reservation counted per executing run.
    #[must_use]
    pub(crate) fn reservation_bytes(&self) -> u64 {
        self.config.heap_reservation_bytes as u64
    }

    /// Registers a listener called on each pressure transition (outside any lock). The realm
    /// pool and telemetry wiring use it; listeners must be quick and must not block.
    pub(crate) fn on_pressure<F>(&self, listener: F)
    where
        F: Fn(PressureTransition) + Send + Sync + 'static,
    {
        lock(&self.listeners).push(Arc::new(listener));
    }

    /// The current pressure state.
    #[must_use]
    pub(crate) fn pressure_state(&self) -> PressureState {
        match self.state_code.load(Ordering::Acquire) {
            1 => PressureState::Watch,
            2 => PressureState::Pressure,
            3 => PressureState::Critical,
            _ => PressureState::Normal,
        }
    }

    /// Current governor gauges.
    #[must_use]
    pub(crate) fn stats(&self) -> GovernorStats {
        let gate = lock(&self.gate);
        GovernorStats {
            budget: self.budget,
            pressure_state: self.pressure_state(),
            active_runs: gate.active,
            queued_runs: gate.waiters.len(),
        }
    }

    /// Counts of admission outcomes in `[admitted, queued, refused_busy, refused_oom]`.
    #[cfg(test)]
    pub(crate) fn admission_counts(&self) -> [u64; 4] {
        self.admissions
            .iter()
            .map(|counter| counter.load(Ordering::Relaxed))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or([0; 4])
    }

    /// Acquires a permit for a Fresh run. Under observe/off this always succeeds immediately
    /// (while counting the run as active); under enforce it queues FIFO up to `timeout`.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        timeout: Duration,
    ) -> Result<AdmissionGrant, AdmissionDenial> {
        if !self.budget.enforces() {
            {
                let mut gate = lock(&self.gate);
                gate.active += 1;
            }
            self.record_admission(AdmissionResult::Admitted);
            return Ok(AdmissionGrant {
                permit: AdmissionPermit {
                    governor: Arc::clone(self),
                },
                waited: None,
                queued: false,
            });
        }
        let ticket = {
            let mut gate = lock(&self.gate);
            if self.pressure_state() == PressureState::Critical {
                drop(gate);
                self.record_admission(AdmissionResult::RefusedOom);
                return Err(AdmissionDenial::ResourceExhausted);
            }
            let ticket = gate.next_ticket;
            gate.next_ticket = gate.next_ticket.wrapping_add(1);
            gate.waiters.push_back(ticket);
            ticket
        };
        // Dropping the caller's future (the client left while queued) must give up its place
        // in line instead of blocking every later run forever.
        let mut wait = WaitGuard {
            governor: Arc::clone(self),
            ticket,
            armed: true,
        };
        let started = Instant::now();
        let deadline = started + timeout;
        let mut blocked = false;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let state = self.pressure_state();
            if state == PressureState::Critical {
                wait.disarm();
                self.record_admission(AdmissionResult::RefusedOom);
                return Err(AdmissionDenial::ResourceExhausted);
            }
            let allowed = self.allowed(state);
            let mut took = false;
            {
                let mut gate = lock(&self.gate);
                if gate.waiters.front() == Some(&ticket) && gate.active < allowed {
                    gate.waiters.pop_front();
                    gate.active += 1;
                    took = true;
                }
            }
            if took {
                wait.disarm();
                let elapsed = started.elapsed();
                let queued = blocked;
                let result = if queued {
                    AdmissionResult::Queued
                } else {
                    AdmissionResult::Admitted
                };
                self.record_admission(result);
                if queued {
                    // Wake the next waiter if more than one slot is free now.
                    self.notify.notify_waiters();
                }
                return Ok(AdmissionGrant {
                    permit: AdmissionPermit {
                        governor: Arc::clone(self),
                    },
                    waited: queued.then_some(elapsed),
                    queued,
                });
            }
            blocked = true;
            tokio::select! {
                biased;
                () = &mut notified => {}
                () = tokio::time::sleep_until(deadline) => {
                    wait.disarm();
                    let denial = if self.pressure_state() == PressureState::Critical {
                        AdmissionDenial::ResourceExhausted
                    } else {
                        AdmissionDenial::Busy
                    };
                    self.record_admission(match denial {
                        AdmissionDenial::Busy => AdmissionResult::RefusedBusy,
                        AdmissionDenial::ResourceExhausted => AdmissionResult::RefusedOom,
                    });
                    return Err(denial);
                }
            }
        }
    }

    fn remove_waiter(&self, ticket: u64) {
        {
            let mut gate = lock(&self.gate);
            gate.waiters.retain(|id| *id != ticket);
        }
        self.notify.notify_waiters();
    }

    fn allowed(&self, state: PressureState) -> usize {
        if !self.budget.enforces() {
            return usize::MAX;
        }
        let max = self.budget.max_concurrent.unwrap_or(usize::MAX);
        match state {
            PressureState::Normal => max,
            // Watch allows about half the normal concurrency (never zero, so one run can make
            // progress), as the plan's state table specifies.
            PressureState::Watch => (max / 2).max(1),
            PressureState::Pressure | PressureState::Critical => 0,
        }
    }

    fn record_admission(&self, result: AdmissionResult) {
        let index = match result {
            AdmissionResult::Admitted => 0,
            AdmissionResult::Queued => 1,
            AdmissionResult::RefusedBusy => 2,
            AdmissionResult::RefusedOom => 3,
        };
        self.admissions[index].fetch_add(1, Ordering::Relaxed);
    }

    /// Feeds one sampler reading into the pressure state machine. Returns a transition when the
    /// state changed after hysteresis, having already updated locks/atomics and recorded
    /// listeners; the caller emits the telemetry transition and log.
    pub(crate) fn observe_reading(&self, reading: MemoryReading) -> Option<PressureTransition> {
        if self.budget.policy == MemoryPolicy::Off || self.budget.limit_bytes.is_none() {
            return None;
        }
        let limit = self.budget.limit_bytes?;
        let thresholds = self.config.thresholds;
        let rss_pct = percent(reading.rss_bytes, limit);
        let cgroup_pct = reading
            .cgroup_current_bytes
            .map(|current| percent(current, limit));
        let env_pct = cgroup_pct.map_or(rss_pct, |cgroup| rss_pct.max(cgroup));
        let js_pct = if self.budget.js_pool_bytes > 0 {
            percent(reading.js_committed_bytes, self.budget.js_pool_bytes)
        } else {
            0
        };
        let transition = {
            let mut machine = lock(&self.pressure);
            let current = machine.state;
            let enter_target =
                if env_pct >= thresholds.critical_enter_pct || rss_pct >= RSS_CRITICAL_PCT {
                    PressureState::Critical
                } else if env_pct >= thresholds.pressure_enter_pct
                    || js_pct >= thresholds.js_committed_pct
                {
                    PressureState::Pressure
                } else if env_pct >= thresholds.watch_enter_pct {
                    PressureState::Watch
                } else {
                    PressureState::Normal
                };
            let exit_target = if env_pct < thresholds.watch_exit_pct
                && js_pct < thresholds.js_committed_pct
            {
                PressureState::Normal
            } else if env_pct < thresholds.pressure_exit_pct && js_pct < thresholds.js_committed_pct
            {
                PressureState::Watch
            } else if env_pct < thresholds.critical_exit_pct && js_pct < thresholds.js_committed_pct
            {
                PressureState::Pressure
            } else {
                current
            };
            let mut next = current;
            if enter_target.code() > current.code() {
                machine.exit_streak = 0;
                machine.enter_streak = machine.enter_streak.saturating_add(1);
                if machine.enter_streak >= thresholds.enter_samples {
                    next = enter_target;
                }
            } else if exit_target.code() < current.code() {
                machine.enter_streak = 0;
                machine.exit_streak = machine.exit_streak.saturating_add(1);
                if machine.exit_streak >= thresholds.exit_samples {
                    next = exit_target;
                }
            } else {
                machine.enter_streak = 0;
                machine.exit_streak = 0;
            }
            if next == current {
                None
            } else {
                machine.state = next;
                machine.enter_streak = 0;
                machine.exit_streak = 0;
                Some((current, next))
            }
        };
        let (from, to) = transition?;
        self.state_code.store(to.code() as u8, Ordering::Release);
        let transition = PressureTransition { from, to };
        let listeners = lock(&self.listeners).clone();
        for listener in &listeners {
            listener(transition);
        }
        self.notify.notify_waiters();
        Some(transition)
    }

    /// Forces a pressure state for tests and pressure-control tests.
    #[cfg(test)]
    pub(crate) fn force_pressure_for_test(&self, state: PressureState) {
        let from = {
            let mut machine = lock(&self.pressure);
            let from = machine.state;
            machine.state = state;
            machine.enter_streak = 0;
            machine.exit_streak = 0;
            from
        };
        self.state_code.store(state.code() as u8, Ordering::Release);
        let transition = PressureTransition { from, to: state };
        let listeners = lock(&self.listeners).clone();
        for listener in &listeners {
            listener(transition);
        }
        self.notify.notify_waiters();
    }
}

fn percent(value: u64, limit: u64) -> u8 {
    if limit == 0 {
        return 0;
    }
    let scaled = u128::from(value).saturating_mul(100) / u128::from(limit);
    u8::try_from(scaled.min(127)).unwrap_or(127)
}

/// The effective limit is the smaller of an explicitly configured limit and the cgroup ceiling
/// the process runs under; either alone applies when the other is absent.
fn effective_limit(
    configured: Option<u64>,
    discovered: Option<u64>,
    discovered_source: MemoryLimitSource,
) -> (Option<u64>, MemoryLimitSource) {
    match (configured, discovered) {
        (Some(configured), Some(discovered)) if discovered < configured => {
            (Some(discovered), discovered_source)
        }
        (Some(configured), _) => (Some(configured), MemoryLimitSource::Config),
        (None, Some(discovered)) => (Some(discovered), discovered_source),
        (None, None) => (None, MemoryLimitSource::None),
    }
}

/// Discovers a finite cgroup memory limit: cgroup v2 `memory.max` first, then cgroup v1
/// `memory.limit_in_bytes` (ignoring the huge "unlimited" convention). Falls back to the root
/// cgroup mount when `/proc/self/cgroup` names no usable path or the file is unreadable.
pub(crate) fn discover_cgroup_limit() -> (Option<u64>, MemoryLimitSource) {
    let (v2_path, v1_path) = cgroup_paths();
    if let Some(limit) = v2_path
        .as_deref()
        .and_then(|path| read_v2_limit(&format!("/sys/fs/cgroup/{path}/memory.max")))
        .or_else(|| read_v2_limit("/sys/fs/cgroup/memory.max"))
    {
        return (Some(limit), MemoryLimitSource::CgroupV2);
    }
    if let Some(limit) = v1_path
        .as_deref()
        .and_then(|path| {
            read_v1_limit(&format!(
                "/sys/fs/cgroup/memory/{path}/memory.limit_in_bytes"
            ))
        })
        .or_else(|| read_v1_limit("/sys/fs/cgroup/memory/memory.limit_in_bytes"))
    {
        return (Some(limit), MemoryLimitSource::CgroupV1);
    }
    (None, MemoryLimitSource::None)
}

/// Parses `/proc/self/cgroup`: returns the unified v2 path (possibly empty root) and the
/// `memory` controller's v1 path.
fn cgroup_paths() -> (Option<String>, Option<String>) {
    let Ok(text) = std::fs::read_to_string("/proc/self/cgroup") else {
        return (None, None);
    };
    parse_cgroup_paths(&text)
}

fn parse_cgroup_paths(text: &str) -> (Option<String>, Option<String>) {
    let mut v2 = None;
    let mut v1 = None;
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        let Some(_hierarchy) = parts.next() else {
            continue;
        };
        let Some(controllers) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else { continue };
        let path = path.trim().trim_start_matches('/');
        if controllers.is_empty() && v2.is_none() {
            v2 = Some(if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            });
        } else if controllers
            .split(',')
            .any(|controller| controller == "memory")
            && v1.is_none()
        {
            v1 = Some(if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            });
        }
    }
    let clean = |path: Option<String>| {
        path.map(|path| {
            let trimmed = path.trim_end_matches('/');
            trimmed.to_owned()
        })
    };
    (clean(v2), clean(v1))
}

fn read_v2_limit(path: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text == "max" {
        return None;
    }
    let value = text.parse::<u64>().ok()?;
    (value > 0 && value < CGROUP_UNLIMITED_FLOOR).then_some(value)
}

/// Cgroup memory charge and finite ceiling from the same cgroup the limit discovery uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CgroupMemory {
    pub(crate) current_bytes: Option<u64>,
    pub(crate) max_bytes: Option<u64>,
}

impl CgroupMemory {
    fn any(self) -> bool {
        self.current_bytes.is_some() || self.max_bytes.is_some()
    }
}

/// Discovers cgroup memory current/max: v2 `memory.current`/`memory.max` first, then v1
/// `memory.usage_in_bytes`/`memory.limit_in_bytes`, through the process's `/proc/self/cgroup`
/// path with a root mount fallback.
pub(crate) fn discover_cgroup_memory() -> CgroupMemory {
    let (v2_path, v1_path) = cgroup_paths();
    let v2 = |path: Option<&str>| {
        let path = path.map_or_else(
            || "/sys/fs/cgroup".to_owned(),
            |path| {
                if path.is_empty() {
                    "/sys/fs/cgroup".to_owned()
                } else {
                    format!("/sys/fs/cgroup/{path}")
                }
            },
        );
        CgroupMemory {
            current_bytes: read_u64_file(&format!("{path}/memory.current")),
            max_bytes: read_v2_limit(&format!("{path}/memory.max")),
        }
    };
    let direct = v2(v2_path.as_deref());
    if direct.any() {
        return direct;
    }
    let root = v2(Some(""));
    if root.any() {
        return root;
    }
    let v1 = |path: Option<&str>| {
        let path = path.map_or_else(
            || "/sys/fs/cgroup/memory".to_owned(),
            |path| {
                if path.is_empty() {
                    "/sys/fs/cgroup/memory".to_owned()
                } else {
                    format!("/sys/fs/cgroup/memory/{path}")
                }
            },
        );
        CgroupMemory {
            current_bytes: read_u64_file(&format!("{path}/memory.usage_in_bytes")),
            max_bytes: read_v1_limit(&format!("{path}/memory.limit_in_bytes")),
        }
    };
    let direct = v1(v1_path.as_deref());
    if direct.any() {
        return direct;
    }
    v1(Some(""))
}

fn read_u64_file(path: &str) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_v1_limit(path: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let value = text.trim().parse::<u64>().ok()?;
    (value > 0 && value < CGROUP_UNLIMITED_FLOOR).then_some(value)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use neo_telemetry::PressureState;

    use super::{
        AdmissionDenial, MemoryGovernor, MemoryReading, effective_limit, parse_cgroup_paths,
        read_v1_limit, read_v2_limit,
    };
    use crate::config::{MemoryConfig, MemoryPolicy};

    #[test]
    fn effective_limit_is_the_minimum_of_configured_and_cgroup() {
        use neo_telemetry::MemoryLimitSource as Source;
        assert_eq!(
            effective_limit(Some(100), Some(80), Source::CgroupV2),
            (Some(80), Source::CgroupV2)
        );
        assert_eq!(
            effective_limit(Some(80), Some(100), Source::CgroupV2),
            (Some(80), Source::Config)
        );
        assert_eq!(
            effective_limit(Some(80), Some(80), Source::CgroupV2),
            (Some(80), Source::Config)
        );
        assert_eq!(
            effective_limit(None, Some(60), Source::CgroupV1),
            (Some(60), Source::CgroupV1)
        );
        assert_eq!(
            effective_limit(None, None, Source::None),
            (None, Source::None)
        );
    }

    fn config(policy: MemoryPolicy) -> MemoryConfig {
        MemoryConfig {
            policy,
            js_pool_fraction: 0.5,
            heap_reservation_bytes: 64 * 1024 * 1024,
            queue_timeout: Duration::from_millis(50),
            ..MemoryConfig::default()
        }
    }

    #[test]
    fn budget_derives_concurrency_from_the_js_pool_and_caps_it() {
        // 1 GiB * 0.5 = 512 MiB / 64 MiB = 8 runs.
        let gov = MemoryGovernor::for_test(config(MemoryPolicy::Enforce), Some(1024 * 1024 * 1024));
        let budget = gov.budget();
        assert_eq!(budget.limit_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(budget.js_pool_bytes, 512 * 1024 * 1024);
        assert_eq!(budget.max_concurrent, Some(8));
        assert!(budget.enforces());

        let mut capped = config(MemoryPolicy::Enforce);
        capped.max_concurrent = Some(3);
        let gov = MemoryGovernor::for_test(capped, Some(1024 * 1024 * 1024));
        assert_eq!(gov.budget().max_concurrent, Some(3));
        // Always at least one run even for a tiny limit.
        let gov = MemoryGovernor::for_test(config(MemoryPolicy::Enforce), Some(64 * 1024 * 1024));
        assert_eq!(gov.budget().max_concurrent, Some(1));
    }

    #[test]
    fn enforce_without_limit_falls_back_to_observe_and_never_enforces() {
        let gov = MemoryGovernor::for_test(config(MemoryPolicy::Enforce), None);
        assert_eq!(gov.budget().policy, MemoryPolicy::Observe);
        assert!(!gov.budget().enforces());
        assert_eq!(gov.budget().limit_bytes, None);
        assert_eq!(
            gov.budget().limit_source,
            neo_telemetry::MemoryLimitSource::None
        );
    }

    #[test]
    fn off_never_pressures_and_observe_never_gates() {
        let off = MemoryGovernor::for_test(config(MemoryPolicy::Off), Some(1000));
        for _ in 0..10 {
            assert_eq!(
                off.observe_reading(MemoryReading {
                    rss_bytes: 10_000,
                    cgroup_current_bytes: Some(10_000),
                    js_committed_bytes: 10_000,
                }),
                None
            );
        }
        assert_eq!(off.pressure_state(), PressureState::Normal);

        // Observe computes pressure state from readings (telemetry only), but does not gate.
        let gov = MemoryGovernor::for_test(config(MemoryPolicy::Observe), Some(1000));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            for _ in 0..3 {
                gov.observe_reading(MemoryReading {
                    rss_bytes: 900,
                    cgroup_current_bytes: Some(900),
                    js_committed_bytes: 0,
                });
            }
            assert_eq!(gov.pressure_state(), PressureState::Critical);
            let grant = gov
                .acquire(Duration::from_millis(10))
                .await
                .expect("observe never refuses");
            assert!(!grant.queued);
            drop(grant.permit);
        });
    }

    #[test]
    fn hysteresis_requires_sustained_enter_and_exit_samples() {
        let mut cfg = config(MemoryPolicy::Observe);
        cfg.thresholds.enter_samples = 3;
        cfg.thresholds.exit_samples = 6;
        let gov = MemoryGovernor::for_test(cfg, Some(1000));
        let reading = |pct: u64| MemoryReading {
            rss_bytes: pct * 10,
            cgroup_current_bytes: Some(pct * 10),
            js_committed_bytes: 0,
        };
        // Watch needs 3 samples at >= 60%.
        assert_eq!(gov.observe_reading(reading(60)), None);
        assert_eq!(gov.observe_reading(reading(60)), None);
        assert_eq!(
            gov.observe_reading(reading(60)),
            Some(super::PressureTransition {
                from: PressureState::Normal,
                to: PressureState::Watch
            })
        );
        // A dip to 55% does not exit (exit threshold 50%).
        for _ in 0..10 {
            assert_eq!(gov.observe_reading(reading(55)), None);
        }
        assert_eq!(gov.pressure_state(), PressureState::Watch);
        // Below 50% for 6 samples exits.
        for _ in 0..5 {
            assert_eq!(gov.observe_reading(reading(49)), None);
        }
        assert_eq!(
            gov.observe_reading(reading(49)),
            Some(super::PressureTransition {
                from: PressureState::Watch,
                to: PressureState::Normal
            })
        );
        // Pressure from 75% sustained 3 samples; JS committed >=90% also enters pressure.
        for _ in 0..3 {
            gov.observe_reading(MemoryReading {
                rss_bytes: 100,
                cgroup_current_bytes: Some(100),
                js_committed_bytes: 900, // js pool 1000 * 0.5? limit 1000*0.5=500 => 180%
            });
        }
        assert_eq!(gov.pressure_state(), PressureState::Pressure);
    }

    #[test]
    fn critical_takes_precedence_and_requires_exit_hysteresis() {
        let mut cfg = config(MemoryPolicy::Observe);
        cfg.thresholds.enter_samples = 1;
        cfg.thresholds.exit_samples = 2;
        let gov = MemoryGovernor::for_test(cfg, Some(1000));
        // Critical: cgroup >= 85% or RSS >= 90%.
        assert!(
            gov.observe_reading(MemoryReading {
                rss_bytes: 900,
                cgroup_current_bytes: Some(100),
                js_committed_bytes: 0,
            })
            .is_some()
        );
        assert_eq!(gov.pressure_state(), PressureState::Critical);
        // Drop to 80%: below critical exit 70? No, still >= 70%, stays Critical.
        for _ in 0..4 {
            assert_eq!(
                gov.observe_reading(MemoryReading {
                    rss_bytes: 800,
                    cgroup_current_bytes: Some(800),
                    js_committed_bytes: 0,
                }),
                None
            );
        }
        assert_eq!(gov.pressure_state(), PressureState::Critical);
        // Below 70% twice exits Critical to Pressure (still >= 60%).
        for _ in 0..2 {
            gov.observe_reading(MemoryReading {
                rss_bytes: 600,
                cgroup_current_bytes: Some(600),
                js_committed_bytes: 0,
            });
        }
        assert_eq!(gov.pressure_state(), PressureState::Pressure);
        // Below 60% twice exits Pressure to Watch.
        for _ in 0..2 {
            gov.observe_reading(MemoryReading {
                rss_bytes: 550,
                cgroup_current_bytes: Some(550),
                js_committed_bytes: 0,
            });
        }
        assert_eq!(gov.pressure_state(), PressureState::Watch);
        // Below 50% twice exits Watch to Normal.
        for _ in 0..2 {
            gov.observe_reading(MemoryReading {
                rss_bytes: 400,
                cgroup_current_bytes: Some(400),
                js_committed_bytes: 0,
            });
        }
        assert_eq!(gov.pressure_state(), PressureState::Normal);
    }

    #[test]
    fn enforce_queues_fifo_and_refuses_after_timeout() {
        let mut cfg = config(MemoryPolicy::Enforce);
        cfg.js_pool_fraction = 0.5;
        cfg.heap_reservation_bytes = 512; // limit 1000 => C = floor(500/512) = 0 -> clamp 1
        cfg.queue_timeout = Duration::from_millis(80);
        let gov = MemoryGovernor::for_test(cfg, Some(1000));
        assert_eq!(gov.budget().max_concurrent, Some(1));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let first = gov
                .acquire(Duration::from_millis(80))
                .await
                .expect("first admitted");
            assert!(!first.queued);
            let refusal = gov.acquire(Duration::from_millis(40)).await;
            assert!(matches!(refusal, Err(AdmissionDenial::Busy)));
            drop(first);
            // Slot released: next attempt is admitted immediately.
            let again = gov
                .acquire(Duration::from_millis(80))
                .await
                .expect("slot released");
            assert!(!again.queued);
        });
    }

    #[tokio::test]
    async fn enforce_waiters_are_granted_on_release_and_never_exceed_cap() {
        let mut cfg = config(MemoryPolicy::Enforce);
        cfg.heap_reservation_bytes = 1024;
        cfg.js_pool_fraction = 1.0;
        cfg.queue_timeout = Duration::from_millis(500);
        let gov = MemoryGovernor::for_test(cfg, Some(2048)); // C = 2
        let first = gov
            .acquire(Duration::from_millis(500))
            .await
            .expect("first");
        let second = gov
            .acquire(Duration::from_millis(500))
            .await
            .expect("second");
        assert_eq!(gov.stats().active_runs, 2);
        let queued_gov = Arc::clone(&gov);
        let waiter = tokio::spawn(async move {
            queued_gov
                .acquire(Duration::from_millis(500))
                .await
                .map(|grant| {
                    let waited = grant.waited;
                    let queued = grant.queued;
                    (grant, waited, queued)
                })
        });
        while gov.stats().queued_runs != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            gov.stats().active_runs,
            2,
            "waiting fresh run takes no active slot"
        );
        drop(second);
        let (third, waited, queued) = waiter.await.expect("join").expect("granted after release");
        assert!(queued, "had to queue");
        assert!(waited.is_some_and(|waited| waited >= Duration::from_millis(1)));
        assert_eq!(gov.stats().active_runs, 2);
        drop((first, third));
        assert_eq!(gov.stats().active_runs, 0);
    }

    #[tokio::test]
    async fn watch_halves_concurrency_and_pressure_pauses_until_timeout_and_critical_refuses() {
        let mut cfg = config(MemoryPolicy::Enforce);
        cfg.heap_reservation_bytes = 1024;
        cfg.js_pool_fraction = 1.0;
        cfg.queue_timeout = Duration::from_millis(50);
        let gov = MemoryGovernor::for_test(cfg, Some(4096)); // C = 4
        assert_eq!(gov.budget().max_concurrent, Some(4));
        let _a = gov.acquire(Duration::from_millis(50)).await.expect("a");
        let _b = gov.acquire(Duration::from_millis(50)).await.expect("b");
        gov.force_pressure_for_test(PressureState::Watch);
        let third = gov.acquire(Duration::from_millis(20)).await;
        assert!(
            matches!(third, Err(AdmissionDenial::Busy)),
            "watch allows only 2 active"
        );
        drop(_a);
        let third = gov
            .acquire(Duration::from_millis(50))
            .await
            .expect("third under watch");
        assert!(!third.queued);
        gov.force_pressure_for_test(PressureState::Pressure);
        drop(_b);
        drop(third);
        let pressured = gov.acquire(Duration::from_millis(30)).await;
        assert!(
            matches!(pressured, Err(AdmissionDenial::Busy)),
            "pressure pauses admission"
        );
        gov.force_pressure_for_test(PressureState::Critical);
        let critical = gov.acquire(Duration::from_millis(30)).await;
        assert!(
            matches!(critical, Err(AdmissionDenial::ResourceExhausted)),
            "critical refuses immediately"
        );
        assert_eq!(gov.admission_counts(), [3, 0, 2, 1]);
    }

    #[tokio::test]
    async fn pressure_clear_wakes_a_waiting_run_before_timeout() {
        let mut cfg = config(MemoryPolicy::Enforce);
        cfg.heap_reservation_bytes = 1024;
        cfg.js_pool_fraction = 1.0;
        cfg.queue_timeout = Duration::from_millis(500);
        let gov = MemoryGovernor::for_test(cfg, Some(1024)); // C = 1
        let held = gov.acquire(Duration::from_millis(500)).await.expect("held");
        let waiter_gov = Arc::clone(&gov);
        let waiter =
            tokio::spawn(async move { waiter_gov.acquire(Duration::from_millis(500)).await });
        while gov.stats().queued_runs != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        drop(held);
        let grant = waiter
            .await
            .expect("join")
            .expect("granted when slot frees");
        assert!(grant.queued);
        drop(grant.permit);
    }

    #[test]
    fn cgroup_parsing_handles_v2_and_v1_and_ignores_unlimited() {
        let (v2, v1) = parse_cgroup_paths("0::/\n");
        assert_eq!(v2.as_deref(), Some(""));
        assert_eq!(v1, None);
        let (v2, v1) = parse_cgroup_paths("4:memory:/docker/abc\n0::/docker/abc\n");
        assert_eq!(v2.as_deref(), Some("docker/abc"));
        assert_eq!(v1.as_deref(), Some("docker/abc"));
        let (_, v1) = parse_cgroup_paths("12:memory:/kubepods/burstable/pod1\n");
        assert_eq!(v1.as_deref(), Some("kubepods/burstable/pod1"));
        // Real files with the v1 unlimited sentinel are rejected.
        let dir = tempdir();
        let unlimited = dir.join("unlimited");
        std::fs::write(&unlimited, "9223372036854771712\n").expect("write");
        assert_eq!(read_v1_limit(unlimited.to_str().unwrap_or("")), None);
        let finite = dir.join("finite");
        std::fs::write(&finite, "1073741824\n").expect("write");
        assert_eq!(
            read_v1_limit(finite.to_str().unwrap_or("")),
            Some(1024 * 1024 * 1024)
        );
        let v2_unlimited = dir.join("v2_unlimited");
        std::fs::write(&v2_unlimited, "max\n").expect("write");
        assert_eq!(read_v2_limit(v2_unlimited.to_str().unwrap_or("")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempdir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "neo-governor-test-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);
}
