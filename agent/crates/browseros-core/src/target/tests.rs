//! Stateful native adapter tests exercise the public view, including mutations and retained
//! capabilities. This is Rust admission proof; real Chromium acceptance belongs to integration.
use super::*;
use crate::{
    Browser, CdpConnection, TargetId,
    input::ClickOptions,
    pages::{PageManager, PageManagerHooks},
};
use browseros_cdp::TargetedEvents;
use futures_util::future::BoxFuture;
use std::{
    collections::VecDeque,
    error::Error,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

type TestResult = Result<(), Box<dyn Error>>;
#[derive(Clone, Debug)]
struct Call {
    method: String,
    params: Value,
    session: Option<SessionId>,
}
struct Fixture {
    profiles: Vec<Value>,
    windows: Vec<Value>,
    tabs: Vec<Value>,
    groups: Vec<Value>,
    calls: Vec<Call>,
    missing_profiles: bool,
    replace_on_attach: VecDeque<String>,
    context_after_send: Option<String>,
    move_on_window_read: Option<(usize, i64, i64)>,
    move_group_on_tab_read: Option<(usize, i64)>,
    epoch_after_profiles: bool,
    fail_load: bool,
    /// What `Page.navigate` answers, for a load that fails or downloads.
    navigate_reply: Option<Value>,
    /// Reconciles the newest tab onto this target as soon as something attaches to it: the
    /// window between creating a tab and navigating it.
    replace_newest_on_attach: Option<String>,
    /// Chromium removes a group with its last tab; this drops the named group as a tab is
    /// created, after the group was checked but before the new tab joins it.
    drop_group_on_create: Option<String>,
    /// Drops the named group as `Browser.addTabsToGroup` arrives, after its admission check,
    /// so the join fails with Chromium's plain error.
    drop_group_on_join: Option<String>,
    /// Fails every tab read once a tab is created, so the creation reply cannot be checked.
    fail_tab_reads_after_create: bool,
    tab_reads_failing: bool,
}
struct Native {
    state: Mutex<Fixture>,
    epoch: AtomicU64,
    events: broadcast::Sender<Arc<CdpEvent>>,
    targeted: TargetedEvents,
    attach_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    attach_started: tokio::sync::Notify,
    detach_done: tokio::sync::Notify,
    navigation_sent: tokio::sync::Notify,
    dispatch_hold: Mutex<Option<(String, Arc<tokio::sync::Notify>)>>,
    dispatch_started: tokio::sync::Notify,
    creation_read_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    group_read_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    group_read_started: tokio::sync::Notify,
}
fn profile(id: &str, loaded: bool) -> Value {
    let mut value = json!({"browserProfileId":id,"name":id,"directory":format!("directory-{id}"),"loaded":loaded});
    if loaded {
        value["browserContextId"] = json!(format!("live-{id}"));
    }
    value
}
fn window(id: i64, profile: &str, kind: &str, active: bool) -> Value {
    json!({"windowId":id,"windowType":kind,"bounds":{},"isActive":active,"isVisible":true,"tabCount":1,
        "browserContextId":"legacy-directory-not-a-context","browserProfileId":profile,"liveBrowserContextId":format!("live-{profile}")})
}
fn tab(id: i64, window: i64, profile: &str) -> Value {
    json!({"tabId":id,"targetId":format!("target-{id}"),"windowId":window,"url":format!("https://{profile}.test/{id}"),"title":profile,
        "isActive":true,"isLoading":false,"loadProgress":1.0,"isPinned":false,"isHidden":false,
        "browserContextId":"legacy-directory-not-a-context","browserProfileId":profile,"liveBrowserContextId":format!("live-{profile}")})
}
impl Native {
    fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(32);
        let mut grouped = tab(1, 11, "eng");
        grouped["groupId"] = json!("eng-group");
        Arc::new(Self {
            epoch: AtomicU64::new(1),
            events,
            targeted: TargetedEvents::default(),
            attach_hold: Mutex::new(None),
            attach_started: tokio::sync::Notify::new(),
            detach_done: tokio::sync::Notify::new(),
            navigation_sent: tokio::sync::Notify::new(),
            dispatch_hold: Mutex::new(None),
            dispatch_started: tokio::sync::Notify::new(),
            creation_read_hold: Mutex::new(None),
            group_read_hold: Mutex::new(None),
            group_read_started: tokio::sync::Notify::new(),
            state: Mutex::new(Fixture {
                profiles: vec![
                    profile("eng", true),
                    profile("sales", true),
                    profile("closed", false),
                ],
                windows: vec![
                    window(11, "eng", "normal", false),
                    window(12, "eng", "normal", false),
                    window(13, "eng", "popup", true),
                    window(20, "sales", "normal", true),
                ],
                tabs: vec![
                    grouped,
                    tab(2, 12, "eng"),
                    tab(3, 13, "eng"),
                    tab(4, 20, "sales"),
                ],
                groups: vec![
                    json!({"groupId":"eng-group","windowId":11,"title":"eng","color":"blue","collapsed":false,"tabIds":[1]}),
                ],
                calls: Vec::new(),
                missing_profiles: false,
                replace_on_attach: VecDeque::new(),
                context_after_send: None,
                move_on_window_read: None,
                move_group_on_tab_read: None,
                epoch_after_profiles: false,
                fail_load: false,
                navigate_reply: None,
                replace_newest_on_attach: None,
                drop_group_on_create: None,
                drop_group_on_join: None,
                fail_tab_reads_after_create: false,
                tab_reads_failing: false,
            }),
        })
    }
    /// Offers `event` to its method's targeted subscribers and broadcasts it only when none
    /// took it, as `CdpClient` does. Fails when the broadcast is needed and no one reads it.
    fn emit(&self, event: CdpEvent) -> Result<(), broadcast::error::SendError<Arc<CdpEvent>>> {
        if let Some(event) = self.targeted.deliver(event) {
            self.events.send(Arc::new(event))?;
        }
        Ok(())
    }
    fn lock(&self) -> MutexGuard<'_, Fixture> {
        self.state
            .lock()
            .unwrap_or_else(|err| panic!("fixture poisoned: {err}"))
    }
    fn calls(&self, method: &str) -> Vec<Call> {
        self.lock()
            .calls
            .iter()
            .filter(|call| call.method == method)
            .cloned()
            .collect()
    }
    fn reply(
        &self,
        expected_epoch: Option<u64>,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CdpError> {
        let mut state = self.lock();
        // This lock also owns fixture reconnect publication. Pauses occur before the lock,
        // so the final epoch check and mutation recording model the real CDP sink boundary.
        if let Some(expected) = expected_epoch {
            let actual = self.epoch.load(Ordering::SeqCst);
            if expected != actual {
                return Err(CdpError::ConnectionEpochChanged { expected, actual });
            }
        }
        state.calls.push(Call {
            method: method.into(),
            params: params.clone(),
            session: session.cloned(),
        });
        // The real native resolver rejects dual selectors (-32602), even when they identify
        // the same tab. A permissive OR lookup hid invalid bound-facade close/move requests.
        if matches!(
            method,
            "Browser.getTabInfo"
                | "Browser.closeTab"
                | "Browser.activateTab"
                | "Browser.showTab"
                | "Browser.moveTab"
        ) && params.get("targetId").is_some() == params.get("tabId").is_some()
        {
            return Err(CdpError::Protocol {
                code: -32602,
                message: if params.get("targetId").is_some() {
                    "Specify either targetId or tabId, not both"
                } else {
                    "Either targetId or tabId must be specified"
                }
                .into(),
            });
        }
        let result = match method {
            "Browser.getProfiles" if state.missing_profiles => {
                return Err(CdpError::Protocol {
                    code: -32601,
                    message: "method not found".into(),
                });
            }
            "Browser.getProfiles" => json!({"profiles":state.profiles}),
            "Browser.getWindows" => json!({"windows":state.windows}),
            "Browser.getTabs" => {
                if state.tab_reads_failing {
                    return Err(CdpError::SessionGone);
                }
                json!({"tabs":state.tabs.iter().filter(|tab|params.get("windowId").is_none_or(|id|*id == tab["windowId"])).collect::<Vec<_>>()})
            }
            "Browser.getTabGroups" => json!({"groups":state.groups}),
            "Browser.getTabInfo" => {
                if state.tab_reads_failing {
                    return Err(CdpError::SessionGone);
                }
                json!({"tab":state.tabs.iter().find(|tab|params.get("tabId").is_some_and(|id|*id == tab["tabId"]) || params.get("targetId").is_some_and(|id|*id == tab["targetId"])).ok_or(CdpError::SessionGone)?})
            }
            "Browser.getActiveTab" => {
                if state.tab_reads_failing {
                    return Err(CdpError::SessionGone);
                }
                json!({"tab":state.tabs.iter().find(|tab|params.get("windowId").is_none_or(|id|*id == tab["windowId"]))})
            }
            "Browser.loadProfile" if state.fail_load => {
                return Err(CdpError::Protocol {
                    code: -32000,
                    message: "profile could not be loaded".into(),
                });
            }
            "Browser.loadProfile" => {
                let saved = state
                    .profiles
                    .iter_mut()
                    .find(|profile| profile["browserProfileId"] == params["browserProfileId"])
                    .ok_or(CdpError::SessionGone)?;
                let loaded = saved["loaded"] == false;
                saved["loaded"] = json!(true);
                saved["browserContextId"] = json!(format!(
                    "live-{}",
                    params["browserProfileId"].as_str().unwrap_or_default()
                ));
                json!({"profile":saved,"loaded":loaded})
            }
            "Passwords.getContext" | "Payments.getContext" => json!({"context":{
                "browserProfileId":"eng","origin":"https://eng.test","documentId":"fixture-document"}}),
            "Passwords.cancelOperation" | "Payments.cancelOperation" => json!({}),
            "Passwords.listCredentials" => {
                let owner = params["browserContextId"]
                    .as_str()
                    .and_then(|context| context.strip_prefix("live-"))
                    .ok_or(CdpError::SessionGone)?;
                json!({"result":{"browserProfileId":owner,"credentials":[],"total":0}})
            }
            "Payments.listCards" => {
                let owner = params["browserContextId"]
                    .as_str()
                    .and_then(|context| context.strip_prefix("live-"))
                    .ok_or(CdpError::SessionGone)?;
                json!({"result":{"browserProfileId":owner,"cards":[]}})
            }
            "Browser.createWindow" => {
                let id = state
                    .windows
                    .iter()
                    .filter_map(|window| window["windowId"].as_i64())
                    .max()
                    .unwrap_or_default()
                    + 1;
                let profile = params["browserContextId"]
                    .as_str()
                    .and_then(|id| id.strip_prefix("live-"))
                    .unwrap_or("sales");
                let created = window(id, profile, "normal", false);
                state.windows.push(created.clone());
                // Like the native, a window created with a URL opens it as its first tab.
                if let Some(url) = params["url"].as_str() {
                    let tab_id = state
                        .tabs
                        .iter()
                        .filter_map(|tab| tab["tabId"].as_i64())
                        .max()
                        .unwrap_or_default()
                        + 1;
                    let mut first = tab(tab_id, id, profile);
                    first["url"] = json!(url);
                    state.tabs.push(first);
                }
                json!({"window":created})
            }
            "Browser.createTab" => {
                let window = params["windowId"].as_i64().unwrap_or(20);
                let owner = state
                    .windows
                    .iter()
                    .find(|candidate| candidate["windowId"] == window)
                    .and_then(|window| window["browserProfileId"].as_str())
                    .unwrap_or("sales");
                if params
                    .get("browserContextId")
                    .is_some_and(|context| *context != json!(format!("live-{owner}")))
                {
                    return Err(CdpError::Protocol {
                        code: -32000,
                        message: "window/context mismatch".into(),
                    });
                }
                let id = state
                    .tabs
                    .iter()
                    .filter_map(|tab| tab["tabId"].as_i64())
                    .max()
                    .unwrap_or_default()
                    + 1;
                let mut created = tab(id, window, owner);
                // The native opens a default page when no URL is given.
                created["url"] = params
                    .get("url")
                    .cloned()
                    .unwrap_or_else(|| json!("about:blank"));
                state.tabs.push(created.clone());
                if let Some(gone) = state.drop_group_on_create.clone() {
                    state
                        .groups
                        .retain(|group| group["groupId"] != gone.as_str());
                    for tab in &mut state.tabs {
                        if tab["groupId"] == gone.as_str()
                            && let Some(fields) = tab.as_object_mut()
                        {
                            fields.remove("groupId");
                        }
                    }
                }
                if state.fail_tab_reads_after_create {
                    state.tab_reads_failing = true;
                }
                json!({"tab":created})
            }
            "Browser.moveTab" => {
                let found = state
                    .tabs
                    .iter_mut()
                    .find(|tab| {
                        params.get("tabId").is_some_and(|id| *id == tab["tabId"])
                            || params
                                .get("targetId")
                                .is_some_and(|id| *id == tab["targetId"])
                    })
                    .ok_or(CdpError::SessionGone)?;
                found["windowId"] = params["windowId"].clone();
                json!({"tab":found})
            }
            "Browser.closeWindow" => {
                state
                    .windows
                    .retain(|window| window["windowId"] != params["windowId"]);
                json!({})
            }
            "Target.closeTarget" => {
                state
                    .tabs
                    .retain(|tab| tab["targetId"] != params["targetId"]);
                json!({"success":true})
            }
            "Browser.closeTab" => {
                state.tabs.retain(|tab| {
                    tab["targetId"] != params["targetId"] && tab["tabId"] != params["tabId"]
                });
                json!({})
            }
            "Browser.addTabsToGroup" => {
                if let Some(gone) = state.drop_group_on_join.clone() {
                    state
                        .groups
                        .retain(|group| group["groupId"] != gone.as_str());
                    return Err(CdpError::Protocol {
                        code: -32000,
                        message: "Tab group not found".into(),
                    });
                }
                let index = state
                    .groups
                    .iter()
                    .position(|group| group["groupId"] == params["groupId"])
                    .ok_or(CdpError::SessionGone)?;
                let ids = params["tabIds"].as_array().ok_or(CdpError::SessionGone)?;
                let window = state.groups[index]["windowId"].clone();
                // BrowserHandler::AddTabsToGroup rejects cross-window tabs before calling
                // AddToExistingGroup. It does not relocate even same-profile tabs.
                if ids.iter().any(|id| {
                    !state
                        .tabs
                        .iter()
                        .any(|tab| tab["tabId"] == *id && tab["windowId"] == window)
                }) {
                    return Err(CdpError::Protocol {
                        code: -32602,
                        message: "Tabs must be in the same window as the group".into(),
                    });
                }
                for tab in &mut state.tabs {
                    if ids.contains(&tab["tabId"]) {
                        tab["groupId"] = params["groupId"].clone();
                    }
                }
                let members = state.groups[index]["tabIds"]
                    .as_array_mut()
                    .ok_or(CdpError::SessionGone)?;
                for id in ids {
                    if !members.contains(id) {
                        members.push(id.clone());
                    }
                }
                json!({"group":state.groups[index]})
            }
            "Browser.moveTabGroup" => {
                let index = state
                    .groups
                    .iter()
                    .position(|group| group["groupId"] == params["groupId"])
                    .ok_or(CdpError::SessionGone)?;
                let ids = state.groups[index]["tabIds"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                state.groups[index]["windowId"] = params["windowId"].clone();
                for tab in &mut state.tabs {
                    if ids.contains(&tab["tabId"]) {
                        tab["windowId"] = params["windowId"].clone();
                    }
                }
                json!({"group":state.groups[index]})
            }
            "Target.attachToTarget" => {
                if let Some(target) = state.replace_on_attach.pop_front() {
                    state.tabs[0]["targetId"] = json!(target);
                }
                let newest = state
                    .tabs
                    .iter()
                    .max_by_key(|tab| tab["tabId"].as_i64())
                    .map(|tab| tab["targetId"].clone());
                if newest.as_ref() == Some(&params["targetId"])
                    && let Some(replacement) = state.replace_newest_on_attach.take()
                    && let Some(tab) = state
                        .tabs
                        .iter_mut()
                        .find(|tab| tab["targetId"] == params["targetId"])
                {
                    tab["targetId"] = json!(replacement);
                }
                json!({"sessionId":format!("session-{}",params["targetId"].as_str().unwrap_or_default())})
            }
            "Target.getTargets" => {
                let mut targets = state.tabs.iter().map(|tab|json!({"targetId":tab["targetId"],"type":"page","title":tab["title"],"url":tab["url"],"attached":false,"browserContextId":tab["liveBrowserContextId"]})).collect::<Vec<_>>();
                for id in ["eng", "sales"] {
                    targets.push(json!({"targetId":format!("worker-{id}"),"type":"service_worker","url":"chrome-extension://synthetic/worker.js","browserContextId":format!("live-{id}")}));
                }
                json!({"targetInfos":targets})
            }
            "Target.getTargetInfo" => {
                json!({"targetInfo":{"targetId":params["targetId"],"type":"service_worker","url":"chrome-extension://synthetic/worker.js","browserContextId":"live-eng"}})
            }
            "Page.navigate" => {
                let reply = state
                    .navigate_reply
                    .clone()
                    .unwrap_or_else(|| json!({"frameId":"frame","loaderId":"loader"}));
                // A committed navigation changes the tab's URL, as the browser then reports it.
                let committed = reply.get("errorText").is_none() && reply["isDownload"] != true;
                if committed
                    && let Some(target) =
                        session.and_then(|id| id.as_str().strip_prefix("session-"))
                    && let Some(tab) = state.tabs.iter_mut().find(|tab| tab["targetId"] == target)
                {
                    tab["url"] = params["url"].clone();
                }
                reply
            }
            "Runtime.evaluate" => {
                if params["expression"] == "document.readyState" {
                    json!({"result":{"value":"complete"}})
                } else {
                    json!({"result":{"value":session.map(SessionId::as_str).unwrap_or("root")}})
                }
            }
            "Storage.getCookies"
            | "Storage.setCookies"
            | "Storage.clearCookies"
            | "History.search"
            | "History.getRecent"
            | "History.deleteUrl"
            | "History.deleteRange"
            | "Browser.setPermission"
            | "Browser.grantPermissions"
            | "Browser.resetPermissions"
            | "Browser.setDownloadBehavior" => json!({"routedContext":params["browserContextId"]}),
            _ => json!({}),
        };
        if method == "Browser.getWindows"
            && let Some((remaining, tab_id, destination)) = state.move_on_window_read.take()
        {
            if remaining == 1 {
                if let Some(tab) = state.tabs.iter_mut().find(|tab| tab["tabId"] == tab_id) {
                    tab["windowId"] = json!(destination);
                }
            } else {
                state.move_on_window_read = Some((remaining - 1, tab_id, destination));
            }
        }
        if method == "Browser.getTabInfo"
            && let Some((remaining, destination)) = state.move_group_on_tab_read.take()
        {
            if remaining == 1 {
                state.groups[0]["windowId"] = json!(destination);
                for tab in &mut state.tabs {
                    if tab["groupId"] == "eng-group" {
                        tab["windowId"] = json!(destination);
                    }
                }
            } else {
                state.move_group_on_tab_read = Some((remaining - 1, destination));
            }
        }
        if !matches!(
            method,
            "Browser.getProfiles"
                | "Browser.getWindows"
                | "Browser.getTabs"
                | "Browser.getTabInfo"
                | "Browser.getTabGroups"
        ) && let Some(context) = state.context_after_send.take()
        {
            state.profiles[0]["browserContextId"] = json!(context);
        }
        Ok(result)
    }

    fn reconnect(&self) {
        let _state = self.lock();
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    async fn dispatch(
        &self,
        expected: Option<u64>,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CdpError> {
        // Group admission can read existing tabs before creation. This separate one-shot
        // boundary pauses only the first read after the native create reply has been emitted.
        let creation_hold = if method == "Browser.getTabInfo"
            && self
                .lock()
                .calls
                .iter()
                .any(|call| call.method == "Browser.createTab")
        {
            self.creation_read_hold
                .lock()
                .unwrap_or_else(|err| panic!("fixture poisoned: {err}"))
                .take()
        } else {
            None
        };
        if let Some(hold) = creation_hold {
            self.dispatch_started.notify_one();
            hold.notified().await;
        }
        let hold = self
            .dispatch_hold
            .lock()
            .unwrap_or_else(|err| panic!("fixture poisoned: {err}"))
            .as_ref()
            .filter(|(held_method, _)| held_method == method)
            .map(|(_, hold)| hold.clone());
        if let Some(hold) = hold {
            self.dispatch_started.notify_one();
            hold.notified().await;
        }
        let worker_attach = method == "Target.attachToTarget"
            && params["targetId"]
                .as_str()
                .is_some_and(|id| id.starts_with("worker-"));
        let result = self.reply(expected, method, params, session);
        if method == "Browser.getProfiles" {
            let invalidate_epoch = std::mem::take(&mut self.lock().epoch_after_profiles);
            if invalidate_epoch {
                self.reconnect();
            }
        }
        if worker_attach {
            let hold = self
                .attach_hold
                .lock()
                .unwrap_or_else(|err| panic!("fixture poisoned: {err}"))
                .clone();
            if let Some(hold) = hold {
                self.attach_started.notify_one();
                hold.notified().await;
            }
        }
        if method == "Browser.getTabGroups" {
            let hold = self
                .group_read_hold
                .lock()
                .unwrap_or_else(|err| panic!("fixture poisoned: {err}"))
                .clone();
            if let Some(hold) = hold {
                self.group_read_started.notify_one();
                hold.notified().await;
            }
        }
        if method == "Target.detachFromTarget" {
            self.detach_done.notify_one();
        }
        if method == "Page.navigate" {
            self.navigation_sent.notify_one();
        }
        result
    }
}

#[tokio::test]
async fn show_tab_validates_destination_and_never_uses_global_focus() -> TestResult {
    let native = Native::new();
    let view = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    for destination in [12, 13, 20] {
        let error = view
            .cdp(
                "Browser.showTab",
                json!({"tabId":1,"windowId":destination}),
                None,
            )
            .await;
        assert!(matches!(
            error,
            Err(CoreError::Target(TargetError::WindowOutOfScope(_)))
        ));
    }
    assert!(native.calls("Browser.showTab").is_empty());
    view.cdp("Browser.showTab", json!({"tabId":1}), None)
        .await?;
    let calls = native.calls("Browser.showTab");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].params["windowId"], 11);
    assert_eq!(calls[0].params["targetId"], "target-1");
    Ok(())
}

#[tokio::test]
async fn tab_drag_during_scope_lookups_is_rejected_before_close_dispatch() -> TestResult {
    let native = Native::new();
    let view = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    // Drag after the page was admitted, while the final profile/window lookup is in flight.
    // A scope-only recheck misses this: the pin still exists, but the tab is no longer inside it.
    native.lock().move_on_window_read = Some((3, 1, 12));
    let error = view.cdp("Browser.closeTab", json!({"tabId":1}), None).await;
    assert!(matches!(
        error,
        Err(CoreError::Target(TargetError::PageOutOfScope(_)))
    ));
    assert!(native.calls("Browser.closeTab").is_empty());
    assert!(
        native
            .lock()
            .tabs
            .iter()
            .any(|tab| tab["tabId"] == 1 && tab["windowId"] == 12)
    );
    Ok(())
}
impl CdpConnection for Native {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(self.dispatch(None, method, params, session))
    }
    fn send_raw_json<'a>(
        &'a self,
        method: &'a str,
        params: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async move {
            let value = self
                .send(method, serde_json::from_str(params)?, session)
                .await?;
            Ok(serde_json::to_string(&value)?)
        })
    }
    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.events.subscribe()
    }
    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.targeted.subscribe(method)
    }
    fn send_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(self.dispatch(Some(expected_epoch), method, params, session))
    }
    fn send_raw_json_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async move {
            let value = self
                .dispatch(
                    Some(expected_epoch),
                    method,
                    serde_json::from_str(params)?,
                    session,
                )
                .await?;
            Ok(serde_json::to_string(&value)?)
        })
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn connection_epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }
}
fn binding(window: Option<WindowSelection>) -> TargetBinding {
    TargetBinding {
        intent: TargetIntent {
            browser_profile_id: BrowserProfileId("eng".into()),
            directory: "directory-eng".into(),
            name: "eng".into(),
            window,
        },
        revision: 1,
    }
}
async fn view(native: Arc<Native>, window: Option<WindowSelection>) -> BrowserView {
    BrowserView::capture(
        BrowserSession::new_with_native(
            native,
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(binding(window)),
        None,
    )
    .await
}
async fn page_id(view: &BrowserView, tab: i64) -> Result<PageId, CoreError> {
    view.session
        .pages
        .list()
        .await?
        .into_iter()
        .find(|page| page.tab_id.0 == tab)
        .map(|page| page.page_id)
        .ok_or_else(|| CoreError::Message("fixture page missing".into()))
}
fn code(error: CoreError, expected: &str) {
    assert!(error.to_string().starts_with(expected), "{error}");
}
fn native_version(raw: &str) -> NativeCapabilities {
    NativeCapabilities::from_browseros_version(Some(raw))
}
/// The first native release with profile targeting; fixtures that model the #2908 bundle use it.
fn current_native() -> NativeCapabilities {
    native_version("0.51.1.3")
}
async fn view_on(
    native: Arc<Native>,
    caps: NativeCapabilities,
    window: Option<WindowSelection>,
) -> BrowserView {
    BrowserView::capture(
        BrowserSession::new_with_native(native, crate::BrowserSessionHooks::default(), caps),
        Some(binding(window)),
        None,
    )
    .await
}

#[tokio::test]
async fn normal_window_projection_preserves_global_inventory_and_raw_sidecar() -> TestResult {
    let native = Native::new();
    let scoped = view(native, None).await;
    let listing = scoped.list_pages().await?;
    assert_eq!(listing.pages.len(), 2);
    assert_eq!(listing.hidden, 2);
    assert_eq!(listing.live_page_ids.len(), 4);
    assert_eq!(
        scoped.session.pages.known_page_ids().await,
        listing.live_page_ids
    );
    assert!(
        listing
            .pages
            .iter()
            .all(
                |page| page.browser_profile_id.as_ref() == Some(&BrowserProfileId("eng".into()))
                    && page.live_browser_context_id.as_ref()
                        == Some(&BrowserContextId("live-eng".into()))
            )
    );
    assert_eq!(
        scoped
            .list_windows()
            .await?
            .iter()
            .map(|window| window.window_id)
            .collect::<Vec<_>>(),
        vec![11, 12]
    );
    Ok(())
}
#[tokio::test]
async fn focus_and_working_window_are_placement_while_pin_is_restriction() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    assert_eq!(
        scoped.scope()?.and_then(|scope| scope.placement_window),
        Some(WindowId(12))
    );
    assert_eq!(
        scoped.active_page().await?.and_then(|page| page.window_id),
        Some(WindowId(12))
    );
    let working = view(
        native.clone(),
        Some(WindowSelection::Working {
            window_id: WindowId(11),
        }),
    )
    .await;
    assert_eq!(working.list_pages().await?.pages.len(), 2);
    let created = working
        .new_page("https://created.test", NewPageOptions::default())
        .await?;
    assert_eq!(created.window_id, Some(WindowId(11)));
    let sent = native.calls("Browser.createTab");
    assert_eq!(sent[0].params["browserContextId"], "live-eng");
    assert_eq!(sent[0].params["background"], true);
    let pinned = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    assert!(
        pinned
            .list_pages()
            .await?
            .pages
            .iter()
            .all(|page| page.window_id == Some(WindowId(11)))
    );
    code(
        pinned
            .create_window()
            .await
            .err()
            .ok_or("creation unexpectedly admitted")?,
        "pinned_window_restricts",
    );
    Ok(())
}
#[tokio::test]
async fn agent_created_names_only_tabs_core_opened() -> TestResult {
    let scoped = view(Native::new(), None).await;
    let adopted = page_id(&scoped, 2).await?;
    let opened = scoped
        .new_page("about:blank", NewPageOptions::default())
        .await?
        .page_id;
    assert!(
        scoped.is_agent_created(&opened).await,
        "core registered this tab from its own create reply"
    );
    assert!(
        !scoped.is_agent_created(&adopted).await,
        "a tab found in the browser's list is adopted, not created"
    );
    Ok(())
}
#[tokio::test]
async fn legacy_or_missing_metadata_never_admits_and_popup_ids_fail_before_mutation() -> TestResult
{
    let native = Native::new();
    native.lock().windows[1]
        .as_object_mut()
        .ok_or("window missing")?
        .remove("liveBrowserContextId");
    native.lock().tabs[0]
        .as_object_mut()
        .ok_or("tab missing")?
        .remove("browserProfileId");
    let scoped = view(native.clone(), None).await;
    assert!(scoped.list_pages().await?.pages.is_empty());
    let popup = page_id(&scoped, 3).await?;
    code(
        scoped
            .close_page(popup)
            .await
            .err()
            .ok_or("popup admitted")?,
        "page_out_of_scope",
    );
    code(
        scoped
            .close_window(WindowId(20))
            .await
            .err()
            .ok_or("foreign window admitted")?,
        "window_out_of_scope",
    );
    assert!(
        native.calls("Browser.closeTab").is_empty()
            && native.calls("Browser.closeWindow").is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn bound_agent_popup_commands_keep_session_admission_and_independent_input() -> TestResult {
    let native = Native::new();
    let scoped = view_on(Arc::clone(&native), native_version("0.54.0.1"), None).await;
    let page = scoped.page_session(page_id(&scoped, 1).await?).await?;
    let agent = page
        .session
        .clone()
        .with_agent_popup_policy(scoped.native());
    let method = "Runtime.evaluate";
    let mut expected = Vec::new();
    for params in [
        json!({"expression":"1","userGesture":true}),
        json!({"expression":"1","userGesture":false}),
        json!({"expression":"1"}),
    ] {
        agent.send_value(method, params.clone()).await?;
        agent.send_decoded::<_, Value>(method, &params).await?;
        page.session.send_value(method, params.clone()).await?;

        let mut marked = params.clone();
        marked["browserosBackgroundPopup"] = json!(true);
        expected.extend([marked.clone(), marked, params]);
    }
    let sent: Vec<_> = native
        .calls(method)
        .into_iter()
        .map(|call| call.params)
        .collect();
    assert_eq!(
        sent, expected,
        "both agent sends preserve the exact gesture and leave the independent handle alone"
    );
    Ok(())
}

#[tokio::test]
async fn bound_agent_popup_parameter_cannot_override_a_host_refusal() -> TestResult {
    let native = Native::new();
    let capable = view_on(Arc::clone(&native), native_version("0.54.0.1"), None).await;
    let scoped =
        capable.withholding(crate::WithheldFeatures::none().with(NativeFeature::BackgroundPopups));
    let page = scoped.page_session(page_id(&scoped, 1).await?).await?;
    let agent = page
        .session
        .clone()
        .with_agent_popup_policy(scoped.native());
    let method = "Runtime.evaluate";
    for session in [&page.session, &agent] {
        let params = json!({"expression":"1","browserosBackgroundPopup":true});
        assert!(
            matches!(
                session.send_value(method, params).await,
                Err(CoreError::FeatureWithheld {
                    feature: NativeFeature::BackgroundPopups
                })
            ),
            "neither handle can override a host refusal by supplying its own parameter"
        );
    }
    assert!(native.calls(method).is_empty(), "refusal precedes dispatch");
    let ordinary = json!({"expression":"1","userGesture":false});
    agent.send_value(method, ordinary.clone()).await?;
    let calls = native.calls(method);
    assert_eq!(
        calls.len(),
        1,
        "withholding the option still allows ordinary evaluation"
    );
    assert_eq!(
        calls[0].params, ordinary,
        "the host withheld the popup option"
    );
    Ok(())
}

#[tokio::test]
async fn bound_agent_popup_raw_cdp_admits_only_the_five_supported_commands() -> TestResult {
    let native = Native::new();
    let scoped = view_on(Arc::clone(&native), native_version("0.54.0.1"), None).await;
    let page = scoped.page_session(page_id(&scoped, 1).await?).await?;
    let session = Some(&page.session_id);
    for (method, mut params) in [
        ("Runtime.evaluate", json!({"expression":"1"})),
        (
            "Runtime.callFunctionOn",
            json!({"functionDeclaration":"function(){}"}),
        ),
        ("Input.dispatchKeyEvent", json!({"type":"keyUp"})),
        (
            "Input.dispatchMouseEvent",
            json!({"type":"mouseReleased","x":1,"y":2}),
        ),
        ("Input.insertText", json!({"text":"a"})),
    ] {
        // This tests the bound protocol's wire format. The neo.cdp dispatcher
        // test covers who adds the field to an agent's request.
        params["browserosBackgroundPopup"] = json!(true);
        scoped.cdp(method, params.clone(), session).await?;
        params["browserContextId"] = json!("live-sales");
        code(
            scoped
                .cdp(method, params, session)
                .await
                .err()
                .ok_or("foreign parameter admitted")?,
            "target_scope_unsupported",
        );
        let calls = native.calls(method);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].params["browserosBackgroundPopup"], true);
    }
    code(
        scoped
            .cdp(
                "Runtime.enable",
                json!({"browserosBackgroundPopup":true}),
                session,
            )
            .await
            .err()
            .ok_or("unrelated command admitted")?,
        "target_scope_unsupported",
    );
    Ok(())
}

#[tokio::test]
async fn profile_root_methods_route_only_genuine_context_and_page_raw_is_explicit() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    for method in [
        "History.search",
        "History.getRecent",
        "History.deleteUrl",
        "History.deleteRange",
        "Storage.getCookies",
        "Storage.setCookies",
        "Storage.clearCookies",
        "Browser.setPermission",
        "Browser.grantPermissions",
        "Browser.resetPermissions",
        "Browser.setDownloadBehavior",
    ] {
        let result = scoped.cdp(method, json!({}), None).await?;
        assert_eq!(result["routedContext"], "live-eng");
    }
    code(
        scoped
            .cdp(
                "Storage.getCookies",
                json!({"browserContextId":"live-sales"}),
                None,
            )
            .await
            .err()
            .ok_or("conflict admitted")?,
        "target_scope_unsupported",
    );
    let page = page_id(&scoped, 1).await?;
    let session = scoped.page_session(page.clone()).await?;
    assert!(
        session
            .session
            .send_value("Runtime.evaluate", json!({"expression":"1"}))
            .await?["result"]["value"]
            .as_str()
            .is_some_and(|value| value.contains("target-1"))
    );
    for method in [
        "History.getRecent",
        "Storage.getCookies",
        "Browser.close",
        "Target.attachToTarget",
        "Runtime.unknownFutureOperation",
        "Emulation.setGeolocationOverride",
    ] {
        code(
            session
                .session
                .send_value(method, json!({}))
                .await
                .err()
                .ok_or("global/unknown page method admitted")?,
            "target_scope_unsupported",
        );
    }
    code(
        scoped
            .cdp_json_for_page(
                page,
                "Runtime.evaluate",
                "{\"expression\":\"1\",\"browserContextId\":\"live-sales\"}",
            )
            .await
            .err()
            .ok_or("page context override admitted")?,
        "target_scope_unsupported",
    );
    code(
        scoped
            .cdp(
                "Runtime.evaluate",
                json!({}),
                Some(&SessionId::from("unknown")),
            )
            .await
            .err()
            .ok_or("foreign session admitted")?,
        "target_scope_unsupported",
    );
    Ok(())
}
#[tokio::test]
async fn raw_discovery_projects_actual_page_ownership_and_excludes_workers() -> TestResult {
    let scoped = view(
        Native::new(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    let targets = scoped.cdp("Target.getTargets", json!({}), None).await?;
    assert_eq!(
        targets["targetInfos"]
            .as_array()
            .ok_or("targets missing")?
            .len(),
        1
    );
    assert_eq!(targets["targetInfos"][0]["targetId"], "target-1");
    assert_eq!(
        scoped.cdp("Browser.getTabs", json!({}), None).await?["tabs"]
            .as_array()
            .ok_or("tabs missing")?
            .len(),
        1
    );
    Ok(())
}
#[tokio::test]
async fn group_move_validates_destination_and_members_before_dispatch() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    code(
        scoped
            .cdp(
                "Browser.moveTabGroup",
                json!({"groupId":"eng-group","windowId":20}),
                None,
            )
            .await
            .err()
            .ok_or("foreign destination admitted")?,
        "window_out_of_scope",
    );
    assert!(native.calls("Browser.moveTabGroup").is_empty());
    let result = scoped
        .cdp(
            "Browser.moveTabGroup",
            json!({"groupId":"eng-group","windowId":12}),
            None,
        )
        .await?;
    assert_eq!(result["group"]["windowId"], 12);
    assert_eq!(native.calls("Browser.moveTabGroup").len(), 1);
    code(
        scoped
            .new_page(
                "about:blank",
                NewPageOptions {
                    window_id: Some(WindowId(11)),
                    tab_group_id: Some("eng-group".into()),
                    ..NewPageOptions::default()
                },
            )
            .await
            .err()
            .ok_or("wrong-window group admitted")?,
        "group_out_of_scope",
    );
    assert!(native.calls("Browser.createTab").is_empty());
    Ok(())
}
#[tokio::test]
async fn retained_sessions_observer_input_and_navigation_fail_after_move_or_replacement()
-> TestResult {
    let native = Native::new();
    let scoped = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    let page = page_id(&scoped, 1).await?;
    let session = scoped.page_session(page.clone()).await?;
    let observer = scoped.observe(page.clone()).await?;
    let input = scoped.input(page.clone()).await?;
    let nav = scoped.nav(page).await?;
    native.lock().tabs[0]["windowId"] = json!(12);
    code(
        session
            .session
            .send_value("Runtime.evaluate", json!({}))
            .await
            .err()
            .ok_or("retained session admitted")?,
        "page_out_of_scope",
    );
    code(
        observer
            .snapshot()
            .await
            .err()
            .ok_or("retained observer admitted")?,
        "page_out_of_scope",
    );
    code(
        input
            .click_at(1.0, 2.0, ClickOptions::default())
            .await
            .err()
            .ok_or("retained input admitted")?,
        "page_out_of_scope",
    );
    code(
        nav.reload().await.err().ok_or("retained nav admitted")?,
        "page_out_of_scope",
    );
    assert!(
        native.calls("Runtime.evaluate").is_empty()
            && native.calls("Input.dispatchMouseEvent").is_empty()
            && native.calls("Page.reload").is_empty()
    );
    native.lock().tabs[0]["windowId"] = json!(11);
    native.lock().tabs[0]["targetId"] = json!("replacement");
    code(
        session
            .session
            .send_value("Runtime.evaluate", json!({}))
            .await
            .err()
            .ok_or("replacement adopted")?,
        "page_target_changed",
    );
    Ok(())
}
#[tokio::test]
async fn context_replacement_and_epoch_changes_never_refresh_a_capture() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let page = page_id(&scoped, 1).await?;
    let retained = scoped.page_session(page).await?;
    native.lock().profiles[0]["browserContextId"] = json!("replacement-context");
    code(
        retained
            .session
            .send_value("Runtime.evaluate", json!({}))
            .await
            .err()
            .ok_or("new context adopted")?,
        "profile_gone",
    );
    native.lock().profiles[0]["browserContextId"] = json!("live-eng");
    native.epoch.store(2, Ordering::SeqCst);
    code(
        scoped.list_pages().await.err().ok_or("new epoch adopted")?,
        "profile_gone",
    );
    assert!(native.calls("Runtime.evaluate").is_empty());
    Ok(())
}
#[tokio::test]
async fn closed_strict_pin_fails_but_management_status_and_selection_recover() -> TestResult {
    let native = Native::new();
    let scoped = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    scoped.close_window(WindowId(11)).await?;
    code(
        scoped
            .list_pages()
            .await
            .err()
            .ok_or("closed pin admitted")?,
        "pinned_window_closed",
    );
    assert!(
        scoped
            .status(&binding(Some(WindowSelection::Pinned {
                window_id: WindowId(11)
            })))
            .await
            .error
            .is_some_and(|error| error.starts_with("pinned_window_closed"))
    );
    assert_eq!(scoped.list_profiles().await?.len(), 3);
    let intent = scoped
        .resolve_intent(&ProfileSelector::Name("eng".into()), None)
        .await?;
    assert_eq!(intent.browser_profile_id, BrowserProfileId("eng".into()));
    Ok(())
}
#[tokio::test]
async fn closed_working_window_does_not_redirect_an_existing_capture() -> TestResult {
    let native = Native::new();
    let selected = Some(WindowSelection::Working {
        window_id: WindowId(11),
    });
    let scoped = view(native.clone(), selected).await;
    native
        .lock()
        .windows
        .retain(|window| window["windowId"] != 11);
    code(
        scoped
            .new_page("about:blank", NewPageOptions::default())
            .await
            .err()
            .ok_or("placement redirected")?,
        "window_out_of_scope",
    );
    assert_eq!(
        view(native, selected)
            .await
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(WindowId(12))
    );
    Ok(())
}
#[tokio::test]
async fn unloaded_capture_can_load_but_only_a_new_capture_can_execute() -> TestResult {
    let native = Native::new();
    native.lock().profiles[0] = profile("eng", false);
    native
        .lock()
        .windows
        .retain(|window| window["browserProfileId"] != "eng");
    let scoped = view(native.clone(), None).await;
    code(
        scoped
            .cdp("Storage.getCookies", json!({}), None)
            .await
            .err()
            .ok_or("unloaded context admitted")?,
        "profile_not_loaded",
    );
    assert!(
        scoped
            .load_profile(&BrowserProfileId("eng".into()))
            .await?
            .loaded
    );
    code(
        scoped
            .cdp("Storage.getCookies", json!({}), None)
            .await
            .err()
            .ok_or("in-run load admitted cookie read")?,
        "profile_not_loaded",
    );
    let captured = scoped.scope()?.ok_or("bound scope missing")?;
    assert!(!captured.profile.loaded);
    assert!(captured.context_id.is_none());
    assert!(native.calls("Storage.getCookies").is_empty());
    code(
        scoped
            .create_window()
            .await
            .err()
            .ok_or("old unloaded capture refreshed")?,
        "profile_not_loaded",
    );
    let loaded = view(native.clone(), None).await;
    assert_eq!(
        loaded.cdp("Storage.getCookies", json!({}), None).await?["routedContext"],
        "live-eng"
    );
    code(
        loaded
            .new_page("about:blank", NewPageOptions::default())
            .await
            .err()
            .ok_or("window implicitly created")?,
        "no_profile_window",
    );
    assert!(native.calls("Browser.createWindow").is_empty());
    let window = loaded.create_window().await?;
    assert!(!window.is_active);
    code(
        loaded
            .new_page("about:blank", NewPageOptions::default())
            .await
            .err()
            .ok_or("placement refreshed mid-call")?,
        "no_profile_window",
    );
    assert_eq!(
        view(native, None)
            .await
            .new_page("about:blank", NewPageOptions::default())
            .await?
            .window_id,
        Some(WindowId(window.window_id))
    );
    Ok(())
}

#[tokio::test]
async fn unloaded_capture_prioritizes_missing_identity_and_epoch_over_not_loaded() -> TestResult {
    for invalidation in [
        "missing",
        "directory",
        "epoch_before",
        "epoch_during_catalog",
    ] {
        let native = Native::new();
        native.lock().profiles[0] = profile("eng", false);
        let scoped = view(native.clone(), None).await;
        scoped.load_profile(&BrowserProfileId("eng".into())).await?;
        match invalidation {
            "missing" => native
                .lock()
                .profiles
                .retain(|profile| profile["browserProfileId"] != "eng"),
            "directory" => native.lock().profiles[0]["directory"] = json!("reused-directory"),
            "epoch_before" => native.epoch.store(2, Ordering::SeqCst),
            // The catalog still returns this saved identity, but the awaited reply belongs
            // to a new connection. That invalidation must outrank the unloaded capture.
            "epoch_during_catalog" => native.lock().epoch_after_profiles = true,
            _ => unreachable!(),
        }
        let result = scoped.cdp("Storage.getCookies", json!({}), None).await;
        assert!(
            matches!(result, Err(CoreError::Target(TargetError::ProfileGone(id))) if id == BrowserProfileId("eng".into())),
            "{invalidation}"
        );
        assert!(
            native.calls("Storage.getCookies").is_empty(),
            "{invalidation}"
        );
        assert!(
            scoped
                .scope()?
                .ok_or("bound scope missing")?
                .context_id
                .is_none()
        );
    }
    Ok(())
}
#[tokio::test]
async fn facade_rebind_only_changes_later_calls_and_old_view_keeps_genuine_context() -> TestResult {
    let native = Native::new();
    let browser = Browser::new_with_native(native.clone(), current_native());
    browser.set_target(Some(binding(None))).await;
    let old = browser.view().await;
    let mut next = binding(None);
    next.intent.browser_profile_id = BrowserProfileId("sales".into());
    next.intent.directory = "directory-sales".into();
    next.intent.name = "sales".into();
    next.revision = 2;
    browser.set_target(Some(next)).await;
    assert_eq!(
        old.cdp("Storage.getCookies", json!({}), None).await?["routedContext"],
        "live-eng"
    );
    assert_eq!(
        browser
            .view()
            .await
            .cdp("Storage.getCookies", json!({}), None)
            .await?["routedContext"],
        "live-sales"
    );
    assert_eq!(browser.list_pages().await?.len(), 1);
    let page = browser
        .new_page("https://sales.test/new", NewPageOptions::default())
        .await?;
    assert_eq!(
        browser.get_page_session(page).await?.target_id,
        TargetId("target-5".into())
    );
    Ok(())
}
#[tokio::test]
async fn extension_adapter_returns_values_without_other_context_or_session_escape() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    assert_eq!(
        scoped.evaluate_extension_workers("1").await?,
        vec![json!("session-worker-eng")]
    );
    let attached = native.calls("Target.attachToTarget");
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].params["targetId"], "worker-eng");
    assert_eq!(native.calls("Target.detachFromTarget").len(), 1);
    assert!(native.calls("Runtime.evaluate").iter().all(|call| {
        call.session
            .as_ref()
            .is_some_and(|id| id.as_str() == "session-worker-eng")
    }));
    Ok(())
}
#[tokio::test]
async fn method_specific_target_creation_translates_placement_and_rejects_unsupported_modes()
-> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    for params in [
        json!({"url":"about:blank","hidden":true}),
        json!({"url":"about:blank","forTab":true}),
        json!({"url":"about:blank","width":800}),
    ] {
        code(
            scoped
                .cdp("Target.createTarget", params, None)
                .await
                .err()
                .ok_or("unsupported mode admitted")?,
            "target_scope_unsupported",
        );
    }
    assert!(native.calls("Browser.createTab").is_empty());
    let created = scoped
        .cdp(
            "Target.createTarget",
            json!({"url":"https://raw.test"}),
            None,
        )
        .await?;
    assert_eq!(created["targetId"], "target-5");
    assert!(native.calls("Target.createTarget").is_empty());
    assert_eq!(native.calls("Browser.createTab")[0].params["windowId"], 12);
    Ok(())
}
/// Records the incarnation and attachment boundary visible to a caller's acquisition hook.
#[derive(Clone)]
struct AdmissionObservation {
    page: PageInfo,
    attachments: usize,
}

/// A caller may refuse a native target without taking ownership of Core's scope policy.
struct SessionAdmissionProbe {
    native: Arc<Native>,
    rejected: Option<TargetId>,
    seen: Mutex<Vec<AdmissionObservation>>,
}
impl SessionAdmissionProbe {
    fn new(native: Arc<Native>, rejected: Option<TargetId>) -> Self {
        Self {
            native,
            rejected,
            seen: Mutex::new(Vec::new()),
        }
    }
    fn observations(&self) -> Vec<AdmissionObservation> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
impl PageAdmission for SessionAdmissionProbe {
    fn admit(&self, fresh: &PageInfo) -> Result<(), CoreError> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(AdmissionObservation {
                page: fresh.clone(),
                attachments: self.native.calls("Target.attachToTarget").len(),
            });
        if self.rejected.as_ref() == Some(&fresh.target_id) {
            return Err(CoreError::Message("additional admission refused".into()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn additional_page_admission_sees_the_target_replaced_during_acquisition() -> TestResult {
    for bound in [false, true] {
        let native = Native::new();
        let captured = view(native.clone(), None).await;
        let view = if bound {
            captured
        } else {
            BrowserView::unbound(captured.session.clone(), None)
        };
        let page = page_id(&view, 1).await?;
        let probe = Arc::new(SessionAdmissionProbe::new(
            native.clone(),
            Some(TargetId("replacement-b".into())),
        ));
        let release = Arc::new(tokio::sync::Notify::new());
        *native
            .dispatch_hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(("Browser.getTabInfo".into(), release.clone()));
        let caller_probe = probe.clone();
        let acquire = tokio::spawn(async move {
            view.page_session_admitted(page, caller_probe.as_ref())
                .await
        });
        // Hold the acquisition's fresh read after the reusable ID previously named A.
        tokio::time::timeout(Duration::from_secs(30), native.dispatch_started.notified()).await?;
        native.lock().tabs[0]["targetId"] = json!("replacement-b");
        *native
            .dispatch_hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(30), acquire).await??;
        assert!(
            matches!(result, Err(CoreError::Message(message)) if message == "additional admission refused"),
            "bound={bound}"
        );
        let seen = probe.observations();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].page.target_id.as_str(), "replacement-b");
        assert_eq!(seen[0].attachments, 0);
        assert!(native.calls("Target.attachToTarget").is_empty());
        assert!(native.calls("Page.enable").is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn additional_page_admission_refuses_before_attachment_and_domain_setup() -> TestResult {
    for bound in [false, true] {
        let native = Native::new();
        native.lock().tabs[0]["targetId"] = json!("refused-target");
        let captured = view(native.clone(), None).await;
        let view = if bound {
            captured
        } else {
            BrowserView::unbound(captured.session.clone(), None)
        };
        let page = page_id(&view, 1).await?;
        let probe =
            SessionAdmissionProbe::new(native.clone(), Some(TargetId("refused-target".into())));
        let result = view.page_session_admitted(page.clone(), &probe).await;
        assert!(
            matches!(result, Err(CoreError::Message(message)) if message == "additional admission refused")
        );
        assert_eq!(probe.observations().len(), 1);
        if bound {
            let probe = SessionAdmissionProbe::new(native.clone(), None);
            {
                let mut state = native.lock();
                state.tabs[0]["windowId"] = json!(20);
                state.tabs[0]["browserProfileId"] = json!("sales");
                state.tabs[0]["liveBrowserContextId"] = json!("live-sales");
            }
            assert!(view.page_session_admitted(page, &probe).await.is_err());
            assert!(
                probe.observations().is_empty(),
                "Core refuses its foreign page before exposing it to the caller's hook"
            );
        }
        for method in [
            "Target.attachToTarget",
            "Page.enable",
            "DOM.enable",
            "Runtime.enable",
            "Network.enable",
        ] {
            assert!(native.calls(method).is_empty(), "bound={bound}: {method}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn additional_page_admission_allows_a_created_target_to_move_within_its_scope() -> TestResult
{
    for bound in [false, true] {
        let native = Native::new();
        let captured = view(native.clone(), None).await;
        let view = if bound {
            captured
        } else {
            BrowserView::unbound(captured.session.clone(), None)
        };
        let created = view
            .new_page(
                "about:blank",
                NewPageOptions {
                    window_id: Some(WindowId(11)),
                    ..NewPageOptions::default()
                },
            )
            .await?;
        {
            let mut state = native.lock();
            let tab = state
                .tabs
                .iter_mut()
                .find(|tab| tab["tabId"] == created.tab_id.0)
                .ok_or("created fixture tab missing")?;
            tab["windowId"] = json!(12);
        }
        let probe = SessionAdmissionProbe::new(native.clone(), None);
        let before = native.calls("Target.attachToTarget").len();
        let session = view.page_session_admitted(created.page_id, &probe).await?;
        assert_eq!(session.target_id, created.target_id);
        let seen = probe.observations();
        assert_eq!(seen.len(), 2, "checks bracket native attachment");
        for observation in &seen {
            assert_eq!(observation.page.target_id, created.target_id);
            assert_eq!(observation.page.window_id, Some(WindowId(12)));
        }
        assert_eq!(seen[0].attachments, before);
        assert_eq!(seen[1].attachments, before + 1);
        if bound {
            assert!(
                session
                    .session
                    .send_value("Browser.closeWindow", json!({"windowId":12}))
                    .await
                    .is_err(),
                "the new path retains Core's per-protocol policy"
            );
            assert!(native.calls("Browser.closeWindow").is_empty());
            native.reconnect();
            assert!(
                session
                    .session
                    .send_value("Runtime.evaluate", json!({"expression":"1"}))
                    .await
                    .is_err(),
                "the returned session retains the captured epoch"
            );
            assert!(native.calls("Runtime.evaluate").is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn admission_retries_one_target_replacement_and_rejects_a_second() -> TestResult {
    struct Permit;
    impl PageAdmission for Permit {
        fn admit(&self, _: &PageInfo) -> Result<(), CoreError> {
            Ok(())
        }
    }
    let native = Native::new();
    let manager = PageManager::new(native.clone(), PageManagerHooks::default());
    let page = manager.list().await?[0].page_id.clone();
    native
        .lock()
        .replace_on_attach
        .push_back("replacement-once".into());
    assert_eq!(
        manager
            .get_session_admitted(page.clone(), &Permit)
            .await?
            .target_id
            .as_str(),
        "replacement-once"
    );
    native.lock().replace_on_attach =
        VecDeque::from(["replacement-twice".into(), "replacement-third".into()]);
    // Drop the old attachment so both subsequent target changes occur while admission attaches.
    manager
        .detach_session(&SessionId::from("session-replacement-once"))
        .await;
    code(
        manager
            .get_session_admitted(page, &Permit)
            .await
            .err()
            .ok_or("second replacement admitted")?,
        "page_target_changed",
    );
    Ok(())
}
#[tokio::test]
async fn missing_profile_method_on_a_capable_identity_fails_closed_while_unbound_raw_is_unchanged()
-> TestResult {
    // A version mismatch (identity says capable, native lacks the method) keeps today's
    // native_missing backstop; it is not a substitute for the version gate.
    let native = Native::new();
    native.lock().missing_profiles = true;
    let scoped = view(native.clone(), None).await;
    assert_eq!(
        scoped.admission_error(),
        Some(&TargetError::UnsupportedNative)
    );
    let unbound = BrowserView::unbound(scoped.session.clone(), None);
    assert_eq!(
        unbound
            .cdp("Unknown.futureMethod", json!({"unchanged":true}), None)
            .await?,
        json!({})
    );
    assert_eq!(
        native.calls("Unknown.futureMethod")[0].params,
        json!({"unchanged":true})
    );
    Ok(())
}
#[tokio::test]
async fn post_dispatch_context_replacement_does_not_publish_a_redirected_result() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    native.lock().context_after_send = Some("replacement-after-send".into());
    code(
        scoped
            .cdp("Storage.getCookies", json!({}), None)
            .await
            .err()
            .ok_or("changed context result published")?,
        "profile_gone",
    );
    assert_eq!(
        native.calls("Storage.getCookies")[0].params["browserContextId"],
        "live-eng"
    );
    Ok(())
}
#[test]
fn exact_selector_ambiguity_and_saved_directory_guard_are_distinct() -> TestResult {
    let first: BrowserProfileInfo = decode(profile("eng", true))?;
    let mut second = first.clone();
    second.browser_profile_id = BrowserProfileId("other".into());
    second.directory = "other-directory".into();
    assert!(
        matches!(crate::resolve_profile(&[first.clone(),second],&ProfileSelector::Name("eng".into())),Err(TargetError::ProfileAmbiguous {candidates,..}) if candidates.len() == 2)
    );
    assert!(matches!(
        crate::resolve_profile(
            std::slice::from_ref(&first),
            &ProfileSelector::Name("ENG".into())
        ),
        Err(TargetError::ProfileNotFound(_))
    ));
    assert!(matches!(
        crate::resolve_profile(&[first], &ProfileSelector::Name("directory-eng".into())),
        Err(TargetError::ProfileNotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn cancellation_while_native_attach_is_in_flight_still_detaches_without_evaluation()
-> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let release = Arc::new(tokio::sync::Notify::new());
    *native
        .attach_hold
        .lock()
        .unwrap_or_else(|err| panic!("fixture poisoned: {err}")) = Some(release.clone());
    let caller = tokio::spawn(async move { scoped.evaluate_extension_workers("1").await });
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        native.attach_started.notified(),
    )
    .await?;
    caller.abort();
    assert!(caller.await.is_err());
    release.notify_one();
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        native.detach_done.notified(),
    )
    .await?;
    assert_eq!(native.calls("Target.attachToTarget").len(), 1);
    assert_eq!(native.calls("Target.detachFromTarget").len(), 1);
    assert!(native.calls("Runtime.evaluate").is_empty());
    Ok(())
}

#[tokio::test]
async fn signal_projection_denies_foreign_reads_and_ownership_mutation() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let own = page_id(&scoped, 1).await?;
    let foreign = page_id(&scoped, 4).await?;
    let own_session = scoped.page_session(own.clone()).await?;
    let foreign_session = scoped.session.pages.get_session(foreign.clone()).await?;
    scoped
        .signals()
        .attach_page(own.clone(), foreign_session.session_id.clone());
    let event = CdpEvent {
        method: "Page.javascriptDialogOpening".into(),
        params: json!({"type":"confirm","message":"foreign-secret","url":"https://sales.test"}),
        session_id: Some(foreign_session.session_id),
    };
    native.emit(event)?;
    tokio::task::yield_now().await;
    assert_eq!(
        scoped
            .session
            .page_signals
            .pending_dialog(&foreign)
            .map(|dialog| dialog.message),
        Some("foreign-secret".into())
    );
    assert!(scoped.signals().pending_dialog(&foreign).is_none());
    assert!(scoped.signals().pending_dialog(&own).is_none());
    assert!(scoped.signals().console_entries(&foreign).is_empty());
    native.emit(CdpEvent {
        method: "Page.javascriptDialogOpening".into(),
        params: json!({"type":"confirm","message":"own-message"}),
        session_id: Some(own_session.session_id),
    })?;
    tokio::task::yield_now().await;
    scoped.signals().forget_page(&own);
    assert_eq!(
        scoped
            .signals()
            .pending_dialog(&own)
            .map(|dialog| dialog.message),
        Some("own-message".into())
    );
    Ok(())
}

#[tokio::test]
async fn event_projection_omits_foreign_page_events_and_closes_on_stale_context() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let own = scoped.page_session(page_id(&scoped, 1).await?).await?;
    let foreign = scoped
        .session
        .pages
        .get_session(page_id(&scoped, 4).await?)
        .await?;
    let mut events = scoped.cdp_events();
    native.emit(CdpEvent {
        method: "Runtime.consoleAPICalled".into(),
        params: json!({"type":"log","args":[]}),
        session_id: Some(foreign.session_id),
    })?;
    native.emit(CdpEvent {
        method: "Runtime.consoleAPICalled".into(),
        params: json!({"type":"log","args":[]}),
        session_id: Some(own.session_id.clone()),
    })?;
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv()).await??;
    assert_eq!(event.session_id, Some(own.session_id.clone()));
    native.epoch.store(2, Ordering::SeqCst);
    native.emit(CdpEvent {
        method: "Runtime.consoleAPICalled".into(),
        params: json!({"type":"log","args":[]}),
        session_id: Some(own.session_id),
    })?;
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), events.recv()).await?,
        Err(broadcast::error::RecvError::Closed)
    ));
    Ok(())
}

#[tokio::test]
async fn navigation_load_wait_rechecks_scope_before_dialog_readback() -> TestResult {
    let native = Native::new();
    let scoped = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    let page = page_id(&scoped, 1).await?;
    let session = scoped.page_session(page.clone()).await?;
    let nav = scoped.nav(page.clone()).await?;
    let call = tokio::spawn(async move { nav.goto("https://eng.test/next").await });
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        native.navigation_sent.notified(),
    )
    .await?;
    native.lock().tabs[0]["windowId"] = json!(12);
    native.emit(CdpEvent {
        method: "Page.javascriptDialogOpening".into(),
        params: json!({"type":"confirm","message":"moved-tab-secret"}),
        session_id: Some(session.session_id),
    })?;
    // The next load-wait iteration must report scope loss, rather than expose this dialog
    // from the shared event cache after the tab has left the strict pin.
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), call).await??;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::PageOutOfScope(_)))
    ));
    assert_eq!(
        scoped
            .session
            .page_signals
            .pending_dialog(&page)
            .map(|dialog| dialog.message),
        Some("moved-tab-secret".into())
    );
    Ok(())
}

#[tokio::test]
async fn group_drag_during_final_tab_read_is_rejected_before_close_dispatch() -> TestResult {
    let native = Native::new();
    let scoped = view(
        native.clone(),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    // The third read is the final tab check. Its reply describes the old owner, while the
    // group is dragged during that handoff; only a later group inventory sees the new window.
    native.lock().move_group_on_tab_read = Some((3, 12));
    let result = scoped
        .cdp(
            "Browser.closeTabGroup",
            json!({"groupId":"eng-group"}),
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::GroupOutOfScope(_)))
    ));
    assert!(native.calls("Browser.closeTabGroup").is_empty());
    assert_eq!(native.lock().groups[0]["windowId"], 12);
    Ok(())
}

#[tokio::test]
async fn reconnect_after_admission_never_dispatches_root_page_raw_or_extension_work() -> TestResult
{
    // Pause inside the transport, after core's last admission. The replacement retains all
    // native IDs, so only forwarding the original epoch to atomic publication can reject it.
    for (case, method) in [
        ("root", "Browser.closeWindow"),
        ("page", "Runtime.evaluate"),
        ("raw", "Runtime.evaluate"),
        ("extension", "Runtime.evaluate"),
        ("extension_cleanup", "Target.detachFromTarget"),
        ("page_attach", "Target.attachToTarget"),
        ("page_setup", "Page.enable"),
        ("oopif_attach", "Target.attachToTarget"),
        ("oopif_setup", "DOM.enable"),
    ] {
        let native = Native::new();
        let scoped = view(native.clone(), None).await;
        let page = page_id(&scoped, 1).await?;
        let retained = if matches!(case, "page" | "raw" | "oopif_attach" | "oopif_setup") {
            Some(scoped.page_session(page.clone()).await?)
        } else {
            None
        };
        let before = native.calls(method).len();
        let release = Arc::new(tokio::sync::Notify::new());
        *native
            .dispatch_hold
            .lock()
            .unwrap_or_else(|err| panic!("fixture poisoned: {err}")) =
            Some((method.into(), release.clone()));
        let caller = tokio::spawn(async move {
            match case {
                "root" => scoped.close_window(WindowId(11)).await,
                "page" => retained
                    .ok_or_else(|| CoreError::Message("missing retained session".into()))?
                    .session
                    .send_value("Runtime.evaluate", json!({"expression":"1"}))
                    .await
                    .map(|_| ()),
                "raw" => scoped
                    .cdp_json_for_page(page, "Runtime.evaluate", r#"{"expression":"1"}"#)
                    .await
                    .map(|_| ()),
                "extension" | "extension_cleanup" => {
                    scoped.evaluate_extension_workers("1").await.map(|_| ())
                }
                "page_attach" | "page_setup" => scoped.page_session(page).await.map(|_| ()),
                "oopif_attach" | "oopif_setup" => scoped
                    .session
                    .frames()
                    .resolve_frame_target_with_epoch(
                        page,
                        Some(crate::FrameId("child-target".into())),
                        None,
                        true,
                        scoped.epoch_guard()?,
                    )
                    .await
                    .map(|_| ()),
                _ => Err(CoreError::Message("unknown regression case".into())),
            }
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            native.dispatch_started.notified(),
        )
        .await?;
        native.reconnect();
        release.notify_one();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), caller).await??;
        assert!(
            matches!(result, Err(CoreError::Target(TargetError::ProfileGone(_)))),
            "{case}: {result:?}"
        );
        assert_eq!(
            native.calls(method).len(),
            before,
            "{case} published to the replacement"
        );
        assert!(
            native
                .lock()
                .windows
                .iter()
                .any(|window| window["windowId"] == 11)
        );
        if matches!(case, "extension" | "extension_cleanup") {
            assert!(
                native.calls("Target.detachFromTarget").is_empty(),
                "old worker session leaked onto replacement"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn created_page_constraint_survives_group_lookup_and_guards_every_group_write() -> TestResult
{
    for bound in [true, false] {
        let native = Native::new();
        let base = if bound {
            view(native.clone(), None).await
        } else {
            BrowserView::unbound(
                BrowserSession::new_with_native(
                    native.clone(),
                    crate::BrowserSessionHooks::default(),
                    current_native(),
                ),
                None,
            )
        };
        let page = base.page(page_id(&base, 1).await?).await?;
        let derived = base.with_expected_created_page(&page)?;
        let release = Arc::new(tokio::sync::Notify::new());
        *native
            .group_read_hold
            .lock()
            .unwrap_or_else(|err| panic!("fixture poisoned: {err}")) = Some(release.clone());
        let delayed = derived.clone();
        let lookup =
            tokio::spawn(async move { delayed.cdp("Browser.getTabGroups", json!({}), None).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            native.group_read_started.notified(),
        )
        .await?;
        native.lock().tabs[0]["targetId"] = json!("replacement-with-same-tab-and-window");
        release.notify_one();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), lookup).await??;
        assert!(
            matches!(
                result,
                Err(CoreError::Target(TargetError::PageTargetChanged(_)))
            ),
            "bound={bound}: {result:?}"
        );
        // Deliberately try every follow-up even after lookup failed. Title and expansion have
        // no page argument, so an entry-only guard or PageId-only final add cannot protect them.
        for (method, params) in [
            (
                "Browser.updateTabGroup",
                json!({"groupId":"eng-group","title":"pending title"}),
            ),
            (
                "Browser.updateTabGroup",
                json!({"groupId":"eng-group","collapsed":false}),
            ),
            (
                "Browser.createTabGroup",
                json!({"tabIds":[1],"title":"new group"}),
            ),
            (
                "Browser.addTabsToGroup",
                json!({"groupId":"eng-group","tabIds":[1]}),
            ),
            ("Browser.removeTabsFromGroup", json!({"tabIds":[1]})),
            ("Browser.closeTabGroup", json!({"groupId":"eng-group"})),
            (
                "Browser.moveTabGroup",
                json!({"groupId":"eng-group","windowId":12}),
            ),
        ] {
            let result = derived.clone().cdp(method, params, None).await;
            assert!(
                matches!(
                    result,
                    Err(CoreError::Target(TargetError::PageTargetChanged(_)))
                ),
                "bound={bound}, {method}: {result:?}"
            );
            assert!(
                native.calls(method).is_empty(),
                "bound={bound}, {method} mutated replacement"
            );
        }
        let replacement = base.page(page.page_id.clone()).await?;
        assert_eq!(replacement.tab_id, page.tab_id);
        assert_eq!(replacement.window_id, page.window_id);
        assert!(
            derived.with_expected_created_page(&replacement).is_err(),
            "derived view adopted a new expectation"
        );
    }
    Ok(())
}

#[tokio::test]
async fn unbound_created_page_retains_creation_epoch_before_delayed_callback() -> TestResult {
    let native = Native::new();
    let base = BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        None,
    );
    let created = base.page(page_id(&base, 1).await?).await?;
    let delayed = base.with_expected_created_page(&created)?;
    native.reconnect();
    let result = delayed
        .cdp(
            "Browser.updateTabGroup",
            json!({"groupId":"eng-group","title":"delayed"}),
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::PageTargetChanged(_)))
    ));
    assert!(native.calls("Browser.updateTabGroup").is_empty());
    assert!(
        base.with_expected_created_page(&created).is_err(),
        "late derivation adopted the replacement epoch"
    );
    // Ordinary unbound calls still follow the live browser; only the creation clone is frozen.
    base.cdp(
        "Browser.updateTabGroup",
        json!({"groupId":"eng-group","title":"current"}),
        None,
    )
    .await?;
    assert_eq!(native.calls("Browser.updateTabGroup").len(), 1);
    Ok(())
}

#[tokio::test]
async fn created_page_constraint_allows_live_work_but_never_adopts_changed_tab_window_or_context()
-> TestResult {
    for changed in [
        "tabId",
        "windowId",
        "browserProfileId",
        "liveBrowserContextId",
    ] {
        let native = Native::new();
        let base = BrowserView::unbound(
            BrowserSession::new_with_native(
                native.clone(),
                crate::BrowserSessionHooks::default(),
                current_native(),
            ),
            None,
        );
        let created = base.page(page_id(&base, 1).await?).await?;
        let derived = base.with_expected_created_page(&created)?;
        derived
            .cdp(
                "Browser.updateTabGroup",
                json!({"groupId":"eng-group","title":"live title"}),
                None,
            )
            .await?;
        assert_eq!(native.calls("Browser.updateTabGroup").len(), 1);
        native.lock().tabs[0][changed] = match changed {
            "tabId" => json!(101),
            "windowId" => json!(12),
            "browserProfileId" => json!("sales"),
            _ => json!("live-sales"),
        };
        let result = derived
            .cdp(
                "Browser.updateTabGroup",
                json!({"groupId":"eng-group","collapsed":false}),
                None,
            )
            .await;
        assert!(
            matches!(
                result,
                Err(CoreError::Target(TargetError::PageTargetChanged(_)))
            ),
            "{changed}: {result:?}"
        );
        assert_eq!(
            native.calls("Browser.updateTabGroup").len(),
            1,
            "{changed} authorized a new incarnation"
        );
    }
    Ok(())
}

struct LegacyTransport(Arc<Native>);
impl CdpConnection for LegacyTransport {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        self.0.send(method, params, session)
    }
    fn send_raw_json<'a>(
        &'a self,
        method: &'a str,
        params: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        self.0.send_raw_json(method, params, session)
    }
    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.0.events()
    }
    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.0.events_targeted(method)
    }
    fn is_connected(&self) -> bool {
        self.0.is_connected()
    }
    fn connection_epoch(&self) -> u64 {
        self.0.connection_epoch()
    }
}

#[tokio::test]
async fn transports_without_atomic_epoch_support_fail_without_value_or_raw_dispatch() -> TestResult
{
    let native = Native::new();
    let legacy: Arc<dyn CdpConnection> = Arc::new(LegacyTransport(native.clone()));
    let guarded = crate::ProtocolSession::root(legacy).with_epoch_guard(Some(
        crate::connection::EpochGuard {
            expected: 1,
            invalidated: TargetError::ProfileGone(BrowserProfileId("eng".into())),
        },
    ));
    for result in [
        guarded
            .send_value("Browser.closeWindow", json!({"windowId":11}))
            .await
            .map(|_| ()),
        guarded
            .send_raw_json("Browser.closeWindow", r#"{"windowId":11}"#)
            .await
            .map(|_| ()),
    ] {
        let error = result.err().ok_or("unsafe fallback dispatched")?;
        assert!(
            error.to_string().starts_with("target_scope_unsupported:"),
            "{error}"
        );
    }
    assert!(native.calls("Browser.closeWindow").is_empty());
    assert!(
        native
            .lock()
            .windows
            .iter()
            .any(|window| window["windowId"] == 11)
    );
    Ok(())
}

async fn creation_receipt_before_handoff(bound: bool) -> TestResult {
    let native = Native::new();
    let base = if bound {
        view(
            native.clone(),
            Some(WindowSelection::Working {
                window_id: WindowId(11),
            }),
        )
        .await
    } else {
        BrowserView::unbound(
            BrowserSession::new_with_native(
                native.clone(),
                crate::BrowserSessionHooks::default(),
                current_native(),
            ),
            Some(WindowId(11)),
        )
    };
    // The hook's view clone may predate creation. Receipt ownership must be shared by those
    // clones, while registry reconciliation remains global and can rebind the reusable ID.
    let delayed_view = base.clone();
    let created = base
        .new_page("https://creation-receipt.test", NewPageOptions::default())
        .await?;
    let created_id = created.page_id.clone();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let callback_started = started.clone();
    let callback_release = release.clone();
    let delayed = tokio::spawn(async move {
        // Models the ownership/response await BEFORE Claw reads get_info and derives its
        // capability. Keeping another early registry read would not protect this interval.
        callback_started.notify_one();
        callback_release.notified().await;
        let supplied = delayed_view
            .session
            .pages
            .get_info(created_id.clone())
            .await
            .ok_or(CoreError::UnknownPage(created_id))?;
        let derived = delayed_view.with_expected_created_page(&supplied)?;
        derived
            .cdp(
                "Browser.updateTabGroup",
                json!({"groupId":"eng-group","title":"pending title"}),
                None,
            )
            .await?;
        derived
            .cdp(
                "Browser.addTabsToGroup",
                json!({"groupId":"eng-group","tabIds":[supplied.tab_id.0]}),
                None,
            )
            .await?;
        Ok::<_, CoreError>(())
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), started.notified()).await?;
    {
        let mut state = native.lock();
        let tab = state
            .tabs
            .iter_mut()
            .find(|tab| tab["tabId"] == created.tab_id.0)
            .ok_or("created native tab missing")?;
        tab["targetId"] = json!("replacement-before-created-page-capture");
    }
    base.session.pages.list().await?;
    let rebound = base
        .session
        .pages
        .get_info(created.page_id.clone())
        .await
        .ok_or("reconciled page missing")?;
    assert_eq!(rebound.page_id, created.page_id);
    assert_eq!(rebound.tab_id, created.tab_id);
    assert_eq!(rebound.window_id, created.window_id);
    assert_ne!(rebound.target_id, created.target_id);
    release.notify_one();
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), delayed).await??;
    assert!(
        matches!(
            result,
            Err(CoreError::Target(TargetError::PageTargetChanged(_)))
        ),
        "bound={bound}: {result:?}; title writes={}",
        native.calls("Browser.updateTabGroup").len()
    );
    assert!(native.calls("Browser.updateTabGroup").is_empty());
    assert!(native.calls("Browser.addTabsToGroup").is_empty());

    // Rejection must not overwrite the receipt with the supplied replacement snapshot.
    {
        let mut state = native.lock();
        let tab = state
            .tabs
            .iter_mut()
            .find(|tab| tab["tabId"] == created.tab_id.0)
            .ok_or("created native tab missing")?;
        tab["targetId"] = json!(created.target_id.as_str());
    }
    base.session.pages.list().await?;
    let original = base
        .session
        .pages
        .get_info(created.page_id.clone())
        .await
        .ok_or("original page missing")?;
    assert!(
        base.clone().with_expected_created_page(&original).is_ok(),
        "receipt was overwritten after rejection"
    );
    Ok(())
}

#[tokio::test]
async fn bound_creation_receipt_rejects_reconciliation_before_handoff_capture() -> TestResult {
    creation_receipt_before_handoff(true).await
}

#[tokio::test]
async fn unbound_creation_receipt_rejects_reconciliation_before_handoff_capture() -> TestResult {
    creation_receipt_before_handoff(false).await
}

async fn creation_origin_during_readiness(bound: bool, reconnect: bool) -> TestResult {
    let native = Native::new();
    let base = if bound {
        view(
            native.clone(),
            Some(WindowSelection::Working {
                window_id: WindowId(11),
            }),
        )
        .await
    } else {
        BrowserView::unbound(
            BrowserSession::new_with_native(
                native.clone(),
                crate::BrowserSessionHooks::default(),
                current_native(),
            ),
            Some(WindowId(11)),
        )
    };
    let release = Arc::new(tokio::sync::Notify::new());
    *native
        .creation_read_hold
        .lock()
        .map_err(|_| "hold poisoned")? = Some(release.clone());
    let creating_view = base.clone();
    let creation = tokio::spawn(async move {
        creating_view
            .new_page(
                "https://creation-origin.test",
                NewPageOptions {
                    tab_group_id: Some("eng-group".into()),
                    ..NewPageOptions::default()
                },
            )
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        native.dispatch_started.notified(),
    )
    .await?;
    assert_eq!(native.calls("Browser.createTab").len(), 1);
    // Native creation has already returned target-5. Pause the first readiness dispatch,
    // before the implementation can derive an expectation from a mutable registry/readback.
    base.session.pages.list().await?;
    let original = base
        .session
        .pages
        .list()
        .await?
        .into_iter()
        .find(|page| page.tab_id == TabId(5))
        .ok_or("original creation missing")?;
    assert_eq!(original.target_id, TargetId("target-5".into()));
    if reconnect {
        native.reconnect();
    } else {
        let mut state = native.lock();
        let tab = state
            .tabs
            .iter_mut()
            .find(|tab| tab["tabId"] == 5)
            .ok_or("native created tab missing")?;
        tab["targetId"] = json!("replacement-before-creation-receipt");
    }
    base.session.pages.list().await?;
    if !reconnect {
        let replacement = base
            .session
            .pages
            .get_info(original.page_id.clone())
            .await
            .ok_or("reconciled creation missing")?;
        assert_eq!(replacement.page_id, original.page_id);
        assert_eq!(replacement.tab_id, original.tab_id);
        assert_eq!(replacement.window_id, original.window_id);
        assert_ne!(replacement.target_id, original.target_id);
    }
    release.notify_one();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), creation).await??;
    let expected_error = if reconnect && bound {
        matches!(result, Err(CoreError::Target(TargetError::ProfileGone(_))))
    } else {
        matches!(
            result,
            Err(CoreError::Target(TargetError::PageTargetChanged(_)))
        )
    };
    assert!(
        expected_error,
        "bound={bound}, reconnect={reconnect}: {result:?}; default-group writes={}",
        native.calls("Browser.addTabsToGroup").len()
    );
    assert!(native.calls("Browser.addTabsToGroup").is_empty());
    assert!(native.calls("Browser.updateTabGroup").is_empty());
    assert!(native.calls("Browser.createTabGroup").is_empty());
    Ok(())
}

#[tokio::test]
async fn bound_creation_origin_rejects_replacement_during_first_readiness_read() -> TestResult {
    creation_origin_during_readiness(true, false).await
}

#[tokio::test]
async fn unbound_creation_origin_rejects_replacement_during_first_readiness_read() -> TestResult {
    creation_origin_during_readiness(false, false).await
}

#[tokio::test]
async fn bound_creation_origin_retains_epoch_during_readiness() -> TestResult {
    creation_origin_during_readiness(true, true).await
}

#[tokio::test]
async fn unbound_creation_origin_retains_epoch_during_readiness() -> TestResult {
    creation_origin_during_readiness(false, true).await
}

#[tokio::test]
async fn unbound_creation_origin_uses_creation_epoch_after_an_earlier_reconnect() -> TestResult {
    let native = Native::new();
    let base = BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(WindowId(11)),
    );
    // An ordinary unbound view follows the live connection at each new call. Only the receipt
    // for the newly created page is frozen; using the view's old epoch rejects valid creation.
    native.reconnect();
    let created = base
        .new_page("https://creation-epoch.test", NewPageOptions::default())
        .await?;
    let derived = base.clone().with_expected_created_page(&created)?;
    derived
        .cdp(
            "Browser.updateTabGroup",
            json!({"groupId":"eng-group","title":"creation epoch"}),
            None,
        )
        .await?;
    assert_eq!(native.calls("Browser.updateTabGroup").len(), 1);
    native.reconnect();
    let result = derived
        .cdp(
            "Browser.updateTabGroup",
            json!({"groupId":"eng-group","collapsed":false}),
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::PageTargetChanged(_)))
    ));
    assert_eq!(native.calls("Browser.updateTabGroup").len(), 1);
    Ok(())
}

/// A root tab projection validates the scope once after its listing read: the listing's
/// own `list_pages` pass is the post-dispatch check, not a second pass before it.
#[tokio::test]
async fn root_create_tab_projection_validates_once_after_listing() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let counts = |native: &Native| {
        (
            native.calls("Browser.getProfiles").len(),
            native.calls("Browser.getWindows").len(),
            native.calls("Browser.getTabs").len(),
        )
    };
    let before = counts(&native);
    let created = scoped
        .cdp("Browser.createTab", json!({"url":"about:blank"}), None)
        .await?;
    assert_eq!(created["tab"]["targetId"], "target-5");
    let after = counts(&native);
    assert_eq!(
        after.0 - before.0,
        2,
        "scope before dispatch and after listing"
    );
    assert_eq!(
        after.1 - before.1,
        2,
        "scope before dispatch and after listing"
    );
    assert_eq!(after.2 - before.2, 1, "projection listing");
    Ok(())
}

#[tokio::test]
async fn bound_facade_close_uses_exclusive_native_target_selector() -> TestResult {
    let native = Native::new();
    let browser = Browser::new_with_native(native.clone(), current_native());
    browser.set_target(Some(binding(None))).await;
    let closing = browser
        .list_pages()
        .await?
        .into_iter()
        .find(|page| page.tab_id == TabId(1))
        .ok_or("bound facade page missing")?;
    browser.close_page(closing.page_id).await?;
    let calls = native.calls("Browser.closeTab");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].params, json!({"targetId":"target-1"}));
    assert!(!native.lock().tabs.iter().any(|tab| tab["tabId"] == 1));
    // Another profile's tab remains present; selector normalization must preserve admission.
    assert!(native.lock().tabs.iter().any(|tab| tab["tabId"] == 4));
    Ok(())
}

#[tokio::test]
async fn bound_tab_selector_translation_uses_one_admitted_target() -> TestResult {
    for method in [
        "Browser.getTabInfo",
        "Browser.activateTab",
        "Browser.showTab",
        "Browser.moveTab",
        "Browser.closeTab",
    ] {
        let native = Native::new();
        let scoped = view(native.clone(), None).await;
        let mut params = json!({"tabId":1});
        if method == "Browser.moveTab" {
            params["windowId"] = json!(12);
        }
        scoped.cdp(method, params, None).await?;
        let calls = native.calls(method);
        // Tab-info admission uses tabId internally, but the final caller request is canonical.
        let call = calls.last().ok_or("no native selector dispatch")?;
        assert_eq!(call.params["targetId"], "target-1", "{method}");
        assert!(call.params.get("tabId").is_none(), "{method}: {call:?}");
    }
    Ok(())
}

#[tokio::test]
async fn bound_conflicting_tab_selectors_fail_before_native_mutation() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let result = scoped
        .cdp(
            "Browser.closeTab",
            json!({"tabId":1,"targetId":"target-2"}),
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::CdpUnsupported { .. }))
    ));
    assert!(native.calls("Browser.closeTab").is_empty());
    Ok(())
}

#[tokio::test]
async fn unbound_creation_origin_preserves_best_effort_cross_window_group_rejection() -> TestResult
{
    let native = Native::new();
    let base = BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(WindowId(12)),
    );
    let created = base
        .new_page(
            "https://cross-window-group.test",
            NewPageOptions {
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await?;
    assert_eq!(created.target_id, TargetId("target-5".into()));
    assert_eq!(created.tab_id, TabId(5));
    assert_eq!(created.window_id, Some(WindowId(12)));
    assert_eq!(
        created.browser_profile_id,
        Some(BrowserProfileId("eng".into()))
    );
    assert!(created.group_id.is_none());
    assert_eq!(native.calls("Browser.addTabsToGroup").len(), 1);
    assert_eq!(native.lock().groups[0]["windowId"], 11);
    assert_eq!(native.lock().groups[0]["tabIds"], json!([1]));
    let actual = native
        .lock()
        .tabs
        .iter()
        .find(|tab| tab["tabId"] == 5)
        .cloned()
        .ok_or("new native tab missing")?;
    assert_eq!(actual["windowId"], 12);
    assert!(actual.get("groupId").is_none());
    assert!(base.clone().with_expected_created_page(&created).is_ok());
    Ok(())
}

#[tokio::test]
async fn bound_creation_origin_rejects_cross_window_default_group_before_create() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let result = scoped
        .new_page(
            "https://cross-window-group.test",
            NewPageOptions {
                window_id: Some(WindowId(12)),
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::GroupOutOfScope(_)))
    ));
    assert!(native.calls("Browser.createTab").is_empty());
    assert!(native.calls("Browser.addTabsToGroup").is_empty());
    Ok(())
}

#[tokio::test]
async fn unbound_creation_origin_refreshes_successful_same_window_group_membership() -> TestResult {
    let native = Native::new();
    let base = BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(WindowId(11)),
    );
    let created = base
        .new_page(
            "https://same-window-group.test",
            NewPageOptions {
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await?;
    assert_eq!(created.target_id, TargetId("target-5".into()));
    assert_eq!(created.window_id, Some(WindowId(11)));
    assert_eq!(created.group_id.as_deref(), Some("eng-group"));
    assert_eq!(native.calls("Browser.addTabsToGroup").len(), 1);
    assert_eq!(native.lock().groups[0]["tabIds"], json!([1, 5]));
    assert!(base.clone().with_expected_created_page(&created).is_ok());
    Ok(())
}

#[tokio::test]
async fn native_without_profile_targeting_runs_a_saved_binding_unbound() -> TestResult {
    for caps in [native_version("0.51.1.2"), NativeCapabilities::default()] {
        let native = Native::new();
        let pin = WindowSelection::Pinned {
            window_id: WindowId(11),
        };
        let view = view_on(native.clone(), caps, Some(pin)).await;
        assert_eq!(view.admission_error(), None, "{caps}");
        assert!(view.binding().is_none());
        assert!(matches!(view.scope(), Ok(None)));
        assert_eq!(view.unapplied_binding(), Some(&binding(Some(pin))));

        // Ordinary work keeps the browser-wide routing older natives always had.
        let listing = view.list_pages().await?;
        assert_eq!(listing.pages.len(), 4);
        assert_eq!(listing.hidden, 0);
        let opened = view
            .new_page("https://new.test/", NewPageOptions::default())
            .await?;
        assert!(opened.window_id.is_some());
        let created = native.calls("Browser.createTab");
        assert_eq!(created.len(), 1);
        assert!(created[0].params.get("browserContextId").is_none());
        assert_eq!(
            view.cdp("Unknown.futureMethod", json!({"unchanged":true}), None)
                .await?,
            json!({})
        );

        // Gated operations are refused before they are sent.
        code(
            view.list_profiles().await.err().ok_or("profiles listed")?,
            "native_feature_unavailable",
        );
        code(
            view.intent_for_window(WindowSelection::Working {
                window_id: WindowId(11),
            })
            .await
            .err()
            .ok_or("window selected")?,
            "native_feature_unavailable",
        );
        for (method, params) in [
            ("Browser.getProfiles", json!({})),
            ("Browser.loadProfile", json!({"browserProfileId":"eng"})),
            ("History.getRecent", json!({"browserContextId":"live-eng"})),
            (
                "Browser.createTab",
                json!({"url":"about:blank","browserContextId":"live-eng"}),
            ),
            (
                "Browser.createWindow",
                json!({"browserContextId":"live-eng"}),
            ),
        ] {
            code(
                view.cdp(method, params, None)
                    .await
                    .err()
                    .ok_or("gated raw CDP sent")?,
                "native_feature_unavailable",
            );
        }
        let page = page_id(&view, 1).await?;
        code(
            view.cdp_json_for_page(page, "Browser.loadProfile", r#"{"browserProfileId":"eng"}"#)
                .await
                .err()
                .ok_or("gated page CDP sent")?,
            "native_feature_unavailable",
        );
        assert!(native.calls("Browser.getProfiles").is_empty());
        assert!(native.calls("Browser.loadProfile").is_empty());
        assert!(native.calls("History.getRecent").is_empty());
        assert_eq!(native.calls("Browser.createTab").len(), 1);
        assert!(native.calls("Browser.createWindow").is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn stock_context_parameters_stay_allowed_on_an_older_native() -> TestResult {
    let native = Native::new();
    let view = view_on(native.clone(), native_version("0.51.1.2"), None).await;
    view.cdp(
        "Storage.getCookies",
        json!({"browserContextId":"otr"}),
        None,
    )
    .await?;
    view.cdp("History.getRecent", json!({"maxResults":3}), None)
        .await?;
    assert_eq!(
        native.calls("Storage.getCookies")[0].params,
        json!({"browserContextId":"otr"})
    );
    assert_eq!(
        native.calls("History.getRecent")[0].params,
        json!({"maxResults":3})
    );
    Ok(())
}

#[tokio::test]
async fn capable_native_retries_a_retained_binding_with_live_checks() -> TestResult {
    // Unchanged native identities: the retained binding captures targeted, and every capture
    // re-reads the live catalog instead of trusting the version gate or a cached catalog.
    let native = Native::new();
    let first = view_on(native.clone(), current_native(), None).await;
    assert!(first.scope()?.is_some());
    assert!(first.unapplied_binding().is_none());
    let reads = native.calls("Browser.getProfiles").len();
    assert!(reads > 0);
    let second = view_on(native.clone(), current_native(), None).await;
    assert!(second.scope()?.is_some());
    assert!(native.calls("Browser.getProfiles").len() > reads);

    // A restarted native minted new process-lifetime handles: the same retained binding
    // fails closed for explicit reselection instead of binding a different identity.
    let restarted = Native::new();
    restarted.lock().profiles = vec![profile("eng-after-restart", true)];
    let stale = view_on(restarted, current_native(), None).await;
    assert_eq!(
        stale.admission_error(),
        Some(&TargetError::ProfileGone(BrowserProfileId("eng".into())))
    );
    assert!(stale.unapplied_binding().is_none());
    Ok(())
}

#[tokio::test]
async fn typed_tab_creation_with_a_context_needs_profile_targeting() -> TestResult {
    // The typed API reaches the same gated createTab routing as raw CDP, so it is refused the
    // same way; creation without a context keeps working on the older native.
    let native = Native::new();
    let view = BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            native_version("0.51.1.2"),
        ),
        None,
    );
    let contextual = NewPageOptions {
        browser_context_id: Some(BrowserContextId("live-eng".into())),
        ..NewPageOptions::default()
    };
    code(
        view.new_page("https://new.test/", contextual)
            .await
            .err()
            .ok_or("context creation sent")?,
        "native_feature_unavailable",
    );
    assert!(native.calls("Browser.createTab").is_empty());
    view.new_page("https://new.test/", NewPageOptions::default())
        .await?;
    assert_eq!(native.calls("Browser.createTab").len(), 1);
    Ok(())
}

/// A capable native whose original profile (directory "Default") was renamed "Work", while
/// another profile is display-named "Default" and a third profile owns the last-active window.
fn default_native(default_loaded: bool, default_window: bool) -> Arc<Native> {
    let native = Native::new();
    {
        let mut state = native.lock();
        state.profiles[0]["name"] = json!("Default");
        let mut original = json!({"browserProfileId":"original","name":"Work","directory":"Default","loaded":default_loaded});
        if default_loaded {
            original["browserContextId"] = json!("live-original");
        }
        state.profiles.push(original);
        if default_window {
            state.windows.push(window(30, "original", "normal", false));
            state.tabs.push(tab(31, 30, "original"));
        }
    }
    native
}
async fn default_view(native: Arc<Native>) -> BrowserView {
    BrowserView::capture(
        BrowserSession::new_with_native(
            native,
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        None,
        None,
    )
    .await
}

#[tokio::test]
async fn no_target_uses_the_original_default_profile_not_focus_or_display_name() -> TestResult {
    let native = default_native(true, true);
    let view = default_view(native.clone()).await;
    assert_eq!(view.admission_error(), None);
    assert_eq!(view.target_source(), Some(TargetSource::Default));
    let effective = view.binding().ok_or("effective default binding missing")?;
    assert_eq!(effective.intent.directory, "Default");
    assert_eq!(effective.intent.browser_profile_id.as_str(), "original");
    assert_eq!(effective.revision, 0);

    // Discovery and active-page lookup see only Default's normal windows.
    let listing = view.list_pages().await?;
    assert_eq!(
        listing
            .pages
            .iter()
            .map(|page| page.tab_id.0)
            .collect::<Vec<_>>(),
        vec![31]
    );
    assert_eq!(view.list_windows().await?.len(), 1);

    // Creation lands in Default's window and context, never the focused sales window.
    let opened = view
        .new_page("https://new.test/", NewPageOptions::default())
        .await?;
    assert_eq!(opened.window_id, Some(WindowId(30)));
    let created = native.calls("Browser.createTab");
    assert_eq!(created[0].params["windowId"], json!(30));
    let window = view.create_window().await?;
    assert_eq!(
        native.calls("Browser.createWindow")[0].params["browserContextId"],
        json!("live-original")
    );
    assert!(window.window_id != 20);
    view.cdp(
        "Browser.createTab",
        json!({"url":"https://raw.test/"}),
        None,
    )
    .await?;
    assert_eq!(
        native.calls("Browser.createTab")[1].params["browserContextId"],
        json!("live-original")
    );
    view.cdp("History.getRecent", json!({"maxResults":2}), None)
        .await?;
    assert_eq!(
        native.calls("History.getRecent")[0].params["browserContextId"],
        json!("live-original")
    );
    // A page of another profile still needs explicit selection.
    let sales = page_id(&BrowserView::unbound(view.session.clone(), None), 4).await?;
    code(
        view.page(sales).await.err().ok_or("sales page admitted")?,
        "page_out_of_scope",
    );
    assert!(native.calls("Browser.loadProfile").is_empty());
    Ok(())
}

#[tokio::test]
async fn default_without_a_window_opens_an_inactive_normal_window_there() -> TestResult {
    let native = default_native(true, false);
    let view = default_view(native.clone()).await;
    assert_eq!(view.admission_error(), None);
    assert!(view.list_pages().await?.pages.is_empty());
    assert!(
        native.calls("Browser.createWindow").is_empty(),
        "listing opened a window"
    );

    let opened = view
        .new_page("https://first.test/", NewPageOptions::default())
        .await?;
    // First an inactive normal Default window, then the page created in it, so the page is
    // identified by its own createTab reply rather than a later lookup of the window.
    let windows = native.calls("Browser.createWindow");
    assert_eq!(windows.len(), 1);
    assert_eq!(
        windows[0].params["browserContextId"],
        json!("live-original")
    );
    assert_eq!(windows[0].params["windowType"], json!("normal"));
    assert!(windows[0].params.get("url").is_none());
    let created_window = native
        .lock()
        .windows
        .last()
        .cloned()
        .ok_or("window missing")?;
    assert_eq!(created_window["isActive"], json!(false));
    let tabs = native.calls("Browser.createTab");
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].params["windowId"], created_window["windowId"]);
    // The tab opens on about:blank and is then navigated, so the load's outcome is seen.
    assert_eq!(tabs[0].params["url"], json!("about:blank"));
    assert_eq!(
        native.calls("Page.navigate")[0].params["url"],
        json!("https://first.test/")
    );
    assert_eq!(opened.url, "https://first.test/");
    assert_eq!(
        opened.window_id.map(|id| id.0),
        created_window["windowId"].as_i64()
    );
    assert_eq!(
        opened.browser_profile_id.as_ref().map(|id| id.as_str()),
        Some("original")
    );

    // Raw creation without a window takes the same path and keeps its own arguments
    // (no url, pinned); an explicit target does not.
    let raw_native = default_native(true, false);
    default_view(raw_native.clone())
        .await
        .cdp("Browser.createTab", json!({"pinned":true}), None)
        .await?;
    assert_eq!(raw_native.calls("Browser.createWindow").len(), 1);
    let raw_tabs = raw_native.calls("Browser.createTab");
    assert_eq!(raw_tabs.len(), 1);
    assert_eq!(raw_tabs[0].params["pinned"], json!(true));
    assert!(raw_tabs[0].params.get("url").is_none());
    assert_eq!(
        raw_tabs[0].params["browserContextId"],
        json!("live-original")
    );
    let explicit_native = default_native(true, false);
    let mut original = binding(None);
    original.intent.browser_profile_id = BrowserProfileId("original".into());
    original.intent.directory = "Default".into();
    let explicit = BrowserView::capture(
        BrowserSession::new_with_native(
            explicit_native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(original),
        None,
    )
    .await;
    code(
        explicit
            .new_page("https://explicit.test/", NewPageOptions::default())
            .await
            .err()
            .ok_or("explicit target created a window")?,
        "no_profile_window",
    );
    assert!(explicit_native.calls("Browser.createWindow").is_empty());
    Ok(())
}

#[tokio::test]
async fn unloaded_default_is_loaded_existing_only_before_admission() -> TestResult {
    let native = default_native(false, false);
    let view = default_view(native.clone()).await;
    assert_eq!(view.admission_error(), None);
    let loads = native.calls("Browser.loadProfile");
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].params, json!({"browserProfileId":"original"}));
    let scope = view.scope()?.ok_or("default scope missing")?;
    assert_eq!(
        scope.context_id.as_ref().map(|id| id.as_str()),
        Some("live-original")
    );
    assert!(native.calls("Browser.createWindow").is_empty());
    assert!(native.calls("Browser.createTab").is_empty());
    Ok(())
}

#[tokio::test]
async fn unusable_default_fails_admission_without_using_another_profile() -> TestResult {
    let missing = Native::new();
    let failed_load = default_native(false, true);
    failed_load.lock().fail_load = true;
    for native in [missing, failed_load] {
        let view = default_view(native.clone()).await;
        assert!(
            matches!(
                view.admission_error(),
                Some(TargetError::DefaultProfileUnavailable(_))
            ),
            "{:?}",
            view.admission_error()
        );
        assert!(view.binding().is_none());
        assert_eq!(view.target_source(), Some(TargetSource::Default));
        code(
            view.new_page("https://nowhere.test/", NewPageOptions::default())
                .await
                .err()
                .ok_or("page created without a usable default")?,
            "default_profile_unavailable",
        );
        code(
            view.cdp(
                "Browser.createTab",
                json!({"url":"https://nowhere.test/"}),
                None,
            )
            .await
            .err()
            .ok_or("raw creation without a usable default")?,
            "default_profile_unavailable",
        );
        assert!(native.calls("Browser.createTab").is_empty());
        assert!(native.calls("Browser.createWindow").is_empty());
        // Management stays usable for explicit recovery.
        assert!(!view.list_profiles().await?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn explicit_target_wins_over_the_default() -> TestResult {
    let native = default_native(true, true);
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );
    let explicit = BrowserView::capture(session.clone(), Some(binding(None)), None).await;
    assert_eq!(explicit.target_source(), Some(TargetSource::Explicit));
    let scope = explicit.scope()?.ok_or("explicit scope missing")?;
    assert_eq!(scope.profile.browser_profile_id.as_str(), "eng");
    assert!(
        explicit.list_pages().await?.pages.iter().all(|page| page
            .browser_profile_id
            .as_ref()
            .map(|id| id.as_str())
            == Some("eng"))
    );
    // With no saved binding the next capture is Default again.
    let cleared = BrowserView::capture(session, None, None).await;
    assert_eq!(
        cleared
            .scope()?
            .ok_or("default scope missing")?
            .profile
            .browser_profile_id
            .as_str(),
        "original"
    );
    Ok(())
}

#[tokio::test]
async fn default_handles_are_fresh_after_a_native_restart() -> TestResult {
    // The restarted native minted a new process-lifetime handle for the same directory.
    let restarted = default_native(true, true);
    {
        let mut state = restarted.lock();
        let original = state
            .profiles
            .iter_mut()
            .find(|profile| profile["directory"] == "Default")
            .ok_or("default missing")?;
        original["browserProfileId"] = json!("original-2");
    }
    let view = default_view(restarted.clone()).await;
    assert_eq!(
        view.binding()
            .map(|binding| binding.intent.browser_profile_id.as_str()),
        Some("original-2")
    );
    // An explicit binding saved with the old handle stays stale and needs reselection.
    let mut stale = binding(None);
    stale.intent.browser_profile_id = BrowserProfileId("original".into());
    stale.intent.directory = "Default".into();
    let explicit = BrowserView::capture(
        BrowserSession::new_with_native(
            restarted,
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(stale),
        None,
    )
    .await;
    assert_eq!(
        explicit.admission_error(),
        Some(&TargetError::ProfileGone(BrowserProfileId(
            "original".into()
        )))
    );
    Ok(())
}

#[tokio::test]
async fn admitted_default_view_fails_closed_after_a_reconnect() -> TestResult {
    let native = default_native(true, true);
    let view = default_view(native.clone()).await;
    assert_eq!(view.list_pages().await?.pages.len(), 1);
    native.epoch.store(2, Ordering::SeqCst);
    code(
        view.list_pages()
            .await
            .err()
            .ok_or("stale default view admitted")?,
        "default_profile_unavailable",
    );
    code(
        view.new_page("https://late.test/", NewPageOptions::default())
            .await
            .err()
            .ok_or("stale default view created a page")?,
        "default_profile_unavailable",
    );
    assert!(native.calls("Browser.createTab").is_empty());
    Ok(())
}

#[tokio::test]
async fn natives_without_profile_targeting_keep_unbound_routing_with_no_target() -> TestResult {
    for caps in [native_version("0.51.1.2"), NativeCapabilities::default()] {
        let native = default_native(false, true);
        let view = BrowserView::capture(
            BrowserSession::new_with_native(
                native.clone(),
                crate::BrowserSessionHooks::default(),
                caps,
            ),
            None,
            None,
        )
        .await;
        assert_eq!(view.target_source(), None, "{caps}");
        assert!(view.binding().is_none());
        assert_eq!(view.list_pages().await?.pages.len(), 5);
        view.new_page("https://legacy.test/", NewPageOptions::default())
            .await?;
        assert!(native.calls("Browser.getProfiles").is_empty());
        assert!(native.calls("Browser.loadProfile").is_empty());
        assert!(
            native
                .calls("Browser.createTab")
                .iter()
                .all(|call| call.params.get("browserContextId").is_none())
        );
    }
    Ok(())
}

#[tokio::test]
async fn management_capture_never_loads_the_default() -> TestResult {
    let native = default_native(false, false);
    let view = BrowserView::capture_for_management(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        None,
        None,
    )
    .await;
    assert_eq!(view.target_source(), Some(TargetSource::Default));
    assert!(
        view.list_profiles()
            .await?
            .iter()
            .any(|profile| profile.directory == "Default")
    );
    let intent = view
        .resolve_intent(&ProfileSelector::Name("sales".into()), None)
        .await?;
    assert_eq!(intent.browser_profile_id.as_str(), "sales");
    assert!(native.calls("Browser.loadProfile").is_empty());
    Ok(())
}

#[tokio::test]
async fn facade_never_falls_back_to_global_routing_without_a_default() -> TestResult {
    // No profile has directory "Default": the facade must not treat the failed default as an
    // unbound view and hand out another profile's window or session.
    let native = Native::new();
    let browser = Browser::new_with_native(native.clone(), current_native());
    code(
        browser
            .get_active_page_for_window(WindowId(20))
            .await
            .err()
            .ok_or("unrestricted session returned")?,
        "default_profile_unavailable",
    );
    code(
        browser
            .new_page("https://nowhere.test/", NewPageOptions::default())
            .await
            .err()
            .ok_or("page created without a default")?,
        "default_profile_unavailable",
    );
    assert!(native.calls("Browser.createTab").is_empty());
    assert!(native.calls("Target.attachToTarget").is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_default_view_exposes_no_global_events() -> TestResult {
    let native = Native::new();
    let view = default_view(native.clone()).await;
    assert!(view.admission_error().is_some());
    let mut events = view.cdp_events();
    let _ = native.emit(CdpEvent {
        method: "Target.targetCreated".into(),
        params: json!({"targetInfo":{"targetId":"target-4","type":"page"}}),
        session_id: None,
    });
    let received = tokio::time::timeout(std::time::Duration::from_millis(200), events.recv()).await;
    assert!(
        !matches!(received, Ok(Ok(_))),
        "a view without a usable default relayed a global event"
    );
    Ok(())
}

#[tokio::test]
async fn one_admitted_default_view_opens_at_most_one_window() -> TestResult {
    // Default has no window. Several pages opened through the same admitted view, in order
    // or concurrently (Promise.all in a run), share the one window that view created.
    let native = default_native(true, false);
    let view = default_view(native.clone()).await;
    let first = view
        .new_page("https://one.test/", NewPageOptions::default())
        .await?;
    let second = view
        .new_page("https://two.test/", NewPageOptions::default())
        .await?;
    let (third, fourth) = tokio::join!(
        view.new_page("https://three.test/", NewPageOptions::default()),
        view.cdp(
            "Browser.createTab",
            json!({"url":"https://four.test/"}),
            None
        ),
    );
    let third = third?;
    fourth?;
    assert_eq!(native.calls("Browser.createWindow").len(), 1);
    assert_eq!(first.window_id, second.window_id);
    assert_eq!(first.window_id, third.window_id);
    let tabs = native.calls("Browser.createTab");
    assert_eq!(tabs.len(), 4);
    assert!(
        tabs.iter()
            .all(|call| call.params["windowId"].as_i64() == first.window_id.map(|id| id.0))
    );
    Ok(())
}

#[tokio::test]
async fn one_window_per_profile_across_concurrent_default_captures() -> TestResult {
    // Two concurrent runs capture separate BrowserViews over the same BrowserSession
    // while Default has no normal window yet (and a secondary profile is focused).
    // They must share a single-flight lock and open at most one inactive Default window.
    let native = default_native(true, false);
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );
    let first_view = BrowserView::capture(session.clone(), None, None).await;
    let second_view = BrowserView::capture(session, None, None).await;
    let (first, second) = tokio::join!(
        first_view.new_page("https://one.test/", NewPageOptions::default()),
        second_view.new_page("https://two.test/", NewPageOptions::default()),
    );
    let first = first?;
    let second = second?;
    assert_eq!(
        native.calls("Browser.createWindow").len(),
        1,
        "concurrent windowless captures on the same BrowserSession must open one window"
    );
    assert_eq!(first.window_id, second.window_id);
    assert_eq!(
        first.browser_profile_id.as_ref().map(|id| id.as_str()),
        Some("original")
    );
    assert_eq!(
        second.browser_profile_id.as_ref().map(|id| id.as_str()),
        Some("original")
    );
    Ok(())
}

#[tokio::test]
async fn lazy_explicit_profile_window_opens_once_across_concurrent_captures() -> TestResult {
    let native = Native::new();
    native.lock().windows.clear();
    native.lock().tabs.clear();
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );
    let binding = binding(None);
    let first_view = BrowserView::capture(session.clone(), Some(binding.clone()), None)
        .await
        .with_lazy_profile_window();
    let second_view = BrowserView::capture(session, Some(binding), None)
        .await
        .with_lazy_profile_window();
    let (first, second) = tokio::join!(
        first_view.new_page("https://one.test/", NewPageOptions::default()),
        second_view.new_page("https://two.test/", NewPageOptions::default()),
    );
    let first = first?;
    let second = second?;
    assert_eq!(native.calls("Browser.createWindow").len(), 1);
    assert_eq!(first.window_id, second.window_id);
    assert_eq!(
        first.browser_profile_id.as_ref().map(|id| id.as_str()),
        Some("eng")
    );
    Ok(())
}

#[tokio::test]
async fn credential_inventory_uses_selected_live_profile_without_opening_a_page() -> TestResult {
    use crate::credentials::CredentialListOptions;
    let native = Native::new();
    let scoped = view_on(native.clone(), native_version("0.51.2.7"), None).await;
    native.lock().tabs.clear();
    native.lock().windows.clear();
    let inventory = scoped
        .list_credentials(None, CredentialListOptions::default())
        .await?;
    assert_eq!(inventory.browser_profile_id.as_str(), "eng");
    assert!(inventory.credentials.is_empty());
    let calls = native.calls("Passwords.listCredentials");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].params["browserContextId"], "live-eng");
    assert!(calls[0].params.get("documentId").is_none());
    assert!(calls[0].session.is_none());
    assert!(native.calls("Browser.createTab").is_empty());
    assert!(native.calls("Browser.createWindow").is_empty());
    assert!(native.calls("Target.attachToTarget").is_empty());
    Ok(())
}

#[tokio::test]
async fn older_native_cannot_dispatch_credentials_but_keeps_profile_support() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    assert_eq!(scoped.list_profiles().await?.len(), 3);
    let failure = scoped
        .list_credentials(None, crate::credentials::CredentialListOptions::default())
        .await
        .err()
        .ok_or("unexpected credential support")?;
    assert_eq!(failure.code, "not_supported");
    assert!(native.calls("Passwords.listCredentials").is_empty());
    Ok(())
}

#[tokio::test]
async fn card_inventory_uses_selected_live_profile_without_opening_a_page() -> TestResult {
    let native = Native::new();
    let scoped = view_on(native.clone(), native_version("0.51.2.7"), None).await;
    native.lock().tabs.clear();
    native.lock().windows.clear();
    let inventory = scoped.list_payment_cards(None).await?;
    assert_eq!(inventory.browser_profile_id.as_str(), "eng");
    assert!(inventory.cards.is_empty());
    let calls = native.calls("Payments.listCards");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].params["browserContextId"], "live-eng");
    assert!(calls[0].params.get("documentId").is_none());
    assert!(calls[0].session.is_none());
    assert!(native.calls("Browser.createTab").is_empty());
    assert!(native.calls("Target.attachToTarget").is_empty());
    Ok(())
}

#[tokio::test]
async fn older_native_cannot_dispatch_payment_cards() -> TestResult {
    let native = Native::new();
    let scoped = view_on(native.clone(), native_version("0.51.2.6"), None).await;
    let failure = scoped
        .list_payment_cards(None)
        .await
        .err()
        .ok_or("unexpected payment card support")?;
    assert_eq!(failure.code, "not_supported");
    assert!(native.calls("Payments.listCards").is_empty());
    Ok(())
}

#[tokio::test]
async fn credential_cancellation_reaches_original_session_after_tab_leaves_its_pin() -> TestResult {
    use crate::credentials::CredentialSource;
    let native = Native::new();
    let scoped = view_on(
        native.clone(),
        native_version("0.51.2.7"),
        Some(WindowSelection::Pinned {
            window_id: WindowId(11),
        }),
    )
    .await;
    let page = page_id(&scoped, 1).await?;
    let hold = Arc::new(tokio::sync::Notify::new());
    *native
        .dispatch_hold
        .lock()
        .unwrap_or_else(|error| panic!("fixture poisoned: {error}")) =
        Some(("Passwords.fillCredential".into(), hold));
    let caller = tokio::spawn(async move {
        scoped
            .fill_credential(
                page,
                CredentialSource::Provided {
                    username: "synthetic-user".into(),
                    password: "synthetic-password".into(),
                },
            )
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        native.dispatch_started.notified(),
    )
    .await?;
    native.lock().tabs[0]["windowId"] = json!(12);
    caller.abort();
    assert!(caller.await.is_err());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while native.calls("Passwords.cancelOperation").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let cleanup = native.calls("Passwords.cancelOperation");
    let context = native.calls("Passwords.getContext");
    assert_eq!(cleanup[0].session, context[0].session);
    assert!(
        cleanup[0].params["operationId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    Ok(())
}

#[tokio::test]
async fn viewport_changes_never_reach_pages_outside_the_scope() -> TestResult {
    use crate::viewport::{ViewportMode, ViewportRequest, Viewports};
    let native = Native::new();
    let scoped = view(native.clone(), None)
        .await
        .with_viewports(Arc::new(Viewports::default()));
    // Tab 3 is the eng profile's popup, tab 4 belongs to the sales profile.
    for tab in [3, 4] {
        let page = page_id(&scoped, tab).await?;
        let refused = scoped
            .set_viewport(
                page,
                ViewportRequest::new(ViewportMode::Mobile, None)?,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .err()
            .ok_or("an out-of-scope page must be refused")?;
        code(refused, "page_out_of_scope");
    }
    for method in [
        "Emulation.setDeviceMetricsOverride",
        "Emulation.setUserAgentOverride",
        "Browser.getWindowForTarget",
        "Browser.setContentsSize",
        "Browser.setWindowBounds",
    ] {
        assert!(native.calls(method).is_empty(), "{method} was sent");
    }
    Ok(())
}

fn unbound_view(native: &Arc<Native>) -> BrowserView {
    BrowserView::unbound(
        BrowserSession::new_with_native(
            native.clone(),
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        Some(WindowId(11)),
    )
}

/// A tab opens on about:blank and is then navigated like `goto`, so the load's outcome is known:
/// creating it at the URL answers before the page commits and shows a failure as a page.
async fn opens_on_blank_then_navigates(view: BrowserView, native: &Arc<Native>) -> TestResult {
    let opened = view
        .open_page("https://opened.test/", NewPageOptions::default())
        .await?;
    assert_eq!(
        native.calls("Browser.createTab")[0].params["url"],
        "about:blank"
    );
    let navigations = native.calls("Page.navigate");
    assert_eq!(navigations.len(), 1);
    assert_eq!(navigations[0].params["url"], "https://opened.test/");
    assert!(matches!(opened.load, Some(Ok(_))), "{:?}", opened.load);
    // The page comes back as the navigation left it, not as the blank tab it was created on.
    assert_eq!(opened.page.url, "https://opened.test/");
    Ok(())
}

#[tokio::test]
async fn an_unbound_view_opens_a_tab_on_blank_then_navigates_it() -> TestResult {
    let native = Native::new();
    opens_on_blank_then_navigates(unbound_view(&native), &native).await
}

#[tokio::test]
async fn a_bound_view_opens_a_tab_on_blank_then_navigates_it() -> TestResult {
    let native = Native::new();
    let bound = view(
        native.clone(),
        Some(WindowSelection::Working {
            window_id: WindowId(11),
        }),
    )
    .await;
    opens_on_blank_then_navigates(bound, &native).await
}

#[tokio::test]
async fn a_tab_opened_on_blank_needs_no_navigation() -> TestResult {
    let native = Native::new();
    let opened = unbound_view(&native)
        .open_page("about:blank", NewPageOptions::default())
        .await?;
    assert!(opened.load.is_none());
    assert!(native.calls("Page.navigate").is_empty());
    Ok(())
}

/// The registry prunes the created entry during the load wait's admission refresh, and a
/// later listing re-adds the same tab under a new PageId. Open must return the live handle
/// for the tab, not the dead PageId it returned before (#4030); the load error itself is
/// preserved and a replacement target is still never adopted.
#[tokio::test]
async fn open_returns_the_live_page_id_when_registry_prunes_and_readds_during_load() -> TestResult {
    let native = Native::new();
    let scoped = view(
        native.clone(),
        Some(WindowSelection::Working {
            window_id: WindowId(11),
        }),
    )
    .await;
    let _ = page_id(&scoped, 1).await?;
    let pages = Arc::clone(&scoped.session.pages);
    let opening = tokio::spawn({
        let view = scoped.clone();
        async move {
            view.open_page("https://pruned.test/", NewPageOptions::default())
                .await
        }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        native.navigation_sent.notified(),
    )
    .await?;

    // Hold the load wait's next admission tab read so the registry changes below happen
    // between that refresh's entry lookup and its reply publication.
    let release_tab_read = Arc::new(tokio::sync::Notify::new());
    *native
        .dispatch_hold
        .lock()
        .unwrap_or_else(|err| panic!("fixture poisoned: {err}")) =
        Some(("Browser.getTabInfo".into(), release_tab_read.clone()));
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        native.dispatch_started.notified(),
    )
    .await?;

    let tab_id = TabId(5);
    let old = pages
        .get_info_by_tab(tab_id.clone())
        .await
        .ok_or("created tab was not registered")?;
    let saved = {
        let mut fixture = native.lock();
        let index = fixture
            .tabs
            .iter()
            .position(|tab| tab["tabId"] == json!(5))
            .ok_or("created tab not in fixture")?;
        fixture.tabs.remove(index)
    };
    let _ = pages.list().await?;
    assert!(
        pages.get_info(old.page_id.clone()).await.is_none(),
        "the listing pruned the created entry"
    );
    native.lock().tabs.push(saved);
    let _ = pages.list().await?;
    let readded = pages
        .get_info_by_tab(tab_id.clone())
        .await
        .ok_or("re-listed tab was not registered")?;
    assert_ne!(readded.page_id, old.page_id);

    *native
        .dispatch_hold
        .lock()
        .unwrap_or_else(|err| panic!("fixture poisoned: {err}")) = None;
    release_tab_read.notify_one();

    let result = tokio::time::timeout(std::time::Duration::from_secs(3), opening).await??;
    let opened = result?;
    assert_eq!(
        opened.page.page_id, readded.page_id,
        "open returned a dead page id instead of the live tab handle"
    );
    assert!(
        matches!(
            opened.load,
            Some(Err(CoreError::UnknownPage(_)))
                | Some(Err(CoreError::Target(TargetError::PageTargetChanged(_))))
        ),
        "the load error must be preserved: {:?}",
        opened.load
    );
    let live = scoped.page(opened.page.page_id.clone()).await?;
    assert_eq!(live.tab_id, tab_id);
    Ok(())
}

/// A bound `page_session` validates the page's live scope once and reuses that same pass
/// (and its fresh tab read) for the admission bracket around native attachment.
#[tokio::test]
async fn bound_page_session_reuses_the_admission_pass_for_attachment() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let page = page_id(&scoped, 1).await?;
    let counts = |native: &Native| {
        (
            native.calls("Browser.getProfiles").len(),
            native.calls("Browser.getWindows").len(),
            native.calls("Browser.getTabInfo").len(),
        )
    };
    let before = counts(&native);
    let session = scoped.page_session(page.clone()).await?;
    assert_eq!(session.target_id.as_str(), "target-1");
    let after = counts(&native);
    assert_eq!(after.0 - before.0, 1, "profile scope read");
    assert_eq!(after.1 - before.1, 1, "window scope read");
    assert_eq!(after.2 - before.2, 2, "before/after attachment tab reads");
    // An already attached session needs no native attachment, so one post-scope tab read
    // admits the cached session instead of bracketing a second refresh around it.
    let before = counts(&native);
    let again = scoped.page_session(page).await?;
    assert_eq!(again.session_id, session.session_id);
    let after = counts(&native);
    assert_eq!(after.0 - before.0, 1);
    assert_eq!(after.1 - before.1, 1);
    assert_eq!(after.2 - before.2, 1);
    Ok(())
}

/// A creating view refreshes its page with one `Browser.getTabInfo`: the creation receipt
/// check reuses the refresh's own reply instead of re-reading the same tab.
#[tokio::test]
async fn creating_view_fresh_reuses_the_tab_read_for_the_creation_receipt() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let page = page_id(&scoped, 1).await?;
    let info = scoped.page(page.clone()).await?;
    let creating = scoped.with_expected_created_page(&info)?;
    let before_tabs = native.calls("Browser.getTabInfo").len();
    let before_profiles = native.calls("Browser.getProfiles").len();
    let before_windows = native.calls("Browser.getWindows").len();
    let fresh = creating
        .refresh_page(page)
        .await?
        .ok_or("fresh page missing")?;
    assert!(fresh.same_incarnation(&info));
    assert_eq!(
        native.calls("Browser.getTabInfo").len() - before_tabs,
        1,
        "creation receipt check issued a duplicate Browser.getTabInfo"
    );
    assert_eq!(
        native.calls("Browser.getProfiles").len() - before_profiles,
        1
    );
    assert_eq!(native.calls("Browser.getWindows").len() - before_windows, 1);
    Ok(())
}

#[tokio::test]
async fn a_tab_whose_url_fails_to_load_stays_open_and_says_why() -> TestResult {
    let native = Native::new();
    native.lock().navigate_reply =
        Some(json!({"frameId":"frame","errorText":"net::ERR_NAME_NOT_RESOLVED"}));
    let view = unbound_view(&native);
    let opened = view
        .open_page("https://nowhere.test/", NewPageOptions::default())
        .await?;
    let Some(Err(error)) = &opened.load else {
        return Err(format!("expected a load failure, got {:?}", opened.load).into());
    };
    assert!(
        error.to_string().contains("net::ERR_NAME_NOT_RESOLVED"),
        "{error}"
    );
    assert!(
        view.list_pages()
            .await?
            .pages
            .iter()
            .any(|page| page.page_id == opened.page.page_id)
    );
    Ok(())
}

/// A tab reconciled onto a new target between its creation and its load is never navigated, and
/// keeps the identity its creation returned: the replacement is not adopted.
async fn a_replaced_tab_is_not_loaded_or_adopted(
    view: BrowserView,
    native: &Arc<Native>,
) -> TestResult {
    native.lock().replace_newest_on_attach = Some("replacement-target".into());
    let opened = view
        .open_page("https://opened.test/", NewPageOptions::default())
        .await?;
    assert!(
        native.calls("Page.navigate").is_empty(),
        "navigated a tab reconciled onto a new target"
    );
    assert!(
        matches!(
            opened.load,
            Some(Err(CoreError::Target(TargetError::PageTargetChanged(_))))
        ),
        "{:?}",
        opened.load
    );
    assert_ne!(opened.page.target_id.as_str(), "replacement-target");
    Ok(())
}

#[tokio::test]
async fn an_unbound_view_never_loads_or_adopts_a_replaced_tab() -> TestResult {
    let native = Native::new();
    a_replaced_tab_is_not_loaded_or_adopted(unbound_view(&native), &native).await
}

#[tokio::test]
async fn a_bound_view_never_loads_or_adopts_a_replaced_tab() -> TestResult {
    let native = Native::new();
    let bound = view(
        native.clone(),
        Some(WindowSelection::Working {
            window_id: WindowId(11),
        }),
    )
    .await;
    a_replaced_tab_is_not_loaded_or_adopted(bound, &native).await
}

#[test]
fn an_emitted_event_reaches_its_targeted_subscriber_and_not_the_broadcast() -> TestResult {
    let native = Native::new();
    let mut broadcast = native.events();
    let mut targeted = native.events_targeted("Runtime.bindingCalled");
    native.emit(CdpEvent {
        method: "Runtime.bindingCalled".into(),
        params: json!({ "name": "probe" }),
        session_id: None,
    })?;
    assert_eq!(targeted.try_recv()?.params["name"], "probe");
    assert!(
        broadcast.try_recv().is_err(),
        "a method with a live targeted subscriber must bypass the broadcast"
    );
    Ok(())
}

#[test]
fn a_legacy_transport_hands_its_targeted_subscriber_what_the_browser_emits() -> TestResult {
    let native = Native::new();
    let legacy = LegacyTransport(native.clone());
    let mut targeted = legacy.events_targeted("Runtime.bindingCalled");
    native.emit(CdpEvent {
        method: "Runtime.bindingCalled".into(),
        params: json!({ "name": "probe" }),
        session_id: None,
    })?;
    assert_eq!(targeted.try_recv()?.params["name"], "probe");
    Ok(())
}

fn withheld_profiles() -> crate::WithheldFeatures {
    crate::WithheldFeatures::none().with(NativeFeature::ProfileTargeting)
}

async fn withheld_view(native: Arc<Native>, binding: Option<TargetBinding>) -> BrowserView {
    BrowserView::capture_withholding(
        BrowserSession::new_with_native(
            native,
            crate::BrowserSessionHooks::default(),
            current_native(),
        ),
        binding,
        None,
        false,
        withheld_profiles(),
    )
    .await
}

/// A plan without profile choice still works in the original Default profile, the same as a
/// task that never chose one, but nothing can list, load or pick another profile.
#[tokio::test]
async fn withheld_profile_choice_keeps_default_routing_and_refuses_profile_calls() -> TestResult {
    let native = default_native(true, true);
    let view = withheld_view(native.clone(), None).await;
    assert_eq!(view.admission_error(), None);
    assert_eq!(view.target_source(), Some(TargetSource::Default));
    let opened = view
        .new_page("https://new.test/", NewPageOptions::default())
        .await?;
    assert_eq!(opened.window_id, Some(WindowId(30)));

    assert!(!view.supports(NativeFeature::ProfileTargeting));
    assert!(view.native().implements(NativeFeature::ProfileTargeting));
    let profiles_sent = native.calls("Browser.getProfiles").len();
    code(
        view.list_profiles()
            .await
            .err()
            .ok_or("profile listing ran while withheld")?,
        "plan_feature_unavailable: choosing a browser profile is part of ultrafast",
    );
    code(
        view.cdp("Browser.getProfiles", json!({}), None)
            .await
            .err()
            .ok_or("raw profile discovery ran while withheld")?,
        "plan_feature_unavailable",
    );
    assert_eq!(native.calls("Browser.getProfiles").len(), profiles_sent);
    Ok(())
}

/// A task bound to another profile stops instead of running in Default, sends nothing, and
/// keeps its binding so turning the plan back on resumes it there.
#[tokio::test]
async fn withheld_profile_choice_stops_a_task_bound_to_another_profile() -> TestResult {
    let native = Native::new();
    let view = withheld_view(native.clone(), Some(binding(None))).await;
    let error = view
        .admission_error()
        .ok_or("bound task was admitted while withheld")?
        .to_string();
    assert!(
        error.starts_with("plan_feature_unavailable: choosing a browser profile is part of ultrafast, which is off on this computer. This task was set to the eng profile, so it stopped instead of switching accounts."),
        "{error}"
    );
    assert_eq!(
        view.binding().map(|kept| kept.intent.name.as_str()),
        Some("eng")
    );
    assert!(native.calls("Browser.getProfiles").is_empty());
    assert!(native.calls("Browser.loadProfile").is_empty());
    Ok(())
}

/// Withholding only narrows choice: a task bound to the original Default profile runs.
#[tokio::test]
async fn withheld_profile_choice_admits_a_task_bound_to_default() -> TestResult {
    let native = default_native(true, true);
    let default_binding = TargetBinding {
        intent: TargetIntent {
            browser_profile_id: BrowserProfileId("original".into()),
            directory: crate::DEFAULT_PROFILE_DIRECTORY.into(),
            name: "Work".into(),
            window: None,
        },
        revision: 1,
    };
    let view = withheld_view(native, Some(default_binding)).await;
    assert_eq!(view.admission_error(), None);
    Ok(())
}

/// A browser whose only saved profile lives outside the `Default` directory (`Profile 2`).
fn single_profile_native() -> Arc<Native> {
    let native = Native::new();
    {
        let mut state = native.lock();
        state.profiles = vec![json!({"browserProfileId":"solo","name":"Personal",
            "directory":"Profile 2","loaded":true,"browserContextId":"live-solo"})];
        state.windows = vec![window(40, "solo", "normal", true)];
        state.tabs = vec![tab(41, 40, "solo")];
        state.groups.clear();
    }
    native
}

/// Without profile choice, the only saved profile is the one account there is: an unbound task
/// runs there whatever its directory, rather than failing for want of `Default`.
#[tokio::test]
async fn withheld_profile_choice_uses_the_only_profile_outside_default() -> TestResult {
    let view = withheld_view(single_profile_native(), None).await;
    assert_eq!(view.admission_error(), None);
    assert_eq!(view.target_source(), Some(TargetSource::Default));
    let effective = view.binding().ok_or("effective binding missing")?;
    assert_eq!(effective.intent.directory, "Profile 2");
    assert_eq!(effective.intent.name, "Personal");
    let opened = view
        .new_page("https://new.test/", NewPageOptions::default())
        .await?;
    assert_eq!(opened.window_id, Some(WindowId(40)));
    Ok(())
}

/// Several profiles keep the Default-only rule without profile choice.
#[tokio::test]
async fn withheld_profile_choice_with_several_profiles_still_uses_default() -> TestResult {
    let view = withheld_view(default_native(true, true), None).await;
    assert_eq!(view.admission_error(), None);
    let effective = view.binding().ok_or("effective binding missing")?;
    assert_eq!(effective.intent.directory, crate::DEFAULT_PROFILE_DIRECTORY);
    Ok(())
}

/// Several profiles and no `Default`: nothing is picked, and the error names what exists.
#[tokio::test]
async fn withheld_profile_choice_without_default_names_the_saved_profiles() -> TestResult {
    let view = withheld_view(Native::new(), None).await;
    let error = view
        .admission_error()
        .ok_or("an unbound task was admitted with no Default profile")?
        .to_string();
    assert!(
        error.starts_with("default_profile_unavailable: no profile with directory \"Default\" exists; saved profiles: \"eng\" (directory-eng), \"sales\" (directory-sales), \"closed\" (directory-closed)"),
        "{error}"
    );
    assert_eq!(view.binding(), None);
    Ok(())
}

/// With profile choice available the user can pick, so the unbound default stays `Default` only.
#[tokio::test]
async fn profile_choice_keeps_default_only_routing_for_a_single_other_profile() -> TestResult {
    let view = default_view(single_profile_native()).await;
    let error = view
        .admission_error()
        .ok_or("an unbound task left Default while profile choice was on")?
        .to_string();
    assert!(
        error.starts_with("default_profile_unavailable: no profile with directory \"Default\" exists; saved profiles: \"Personal\" (Profile 2)"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn bound_open_closes_the_created_tab_when_its_group_vanishes_before_joining() -> TestResult {
    let native = Native::new();
    native.lock().drop_group_on_create = Some("eng-group".into());
    native.lock().groups.push(json!({"groupId":"other-group","windowId":12,"title":"other","color":"red","collapsed":false,"tabIds":[2]}));
    let tabs_before: Vec<Value> = native.lock().tabs.clone();
    let scoped = view(native.clone(), None).await;
    scoped.list_pages().await?;
    let pages_before = scoped.known_page_ids().await;
    assert!(!pages_before.is_empty());
    let result = scoped
        .open_page(
            "https://group-gone.test",
            NewPageOptions {
                window_id: Some(WindowId(11)),
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::GroupOutOfScope(_)))
    ));
    assert_eq!(native.calls("Browser.createTab").len(), 1);
    let closed = native.calls("Browser.closeTab");
    assert_eq!(closed.len(), 1);
    let original_targets: Vec<Value> = tabs_before
        .iter()
        .map(|tab| tab["targetId"].clone())
        .collect();
    let closed_target = &closed[0].params["targetId"];
    assert!(closed_target.is_string(), "{:?}", closed[0].params);
    assert!(
        !original_targets.contains(closed_target),
        "closed a tab that existed before the open"
    );
    let targets_after: Vec<Value> = native
        .lock()
        .tabs
        .iter()
        .map(|tab| tab["targetId"].clone())
        .collect();
    assert_eq!(targets_after, original_targets);
    assert!(
        native
            .lock()
            .groups
            .iter()
            .any(|group| group["groupId"] == "other-group")
    );
    assert_eq!(scoped.known_page_ids().await, pages_before);
    Ok(())
}

#[tokio::test]
async fn bound_open_reports_a_group_that_vanishes_during_the_join_as_gone() -> TestResult {
    let native = Native::new();
    native.lock().drop_group_on_join = Some("eng-group".into());
    let tabs_before: Vec<Value> = native.lock().tabs.clone();
    let scoped = view(native.clone(), None).await;
    let result = scoped
        .open_page(
            "https://group-gone.test",
            NewPageOptions {
                window_id: Some(WindowId(11)),
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await;
    assert!(
        matches!(
            result,
            Err(CoreError::Target(TargetError::GroupOutOfScope(_)))
        ),
        "{result:?}"
    );
    assert_eq!(native.calls("Browser.closeTab").len(), 1);
    assert_eq!(native.lock().tabs, tabs_before);
    Ok(())
}

#[tokio::test]
async fn bound_open_closes_a_created_tab_whose_reply_cannot_be_checked() -> TestResult {
    let native = Native::new();
    native.lock().fail_tab_reads_after_create = true;
    let tabs_before: Vec<Value> = native.lock().tabs.clone();
    let scoped = view(native.clone(), None).await;
    let result = scoped
        .open_page(
            "https://unchecked.test",
            NewPageOptions {
                window_id: Some(WindowId(11)),
                ..NewPageOptions::default()
            },
        )
        .await;
    assert!(
        matches!(result, Err(CoreError::Cdp(CdpError::SessionGone))),
        "{result:?}"
    );
    assert_eq!(native.calls("Browser.createTab").len(), 1);
    let closed = native.calls("Browser.closeTab");
    assert_eq!(closed.len(), 1);
    assert_eq!(native.lock().tabs, tabs_before);
    Ok(())
}

#[tokio::test]
async fn bound_open_into_a_live_group_keeps_its_tab() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let opened = scoped
        .open_page(
            "about:blank",
            NewPageOptions {
                window_id: Some(WindowId(11)),
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await?;
    assert_eq!(opened.page.group_id.as_deref(), Some("eng-group"));
    assert!(native.calls("Browser.closeTab").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_group_still_listing_a_closing_tab_is_out_of_scope_not_unsupported() -> TestResult {
    let native = Native::new();
    native.lock().groups[0]["tabIds"] = json!([1, 999]);
    let scoped = view(native.clone(), None).await;
    let result = scoped
        .open_page(
            "about:blank",
            NewPageOptions {
                window_id: Some(WindowId(11)),
                tab_group_id: Some("eng-group".into()),
                ..NewPageOptions::default()
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::GroupOutOfScope(_)))
    ));
    assert!(native.calls("Browser.createTab").is_empty());
    Ok(())
}

#[tokio::test]
async fn retained_profile_placement_survives_focus_changes_and_honors_explicit_precedence()
-> TestResult {
    let native = default_native(true, true);
    {
        let mut state = native.lock();
        // Add a second user-owned normal window in Default (32) alongside existing Default window 30.
        state.windows.push(window(32, "original", "normal", false));
        state.tabs.push(tab(33, 32, "original"));
    }
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );

    // Focus moves across Default 30 -> Default 32 -> Sales 20 -> Default 30.
    // Ordinary Default captures on the same BrowserSession must keep reusing window 30.
    let mut placements = Vec::new();
    for focused in [30_i64, 32, 20, 30] {
        {
            let mut state = native.lock();
            for win in &mut state.windows {
                win["isActive"] = json!(win["windowId"] == focused);
            }
        }
        let view = BrowserView::capture(session.clone(), None, None).await;
        placements.push(view.scope()?.and_then(|scope| scope.placement_window));
    }
    assert_eq!(
        placements,
        vec![
            Some(WindowId(30)),
            Some(WindowId(30)),
            Some(WindowId(30)),
            Some(WindowId(30)),
        ]
    );

    // Explicit Working and Pinned selections take precedence without clobbering ordinary retention.
    let mut working_binding = binding(Some(WindowSelection::Working {
        window_id: WindowId(32),
    }));
    working_binding.intent.browser_profile_id = BrowserProfileId("original".into());
    working_binding.intent.directory = "Default".into();
    let working_view = BrowserView::capture(session.clone(), Some(working_binding), None).await;
    assert_eq!(
        working_view
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(WindowId(32))
    );
    let mut pinned_binding = binding(Some(WindowSelection::Pinned {
        window_id: WindowId(32),
    }));
    pinned_binding.intent.browser_profile_id = BrowserProfileId("original".into());
    pinned_binding.intent.directory = "Default".into();
    let pinned_view = BrowserView::capture(session.clone(), Some(pinned_binding), None).await;
    assert_eq!(
        pinned_view
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(WindowId(32))
    );

    // Ordinary capture still remembers window 30 after explicit selections.
    let back_ordinary = BrowserView::capture(session.clone(), None, None).await;
    assert_eq!(
        back_ordinary
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(WindowId(30))
    );

    // Closing retained window 30 revalidates cleanly to remaining eligible Default window 32.
    native.lock().windows.retain(|win| win["windowId"] != 30);
    let after_close = BrowserView::capture(session.clone(), None, None).await;
    assert_eq!(
        after_close
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(WindowId(32))
    );
    assert!(native.calls("Browser.createWindow").is_empty());

    // Closing window 32 triggers single-flight recovery across concurrent captures, and the
    // recovered window becomes the new retained placement even if another window opens later.
    native.lock().windows.retain(|win| win["windowId"] != 32);
    let (v1, v2) = tokio::join!(
        BrowserView::capture(session.clone(), None, None),
        BrowserView::capture(session.clone(), None, None),
    );
    let (p1, p2) = tokio::join!(
        v1.new_page("https://one.test/", NewPageOptions::default()),
        v2.new_page("https://two.test/", NewPageOptions::default()),
    );
    let p1 = p1?;
    let p2 = p2?;
    assert_eq!(p1.window_id, p2.window_id);
    let recovered = p1.window_id.ok_or("missing recovered window")?;
    assert_eq!(native.calls("Browser.createWindow").len(), 1);
    {
        let mut state = native.lock();
        state.windows.push(window(99, "original", "normal", true));
        for win in &mut state.windows {
            win["isActive"] = json!(win["windowId"] == 99);
        }
    }
    let after_extra = BrowserView::capture(session, None, None).await;
    assert_eq!(
        after_extra
            .scope()?
            .and_then(|scope| scope.placement_window),
        Some(recovered)
    );
    Ok(())
}

#[tokio::test]
async fn scoped_default_close_uses_only_the_exact_target_without_exposing_raw_cdp() -> TestResult {
    for explicit in [false, true] {
        for count in [1, 2] {
            let native = default_native(true, true);
            let (profile, window_id, id) = if explicit {
                ("eng", 11, 1)
            } else {
                ("original", 30, 31)
            };
            {
                let mut state = native.lock();
                state.tabs = vec![tab(id, window_id, profile)];
                if count == 2 {
                    state.tabs.push(tab(99, window_id, profile));
                }
            }
            let scoped = if explicit {
                view(native.clone(), None).await
            } else {
                default_view(native.clone()).await
            };
            assert_eq!(
                scoped.target_source(),
                Some(if explicit {
                    TargetSource::Explicit
                } else {
                    TargetSource::Default
                })
            );
            let page = scoped.list_pages().await?.pages.remove(0);
            let selector = json!({"targetId":page.target_id.as_str()});
            assert!(
                scoped
                    .cdp("Target.closeTarget", selector.clone(), None)
                    .await
                    .is_err()
            );
            if count == 1 {
                scoped
                    .cdp(
                        "Browser.createTab",
                        json!({"windowId":window_id,"background":true,"url":"chrome://newtab/"}),
                        None,
                    )
                    .await?;
            }
            scoped
                .prepare_target_close(page.tab_id, &page.target_id)
                .await?
                .await?;
            let calls = native.calls("Target.closeTarget");
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].params, selector);
            assert!(native.calls("Browser.closeTab").is_empty());
            assert!(native.calls("Page.close").is_empty());
            let left = scoped.list_pages().await?.pages;
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].window_id, page.window_id);
            assert_eq!(left[0].browser_profile_id, page.browser_profile_id);
            assert_ne!(left[0].target_id, page.target_id);
        }
    }
    Ok(())
}

#[tokio::test]
async fn scoped_default_close_rejects_foreign_swapped_and_reconnected_targets() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    let page = scoped.list_pages().await?.pages.remove(0);
    for (id, target) in [(4, "target-4"), (1, "target-2"), (1, "")] {
        assert!(
            scoped
                .prepare_target_close(TabId(id), &TargetId(target.into()))
                .await
                .is_err()
        );
    }
    native.lock().tabs[0]["targetId"] = json!("swap");
    assert!(
        scoped
            .prepare_target_close(page.tab_id, &page.target_id)
            .await
            .is_err()
    );
    native.lock().tabs[0]["targetId"] = json!(page.target_id);
    let send = scoped
        .prepare_target_close(page.tab_id, &page.target_id)
        .await?;
    let release = Arc::new(tokio::sync::Notify::new());
    *native
        .dispatch_hold
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        Some(("Target.closeTarget".into(), release.clone()));
    let reconnect = async {
        native.dispatch_started.notified().await;
        native.reconnect();
        release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(send, reconnect)
    })
    .await?;
    assert!(matches!(
        result,
        Err(CoreError::Target(TargetError::ProfileGone(_)))
    ));
    assert!(native.calls("Target.closeTarget").is_empty());
    Ok(())
}

#[tokio::test]
async fn scoped_bulk_close_refuses_foreign_members_before_dispatch() -> TestResult {
    let native = Native::new();
    let scoped = view(native.clone(), None).await;
    for (method, params) in [
        ("Browser.closeWindow", json!({"windowId":20})),
        ("Browser.closeTabGroup", json!({"groupId":"missing"})),
        ("Target.closeTarget", json!({"targetId":"target-1"})),
    ] {
        assert!(scoped.prepare_close_command(method, params).await.is_err());
        assert!(native.calls(method).is_empty());
    }
    let close = scoped
        .prepare_close_command("Browser.closeWindow", json!({"windowId":12}))
        .await?;
    assert!(native.calls("Browser.closeWindow").is_empty());
    close.await?;
    assert_eq!(native.calls("Browser.closeWindow").len(), 1);
    Ok(())
}

#[tokio::test]
async fn deferred_default_capture_loads_lazily_on_first_work_not_management() -> TestResult {
    let native = default_native(false, false);
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );
    let (v1, v2) = tokio::join!(
        BrowserView::capture_deferred_default(
            session.clone(),
            None,
            None,
            crate::WithheldFeatures::none(),
        ),
        BrowserView::capture_deferred_default(session, None, None, crate::WithheldFeatures::none(),),
    );
    assert!(v1.needs_default_load());
    assert!(v2.needs_default_load());
    assert!(native.calls("Browser.loadProfile").is_empty());
    assert!(!v1.list_profiles().await?.is_empty());
    assert!(v1.list_pages().await?.pages.is_empty());
    assert!(v1.list_windows().await?.is_empty());
    assert!(native.calls("Browser.loadProfile").is_empty());

    // Concurrent first browser work loads Default once and opens one shared window.
    let (p1, p2) = tokio::join!(
        v1.new_page("https://one.test/", NewPageOptions::default()),
        v2.new_page("https://two.test/", NewPageOptions::default()),
    );
    let p1 = p1?;
    let p2 = p2?;
    assert_eq!(native.calls("Browser.loadProfile").len(), 1);
    assert_eq!(native.calls("Browser.createWindow").len(), 1);
    assert_eq!(p1.window_id, p2.window_id);
    assert!(!v1.needs_default_load());
    assert_eq!(v1.placement_window().await, p1.window_id);
    Ok(())
}

#[tokio::test]
async fn prepare_load_profile_validates_before_send_and_preserves_transport_errors() -> TestResult {
    let native = default_native(true, false);
    let session = BrowserSession::new_with_native(
        native.clone(),
        crate::BrowserSessionHooks::default(),
        current_native(),
    );
    let view =
        BrowserView::capture_deferred_default(session, None, None, crate::WithheldFeatures::none())
            .await;
    let missing = view
        .prepare_load_profile(&BrowserProfileId("absent".into()))
        .await
        .err()
        .ok_or("missing profile should fail before returning send")?;
    code(missing, "profile_not_found");
    assert!(native.calls("Browser.loadProfile").is_empty());

    // Add an unloaded profile, validate it, then remove it before polling the send future so
    // the mock emits a non-Protocol transport error (`CdpError::SessionGone`).
    native.lock().profiles.push(json!({
        "browserProfileId": "ops",
        "name": "Ops",
        "directory": "Profile 3",
        "loaded": false,
    }));
    let send = view
        .prepare_load_profile(&BrowserProfileId("ops".into()))
        .await?;
    assert!(native.calls("Browser.loadProfile").is_empty());
    native
        .lock()
        .profiles
        .retain(|profile| profile["browserProfileId"] != "ops");
    let err = send
        .await
        .err()
        .ok_or("transport error during load should fail")?;
    assert!(
        matches!(err, CoreError::Cdp(CdpError::SessionGone)),
        "expected raw transport error for ambiguity, got {err:?}"
    );
    Ok(())
}
