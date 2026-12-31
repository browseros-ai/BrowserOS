//! Bounded concurrency for SDK runs shared by every agent connection.
//! Waiting stays cancellable and time-bounded so callers get a typed retry hint
//! instead of an opaque gateway timeout under parallel load (#4029).

use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default retry hint (milliseconds) attached to queue timeouts and run timeouts.
pub(crate) const RETRY_AFTER_MS: u64 = 1_000;

pub(crate) struct RunGate {
    permits: Arc<Semaphore>,
    queue_timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateError {
    Cancelled,
    QueueTimeout { retry_after_ms: u64 },
}

impl RunGate {
    #[must_use]
    pub(crate) fn new(max_concurrent: usize, queue_timeout: Duration) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_concurrent.max(1))),
            queue_timeout,
        }
    }

    /// Acquires one run slot, waiting at most `queue_timeout`. The returned permit
    /// must stay alive until the run (including its after-run reconciliation) finishes.
    pub(crate) async fn acquire(
        &self,
        cancel: &CancellationToken,
    ) -> Result<OwnedSemaphorePermit, GateError> {
        if cancel.is_cancelled() {
            return Err(GateError::Cancelled);
        }
        if let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() {
            return Ok(permit);
        }
        let wait = tokio::time::timeout(
            self.queue_timeout,
            Arc::clone(&self.permits).acquire_owned(),
        );
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(GateError::Cancelled),
            result = wait => match result {
                Ok(Ok(permit)) => Ok(permit),
                Ok(Err(_)) => Err(GateError::Cancelled),
                Err(_) => Err(GateError::QueueTimeout { retry_after_ms: RETRY_AFTER_MS }),
            },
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
        Ok(())
    }
}
