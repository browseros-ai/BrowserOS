//! Pre-warmed realms: the expensive part of a fresh QuickJS run is evaluating the web globals,
//! bootstrap and Playwright prelude (the prelude alone is ~725 KiB of JavaScript), while the
//! realm that results has not run any agent code yet. A run still gets a realm of its own —
//! never one a previous script could have touched — but it can take one prepared ahead of time,
//! and a consumed realm is replaced in the background.
//!
//! Realm setup is synchronous JavaScript work, so background builders run it on blocking threads
//! (driving rquickjs's setup futures themselves) rather than on Tokio workers. A host that warms
//! the pool keeps a CPU-scaled number of fresh realms ready (between two and eight), while a
//! burst that asks for more raises the target up to the same hard cap: idle heaps stay bounded,
//! and demand is met without putting JavaScript setup on the async worker threads.
//!
//! The pool is opportunistic: a caller never waits for a background builder. When no realm is
//! ready, `run_script_with_pool` builds one on a blocking thread rather than on its worker, while
//! the builders top up the warm target for the next run. That keeps the cold and burst paths off
//! the async workers and never stalls a request behind another realm's setup. Build concurrency is
//! capped at the CPUs available to the process (at most `MAX_READY`), with one permit reserved for
//! foreground pool-miss runs so a burst can keep every core building without queueing requests
//! behind background refills.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};

use neo_telemetry::PressureState;
use tokio::sync::{Semaphore, SemaphorePermit};

use super::run_script::{PrimedRealm, build_primed_realm_blocking};
use crate::config::MemoryConfig;

/// Hard cap on fresh realms kept ready when not configured otherwise (about 4.1 MB of QuickJS
/// heap each, so at most ~33 MB idle), however many CPUs or concurrent callers the pool sees.
const DEFAULT_MAX_READY: usize = 8;

/// The pool's configured bounds and realm heap ceiling.
#[derive(Clone, Copy, Debug)]
struct PoolConfig {
    max_ready: usize,
    min_ready: usize,
    js_memory_bytes: usize,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_ready: DEFAULT_MAX_READY,
            min_ready: 1,
            js_memory_bytes: crate::config::Defaults::JS_MEMORY_BYTES,
        }
    }
}

/// A point-in-time view of the pool for telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PoolStats {
    /// Fresh realms ready in the pool.
    pub(crate) ready: usize,
    /// Runs holding a lease.
    pub(crate) active: usize,
    /// The effective warm target under the current pressure state.
    pub(crate) target: usize,
    /// Background builders currently running.
    pub(crate) building: usize,
    /// Sum of measured QuickJS heap bytes of ready realms.
    pub(crate) ready_heap_bytes: u64,
    /// Configured hard cap.
    pub(crate) max_ready: usize,
    /// Configured minimum under pressure.
    pub(crate) min_ready: usize,
}

#[derive(Clone)]
pub(crate) struct RealmPool {
    inner: Arc<PoolInner>,
}

struct PoolInner {
    config: PoolConfig,
    state: StdMutex<PoolState>,
    /// Most background builder tasks allowed to build at once. Kept below the total build
    /// capacity when there is more than one CPU, leaving a build permit for pool-miss runs.
    max_builders: usize,
    /// The shared bound on concurrent realm builds: background builders and pool-miss runs both
    /// hold one permit while their blocking thread evaluates the realm. Sized to the available
    /// CPUs (up to `MAX_READY`) so a burst uses its cores instead of serializing realm setup.
    build_permits: Arc<Semaphore>,
}

struct PoolState {
    ready: VecDeque<PrimedRealm>,
    /// Number of background builder tasks currently running.
    building: usize,
    /// Whether the host asked for background builds. An un-warmed pool never starts builders on
    /// its own, so an inline run is not slowed by setup competing for its CPU.
    warmed: bool,
    /// How many fresh realms the pool tries to keep ready in Normal pressure. Starts CPU-scaled
    /// and grows when concurrent runs ask for more than it holds, up to `max_ready`.
    base_target: usize,
    /// The effective target under the current pressure state (never above `base_target`, except
    /// that `min_ready` may keep a floor under Pressure).
    target: usize,
    /// Runs currently holding a realm from this pool (or waiting on its pool-miss build).
    active: usize,
    /// The last pressure state applied by the governor.
    pressure: PressureState,
}

/// One run's claim on a pooled realm. Dropping it releases the active count that lets the pool
/// size itself to concurrent demand. The realm is moved out with [`RealmLease::take_realm`]
/// while the lease stays alive for the duration of the run.
pub(super) struct RealmLease {
    realm: Option<PrimedRealm>,
    inner: Arc<PoolInner>,
}

impl RealmLease {
    /// The realm this lease took, if the pool had one ready (otherwise the run builds its own).
    pub(super) fn take_realm(&mut self) -> Option<PrimedRealm> {
        self.realm.take()
    }
}

impl Drop for RealmLease {
    fn drop(&mut self) {
        let mut state = lock(&self.inner.state);
        state.active = state.active.saturating_sub(1);
    }
}

impl RealmPool {
    /// A pool with nothing built yet; `warm` starts the first builds. Uses the default bounds
    /// (8 ready, minimum 1, 128 MiB per realm).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::new_with_config(&MemoryConfig::default())
    }

    /// A pool configured by the process's memory knobs: hard ready cap, pressure floor, and the
    /// QuickJS heap ceiling each realm is built with.
    #[must_use]
    pub(crate) fn new_with_config(config: &MemoryConfig) -> Self {
        let pool_config = PoolConfig {
            max_ready: config.realm_pool_max_ready.clamp(1, 64),
            min_ready: config.realm_pool_min_ready(),
            js_memory_bytes: config.js_memory_bytes,
        };
        let cpus = available_cpus();
        let build_capacity = cpus.clamp(1, pool_config.max_ready);
        let target = cpus
            .saturating_mul(2)
            .clamp(pool_config.min_ready.max(1), pool_config.max_ready);
        Self::with_targets_for_config(
            target,
            build_capacity.saturating_sub(1).max(1),
            build_capacity,
            pool_config,
        )
    }

    fn with_targets_for_config(
        target: usize,
        max_builders: usize,
        build_capacity: usize,
        config: PoolConfig,
    ) -> Self {
        let max_ready = config.max_ready.clamp(1, 64);
        let min_ready = config.min_ready.min(max_ready);
        let config = PoolConfig {
            max_ready,
            min_ready,
            js_memory_bytes: config.js_memory_bytes,
        };
        let max_builders = max_builders.clamp(1, max_ready);
        let build_capacity = build_capacity.clamp(1, max_ready);
        let base_target = target.clamp(min_ready.max(1), max_ready);
        Self {
            inner: Arc::new(PoolInner {
                config,
                state: StdMutex::new(PoolState {
                    ready: VecDeque::new(),
                    building: 0,
                    warmed: false,
                    base_target,
                    target: base_target,
                    active: 0,
                    pressure: PressureState::Normal,
                }),
                max_builders,
                build_permits: Arc::new(Semaphore::new(build_capacity)),
            }),
        }
    }

    /// Start filling the pool to its target in the background. Call once the server has a
    /// runtime; a host that skips this runs each script in its own inline-built realm.
    pub(crate) fn warm(&self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let mut state = lock(&self.inner.state);
            state.warmed = true;
            ensure_builders(&self.inner, &mut state);
        }
    }

    /// A fresh, pre-warmed realm for one run, or `None` when none is ready (the run then builds
    /// a realm inline, which reports any engine error through its normal path). Never waits.
    #[cfg(test)]
    pub(super) fn take(&self) -> Option<PrimedRealm> {
        if tokio::runtime::Handle::try_current().is_err() {
            return None;
        }
        let mut state = lock(&self.inner.state);
        let realm = state.ready.pop_front();
        if state.warmed {
            ensure_builders(&self.inner, &mut state);
        }
        realm
    }

    /// A fresh, pre-warmed realm plus a lease that counts the run as active until dropped. A
    /// warmed pool grows its target up to `MAX_READY` when active demand passes it. A pool that
    /// is not warmed never starts builders; its runs build their own realm outside the pool.
    pub(super) fn lease(&self) -> Option<RealmLease> {
        if tokio::runtime::Handle::try_current().is_err() {
            return None;
        }
        let mut state = lock(&self.inner.state);
        if !state.warmed {
            return None;
        }
        let demand = state.active.saturating_add(1);
        if demand > state.base_target {
            state.base_target = demand.min(self.inner.config.max_ready);
        }
        state.active = demand;
        retarget(&self.inner.config, &mut state);
        let realm = state.ready.pop_front();
        ensure_builders(&self.inner, &mut state);
        Some(RealmLease {
            realm,
            inner: Arc::clone(&self.inner),
        })
    }

    /// A fresh realm for a run that found none ready: wait for one of the bounded build permits,
    /// use a realm a background builder finished while waiting if one is ready, else build one
    /// on a blocking thread. The caller's [`RealmLease`] keeps the run counted as active.
    pub(super) async fn build_for_run(&self) -> Result<PrimedRealm, String> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err("no async runtime for a realm build".to_owned());
        }
        let permit = self
            .inner
            .build_permits
            .acquire()
            .await
            .map_err(|error| format!("the realm build queue closed: {error}"))?;
        if let Some(realm) = self.take_ready_for_build() {
            drop(permit);
            return Ok(realm);
        }
        build_under_permit(permit, self.inner.config.js_memory_bytes).await
    }

    /// Pops a ready realm for a run that already holds an active lease, replenishing the pool
    /// afterward. Used after a pool-miss run waited for a build permit.
    fn take_ready_for_build(&self) -> Option<PrimedRealm> {
        let mut state = lock(&self.inner.state);
        let realm = state.ready.pop_front();
        if realm.is_some() && state.warmed {
            ensure_builders(&self.inner, &mut state);
        }
        realm
    }

    #[cfg(test)]
    pub(super) fn with_target_for_test(target: usize, max_builders: usize) -> Self {
        Self::with_targets_for_config(target, max_builders, max_builders, PoolConfig::default())
    }

    /// Applies the governor's pressure state: trims ready realms immediately (dropping their
    /// QuickJS runtimes outside the lock), suspends background builders above Normal, and
    /// restores the warm target when pressure clears.
    pub(crate) fn set_pressure(&self, pressure: PressureState) {
        let dropped = {
            let mut state = lock(&self.inner.state);
            if state.pressure == pressure {
                return;
            }
            state.pressure = pressure;
            retarget(&self.inner.config, &mut state);
            let target = state.target;
            let mut dropped = Vec::new();
            while state.ready.len() > target {
                if let Some(realm) = state.ready.pop_back() {
                    dropped.push(realm);
                }
            }
            dropped
        };
        // Free QuickJS runtimes outside the lock.
        drop(dropped);
        if pressure == PressureState::Normal {
            let mut state = lock(&self.inner.state);
            ensure_builders(&self.inner, &mut state);
        }
    }

    /// Current pool gauges for telemetry.
    pub(crate) fn stats(&self) -> PoolStats {
        let state = lock(&self.inner.state);
        let ready_heap_bytes = state
            .ready
            .iter()
            .map(|realm| realm.heap_bytes())
            .fold(0u64, u64::saturating_add);
        PoolStats {
            ready: state.ready.len(),
            active: state.active,
            target: state.target,
            building: state.building,
            ready_heap_bytes,
            max_ready: self.inner.config.max_ready,
            min_ready: self.inner.config.min_ready,
        }
    }

    /// The heap ceiling each realm is built with.
    pub(crate) fn js_memory_bytes(&self) -> usize {
        self.inner.config.js_memory_bytes
    }

    /// `(background builder limit, available build permits)`, for capacity tests.
    #[cfg(test)]
    pub(super) fn build_capacity_for_test(&self) -> (usize, usize) {
        (
            self.inner.max_builders,
            self.inner.build_permits.available_permits(),
        )
    }

    /// `(ready, building, target, active)`, for pool state tests.
    #[cfg(test)]
    pub(super) fn state_for_test(&self) -> (usize, usize, usize, usize) {
        let state = lock(&self.inner.state);
        (
            state.ready.len(),
            state.building,
            state.target,
            state.active,
        )
    }
}

fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get)
}

/// Recomputes the effective warm target from the base target and pressure state: Normal keeps
/// the base target, Watch caps it at two (or `min_ready` if higher), Pressure drops to
/// `min_ready`, and Critical drops to zero.
fn retarget(config: &PoolConfig, state: &mut PoolState) {
    let max_ready = config.max_ready;
    let target = match state.pressure {
        PressureState::Normal => state.base_target,
        PressureState::Watch => state.base_target.min(2.max(config.min_ready)),
        PressureState::Pressure => config.min_ready,
        PressureState::Critical => 0,
    };
    state.target = target.min(max_ready);
}

/// Spawns builders until `target` realms exist or will (`ready + building` counts realms that
/// exist or are being made), bounded by `max_builders`. Each builder evaluates its realm on a
/// blocking thread and reports back to the async task that owns the pool state transition. The
/// lock is only ever held around state transitions, never across an await.
fn ensure_builders(inner: &Arc<PoolInner>, state: &mut PoolState) {
    if !state.warmed
        || state.pressure != PressureState::Normal
        || tokio::runtime::Handle::try_current().is_err()
    {
        return;
    }
    let max_ready = inner.config.max_ready;
    let target = state.target.min(max_ready);
    while state.ready.len().saturating_add(state.building) < target
        && state.building < inner.max_builders
    {
        state.building += 1;
        let inner = Arc::clone(inner);
        tokio::spawn(async move {
            let permit = match Arc::clone(&inner.build_permits).acquire_owned().await {
                Ok(permit) => permit,
                Err(error) => {
                    finish_build(
                        &inner,
                        Err(format!("the realm build queue closed: {error}")),
                    );
                    return;
                }
            };
            let js_memory_bytes = inner.config.js_memory_bytes;
            let result =
                tokio::task::spawn_blocking(move || build_primed_realm_blocking(js_memory_bytes))
                    .await
                    .unwrap_or_else(|error| {
                        Err(format!("the realm builder task could not finish: {error}"))
                    });
            finish_build(&inner, result);
            drop(permit);
        });
    }
}

/// Builds one realm on a blocking thread while holding a borrow of a build permit. The permit
/// is released when this returns; a background builder holds its owned permit until after
/// `finish_build`, so a run waiting for a permit is served before the next refill starts.
async fn build_under_permit(
    permit: SemaphorePermit<'_>,
    js_memory_bytes: usize,
) -> Result<PrimedRealm, String> {
    let result = tokio::task::spawn_blocking(move || build_primed_realm_blocking(js_memory_bytes))
        .await
        .unwrap_or_else(|error| Err(format!("the realm builder task could not finish: {error}")));
    drop(permit);
    result
}

/// A builder task's completion: keep the realm if the pool still wants it, and top up any
/// remaining slots. A failed build leaves the slot empty until the next `take` or `lease` tries
/// again, so a deterministic setup failure cannot spin rebuilding in the background.
fn finish_build(inner: &Arc<PoolInner>, result: Result<PrimedRealm, String>) {
    let mut state = lock(&inner.state);
    state.building = state.building.saturating_sub(1);
    match result {
        Ok(realm) => {
            if state.ready.len() < state.target.min(inner.config.max_ready) {
                state.ready.push_back(realm);
            }
            ensure_builders(inner, &mut state);
        }
        Err(error) => {
            tracing::debug!(%error, "could not pre-warm a JavaScript realm");
        }
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
