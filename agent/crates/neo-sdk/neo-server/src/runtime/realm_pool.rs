//! Pre-warmed realms: the expensive part of a fresh QuickJS run is evaluating the web globals,
//! bootstrap and Playwright prelude (the prelude alone is ~725 KiB of JavaScript), while the
//! realm that results has not run any agent code yet. A run still gets a realm of its own —
//! never one a previous script could have touched — but it can take one prepared ahead of time,
//! and a consumed realm is replaced in the background.
//!
//! The pool is opportunistic: a caller never waits for a builder. When no realm is ready the
//! run builds its own inline, as it would without the pool, while the background builders fill
//! the warm target for the next run. That keeps the cold and burst paths as slow as before and
//! never stalls a request behind another realm's setup.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};

use super::run_script::{PrimedRealm, build_primed_realm};

/// How many unused realms the pool tries to keep ready (or being built). Two realms are enough
/// for one request to land while a consumed realm's replacement is still being evaluated, while
/// bounding the idle QuickJS heaps the pool holds.
const TARGET_READY: usize = 2;
/// At most this many realms are built at once, so a burst does not put every core on JavaScript
/// setup while a run that already has a realm is still working.
const MAX_BUILDING: usize = 2;

pub(crate) struct RealmPool {
    inner: Arc<PoolInner>,
}

struct PoolInner {
    state: StdMutex<PoolState>,
}

struct PoolState {
    ready: VecDeque<PrimedRealm>,
    /// Number of background builder tasks currently running.
    building: usize,
    /// Whether the host asked for background builds. An un-warmed pool never starts builders on
    /// its own, so an inline run is not slowed by setup competing for its CPU.
    warmed: bool,
}

impl RealmPool {
    /// A pool with nothing built yet; `warm` starts the first builds.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(PoolInner {
                state: StdMutex::new(PoolState {
                    ready: VecDeque::new(),
                    building: 0,
                    warmed: false,
                }),
            }),
        }
    }

    /// Start filling the pool to `TARGET_READY` in the background. Call once the server has a
    /// runtime; a host that skips this runs each script in its own inline-built realm.
    pub(crate) fn warm(&self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let mut state = lock(&self.inner.state);
            state.warmed = true;
            self.ensure_builders(&mut state);
        }
    }

    /// A fresh, pre-warmed realm for one run, or `None` when none is ready (the run then builds
    /// a realm inline, which reports any engine error through its normal path). Never waits.
    pub(super) fn take(&self) -> Option<PrimedRealm> {
        if tokio::runtime::Handle::try_current().is_err() {
            return None;
        }
        let mut state = lock(&self.inner.state);
        if let Some(realm) = state.ready.pop_front() {
            self.ensure_builders(&mut state);
            return Some(realm);
        }
        // After a failed build the slot is empty with nothing in flight; the next run retries
        // the background setup rather than leaving a warmed host permanently cold.
        if state.warmed && state.building == 0 {
            self.ensure_builders(&mut state);
        }
        None
    }

    /// Spawns builders until the warm target is covered (`ready + building` counts realms that
    /// exist or will). The lock is only ever held around state transitions, never across an
    /// await.
    fn ensure_builders(&self, state: &mut PoolState) {
        while state.ready.len().saturating_add(state.building) < TARGET_READY
            && state.building < MAX_BUILDING
        {
            state.building += 1;
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move {
                let result = build_primed_realm().await;
                finish_build(&inner, result);
            });
        }
    }
}

/// A builder task's completion: keep the realm if the pool still wants it, and top up any
/// remaining slots. A failed build leaves the slot empty until the next `take` tries again, so
/// a deterministic setup failure cannot spin rebuilding in the background.
fn finish_build(inner: &Arc<PoolInner>, result: Result<PrimedRealm, String>) {
    let mut state = lock(&inner.state);
    state.building -= 1;
    match result {
        Ok(realm) => {
            if state.ready.len() < TARGET_READY {
                state.ready.push_back(realm);
            }
            let pool = RealmPool {
                inner: Arc::clone(inner),
            };
            pool.ensure_builders(&mut state);
        }
        Err(error) => {
            tracing::debug!(%error, "could not pre-warm a JavaScript realm");
        }
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
