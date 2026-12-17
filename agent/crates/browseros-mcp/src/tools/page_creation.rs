//! Shared creation defaults for the direct script and granular tab adapters.
//! Inherited grouping is a preference; explicit grouping remains core-validated
//! intent. Neither can widen the request's captured browser scope.

use crate::framework::ToolCtx;
use browseros_core::{CoreError, TargetError, WindowId};
use serde_json::{Value, json};

/// The tab group a new page should join, and whether the caller asked for it.
pub(super) struct CreationGroup {
    pub(super) id: Option<String>,
    inherited: bool,
}

pub(super) async fn tab_group_for_creation(
    ctx: &ToolCtx,
    explicit_group: Option<String>,
    requested_window: Option<WindowId>,
) -> Result<CreationGroup, CoreError> {
    // Preserve explicit conflicts for core to reject, and preserve legacy
    // unbound grouping without adding a native lookup to that path.
    if explicit_group.is_some() {
        return Ok(CreationGroup {
            id: explicit_group,
            inherited: false,
        });
    }
    let inherited = |id: Option<String>| CreationGroup {
        id,
        inherited: true,
    };
    let Some(group) = ctx.defaults.default_tab_group_id.as_ref() else {
        return Ok(inherited(None));
    };
    let Some(scope) = ctx.browser.scope()? else {
        return Ok(inherited(Some(group.clone())));
    };
    let Some(destination) = requested_window.or(scope.placement_window) else {
        return Ok(inherited(None));
    };

    // The default group can move after capture, and an explicit destination can
    // differ from working placement. Consult its actual eligible native window
    // through the same captured view. If it does not match, leave grouping to
    // the host's destination-specific effect instead of restricting placement.
    // Core still revalidates a retained group immediately before creation.
    let result = ctx
        .browser
        .cdp("Browser.getTabGroups", json!({}), None)
        .await?;
    let compatible = result
        .get("groups")
        .and_then(Value::as_array)
        .is_some_and(|groups| {
            groups.iter().any(|candidate| {
                candidate.get("groupId").and_then(Value::as_str) == Some(group.as_str())
                    && candidate.get("windowId").and_then(Value::as_i64) == Some(destination.0)
            })
        });
    Ok(inherited(compatible.then(|| group.clone())))
}

/// Whether an open that failed on its inherited group should be retried ungrouped.
///
/// Chromium removes a group with its last tab, and the session can still hold that
/// group's id when its next page opens. The default group was only a preference, so
/// the page opens ungrouped and the host's grouping effect gives the session a fresh
/// group. A group the caller named keeps its error.
pub(super) fn retry_ungrouped(group: &CreationGroup, error: &CoreError) -> bool {
    group.inherited
        && group.id.is_some()
        && matches!(error, CoreError::Target(TargetError::GroupOutOfScope(_)))
}
