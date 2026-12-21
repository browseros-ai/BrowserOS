//! Profile targeting mode for one run's browser view.

use browseros_core::TargetBinding;

/// How a run captures its [`browseros_core::BrowserView`].
///
/// Hosted sidecar and internal maintenance runs stay [`RunTarget::Unbound`] (zero extra CDP
/// round trips). Desktop embedded `run` passes [`RunTarget::Scoped`] so unscoped runs route to
/// the browser's original `Default` profile and explicit selections bind to the chosen profile
/// or window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "hosted-run"),
    expect(
        dead_code,
        unreachable_pub,
        reason = "shared run metadata carries profile targeting only when embedded"
    )
)]
pub enum RunTarget {
    /// Unbound view over the browser session; used by hosted Neo and internal host runs.
    #[default]
    Unbound,
    /// Profile-scoped view captured once per run: `None` resolves the original `Default`
    /// profile; `Some(binding)` applies the task's saved profile or window intent.
    Scoped(Option<TargetBinding>),
}
