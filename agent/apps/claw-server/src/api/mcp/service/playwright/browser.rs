//! Desktop browser calls use fixed commands and parameters. Only the SDK supplies tab ids.
//! The catalog formats its own tool replies, while scripts keep the native result fields.

use browseros_cdp::CdpError;
use browseros_core::{BrowserProfileId, BrowserView, CoreError, TabId, WindowId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    AppState,
    services::{
        neo::methods::{BrowserAction, Method},
        sessions::Session,
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateGroup {
    title: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct UpdateGroup {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collapsed: Option<bool>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct History {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_results: Option<u32>,
}

fn decode<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|error| format!("Invalid arguments: {error}"))
}

impl BrowserAction {
    fn command(self, input: Value, tabs: &[TabId]) -> Result<(&'static str, Value), String> {
        Ok(match self {
            Self::CreateTabGroup => {
                let CreateGroup { title } = decode(input)?;
                (
                    "Browser.createTabGroup",
                    json!({"tabIds": tabs, "title": title}),
                )
            }
            Self::UpdateTabGroup => {
                let (id, changes): (String, UpdateGroup) = decode(input)?;
                let mut params = json!(changes);
                params["groupId"] = json!(id);
                ("Browser.updateTabGroup", params)
            }
            Self::AddToTabGroup => (
                "Browser.addTabsToGroup",
                json!({"groupId": decode::<String>(input)?, "tabIds": tabs}),
            ),
            Self::RemoveFromTabGroup => ("Browser.removeTabsFromGroup", json!({"tabIds": tabs})),
            Self::CloseTabGroup => (
                "Browser.closeTabGroup",
                json!({"groupId": decode::<String>(input)?}),
            ),
            Self::CloseWindow => (
                "Browser.closeWindow",
                json!({"windowId": decode::<WindowId>(input)?}),
            ),
            Self::OpenTabInWindow => {
                let (id, url): (WindowId, String) = decode(input)?;
                (
                    "Browser.createTab",
                    json!({"windowId": id, "url": url, "background": true}),
                )
            }
            Self::LoadProfile => (
                "Browser.loadProfile",
                json!({"browserProfileId": decode::<BrowserProfileId>(input)?}),
            ),
            Self::RecentHistory => (
                "History.getRecent",
                json!(decode::<Option<History>>(input)?.unwrap_or_default()),
            ),
            Self::FocusTab => (
                "Browser.activateTab",
                json!({"tabId": tabs.first().ok_or("Expected a Page")?}),
            ),
            Self::ActiveTab => ("Browser.getActiveTab", json!({})),
            Self::ListTabGroups => ("Browser.getTabGroups", json!({})),
            Self::ListWindows => ("Browser.getWindows", json!({})),
            Self::OpenWindow => ("Browser.createWindow", json!({})),
            Self::ListProfiles => ("Browser.getProfiles", json!({})),
        })
    }
}

pub(super) async fn invoke(
    state: &AppState,
    session: &Session,
    method: &Method,
    action: BrowserAction,
    input: Value,
    tabs: &[TabId],
) -> Result<Value, String> {
    let (command, params) = action.command(input, tabs)?;
    let ownership = state.sessions.ownership();
    let convo = session.convo_id();
    // Order explicit placements with the first-claim worker and group retirement.
    let changes_group = method.tool == "tab_groups" && method.writes;
    let _guard = if changes_group {
        Some(
            ownership
                .group_operation_lock(convo)
                .await
                .lock_owned()
                .await,
        )
    } else {
        None
    };
    let browser = state
        .browser
        .session()
        .await
        .ok_or("Browser session not connected")?;
    let view = BrowserView::unbound(browser, None).withholding(state.withheld_features());
    if matches!(
        action,
        BrowserAction::CloseWindow | BrowserAction::CloseTabGroup
    ) {
        let listing = view
            .list_pages()
            .await
            .map_err(|_| "Could not check the tabs to close")?;
        if listing.pages.iter().any(|page| {
            state.neo.is_neo_tab(page.tab_id)
                && (page.window_id.is_some_and(|id| params["windowId"] == id.0)
                    || page
                        .group_id
                        .as_ref()
                        .is_some_and(|id| params["groupId"] == *id))
        }) {
            return Err("Leave Neo's reserved blank tab and its window open.".into());
        }
    }
    let result = view
        .cdp(command, params.clone(), None)
        .await
        .map_err(|error| match error {
            CoreError::Cdp(CdpError::Protocol { code: -32601, .. })
            | CoreError::NativeFeatureUnavailable { .. } => {
                format!("{} is unavailable in this browser", method.name)
            }
            CoreError::FeatureWithheld { .. } => error.to_string(),
            _ => format!(
                "{} failed. Check the arguments and current browser state.",
                method.name
            ),
        })?;
    if matches!(action, BrowserAction::OpenTabInWindow) {
        let tab = result["tab"]["tabId"]
            .as_i64()
            .ok_or("Missing created tab id")?;
        return Ok(json!({"tabId": tab}));
    }
    if changes_group {
        session.record_explicit_placement(tabs).await;
        // Stop automatic renaming and cleanup for groups the script adopts or closes.
        if let Some(group) = params["groupId"].as_str() {
            ownership.forget_group_by_ref(convo, group).await;
        }
    }
    Ok(result)
}
