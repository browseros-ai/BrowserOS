//! Focus emulation for input on tabs core did not create for the agent: popups, and tabs the
//! owner or another session opened (design D10, decisions.md).
//!
//! A background tab is throttled: Chromium stops hit testing and compositing there, and
//! measured on BrowserOS a click's move and press took about 5 s to be acknowledged without
//! focus emulation. Core turns emulation on for good on the tabs it opens for the agent. Any
//! other tab keeps its real focus state, so an input op leases emulation for its own length:
//!
//! ```text
//!  op starts ── acquire ── holders 0 → 1: Emulation.setFocusEmulationEnabled { true }
//!  op ends, fails or is dropped ── FocusLeaseGuard::drop ── spawned release
//!                                    holders 1 → 0: Emulation.setFocusEmulationEnabled { false }
//! ```
//!
//! The count is per tab, so overlapping ops (two clicks under `Promise.all`, whose waits are
//! not serialized) keep emulation on until the last one ends. The count and the CDP call change
//! together under one tokio mutex, so the on and off messages leave in the order the count
//! moved and a release can never turn emulation off under an op that just acquired it.

use std::collections::HashMap;
use std::sync::Arc;

use browseros_core::{CoreError, ProtocolSession, SessionId};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::Mutex;

use crate::op_scope::OpScope;
use crate::page::OpPage;
use crate::{ErrorCode, PlaywrightError};

/// One tab's focus emulation holders. Lives in the tab's `PageState`.
#[derive(Debug, Default)]
pub(crate) struct FocusLease {
    state: Mutex<LeaseState>,
}

/// Each out-of-process frame has its own focus state. Record only sessions reached
/// during input and pin them to their socket so cleanup cannot affect a new connection.
#[derive(Debug, Default)]
struct LeaseState {
    holders: u32,
    sessions: HashMap<Option<SessionId>, BorrowedRenderer>,
}

/// An interrupted enable may have reached the renderer. It still needs cleanup,
/// but another holder must retry before relying on the setting.
#[derive(Debug)]
struct BorrowedRenderer {
    cleanup: ProtocolSession,
    enabled: bool,
}

impl LeaseState {
    async fn include(&mut self, session: &ProtocolSession) -> Result<(), CoreError> {
        if self.holders == 0 {
            return Ok(());
        }
        let endpoint = session.at_connection_epoch();
        let renderer = self
            .sessions
            .entry(session.session_id().cloned())
            .or_insert_with(|| BorrowedRenderer {
                // A page can move out of the op's scope before its guard drops. Only
                // the idempotent restore may use this endpoint after that move.
                cleanup: endpoint.cancellation_endpoint(),
                enabled: false,
            });
        if renderer.enabled {
            return Ok(());
        }
        endpoint
            .send::<_, Value>(
                "Emulation.setFocusEmulationEnabled",
                json!({"enabled": true}),
            )
            .await?;
        renderer.enabled = true;
        Ok(())
    }
}

/// One op's hold on its tab's focus emulation. Dropping it releases the hold on every exit:
/// success, failure, the op's own timeout, or the host dropping the op's future.
#[must_use = "focus emulation is released when the guard drops"]
#[derive(Debug)]
pub(crate) struct FocusLeaseGuard {
    lease: Arc<FocusLease>,
}

impl FocusLease {
    /// Holds focus emulation on `session`'s tab until the guard drops; the first holder turns
    /// it on.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the count and the CDP setting change together, so on and off messages leave \
                  in the order the count moved"
    )]
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        session: &ProtocolSession,
    ) -> Result<FocusLeaseGuard, CoreError> {
        let mut state = self.state.lock().await;
        state.holders += 1;
        // Counted before the call: if the call fails, or this future is dropped while it is in
        // flight, the guard's release turns emulation off again instead of leaving it on.
        let guard = FocusLeaseGuard {
            lease: Arc::clone(self),
        };
        state.include(session).await?;
        Ok(guard)
    }

    /// An input op can discover another renderer on each retry. Serialize its
    /// acquisition with the final release, including the case where release won.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "a concurrent last release must send disable after this child's enable"
    )]
    pub(crate) async fn include_child(&self, session: &ProtocolSession) -> Result<(), CoreError> {
        self.state.lock().await.include(session).await
    }
}

/// Focus emulation for the op's length on a tab core did not create for the agent (D10):
/// without it a background tab barely hit-tests. `None` on agent tabs, which have it for good.
pub(crate) async fn lease(
    scope: &OpScope<'_>,
    page: &OpPage<'_>,
) -> Result<Option<FocusLeaseGuard>, PlaywrightError> {
    let Some(lease) = page.state().focus_lease() else {
        return Ok(None);
    };
    let root = page.root_session();
    match scope.within(lease.acquire(&root)).await {
        Ok(Ok(guard)) => Ok(Some(guard)),
        Ok(Err(error)) => Err(scope.core_error(&error)),
        Err(_expired) => Err(scope.timed_out(ErrorCode::NoMatch)),
    }
}

/// The release is spawned: it awaits the count's lock and a CDP call, which `Drop` cannot,
/// and it must run after a dropped op too. Without a runtime there is nothing left to restore.
impl Drop for FocusLeaseGuard {
    fn drop(&mut self) {
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let lease = Arc::clone(&self.lease);
        drop(runtime.spawn(release(lease)));
    }
}

#[expect(
    clippy::await_holding_invalid_type,
    reason = "the count and the CDP setting change together; see FocusLease::acquire"
)]
async fn release(lease: Arc<FocusLease>) {
    let mut state = lease.state.lock().await;
    state.holders = state.holders.saturating_sub(1);
    if state.holders == 0 {
        // Restore even if a child navigated away while the operation was in flight.
        for (_, renderer) in state.sessions.drain() {
            let _restored = renderer
                .cleanup
                .send::<_, Value>(
                    "Emulation.setFocusEmulationEnabled",
                    json!({ "enabled": false }),
                )
                .await;
        }
    }
}

#[cfg(test)]
mod tests;
