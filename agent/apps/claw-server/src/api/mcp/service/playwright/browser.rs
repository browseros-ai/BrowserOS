//! Desktop browser calls use fixed commands and parameters. Only the SDK supplies tab ids.
//! The catalog formats its own tool replies, while scripts keep the native result fields.

mod membership;

use browseros_cdp::CdpError;
use browseros_core::{BrowserProfileId, BrowserView, CoreError, TabId, WindowId};
use membership::Membership;
use neo_server::hosted::{HostError, HostOperation};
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
    fn changes_group(self) -> bool {
        matches!(
            self,
            Self::CreateTabGroup
                | Self::UpdateTabGroup
                | Self::AddToTabGroup
                | Self::RemoveFromTabGroup
                | Self::CloseTabGroup
        )
    }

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
            Self::ActiveTab => ("Browser.getActiveTab", json!({})),
            Self::ListTabGroups => ("Browser.getTabGroups", json!({})),
            Self::ListWindows => ("Browser.getWindows", json!({})),
            Self::OpenWindow => ("Browser.createWindow", json!({})),
            Self::ListProfiles => ("Browser.getProfiles", json!({})),
        })
    }
}

fn answer_error(name: &str, error: CoreError) -> HostError {
    match error {
        CoreError::Cdp(CdpError::Protocol { code: -32601, .. })
        | CoreError::NativeFeatureUnavailable { .. } => {
            HostError::unavailable(format!("{name} is unavailable in this browser"))
        }
        CoreError::FeatureWithheld { .. } => HostError::unavailable(error.to_string()),
        CoreError::Cdp(CdpError::Protocol { .. }) => {
            format!("{name} failed. Check the arguments and current browser state.").into()
        }
        _ => HostError::ambiguous(format!("The browser could not confirm {name}.")),
    }
}

pub(super) fn prepare(
    view: &BrowserView,
    name: &str,
    action: BrowserAction,
    input: Value,
    tabs: &[TabId],
) -> Result<(&'static str, Value), HostError> {
    let (command, params) = action.command(input, tabs).map_err(HostError::invalid)?;
    view.native()
        .check_raw(command, &params)
        .map_err(|error| answer_error(name, error))?;
    Ok((command, params))
}

pub(super) async fn invoke(
    state: &AppState,
    session: &Session,
    method: &Method,
    action: BrowserAction,
    input: Value,
    tabs: &[TabId],
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let (command, params) = prepare(operation.view(), method.name, action, input, tabs)?;
    let members = Membership::read(operation.view(), action, &params, tabs).await?;
    let mut reservation = operation.reserve(&members.tabs())?;
    let ownership = state.sessions.ownership();
    let convo = session.convo_id();
    // Serialize explicit group changes with the first-claim worker. A person
    // or another client can still change the membership while this call waits.
    let _guard = if action.changes_group() {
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
    if matches!(
        action,
        BrowserAction::CloseWindow | BrowserAction::CloseTabGroup
    ) {
        reservation.protect_close().await?;
    }
    members
        .revalidate(reservation.view(), action, &params, tabs)
        .await?;
    let group = params["groupId"].as_str().map(str::to_owned);
    let result = reservation
        .send(command, params)
        .await?
        .map_err(|error| answer_error(method.name, error))?;
    // Only the creation response proves which tab we opened. Never infer
    // ownership from a subsequent window census or a script-provided id.
    let created = match action {
        BrowserAction::OpenWindow => Some(&result["window"]["activeTabId"]),
        BrowserAction::OpenTabInWindow => Some(&result["tab"]["tabId"]),
        _ => None,
    };
    if let Some(id) = created {
        let tab = TabId(id.as_i64().ok_or("Missing created tab id")?);
        reservation.opened(tab)?;
        session.record_explicit_placement(&[tab]).await;
        if matches!(action, BrowserAction::OpenTabInWindow) {
            return Ok(json!({"tabId": tab}));
        }
    }
    if action.changes_group() {
        session.record_explicit_placement(tabs).await;
        if let Some(group) = group {
            ownership.forget_group_by_ref(convo, &group).await;
        }
    }
    Ok(result)
}
