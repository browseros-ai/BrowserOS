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

use tokio::sync::{Semaphore, SemaphorePermit};

use super::run_script::{PrimedRealm, build_primed_realm_blocking};

/// Hard cap on fresh realms kept ready (about 4.1 MB of QuickJS heap each, so at most ~33 MB
/// idle), however many CPUs or concurrent callers the pool sees.
const MAX_READY: usize = 8;

pub(crate) struct RealmPool {
    inner: Arc<PoolInner>,
}

struct PoolInner {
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
    /// How many fresh realms the pool tries to keep ready (or being built). Starts CPU-scaled and
    /// grows when concurrent runs ask for more than it holds, up to `MAX_READY`.
    target: usize,
    /// Runs currently holding a realm from this pool (or waiting on its pool-miss build).
    active: usize,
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
    /// A pool with nothing built yet; `warm` starts the first builds.
    #[must_use]
    pub(crate) fn new() -> Self {
        let cpus = available_cpus();
        let build_capacity = cpus.clamp(1, MAX_READY);
        Self::with_targets(
            cpus.saturating_mul(2).clamp(2, MAX_READY),
            build_capacity.saturating_sub(1).max(1),
            build_capacity,
        )
    }

    fn with_targets(target: usize, max_builders: usize, build_capacity: usize) -> Self {
        let max_builders = max_builders.clamp(1, MAX_READY);
        let build_capacity = build_capacity.clamp(1, MAX_READY);
        Self {
            inner: Arc::new(PoolInner {
                state: StdMutex::new(PoolState {
                    ready: VecDeque::new(),
                    building: 0,
                    warmed: false,
                    target: target.clamp(2, MAX_READY),
                    active: 0,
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
        if demand > state.target {
            state.target = demand.min(MAX_READY);
        }
        state.active = demand;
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
        build_under_permit(permit).await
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
        Self::with_targets(target, max_builders, max_builders)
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

/// Spawns builders until `target` realms exist or will (`ready + building` counts realms that
/// exist or are being made), bounded by `max_builders`. Each builder evaluates its realm on a
/// blocking thread and reports back to the async task that owns the pool state transition. The
/// lock is only ever held around state transitions, never across an await.
fn ensure_builders(inner: &Arc<PoolInner>, state: &mut PoolState) {
    if !state.warmed || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let target = state.target.min(MAX_READY);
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
            let result = tokio::task::spawn_blocking(build_primed_realm_blocking)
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
async fn build_under_permit(permit: SemaphorePermit<'_>) -> Result<PrimedRealm, String> {
    let result = tokio::task::spawn_blocking(build_primed_realm_blocking)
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
            if state.ready.len() < state.target.min(MAX_READY) {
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
