//! Bounded concurrency for SDK runs shared by every agent connection.
//! Waiting stays cancellable and time-bounded so callers get a typed retry hint
//! instead of an opaque gateway timeout under parallel load (#4029).

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default retry hint (milliseconds) attached to queue timeouts and run timeouts.
pub(crate) const RETRY_AFTER_MS: u64 = 1_000;

pub(crate) struct RunGate {
    permits: Arc<Semaphore>,
    max_concurrent: usize,
    queue_timeout: Duration,
    active: Arc<AtomicUsize>,
    waiters: Arc<AtomicUsize>,
    acquired_total: Arc<AtomicU64>,
    queued_total: Arc<AtomicU64>,
    queue_timeouts_total: Arc<AtomicU64>,
    cancelled_waits_total: Arc<AtomicU64>,
    queued_wait_micros_total: Arc<AtomicU64>,
}

/// Point-in-time counters for the run gate (for host metrics; never on the request path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunGateStats {
    pub max_concurrent: usize,
    pub queue_timeout_ms: u64,
    pub active: usize,
    pub waiters: usize,
    pub acquired_total: u64,
    pub queued_total: u64,
    pub queue_timeouts_total: u64,
    pub cancelled_waits_total: u64,
    pub queued_wait_micros_total: u64,
}

/// Holds one acquired run slot and counts it as active until dropped.
pub(crate) struct GatePermit {
    _permit: OwnedSemaphorePermit,
    active: Arc<AtomicUsize>,
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Counts a queued waiter until its acquire future resolves or is dropped.
struct WaiterGuard {
    waiters: Arc<AtomicUsize>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        self.waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateError {
    Cancelled,
    QueueTimeout { retry_after_ms: u64 },
}

impl RunGate {
    #[must_use]
    pub(crate) fn new(max_concurrent: usize, queue_timeout: Duration) -> Self {
        let max_concurrent = max_concurrent.max(1);
        Self {
            permits: Arc::new(Semaphore::new(max_concurrent)),
            max_concurrent,
            queue_timeout,
            active: Arc::new(AtomicUsize::new(0)),
            waiters: Arc::new(AtomicUsize::new(0)),
            acquired_total: Arc::new(AtomicU64::new(0)),
            queued_total: Arc::new(AtomicU64::new(0)),
            queue_timeouts_total: Arc::new(AtomicU64::new(0)),
            cancelled_waits_total: Arc::new(AtomicU64::new(0)),
            queued_wait_micros_total: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub(crate) fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    #[must_use]
    pub(crate) fn queue_timeout(&self) -> Duration {
        self.queue_timeout
    }

    #[must_use]
    pub(crate) fn stats(&self) -> RunGateStats {
        RunGateStats {
            max_concurrent: self.max_concurrent,
            queue_timeout_ms: u64::try_from(self.queue_timeout.as_millis()).unwrap_or(u64::MAX),
            active: self.active.load(Ordering::Acquire),
            waiters: self.waiters.load(Ordering::Acquire),
            acquired_total: self.acquired_total.load(Ordering::Relaxed),
            queued_total: self.queued_total.load(Ordering::Relaxed),
            queue_timeouts_total: self.queue_timeouts_total.load(Ordering::Relaxed),
            cancelled_waits_total: self.cancelled_waits_total.load(Ordering::Relaxed),
            queued_wait_micros_total: self.queued_wait_micros_total.load(Ordering::Relaxed),
        }
    }

    fn permit_guard(&self, permit: OwnedSemaphorePermit) -> GatePermit {
        self.active.fetch_add(1, Ordering::AcqRel);
        self.acquired_total.fetch_add(1, Ordering::Relaxed);
        GatePermit {
            _permit: permit,
            active: Arc::clone(&self.active),
        }
    }

    /// Acquires one run slot, waiting at most `queue_timeout`. The returned permit
    /// must stay alive until the run (including its after-run reconciliation) finishes.
    pub(crate) async fn acquire(
        &self,
        cancel: &CancellationToken,
    ) -> Result<GatePermit, GateError> {
        if cancel.is_cancelled() {
            self.cancelled_waits_total.fetch_add(1, Ordering::Relaxed);
            return Err(GateError::Cancelled);
        }
        if let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() {
            return Ok(self.permit_guard(permit));
        }
        self.waiters.fetch_add(1, Ordering::AcqRel);
        let _waiter = WaiterGuard {
            waiters: Arc::clone(&self.waiters),
        };
        let started = Instant::now();
        let wait = tokio::time::timeout(
            self.queue_timeout,
            Arc::clone(&self.permits).acquire_owned(),
        );
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(GateError::Cancelled),
            result = wait => match result {
                Ok(Ok(permit)) => Ok(permit),
                Ok(Err(_)) => Err(GateError::Cancelled),
                Err(_) => Err(GateError::QueueTimeout { retry_after_ms: RETRY_AFTER_MS }),
            },
        };
        match outcome {
            Ok(permit) => {
                self.queued_total.fetch_add(1, Ordering::Relaxed);
                self.queued_wait_micros_total.fetch_add(
                    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
                Ok(self.permit_guard(permit))
            }
            Err(GateError::Cancelled) => {
                self.cancelled_waits_total.fetch_add(1, Ordering::Relaxed);
                Err(GateError::Cancelled)
            }
            Err(GateError::QueueTimeout { retry_after_ms }) => {
                self.queue_timeouts_total.fetch_add(1, Ordering::Relaxed);
                Err(GateError::QueueTimeout { retry_after_ms })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queue_timeout_and_cancellation_release_waiters_without_leaking_permits()
    -> anyhow::Result<()> {
        let gate = Arc::new(RunGate::new(1, Duration::from_millis(50)));
        let held = gate
            .acquire(&CancellationToken::new())
            .await
            .map_err(|_| anyhow::anyhow!("first permit"))?;

        // A queued wait is cancellable before the timeout elapses.
        let cancelled = CancellationToken::new();
        let waiter = {
            let gate = Arc::clone(&gate);
            let cancel = cancelled.clone();
            tokio::spawn(async move { gate.acquire(&cancel).await })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        cancelled.cancel();
        let outcome = waiter.await?;
        assert!(matches!(outcome, Err(GateError::Cancelled)));

        // A queued wait that is not cancelled fails with a typed retry hint.
        let timed = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.acquire(&CancellationToken::new()).await })
        };
        let outcome = timed.await?;
        assert!(matches!(
            outcome,
            Err(GateError::QueueTimeout {
                retry_after_ms: RETRY_AFTER_MS
            })
        ));

        // Dropping the holder frees the slot for a new run.
        drop(held);
        let permit = gate
            .acquire(&CancellationToken::new())
            .await
            .map_err(|_| anyhow::anyhow!("grant after release"))?;
        drop(permit);
        let stats = gate.stats();
        assert_eq!(stats.max_concurrent, 1);
        assert_eq!(stats.queue_timeout_ms, 50);
        assert_eq!(stats.active, 0);
        assert_eq!(stats.waiters, 0);
        assert_eq!(stats.acquired_total, 2);
        assert_eq!(stats.queued_total, 0);
        assert_eq!(stats.queue_timeouts_total, 1);
        assert_eq!(stats.cancelled_waits_total, 1);
        Ok(())
    }
}
