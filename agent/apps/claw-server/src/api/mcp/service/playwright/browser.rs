//! Desktop browser calls use fixed commands and parameters. Only the SDK supplies tab ids.
//! The catalog formats its own tool replies, while scripts keep the native result fields.

mod membership;
mod page_read;

use browseros_cdp::CdpError;
use browseros_core::{
    BrowserProfileId, BrowserView, CoreError, DEFAULT_PROFILE_DIRECTORY, NativeFeature,
    ProfileSelector, TabId, TargetBinding, TargetError, TargetIntent, TargetSource, TargetStatus,
    WindowId, WindowSelection,
};
use membership::Membership;
use neo_server::hosted::{HostError, HostOperation};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn decode_no_args(input: Value) -> Result<(), String> {
    let _: Option<NoArgs> = decode(input)?;
    Ok(())
}

fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SelectProfileArgs {
    name: Option<String>,
    browser_profile_id: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    window_id: Option<Option<i64>>,
    strict: Option<bool>,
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
            Self::ReadMarkdown | Self::ConsoleHistory => {
                return Err("Page reads require a page session".into());
            }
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
            Self::ActiveTab => {
                decode_no_args(input)?;
                ("Browser.getActiveTab", json!({}))
            }
            Self::ListTabGroups => {
                decode_no_args(input)?;
                ("Browser.getTabGroups", json!({}))
            }
            Self::ListWindows => {
                decode_no_args(input)?;
                ("Browser.getWindows", json!({}))
            }
            Self::OpenWindow => {
                decode_no_args(input)?;
                ("Browser.createWindow", json!({}))
            }
            Self::ListProfiles => {
                decode_no_args(input)?;
                ("Browser.getProfiles", json!({}))
            }
            Self::GetProfile | Self::ClearProfile => {
                decode_no_args(input)?;
                ("Browser.getProfiles", json!({}))
            }
            Self::SelectProfile => {
                let _: SelectProfileArgs = decode(input)?;
                ("Browser.getProfiles", json!({}))
            }
        })
    }
}

pub(super) fn answer_error(name: &str, error: CoreError) -> HostError {
    match error {
        CoreError::Cdp(CdpError::Protocol { code: -32601, .. })
        | CoreError::NativeFeatureUnavailable { .. }
        | CoreError::Target(TargetError::UnsupportedNative) => {
            HostError::unavailable(format!("{name} is unavailable in this browser"))
        }
        CoreError::FeatureWithheld { .. } => HostError::unavailable(error.to_string()),
        CoreError::Target(
            target @ (TargetError::ProfileNotFound(_)
            | TargetError::ProfileAmbiguous { .. }
            | TargetError::WindowIneligible(_)
            | TargetError::WindowOutOfScope(_)
            | TargetError::PageOutOfScope(_)
            | TargetError::GroupOutOfScope(_)
            | TargetError::NotBound),
        ) => HostError::invalid(neo_server::hosted::format_target_error(&target)),
        CoreError::Target(target) => {
            HostError::unavailable(neo_server::hosted::format_target_error(&target))
        }
        CoreError::Cdp(CdpError::Protocol { .. }) => {
            format!("{name} failed. Check the arguments and current browser state.").into()
        }
        _ => HostError::ambiguous(format!("The browser could not confirm {name}.")),
    }
}

/// Validates scoped profile admission before marking a write sent so missing Default,
/// unloaded profiles, withheld plans, and strict window pins fail with `delivery: "not_sent"`.
fn preflight_scope(name: &str, view: &BrowserView, action: BrowserAction) -> Result<(), HostError> {
    let Some(scope) = view
        .active_scope()
        .map_err(|error| answer_error(name, CoreError::Target(error)))?
    else {
        return Ok(());
    };
    if scope.context_id.is_none() && !view.needs_default_load() {
        return Err(answer_error(
            name,
            CoreError::Target(TargetError::ProfileNotLoaded(
                scope.profile.browser_profile_id.clone(),
            )),
        ));
    }
    if matches!(action, BrowserAction::OpenWindow)
        && matches!(
            scope.binding.intent.window,
            Some(WindowSelection::Pinned { .. })
        )
    {
        return Err(answer_error(
            name,
            CoreError::Target(TargetError::PinnedRestricts),
        ));
    }
    Ok(())
}

/// Validates retained saved-profile identity for window-only `selectProfile({ windowId })`
/// calls without treating a recycled native handle as a new selection.
async fn resolve_bound_intent(
    view: &BrowserView,
    binding: &TargetBinding,
    window: Option<WindowSelection>,
) -> Result<TargetIntent, CoreError> {
    let id = &binding.intent.browser_profile_id;
    let intent = view
        .resolve_intent(&ProfileSelector::Id(id.clone()), window)
        .await
        .map_err(|error| match error {
            CoreError::Target(TargetError::ProfileNotFound(_)) => {
                CoreError::Target(TargetError::ProfileGone(id.clone()))
            }
            other => other,
        })?;
    if intent.directory != binding.intent.directory {
        return Err(CoreError::Target(TargetError::ProfileGone(id.clone())));
    }
    Ok(intent)
}

async fn invoke_list_profiles(
    method: &Method,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    decode_no_args(input).map_err(HostError::invalid)?;
    let profiles = operation
        .view()
        .list_profiles()
        .await
        .map_err(|error| answer_error(method.name, error))?;
    Ok(json!({ "profiles": profiles }))
}

async fn invoke_load_profile(
    method: &Method,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let id: BrowserProfileId = decode(input).map_err(HostError::invalid)?;
    let profiles = operation
        .view()
        .list_profiles()
        .await
        .map_err(|error| answer_error(method.name, error))?;
    browseros_core::resolve_profile(&profiles, &ProfileSelector::Id(id.clone()))
        .map_err(|error| answer_error(method.name, error.into()))?;
    let reservation = operation.reserve(&[])?;
    let outcome = reservation
        .load_profile(&id)
        .await?
        .map_err(|error| answer_error(method.name, error))?;
    serde_json::to_value(outcome).map_err(|error| HostError::from(error.to_string()))
}

async fn invoke_get_profile(
    state: &AppState,
    session: &Session,
    method: &Method,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    decode_no_args(input).map_err(HostError::invalid)?;
    // Probe profile listing first so plan withholding and older natives return the same
    // unavailable error as `neo.listProfiles`.
    let _ = operation
        .view()
        .list_profiles()
        .await
        .map_err(|error| answer_error(method.name, error))?;
    let saved = state.targets.get(session.id()).await;
    let active_source = operation.view().target_source();
    let active_binding = operation.view().binding().cloned();
    // Report the frozen target this run actually executes against; label any selection changed
    // mid-run separately under `nextRun` so scripts never mistake a queued change for the active
    // view.
    if active_source == Some(TargetSource::Explicit)
        && let Some(binding) = active_binding
    {
        let status = operation.view().status(&binding).await;
        let mut reply = json!({
            "bound": true,
            "binding": binding,
            "status": status,
        });
        if saved.as_ref() != Some(&binding) {
            reply["nextRun"] = match saved {
                Some(next) => json!({ "bound": true, "binding": next }),
                None => json!({ "bound": false, "directory": DEFAULT_PROFILE_DIRECTORY }),
            };
        }
        return Ok(reply);
    }
    let status = match (active_source, active_binding.as_ref()) {
        (Some(TargetSource::Default), Some(effective)) => operation.view().status(effective).await,
        _ => TargetStatus {
            profile: None,
            windows: Vec::new(),
            placement_window_id: None,
            error: Some(operation.view().admission_error().map_or_else(
                || "the Default profile was not resolved for this call".to_owned(),
                neo_server::hosted::format_target_error,
            )),
        },
    };
    let mut reply = json!({
        "bound": false,
        "default": { "directory": DEFAULT_PROFILE_DIRECTORY, "status": status },
    });
    if let Some(next) = saved {
        reply["nextRun"] = json!({ "bound": true, "binding": next });
    }
    Ok(reply)
}

async fn invoke_select_profile(
    state: &AppState,
    session: &Session,
    method: &Method,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let args: SelectProfileArgs = decode(input).map_err(HostError::invalid)?;
    let selector = match (args.name, args.browser_profile_id) {
        (Some(name), None) => Some(ProfileSelector::Name(name)),
        (None, Some(id)) => Some(ProfileSelector::Id(BrowserProfileId(id))),
        (None, None) => None,
        (Some(_), Some(_)) => {
            return Err(HostError::invalid(
                "Invalid arguments: provide at most one of name or browserProfileId".to_owned(),
            ));
        }
    };
    if selector.is_none() && args.window_id.is_none() {
        return Err(HostError::invalid(
            "Invalid arguments: provide browserProfileId, name, or windowId".to_owned(),
        ));
    }
    if args.strict.is_some() && !matches!(args.window_id, Some(Some(_))) {
        return Err(HostError::invalid(
            "Invalid arguments: strict requires a numeric windowId".to_owned(),
        ));
    }
    operation
        .view()
        .require(NativeFeature::ProfileTargeting)
        .map_err(|error| answer_error(method.name, error))?;
    let previous = state.targets.get(session.id()).await;
    let window_selection = match args.window_id {
        Some(Some(id)) => Some(if args.strict.unwrap_or(false) {
            WindowSelection::Pinned {
                window_id: WindowId(id),
            }
        } else {
            WindowSelection::Working {
                window_id: WindowId(id),
            }
        }),
        None | Some(None) => None,
    };
    let intent = match (selector, args.window_id) {
        (Some(selector), _) => operation
            .view()
            .resolve_intent(&selector, window_selection)
            .await
            .map_err(|error| answer_error(method.name, error))?,
        (None, Some(Some(_))) => {
            let selection = window_selection.ok_or_else(|| {
                HostError::invalid("Invalid arguments: missing windowId".to_owned())
            })?;
            if let Some(binding) = &previous {
                resolve_bound_intent(operation.view(), binding, Some(selection))
                    .await
                    .map_err(|error| answer_error(method.name, error))?
            } else {
                operation
                    .view()
                    .intent_for_window(selection)
                    .await
                    .map_err(|error| answer_error(method.name, error))?
            }
        }
        (None, Some(None)) => {
            let mut intent = previous
                .as_ref()
                .ok_or_else(|| answer_error(method.name, CoreError::Target(TargetError::NotBound)))?
                .intent
                .clone();
            // Clearing a window pin must work even after the pinned window closed.
            intent.window = None;
            intent
        }
        (None, None) => {
            return Err(HostError::invalid(
                "Invalid arguments: provide browserProfileId, name, or windowId".to_owned(),
            ));
        }
    };
    let reservation = operation.reserve(&[])?;
    reservation.mark_sent()?;
    let binding = state
        .targets
        .set(session.id(), intent)
        .await
        .map_err(|error| HostError::from(error.to_string()))?;
    let mut reply = json!({ "bound": true, "binding": binding });
    if let Some(previous) = previous {
        reply["previous"] = json!(previous);
    }
    Ok(reply)
}

async fn invoke_clear_profile(
    state: &AppState,
    session: &Session,
    method: &Method,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    decode_no_args(input).map_err(HostError::invalid)?;
    // Clearing stays available even when a plan downgrade withholds ProfileTargeting so a task
    // with a saved non-Default selection can return to Default.
    if !state
        .config
        .native
        .capabilities
        .implements(NativeFeature::ProfileTargeting)
    {
        return Err(HostError::unavailable(format!(
            "{} is unavailable in this browser",
            method.name
        )));
    }
    let reservation = operation.reserve(&[])?;
    reservation.mark_sent()?;
    state
        .targets
        .clear(session.id())
        .await
        .map_err(|error| HostError::from(error.to_string()))?;
    Ok(json!({
        "bound": false,
        "directory": DEFAULT_PROFILE_DIRECTORY,
    }))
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
    match action {
        BrowserAction::ReadMarkdown | BrowserAction::ConsoleHistory => {
            return page_read::invoke(method, action, input, tabs, operation).await;
        }
        BrowserAction::ListProfiles => return invoke_list_profiles(method, input, operation).await,
        BrowserAction::LoadProfile => return invoke_load_profile(method, input, operation).await,
        BrowserAction::GetProfile => {
            return invoke_get_profile(state, session, method, input, operation).await;
        }
        BrowserAction::SelectProfile => {
            return invoke_select_profile(state, session, method, input, operation).await;
        }
        BrowserAction::ClearProfile => {
            return invoke_clear_profile(state, session, method, input, operation).await;
        }
        _ => {}
    }
    let (command, params) = prepare(operation.view(), method.name, action, input, tabs)?;
    preflight_scope(method.name, operation.view(), action)?;
    if matches!(action, BrowserAction::ActiveTab)
        && operation.view().scope().ok().flatten().is_some()
        && operation.view().placement_window().await.is_none()
    {
        return Ok(json!({ "tab": Value::Null }));
    }
    let ownership = state.sessions.ownership();
    let convo = session.convo_id();
    let (members, _guard) = Membership::begin(
        &ownership,
        convo,
        operation.view(),
        method.name,
        action,
        &params,
        tabs,
    )
    .await?;
    let mut reservation = operation.reserve(&members.tabs())?;
    if matches!(
        action,
        BrowserAction::CloseWindow | BrowserAction::CloseTabGroup
    ) {
        reservation.protect_close().await?;
    }
    members
        .revalidate(reservation.view(), method.name, action, &params, tabs)
        .await?;
    match action {
        BrowserAction::CloseWindow => {
            let window_id = params["windowId"].as_i64().ok_or_else(|| {
                HostError::unavailable(
                    "Could not verify every affected tab. Refresh the list and retry.".into(),
                )
            })?;
            reservation.check_window_close_survivor(window_id).await?;
        }
        BrowserAction::CloseTabGroup => {
            let group_id = params["groupId"].as_str().ok_or_else(|| {
                HostError::unavailable(
                    "Could not verify every affected tab. Refresh the list and retry.".into(),
                )
            })?;
            reservation.check_tab_group_close_survivor(group_id).await?;
        }
        _ => {}
    }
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
