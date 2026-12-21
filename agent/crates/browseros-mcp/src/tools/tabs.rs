use crate::framework::{
    ToolCtx, ToolExecResult, ToolResult, error_result, page_json, parse_args,
    pending_dialog_result, text_result,
};
use browseros_cdp::CdpError;
use browseros_core::{CoreError, PageId, pages::NewPageOptions};
use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

// One literal behind both the description and the exported span, so the span is always
// exactly what the description says.
macro_rules! group_recovery_guidance {
    () => {
        " \
action=\"list\" reports the tab group id of every grouped page. Record yours on \
your first list of a task, before you need it. Ownership is per connection: every \
remade connection starts a new session and loses it, so list before you open \
anything on a new connection and pass that id as groupId on action=\"new\". Your \
pages then keep going to that group instead of a second one being started for the \
same task, and the tabs already in it read as yours again. If you no longer have \
the id, find it in the listing: after a reconnect your tabs read as another \
agent's, and your group is titled with your own name as <yourName>/<task>. Only \
action=\"new\" reclaims; groupId is ignored on the other actions."
    };
}

/// The description's closing sentences, on rejoining a task's tab group after a reconnect.
/// They hold for a host that keeps each task's pages in a group of its own; a host that does
/// not removes exactly this span.
pub const GROUP_RECOVERY_GUIDANCE: &str = group_recovery_guidance!();

/// The clause of the `groupId` argument's description that promises a host-made group. Kept
/// in step with the doc comment on `TabsArgs::group_id`, which schemars turns into the text.
pub const OWN_GROUP_FALLBACK: &str = "; omit it to use your own group.";

const DESCRIPTION: &str = concat!(
    "\
Manage browser tabs: list open pages (with their page ids), show the active page, \
open a new page in the background (snapshot attached), or close one. \
A new page is handed back once it has stopped changing, not merely once it has \
loaded, so do not pause afterwards to let it catch up. \
If its url cannot load, is a file download or answers with an HTTP error, the page \
still opens and the reply says so; navigate it elsewhere or close it. \
Use the returned page id with snapshot/act/navigate.",
    group_recovery_guidance!()
);
const PROFILE_NOTE: &str = "\
Listings and page operations include only normal windows of one regular profile: the \
browser_target selection, or the original Default profile (directory \"Default\") when \
none is set, whatever window is focused. OAuth/window.open popups return \
page_out_of_scope. With no selection and no Default window, tabs new opens the page in a \
new inactive Default window; with a selection and no normal window, use windows create \
after browser_profiles load.";

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum TabsAction {
    #[default]
    List,
    Active,
    New,
    Close,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TabsArgs {
    #[serde(default)]
    action: TabsAction,
    /// URL for action="new" (defaults to about:blank).
    url: Option<String>,
    /// Retired: new pages always open in the background so an agent never
    /// switches the user's tab. Still accepted, and ignored, so clients that
    /// cached the old schema do not trip `deny_unknown_fields`.
    #[serde(default, rename = "background")]
    #[schemars(skip)]
    _background: Option<bool>,
    /// Page id for action="close".
    page: Option<u32>,
    /// Tab group id for action="new". Pass the group id a previous call reported
    /// to keep continuing work in the same group; omit it to use your own group.
    #[serde(default, rename = "groupId")]
    group_id: Option<String>,
}

pub fn definition() -> crate::framework::ToolDef {
    crate::framework::ToolDef {
        feature_note: super::profile_note(PROFILE_NOTE),
        ..super::def::<TabsArgs>(
            "tabs",
            DESCRIPTION,
            Some(super::open_world_annotations()),
            handler,
        )
    }
}

/// Whether a tab group is currently open. A listing failure answers `true` so
/// a transient CDP problem never produces a misleading note.
async fn group_is_open(ctx: &ToolCtx, group_id: &str) -> bool {
    let Ok(result) = ctx
        .browser
        .cdp("Browser.getTabGroups", json!({}), None)
        .await
    else {
        return true;
    };
    result
        .get("groups")
        .and_then(Value::as_array)
        .map(|groups| {
            groups
                .iter()
                .any(|group| group.get("groupId").and_then(Value::as_str) == Some(group_id))
        })
        .unwrap_or(true)
}

/// Browser.closeTab acknowledges a request. A background beforeunload can still
/// veto it and block input across the window. Keep the page session alive until
/// inventory reconciliation confirms removal so the dialog remains actionable.
async fn close_tab(ctx: &ToolCtx, page: PageId) -> ToolExecResult<ToolResult> {
    let info = ctx.browser.page(page.clone()).await?;
    if let Some(result) = pending_dialog_result(ctx, page.clone()) {
        return Ok(result);
    }
    ctx.browser
        .cdp(
            "Browser.closeTab",
            json!({"targetId": info.target_id.as_str()}),
            None,
        )
        .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let check = ctx.browser.page_removed_after_close(&page);
        match tokio::time::timeout_at(deadline, check).await {
            Ok(Ok(true)) => {
                return Ok(text_result(
                    format!("closed page {}", page.0),
                    Some(json!({ "page": page.0 })),
                ));
            }
            // Retry only the read, never the close. Still handle dialogs between attempts.
            Ok(
                Ok(false)
                | Err(CoreError::Cdp(
                    CdpError::Protocol { .. } | CdpError::Timeout { .. } | CdpError::Transport(_),
                )),
            )
            | Err(_) => {}
            Ok(Err(err)) => return Err(err.into()),
        }
        let signals = ctx.browser.signals();
        if let Some(dialog) = signals.pending_dialog(&page) {
            if dialog.kind != "beforeunload" {
                return Ok(error_result(dialog.line(&page)));
            }
            // Cancel leaving, never consent to discarding the user's edits.
            let input = ctx.browser.input(page.clone()).await?;
            input.handle_dialog(false, None).await?;
            signals.clear_dialog(&page);
            return Ok(error_result(format!(
                "Page {} requested beforeunload confirmation. Canceled closing to preserve unsaved changes. Save or review the page before retrying.",
                page.0
            )));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(error_result(format!(
                "Could not confirm closure of page {}. Check the tab list before retrying.",
                page.0
            )));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn handler<'a>(
    raw: serde_json::Value,
    ctx: &'a ToolCtx,
    response: &'a mut crate::response::ToolResponse,
) -> BoxFuture<'a, ToolExecResult<Option<ToolResult>>> {
    Box::pin(async move {
        let args: TabsArgs = parse_args(raw)?;
        let result = match args.action {
            TabsAction::List => {
                let pages = ctx.browser.list_pages().await?.pages;
                let lines = pages.iter().map(format_page_line).collect::<Vec<_>>();
                text_result(
                    if lines.is_empty() {
                        "(no open pages)".to_string()
                    } else {
                        lines.join("\n")
                    },
                    Some(json!({
                        "pages": pages.iter().map(|page| {
                            let mut value = json!({
                                "page": page.page_id.0,
                                "url": page.url,
                                "title": page.title,
                                // The group identifies work continued after reconnect.
                                "groupId": page.group_id,
                            });
                            if let Some(profile) = &page.browser_profile_id {
                                value["browserProfileId"] = json!(profile);
                            }
                            value
                        }).collect::<Vec<_>>()
                    })),
                )
            }
            TabsAction::Active => {
                let Some(page) = ctx.browser.active_page().await? else {
                    return Ok(Some(error_result("tabs active: no active page found.")));
                };
                text_result(
                    format!("Active page: {}", format_page_line(&page)),
                    Some(json!({ "action": "active", "page": page_json(&page) })),
                )
            }
            TabsAction::New => {
                let group =
                    super::page_creation::tab_group_for_creation(ctx, args.group_id.clone(), None)
                        .await?;
                let url = args.url.as_deref().unwrap_or("about:blank");
                let options = |tab_group_id| NewPageOptions {
                    // Never foreground: focus decisions belong to the user
                    // (cockpit Watch), not to the agent.
                    background: Some(true),
                    window_id: None,
                    browser_context_id: None,
                    tab_group_id,
                };
                let opened = match ctx.browser.open_page(url, options(group.id.clone())).await {
                    Err(error) if super::page_creation::retry_ungrouped(&group, &error) => {
                        ctx.browser.open_page(url, options(None)).await?
                    }
                    opened => opened?,
                };
                let page = opened.page;
                // A mistyped or half-remembered group id used to be silently
                // ignored, which produced the very outcome the group argument
                // exists to avoid: the page continues in the session's own
                // group while the agent believes it rejoined an earlier one.
                // The unbound legacy path keeps its advisory. A bound view has
                // already rejected an out-of-scope/mismatched group before creation.
                if let Some(requested) = args.group_id.as_deref()
                    && !group_is_open(ctx, requested).await
                {
                    // The note says only what was NOT done. Where the page goes
                    // instead is the host's decision, made after this response:
                    // a grouping host moves it to the session's group, others
                    // leave it ungrouped.
                    response.text(format!(
                        "note: tab group {requested} is not open, so page {} was not added to it. List tab groups to find the id you meant.",
                        page.page_id.0
                    ));
                }
                // Claw-server hooks key ownership/grouping off this "page" field, so the result
                // stays a success whatever the load did: the tab is open either way.
                let mut data = json!({ "page": page.page_id.0 });
                let mut opened_line = format!("opened page {}", page.page_id.0);
                match opened.load {
                    Some(Ok(outcome)) if outcome.download => {
                        opened_line.push_str(&format!(
                            ". {url} is a file, so the browser downloaded it; the page stayed on about:blank."
                        ));
                        data["download"] = json!(true);
                    }
                    Some(Ok(outcome)) => {
                        if let Some(status) = outcome.status {
                            if status >= 400 {
                                opened_line.push_str(&format!(" (HTTP {status})"));
                            }
                            data["status"] = json!(status);
                        }
                    }
                    Some(Err(error)) => {
                        opened_line.push_str(&format!(
                            ". {error}. The tab stays open; navigate it or close it."
                        ));
                        data["loadError"] = json!(error.to_string());
                    }
                    None => {}
                }
                response.text(opened_line);
                response.data(data);
                response.include_snapshot(page.page_id.0);
                return Ok(None);
            }
            TabsAction::Close => {
                let Some(page) = args.page else {
                    return Ok(Some(error_result("tabs close: page is required.")));
                };
                close_tab(ctx, PageId(page)).await?
            }
        };
        Ok(Some(result))
    })
}

fn format_page_line(page: &browseros_core::pages::PageInfo) -> String {
    if page.title.is_empty() {
        format!("[{}] {}", page.page_id.0, page.url)
    } else {
        format!("[{}] {} ({})", page.page_id.0, page.url, page.title)
    }
}

#[cfg(test)]
mod tests {
    use super::{DESCRIPTION, TabsAction, TabsArgs};
    use serde_json::json;

    /// An agent that no longer holds the id has only the listing to find it in,
    /// and after a reconnect its own tabs read as another agent's. Both halves
    /// have to be stated or the reclaim is undiscoverable from this tool alone.
    #[test]
    fn the_description_says_how_to_find_a_group_id_you_no_longer_have() {
        assert!(DESCRIPTION.contains("list before you open"));
        assert!(DESCRIPTION.contains("<yourName>/<task>"));
        assert!(DESCRIPTION.contains("read as another"));
    }

    /// Hosts remove the exported spans by exact match, so each must still be in the text it
    /// claims to come from.
    #[test]
    fn the_exported_group_spans_are_in_the_text_they_name() -> anyhow::Result<()> {
        assert!(DESCRIPTION.ends_with(super::GROUP_RECOVERY_GUIDANCE));
        let schema = serde_json::to_value(super::definition().input_schema)?;
        let group_id = schema["properties"]["groupId"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(group_id.ends_with(super::OWN_GROUP_FALLBACK), "{group_id}");
        Ok(())
    }

    #[test]
    fn retired_background_field_is_accepted_and_ignored() -> anyhow::Result<()> {
        // Clients that cached the old schema still send it; it must not trip
        // `deny_unknown_fields`, and it must not influence the tab's focus.
        let args: TabsArgs =
            serde_json::from_value(json!({ "action": "new", "background": false }))?;
        assert!(matches!(args.action, TabsAction::New));
        assert_eq!(args._background, Some(false));
        Ok(())
    }

    #[test]
    fn a_group_id_is_accepted_on_new_and_defaults_to_none() -> anyhow::Result<()> {
        let named: TabsArgs =
            serde_json::from_value(json!({ "action": "new", "groupId": "ABC123" }))?;
        assert_eq!(named.group_id.as_deref(), Some("ABC123"));
        let plain: TabsArgs = serde_json::from_value(json!({ "action": "new" }))?;
        assert_eq!(plain.group_id, None);
        Ok(())
    }

    #[test]
    fn unknown_fields_are_still_rejected() {
        let result = serde_json::from_value::<TabsArgs>(json!({ "action": "new", "hidden": true }));
        assert!(result.is_err_and(|error| error.to_string().contains("hidden")));
    }
}
