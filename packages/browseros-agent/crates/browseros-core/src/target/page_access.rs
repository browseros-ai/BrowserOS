//! Reusable page capabilities retain both the call's scope and the page's target incarnation.
//! Observer state remains shared; only acquisition and protocol dispatch carry these guards.
use super::{BrowserView, CapturedScope, NativeWindow, cdp_policy};
use crate::{
    CoreError, FrameId, PageAdmission, ProtocolSession, SessionId, TargetError, TargetId,
    connection::ProtocolAdmission,
    pages::{PageInfo, PageSession},
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) struct PageAccess {
    view: BrowserView,
    page: crate::PageId,
    target: TargetId,
    /// The incarnation this capability was seeded from. Kept so a load wait can
    /// tell a pruned registry entry (same tab, same target: re-register it)
    /// from a closed tab (hand back this snapshot as the load-error handle).
    original: PageInfo,
}
impl PageAccess {
    pub(super) fn new(view: BrowserView, page: PageInfo) -> Self {
        Self {
            view,
            target: page.target_id.clone(),
            page: page.page_id.clone(),
            original: page,
        }
    }
    pub(crate) async fn fresh(&self) -> Result<PageInfo, CoreError> {
        let fresh = self.view.page(self.page.clone()).await?;
        if fresh.target_id != self.target {
            return Err(TargetError::PageTargetChanged(self.page.clone()).into());
        }
        Ok(fresh)
    }
    /// Admission for the waits of a load already in flight (`wait_for_load` and
    /// its document wait, and the `load_opened` readback). The agent08 race:
    /// a concurrent global listing prunes or re-lists this entry mid-load, so
    /// `fresh()` reports `UnknownPage` for a tab that is still loading on the
    /// session the wait already holds. Here that is recovered, not propagated:
    ///
    /// - registry holds this page id on the same target: admit it;
    /// - registry holds it (under any page id) on a *different* target:
    ///   `PageTargetChanged`, exactly as [`Self::fresh`] — a genuine swap is
    ///   never adopted by a load wait;
    /// - the page id is unknown but the same tab + target reappear in a fresh
    ///   listing: re-register that incarnation under the original page id
    ///   ([`crate::pages::PageManager::restore_incarnation`]) and admit it, so
    ///   the handle handed back is live, not dead;
    /// - the tab is gone from a fresh listing altogether: hand back the
    ///   creation snapshot. The wait keeps polling the session it holds and
    ///   ends partial (or on the target error a dead session raises); the
    ///   caller reports that as its load error carrying this handle, and the
    ///   handle stops resolving only once the tab is actually closed/destroyed.
    ///
    /// Every other caller keeps [`Self::fresh`]'s strictness.
    pub(crate) async fn fresh_during_load(&self) -> Result<PageInfo, CoreError> {
        match self.view.page(self.page.clone()).await {
            Ok(fresh) if fresh.target_id == self.target => Ok(fresh),
            Ok(_) => Err(TargetError::PageTargetChanged(self.page.clone()).into()),
            Err(CoreError::UnknownPage(_)) => self.reregister_during_load().await,
            Err(error) => Err(error),
        }
    }

    /// Exit re-resolution after a load wait (W2-17 fix #3): like
    /// [`Self::fresh_during_load`], except a replacement target for the same
    /// tab is *adopted* — the tab is the stable identity, its target churned
    /// mid-commit — and handed back under this page id, never as an error and
    /// never as the replaced incarnation. A tab that is gone altogether falls
    /// back to the creation snapshot, as in `fresh_during_load`.
    pub(crate) async fn fresh_after_load(&self) -> Result<PageInfo, CoreError> {
        match self.fresh_during_load().await {
            Ok(info) => Ok(info),
            Err(CoreError::Target(TargetError::PageTargetChanged(_))) => {
                match self.adopt_by_tab().await? {
                    Some(info) => Ok(info),
                    None => Err(TargetError::PageTargetChanged(self.page.clone()).into()),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// The registry entry now describing this capability's tab, under this
    /// capability's page id, whatever target it currently sits on. `None`
    /// when no entry matches the tab with the creation's profile/context.
    async fn adopt_by_tab(&self) -> Result<Option<PageInfo>, CoreError> {
        if let Some(entry) = self.view.session.pages.get_info(self.page.clone()).await
            && entry.tab_id == self.original.tab_id
            && entry.browser_profile_id == self.original.browser_profile_id
            && entry.live_browser_context_id == self.original.live_browser_context_id
        {
            return Ok(Some(entry));
        }
        let pages = self.view.session.pages.list().await?;
        let Some(found) = pages
            .iter()
            .find(|info| info.tab_id == self.original.tab_id)
        else {
            return Ok(None);
        };
        if found.browser_profile_id != self.original.browser_profile_id
            || found.live_browser_context_id != self.original.live_browser_context_id
        {
            return Ok(None);
        }
        Ok(Some(
            self.view
                .session
                .pages
                .restore_incarnation(PageInfo {
                    page_id: self.page.clone(),
                    ..found.clone()
                })
                .await?,
        ))
    }

    async fn reregister_during_load(&self) -> Result<PageInfo, CoreError> {
        // The refresh that just reported UnknownPage already listed once; a
        // mid-commit tab can be missing from that snapshot and present in the
        // next, so look once more before falling back to the snapshot.
        let pages = self.view.session.pages.list().await?;
        let Some(found) = pages
            .iter()
            .find(|info| info.tab_id == self.original.tab_id)
        else {
            return Ok(self.original.clone());
        };
        if found.target_id != self.target
            || found.browser_profile_id != self.original.browser_profile_id
            || found.live_browser_context_id != self.original.live_browser_context_id
        {
            return Err(TargetError::PageTargetChanged(self.page.clone()).into());
        }
        self.view
            .session
            .pages
            .restore_incarnation(PageInfo {
                page_id: self.page.clone(),
                ..found.clone()
            })
            .await
    }
    pub(crate) async fn session(self: &Arc<Self>) -> Result<PageSession, CoreError> {
        self.session_admitted(None).await
    }
    /// Both acquisition paths use the same Core checks and returned capability. Legacy calls
    /// supply no additional hook; a caller's hook never replaces Core's admission or guard.
    pub(super) async fn session_admitted(
        self: &Arc<Self>,
        additional: Option<&dyn PageAdmission>,
    ) -> Result<PageSession, CoreError> {
        let live = self.view.validate_live().await?;
        let admission = Admission {
            access: self,
            scope: live.as_ref().map(|live| &live.scope),
            windows: live.as_ref().map_or(&[], |live| live.windows.as_slice()),
            additional,
        };
        let mut session = self
            .view
            .session
            .pages
            .get_session_admitted_with_epoch(
                self.page.clone(),
                &admission,
                self.view.epoch_guard()?,
            )
            .await?;
        self.fresh().await?;
        session.session = session.session.with_admission(Arc::new(PageProtocol {
            access: self.clone(),
            root_session: session.session_id.clone(),
        }));
        Ok(session)
    }
    /// The endpoint for the main frame (`None`) or one of this page's child frames. A child
    /// is bound to this page through the parents that resolved it: Page.getFrameTree omits
    /// remote frames, so each parent must keep reporting the frame's owner element instead
    /// (see `FrameProtocol`). A same-process child shares its parent's endpoint and admission.
    pub(crate) fn frame_session(
        self: &Arc<Self>,
        session: ProtocolSession,
        frame: Option<FrameId>,
    ) -> BoxFuture<'_, Result<ProtocolSession, CoreError>> {
        // Boxed: ref resolution, input and the run bridge embed this future, and inlining the
        // owner climb grew them enough to overflow a worker stack in debug builds.
        Box::pin(async move {
            let root = self.session().await?;
            let Some(frame) = frame else {
                return if session.same_session(&root.session) {
                    Ok(root.session)
                } else {
                    Err(cdp_policy::unsupported("frame_session"))
                };
            };
            self.child_session(root.session, session, frame).await
        })
    }

    async fn child_session(
        self: &Arc<Self>,
        root: ProtocolSession,
        session: ProtocolSession,
        frame: FrameId,
    ) -> Result<ProtocolSession, CoreError> {
        let frames = self.view.session.frames();
        let foreign = |frame: &FrameId| {
            CoreError::Message(format!(
                "Frame {} is no longer part of page {:?}",
                frame.as_str(),
                self.page
            ))
        };
        // Climb the recorded parents to this page's root. Each frame must still be on the
        // endpoint its parent read it through. An OOPIF that detached or re-attached waits for
        // a new capture rather than lending its node ids to another process, including the
        // page's own endpoint the registry falls back to. An intermediate parent must be an
        // OOPIF's own endpoint, so the climb only reaches targets recorded under this page.
        let mut child = frame.clone();
        let mut endpoint = session.session_id().cloned();
        let mut chain = vec![(frame, session)];
        loop {
            let link = frames
                .frame_link(&child)
                .await
                .filter(|link| endpoint.as_ref() == Some(&link.endpoint))
                .ok_or_else(|| foreign(&child))?;
            if root.session_id() == Some(&link.parent) {
                break;
            }
            let owner = frames
                .oopif_for_session(&link.parent)
                .await
                .filter(|owner| chain.iter().all(|(seen, _)| seen != owner))
                .ok_or_else(|| foreign(&child))?;
            let parent =
                ProtocolSession::for_session(self.view.session.connection(), link.parent.clone());
            chain.push((owner.clone(), parent));
            child = owner;
            endpoint = Some(link.parent);
        }
        let mut admitted = root;
        for (frame, session) in chain.into_iter().rev() {
            // A same-process child shares its parent's endpoint and so its admission.
            if session.same_session(&admitted) {
                continue;
            }
            let owner = admitted
                .send_value("DOM.getFrameOwner", json!({"frameId":frame.as_str()}))
                .await?;
            let backend = owner["backendNodeId"]
                .as_i64()
                .ok_or_else(|| CoreError::Message("Frame owner has no backend node".into()))?;
            admitted = self
                .frame_capability(session, frame, admitted, backend)
                .await?;
        }
        Ok(admitted)
    }

    pub(crate) fn epoch_guard(&self) -> Result<Option<crate::connection::EpochGuard>, CoreError> {
        self.view.epoch_guard()
    }

    pub(super) async fn frame_capability(
        self: &Arc<Self>,
        session: ProtocolSession,
        frame: FrameId,
        parent: ProtocolSession,
        backend: i64,
    ) -> Result<ProtocolSession, CoreError> {
        let endpoint = session
            .session_id()
            .cloned()
            .ok_or_else(|| cdp_policy::unsupported("frame_session"))?;
        Ok(session
            .with_epoch_guard(self.epoch_guard()?)
            .with_admission(Arc::new(FrameProtocol {
                access: self.clone(),
                parent,
                frame,
                endpoint,
                backend,
            })))
    }
}
struct FrameProtocol {
    access: Arc<PageAccess>,
    parent: ProtocolSession,
    frame: FrameId,
    endpoint: SessionId,
    backend: i64,
}
impl ProtocolAdmission for FrameProtocol {
    fn check<'a>(
        &'a self,
        method: &'a str,
        params: &'a Value,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            self.access.fresh().await?;
            cdp_policy::page_method(method, params)?;
            let owner = self
                .parent
                .send_value("DOM.getFrameOwner", json!({"frameId":self.frame.as_str()}))
                .await?;
            if owner["backendNodeId"].as_i64() != Some(self.backend)
                || !self
                    .access
                    .view
                    .session
                    .frames()
                    .frame_session_matches(&self.frame, &self.endpoint)
                    .await
            {
                return Err(CoreError::Message(format!(
                    "Frame {} is no longer part of page {:?}",
                    self.frame.as_str(),
                    self.access.page
                )));
            }
            self.access.fresh().await?;
            Ok(())
        })
    }
}
struct Admission<'a> {
    access: &'a PageAccess,
    scope: Option<&'a CapturedScope>,
    windows: &'a [NativeWindow],
    additional: Option<&'a dyn PageAdmission>,
}
impl PageAdmission for Admission<'_> {
    fn admit(&self, fresh: &PageInfo) -> Result<(), CoreError> {
        if let Some(scope) = self.scope {
            self.access.view.check_epoch(scope)?;
            scope.admit_page(fresh, self.windows)?;
        }
        if let Some(guard) = self.access.epoch_guard()? {
            guard.check(self.access.view.session.connection().as_ref())?;
        }
        if fresh.target_id != self.access.target {
            return Err(TargetError::PageTargetChanged(fresh.page_id.clone()).into());
        }
        // A caller must never observe or authorize an incarnation Core has already refused.
        if let Some(additional) = self.additional {
            additional.admit(fresh)?;
        }
        Ok(())
    }
}
struct PageProtocol {
    access: Arc<PageAccess>,
    root_session: SessionId,
}
impl ProtocolAdmission for PageProtocol {
    fn check<'a>(
        &'a self,
        method: &'a str,
        params: &'a Value,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let fresh = self.access.fresh().await?;
            cdp_policy::page_method(method, params)?;
            let owner = self
                .access
                .view
                .session
                .pages
                .page_for_session(&self.root_session)
                .await;
            if owner.is_none_or(|owner| {
                owner.page_id != fresh.page_id || owner.target_id != self.access.target
            }) {
                return Err(TargetError::PageTargetChanged(fresh.page_id).into());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use crate::{Browser, CdpConnection, NativeCapabilities, TargetBinding, TargetIntent};
    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use std::{
        collections::{HashMap, HashSet},
        sync::{
            Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };
    use tokio::sync::{broadcast, mpsc};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type Calls = Vec<(String, Option<SessionId>)>;

    /// A page `root` embedding the OOPIF `cross`, which holds the same-process frame `same`
    /// and the OOPIF `deep`: A -> B -> {B, A}. `split_tree` answers Page.getFrameTree as
    /// Chromium does, without remote frames, so only DOM owners connect the sessions.
    struct Native {
        tree: Mutex<Value>,
        split_tree: std::sync::atomic::AtomicBool,
        owner_changed: std::sync::atomic::AtomicBool,
        tab: Mutex<Value>,
        calls: Mutex<Calls>,
        mouse: Mutex<Vec<(Option<SessionId>, Value)>>,
        epoch: AtomicU64,
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
        /// Attachments made per target. Each mints a fresh session id; the first keeps the
        /// plain `session-<target>` name the frame tests address.
        attachments: Mutex<HashMap<String, usize>>,
        /// Sessions Chromium dropped without Neo hearing: every command sent on one is refused
        /// as gone, and no detach event is emitted for it.
        killed: Mutex<HashSet<SessionId>>,
        /// Key events the page received, with the session that delivered each.
        keys: Mutex<Vec<(Option<SessionId>, Value)>>,
        /// Kills the session that delivers the next keyDown, right after delivering it: a
        /// session that dies in the middle of an action.
        kill_after_key_down: std::sync::atomic::AtomicBool,
    }

    impl Native {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                tree: Mutex::new(json!({"frame":{"id":"root"},"childFrames":[{
                    "frame":{"id":"cross"},"childFrames":[{"frame":{"id":"same"}},{"frame":{"id":"deep"}}]
                }]})),
                split_tree: std::sync::atomic::AtomicBool::new(false),
                owner_changed: std::sync::atomic::AtomicBool::new(false),
                tab: Mutex::new(json!({"tabId":1,"targetId":"page","windowId":11,
                    "url":"https://local.test","title":"test","isActive":true,"isLoading":false,
                    "loadProgress":1.0,"isPinned":false,"isHidden":false,
                    "browserProfileId":"eng","liveBrowserContextId":"live-eng"})),
                calls: Mutex::new(Vec::new()),
                mouse: Mutex::new(Vec::new()),
                epoch: AtomicU64::new(1),
                events: broadcast::channel(32).0,
                targeted: TargetedEvents::default(),
                attachments: Mutex::new(HashMap::new()),
                killed: Mutex::new(HashSet::new()),
                keys: Mutex::new(Vec::new()),
                kill_after_key_down: std::sync::atomic::AtomicBool::new(false),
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

        fn called(&self, method: &str) -> Result<bool, Box<dyn std::error::Error>> {
            Ok(self
                .calls
                .lock()
                .map_err(|_| "poisoned")?
                .iter()
                .any(|(called, _)| called == method))
        }

        /// Drops `session` the way a lost `Target.detachedFromTarget` leaves it.
        fn kill(&self, session: &str) -> TestResult {
            self.killed
                .lock()
                .map_err(|_| "poisoned")?
                .insert(session.into());
            Ok(())
        }

        /// Every command sent since the last take, refused ones included.
        fn take_calls(&self) -> Result<Calls, Box<dyn std::error::Error>> {
            Ok(std::mem::take(
                &mut *self.calls.lock().map_err(|_| "poisoned")?,
            ))
        }

        fn mint_session(&self, target: &str) -> Result<String, CdpError> {
            let mut attachments = self.attachments.lock().map_err(|_| CdpError::SessionGone)?;
            let count = attachments.entry(target.to_owned()).or_default();
            *count += 1;
            Ok(if *count == 1 {
                format!("session-{target}")
            } else {
                format!("session-{target}-{count}")
            })
        }

        /// The document each session or same-process frame shows: its controls, then owners.
        fn ax_tree(params: &Value, session: Option<&SessionId>) -> Value {
            let (button, name, backend, owners): (_, _, _, &[(&str, i64)]) =
                match (session.map(SessionId::as_str), params["frameId"].as_str()) {
                    (Some("session-cross"), Some("same")) => {
                        ("same-button", "Nested frame target", 21, &[])
                    }
                    (Some("session-cross"), None) => (
                        "cross-button",
                        "Remote frame target",
                        11,
                        &[("same-owner", 2), ("deep-owner", 3)],
                    ),
                    (Some("session-deep"), None) => ("deep-button", "Deep frame target", 31, &[]),
                    _ => ("root-button", "Root target", 10, &[("cross-owner", 1)]),
                };
            let mut children = vec![button];
            children.extend(owners.iter().map(|(id, _)| *id));
            let mut nodes = vec![
                json!({"nodeId":"document","role":{"type":"internalRole","value":"RootWebArea"},"childIds":children}),
                json!({"nodeId":button,"backendDOMNodeId":backend,"role":{"type":"internalRole","value":"button"},"name":{"type":"computedString","value":name}}),
            ];
            nodes.extend(owners.iter().map(|(id, backend)| {
                json!({"nodeId":id,"backendDOMNodeId":backend,"role":{"type":"internalRole","value":"Iframe"},"name":{"type":"computedString","value":id}})
            }));
            json!({ "nodes": nodes })
        }

        fn reply(
            &self,
            expected: Option<u64>,
            method: &str,
            params: Value,
            session: Option<&SessionId>,
        ) -> Result<Value, CdpError> {
            if let Some(expected) = expected {
                let actual = self.connection_epoch();
                if expected != actual {
                    return Err(CdpError::ConnectionEpochChanged { expected, actual });
                }
            }
            self.calls
                .lock()
                .map_err(|_| CdpError::SessionGone)?
                .push((method.into(), session.cloned()));
            if let Some(session) = session
                && self
                    .killed
                    .lock()
                    .map_err(|_| CdpError::SessionGone)?
                    .contains(session)
            {
                return Err(CdpError::SessionGone);
            }
            Ok(match method {
                "Browser.getProfiles" => {
                    json!({"profiles":[{"browserProfileId":"eng","name":"eng","directory":"directory-eng","loaded":true,"browserContextId":"live-eng"}]})
                }
                "Browser.getWindows" => {
                    json!({"windows":[{"windowId":11,"windowType":"normal","bounds":{},"isActive":true,"isVisible":true,"tabCount":1,"browserProfileId":"eng","liveBrowserContextId":"live-eng"}]})
                }
                "Browser.getTabs" => {
                    json!({"tabs":[self.tab.lock().map_err(|_| CdpError::SessionGone)?.clone()]})
                }
                "Browser.getTabInfo" => {
                    json!({"tab":self.tab.lock().map_err(|_| CdpError::SessionGone)?.clone()})
                }
                "Target.attachToTarget" => {
                    json!({"sessionId":self.mint_session(params["targetId"].as_str().unwrap_or_default())?})
                }
                "Page.getFrameTree" => {
                    if self.split_tree.load(Ordering::SeqCst) {
                        match session.map(SessionId::as_str) {
                            Some("session-cross") => {
                                json!({"frameTree":{"frame":{"id":"cross"},"childFrames":[{"frame":{"id":"same"}}]}})
                            }
                            Some("session-deep") => json!({"frameTree":{"frame":{"id":"deep"}}}),
                            _ => json!({"frameTree":{"frame":{"id":"root"}}}),
                        }
                    } else {
                        json!({"frameTree":self.tree.lock().map_err(|_| CdpError::SessionGone)?.clone()})
                    }
                }
                "DOM.getDocument" => {
                    if session.is_some_and(|id| id.as_str() == "session-cross") {
                        json!({"root":{"nodeType":9,"children":[
                            {"nodeName":"IFRAME","frameId":"same","backendNodeId":2,"contentDocument":{"nodeType":9}},
                            {"nodeName":"IFRAME","frameId":"deep","backendNodeId":3}
                        ]}})
                    } else if session.is_some_and(|id| id.as_str() == "session-deep") {
                        json!({"root":{"nodeType":9}})
                    } else if self.tree.lock().map_err(|_| CdpError::SessionGone)?["childFrames"]
                        .is_array()
                    {
                        json!({"root":{"nodeType":9,"children":[{"nodeName":"DIV","shadowRoots":[{"shadowRootType":"closed","children":[{"nodeName":"IFRAME","frameId":"cross","backendNodeId":1}]}]}]}})
                    } else {
                        json!({"root":{"nodeType":9}})
                    }
                }
                "DOM.getFrameOwner" => {
                    if !self.tree.lock().map_err(|_| CdpError::SessionGone)?["childFrames"]
                        .is_array()
                    {
                        return Err(CdpError::SessionGone);
                    }
                    // Like Chromium, only the endpoint whose document holds the owner answers.
                    let backend = match (session.map(SessionId::as_str), params["frameId"].as_str())
                    {
                        // Any attachment of the page, including one made after its first died.
                        (Some(page), Some("cross")) if page.starts_with("session-page") => 1,
                        (Some("session-cross"), Some("same")) => 2,
                        (Some("session-cross"), Some("deep")) => 3,
                        _ => {
                            return Err(CdpError::Protocol {
                                code: -32000,
                                message: "Frame with the given id does not belong to the target."
                                    .into(),
                            });
                        }
                    };
                    json!({"backendNodeId":if self.owner_changed.load(Ordering::SeqCst) { 99 } else { backend }})
                }
                "DOM.describeNode" => match params["backendNodeId"].as_i64() {
                    Some(1) => json!({"node":{"frameId":"cross"}}),
                    Some(2) => json!({"node":{"contentDocument":{"frameId":"same"}}}),
                    Some(3) => json!({"node":{"frameId":"deep"}}),
                    _ => json!({"node":{}}),
                },
                "Accessibility.getFullAXTree" => Self::ax_tree(&params, session),
                "DOM.resolveNode" => json!({"object":{"objectId":"node"}}),
                "DOM.getContentQuads" => {
                    // Centered on (backend, backend) in the endpoint's own coordinates.
                    let at = params["backendNodeId"].as_f64().unwrap_or_default();
                    json!({"quads":[[at - 1.0, at - 1.0, at + 1.0, at - 1.0, at + 1.0, at + 1.0, at - 1.0, at + 1.0]]})
                }
                "Runtime.callFunctionOn"
                    if params["functionDeclaration"]
                        .as_str()
                        .is_some_and(|function| function.contains("browserosProbeClick")) =>
                {
                    // This fixture tests admission and endpoint routing. Browser
                    // contracts cover the probe's actual DOM/hit-test behavior.
                    let forced = &params["arguments"][1]["value"];
                    let points = if forced.is_array() {
                        forced.clone()
                    } else {
                        let quad = &params["arguments"][0]["value"][0];
                        let x = (quad[0]["x"].as_f64().unwrap_or_default()
                            + quad[2]["x"].as_f64().unwrap_or_default())
                            / 2.0;
                        let y = (quad[0]["y"].as_f64().unwrap_or_default()
                            + quad[2]["y"].as_f64().unwrap_or_default())
                            / 2.0;
                        json!([{ "x": x, "y": y }])
                    };
                    json!({"result":{"value":{"points": points, "viewport":{"width":800,"height":600}}}})
                }
                "Input.dispatchMouseEvent" => {
                    self.mouse
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .push((session.cloned(), params));
                    json!({})
                }
                "Input.dispatchKeyEvent" => {
                    if params["type"] == "keyDown"
                        && self.kill_after_key_down.swap(false, Ordering::SeqCst)
                        && let Some(session) = session
                    {
                        self.killed
                            .lock()
                            .map_err(|_| CdpError::SessionGone)?
                            .insert(session.clone());
                    }
                    self.keys
                        .lock()
                        .map_err(|_| CdpError::SessionGone)?
                        .push((session.cloned(), params));
                    json!({})
                }
                // The focused element is a password field.
                "Runtime.evaluate"
                    if params["expression"]
                        .as_str()
                        .is_some_and(|expression| expression.contains("activeElement")) =>
                {
                    json!({"result":{"value":true}})
                }
                // A settled page, so a load wait ends on its first quiet interval.
                "Runtime.evaluate"
                    if params["expression"]
                        .as_str()
                        .is_some_and(|expression| expression.contains("__browseros_ready")) =>
                {
                    json!({"result":{"value":{"n":0,"installed":false,"showing":true,"complete":true}}})
                }
                "Runtime.evaluate" => json!({"result":{"value":session.map(SessionId::as_str)}}),
                _ => json!({}),
            })
        }
    }

    impl CdpConnection for Native {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move { self.reply(None, method, params, session) })
        }
        fn send_at_epoch<'a>(
            &'a self,
            epoch: u64,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move { self.reply(Some(epoch), method, params, session) })
        }
        fn send_raw_json<'a>(
            &'a self,
            method: &'a str,
            params: &'a str,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async move {
                Ok(serde_json::to_string(&self.reply(
                    None,
                    method,
                    serde_json::from_str(params)?,
                    session,
                )?)?)
            })
        }
        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            self.events.subscribe()
        }
        fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
            self.targeted.subscribe(method)
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn connection_epoch(&self) -> u64 {
            self.epoch.load(Ordering::SeqCst)
        }
    }

    async fn fixture() -> Result<(Arc<Native>, BrowserView, crate::PageId), CoreError> {
        let native = Native::new();
        let browser = Browser::new_with_native(
            native.clone(),
            NativeCapabilities::from_browseros_version(Some("0.51.1.3")),
        );
        browser
            .set_target(Some(TargetBinding {
                intent: TargetIntent {
                    browser_profile_id: crate::BrowserProfileId("eng".into()),
                    directory: "directory-eng".into(),
                    name: "eng".into(),
                    window: None,
                },
                revision: 1,
            }))
            .await;
        let view = browser.view().await;
        let page = view
            .list_pages()
            .await?
            .pages
            .into_iter()
            .next()
            .ok_or("missing page")?
            .page_id;
        Ok((native, view, page))
    }

    #[tokio::test]
    async fn tests_that_nested_same_process_frames_inherit_the_oopif_session() -> TestResult {
        let (_, view, page) = fixture().await?;
        for (frame, expected) in [
            ("root", "session-page"),
            ("cross", "session-cross"),
            ("same", "session-cross"),
        ] {
            let session = view
                .frame_session(page.clone(), FrameId(frame.into()))
                .await?;
            let result = session
                .send_value("Runtime.evaluate", json!({"expression":"location.href"}))
                .await?;
            assert_eq!(result["result"]["value"], expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_unknown_frames_are_refused() -> TestResult {
        let (native, view, page) = fixture().await?;
        assert!(matches!(
            view.frame_session(page, FrameId("foreign".into())).await,
            Err(CoreError::Message(_))
        ));
        assert!(
            !native
                .calls
                .lock()
                .map_err(|_| "poisoned")?
                .iter()
                .any(|(_, session)| session
                    .as_ref()
                    .is_some_and(|id| id.as_str() == "session-foreign"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_closed_shadow_oopifs_omitted_from_the_page_tree_are_resolved() -> TestResult
    {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let session = view.frame_session(page, FrameId("same".into())).await?;
        let result = session
            .send_value("Runtime.evaluate", json!({"expression":"location.href"}))
            .await?;
        assert_eq!(result["result"]["value"], "session-cross");
        Ok(())
    }

    /// Breaks one link a frame endpoint's admission depends on.
    async fn apply_change(native: &Native, view: &BrowserView, change: &str) -> TestResult {
        match change {
            "owner" => native.owner_changed.store(true, Ordering::SeqCst),
            "tree" => *native.tree.lock().map_err(|_| "poisoned")? = json!({"frame":{"id":"root"}}),
            "scope" => {
                native.tab.lock().map_err(|_| "poisoned")?["liveBrowserContextId"] = json!("other")
            }
            "target" => native.tab.lock().map_err(|_| "poisoned")?["targetId"] = json!("replaced"),
            "epoch" => {
                native.epoch.fetch_add(1, Ordering::SeqCst);
            }
            "session" => {
                // The OOPIF re-attaches under a new endpoint, as after a detach and recovery.
                native.emit(CdpEvent {
                    method: "Target.attachedToTarget".into(),
                    params: json!({"sessionId":"session-cross-2","waitingForDebugger":false,
                        "targetInfo":{"targetId":"cross","type":"iframe","title":"","url":"",
                            "attached":true,"canAccessOpener":false}}),
                    session_id: Some("session-page".into()),
                })?;
                registry_settled(view, "session-cross-2", true).await?;
            }
            "detach" => {
                native.emit(CdpEvent {
                    method: "Target.detachedFromTarget".into(),
                    params: json!({"sessionId":"session-cross"}),
                    session_id: Some("session-page".into()),
                })?;
                registry_settled(view, "session-cross", false).await?;
            }
            other => return Err(format!("unknown change {other}").into()),
        }
        Ok(())
    }

    /// Waits for the registry's event listener to map `cross` to `session`, or to drop it.
    async fn registry_settled(view: &BrowserView, session: &str, mapped: bool) -> TestResult {
        let (frame, session) = (FrameId("cross".into()), SessionId::from(session));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while view
                .session
                .frames()
                .frame_session_matches(&frame, &session)
                .await
                != mapped
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }

    fn ref_named(
        snapshot: &crate::observer::SnapshotResult,
        name: &str,
    ) -> Result<crate::Ref, String> {
        snapshot
            .refs
            .entries_in_order()
            .into_iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.ref_id.clone())
            .ok_or_else(|| format!("no ref for {name:?} in:\n{}", snapshot.text))
    }

    #[tokio::test]
    async fn tests_that_scoped_snapshots_read_frames_missing_from_the_page_tree() -> TestResult {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let snapshot = view.observe(page).await?.snapshot().await?;
        for (name, frame) in [
            ("Root target", None),
            ("Remote frame target", Some("cross")),
            ("Nested frame target", Some("same")),
            ("Deep frame target", Some("deep")),
        ] {
            let reference = ref_named(&snapshot, name)?;
            let entry = snapshot.refs.get(&reference).ok_or("ref vanished")?;
            assert_eq!(
                entry.frame_id.as_ref().map(FrameId::as_str),
                frame,
                "{name}"
            );
        }
        // Owners are proven through DOM.getFrameOwner, never by serializing whole documents.
        assert!(!native.called("DOM.getDocument")?);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_scoped_frame_refs_click_natively_through_their_own_session() -> TestResult {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let observer = view.observe(page.clone()).await?;
        let snapshot = observer.snapshot().await?;
        let input = view.input(page).await?;
        for (name, session, backend) in [
            ("Root target", "session-page", 10.0),
            ("Remote frame target", "session-cross", 11.0),
            // Same-process frames inside an OOPIF share their OOPIF's endpoint.
            ("Nested frame target", "session-cross", 21.0),
            ("Deep frame target", "session-deep", 31.0),
        ] {
            let reference = ref_named(&snapshot, name)?;
            let resolved = observer.resolve_ref(&reference).await?;
            assert_eq!(
                resolved.session.session_id().map(SessionId::as_str),
                Some(session),
                "{name}"
            );
            native.mouse.lock().map_err(|_| "poisoned")?.clear();
            let point = input
                .click(&reference, crate::input::ClickOptions::default())
                .await?;
            // The default pointer method returns its dispatched point; DOM
            // activation is available only as a separate explicit method.
            let expected = crate::input::Point {
                x: backend,
                y: backend,
            };
            assert_eq!(point, Some(expected), "{name}");
            let mouse = native.mouse.lock().map_err(|_| "poisoned")?.clone();
            let pressed = mouse
                .iter()
                .find(|(_, event)| event["type"] == "mousePressed")
                .ok_or_else(|| format!("{name}: no mousePressed in {mouse:?}"))?;
            // Frame-local coordinates go to the same endpoint, untransformed.
            assert_eq!(pressed.0.as_ref().map(SessionId::as_str), Some(session));
            assert_eq!(
                (pressed.1["x"].as_f64(), pressed.1["y"].as_f64()),
                (Some(backend), Some(backend))
            );
            assert!(
                mouse
                    .iter()
                    .all(|(endpoint, _)| endpoint.as_ref().map(SessionId::as_str) == Some(session)),
                "{name}: {mouse:?}"
            );
        }
        assert!(!native.called("DOM.getDocument")?);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_retained_frame_refs_recheck_owner_scope_session_and_epoch() -> TestResult {
        for name in [
            "Remote frame target",
            "Nested frame target",
            "Deep frame target",
        ] {
            for change in [
                "owner", "tree", "scope", "target", "epoch", "session", "detach",
            ] {
                let (native, view, page) = fixture().await?;
                native.split_tree.store(true, Ordering::SeqCst);
                let observer = view.observe(page.clone()).await?;
                let reference = ref_named(&observer.snapshot().await?, name)?;
                let resolved = observer.resolve_ref(&reference).await?;
                apply_change(&native, &view, change).await?;
                let result = resolved
                    .session
                    .send_value("Runtime.evaluate", json!({"expression":"1"}))
                    .await;
                assert!(result.is_err(), "{name}/{change}: {result:?}");
                assert!(!native.called("Runtime.evaluate")?, "{name}/{change}");
                if change == "owner" {
                    // The frame is still this page's through its current owner, which a fresh
                    // resolution verifies anew; only the retained endpoint was bound to the old one.
                    continue;
                }
                // Re-resolving is refused too: nothing rebinds the ref to whatever is there now.
                let again = match view.observe(page).await {
                    Ok(observer) => observer.resolve_ref(&reference).await.map(|_| ()),
                    Err(error) => Err(error),
                };
                assert!(again.is_err(), "{name}/{change}: {again:?}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_detached_oopif_refs_never_fall_back_to_the_page_session() -> TestResult {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let snapshot = view.observe(page.clone()).await?.snapshot().await?;
        apply_change(&native, &view, "detach").await?;
        native.calls.lock().map_err(|_| "poisoned")?.clear();
        let input = view.input(page).await?;
        // With the OOPIF gone the registry answers with the page's own endpoint, where these
        // node ids would name unrelated nodes of another process.
        for name in [
            "Remote frame target",
            "Nested frame target",
            "Deep frame target",
        ] {
            let reference = ref_named(&snapshot, name)?;
            let result = input
                .click(&reference, crate::input::ClickOptions::default())
                .await;
            assert!(
                matches!(result, Err(CoreError::Message(_))),
                "{name}: {result:?}"
            );
        }
        let calls = native.calls.lock().map_err(|_| "poisoned")?.clone();
        assert!(
            !calls.iter().any(|(method, _)| method.starts_with("DOM.")
                || method.starts_with("Input.")
                || method.starts_with("Runtime.")),
            "{calls:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_frames_without_a_parent_in_this_page_are_refused() -> TestResult {
        let (native, view, page) = fixture().await?;
        let access = Arc::new(PageAccess::new(
            view.clone(),
            view.page(page.clone()).await?,
        ));
        let foreign = ProtocolSession::for_session(native.clone(), "session-foreign".into());
        assert!(matches!(
            access
                .frame_session(foreign.clone(), Some(FrameId("foreign".into())))
                .await,
            Err(CoreError::Message(_))
        ));
        // A parent the registry knows but that no OOPIF of this page owns vouches for nothing.
        let other_page = ProtocolSession::for_session(native.clone(), "session-other".into());
        view.session
            .frames()
            .resolve_frame_target(
                page,
                Some(FrameId("foreign".into())),
                Some(&other_page),
                false,
            )
            .await?;
        assert!(matches!(
            access
                .frame_session(foreign, Some(FrameId("foreign".into())))
                .await,
            Err(CoreError::Message(_))
        ));
        assert!(
            !native
                .calls
                .lock()
                .map_err(|_| "poisoned")?
                .iter()
                .any(|(_, session)| session.as_ref().is_some_and(|id| {
                    matches!(id.as_str(), "session-foreign" | "session-other")
                }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_retained_frames_recheck_membership_scope_and_epoch() -> TestResult {
        for frame in ["same", "cross"] {
            for change in ["tree", "scope", "epoch", "target", "owner"] {
                let (native, view, page) = fixture().await?;
                let session = view.frame_session(page, FrameId(frame.into())).await?;
                apply_change(&native, &view, change).await?;
                let result = session
                    .send_value("Runtime.evaluate", json!({"expression":"1"}))
                    .await;
                assert!(result.is_err(), "{frame}/{change}: {result:?}");
                if change == "owner" {
                    assert!(
                        matches!(result, Err(CoreError::Message(_))),
                        "{frame}: {result:?}"
                    );
                }
                assert!(
                    !native
                        .calls
                        .lock()
                        .map_err(|_| "poisoned")?
                        .iter()
                        .any(|(method, _)| method == "Runtime.evaluate")
                );
            }
        }
        Ok(())
    }

    fn count(calls: &Calls, method: &str) -> usize {
        calls.iter().filter(|(called, _)| called == method).count()
    }

    /// The sessions that received `method`: sent there and not refused as gone.
    fn delivered_on(
        native: &Native,
        calls: &Calls,
        method: &str,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let killed = native.killed.lock().map_err(|_| "poisoned")?;
        Ok(calls
            .iter()
            .filter(|(called, _)| called == method)
            .filter_map(|(_, session)| session.as_ref())
            .filter(|session| !killed.contains(*session))
            .map(|session| session.as_str().to_owned())
            .collect())
    }

    #[tokio::test]
    async fn tests_that_a_snapshot_recovers_in_call_when_its_page_session_dies() -> TestResult {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let healthy = view.observe(page.clone()).await?.snapshot().await?;
        native.kill("session-page")?;
        native.take_calls()?;

        let recovered = view.observe(page.clone()).await?.snapshot().await?;
        for name in [
            "Root target",
            "Remote frame target",
            "Nested frame target",
            "Deep frame target",
        ] {
            ref_named(&recovered, name)?;
        }
        // The fixture has no clickable scan, so even a healthy capture reports that stage.
        assert_eq!(recovered.coverage, healthy.coverage);
        let calls = native.take_calls()?;
        assert_eq!(count(&calls, "Target.attachToTarget"), 1, "{calls:?}");
        assert!(
            delivered_on(&native, &calls, "Accessibility.getFullAXTree")?
                .iter()
                .any(|session| session == "session-page-2"),
            "{calls:?}"
        );

        view.observe(page).await?.snapshot().await?;
        let calls = native.take_calls()?;
        assert_eq!(count(&calls, "Target.attachToTarget"), 0, "{calls:?}");
        assert!(
            calls.iter().all(|(_, session)| session
                .as_ref()
                .is_none_or(|id| id.as_str() != "session-page")),
            "{calls:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_late_refusal_for_a_dead_session_keeps_its_replacement() -> TestResult {
        let (native, view, page) = fixture().await?;
        view.observe(page.clone()).await?.snapshot().await?;
        native.kill("session-page")?;
        view.observe(page.clone()).await?.snapshot().await?;
        let late = view
            .session
            .cdp(
                "Runtime.evaluate",
                json!({"expression":"1"}),
                Some(&SessionId::from("session-page")),
            )
            .await;
        assert!(
            matches!(late, Err(CoreError::Cdp(CdpError::SessionGone))),
            "{late:?}"
        );
        native.take_calls()?;

        view.observe(page).await?.snapshot().await?;
        let calls = native.take_calls()?;
        assert_eq!(count(&calls, "Target.attachToTarget"), 0, "{calls:?}");
        assert!(
            delivered_on(&native, &calls, "Accessibility.getFullAXTree")?
                .iter()
                .any(|session| session == "session-page-2"),
            "{calls:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_ref_click_recovers_in_call_when_its_page_session_dies() -> TestResult {
        let (native, view, page) = fixture().await?;
        native.split_tree.store(true, Ordering::SeqCst);
        let snapshot = view.observe(page.clone()).await?.snapshot().await?;
        let root = ref_named(&snapshot, "Root target")?;
        native.kill("session-page")?;
        native.mouse.lock().map_err(|_| "poisoned")?.clear();

        view.input(page)
            .await?
            .click(&root, crate::input::ClickOptions::default())
            .await?;
        let mouse = native.mouse.lock().map_err(|_| "poisoned")?.clone();
        let pressed = mouse
            .iter()
            .filter(|(_, event)| event["type"] == "mousePressed")
            .map(|(session, _)| session.as_ref().map(SessionId::as_str))
            .collect::<Vec<_>>();
        assert_eq!(pressed, [Some("session-page-2")], "{mouse:?}");
        Ok(())
    }

    /// The key events the page received, as `(session, type)` pairs.
    fn key_events(native: &Native) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        Ok(native
            .keys
            .lock()
            .map_err(|_| "poisoned")?
            .iter()
            .map(|(session, event)| {
                (
                    session
                        .as_ref()
                        .map(SessionId::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    event["type"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect())
    }

    #[tokio::test]
    async fn tests_that_a_key_press_recovers_in_call_when_its_page_session_was_dead() -> TestResult
    {
        let (native, view, page) = fixture().await?;
        view.page_session(page.clone()).await?;
        native.kill("session-page")?;

        view.input(page).await?.press("Enter").await?;
        assert_eq!(
            key_events(&native)?,
            [
                ("session-page-2".to_owned(), "keyDown".to_owned()),
                ("session-page-2".to_owned(), "keyUp".to_owned()),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_key_press_is_not_replayed_when_its_session_dies_midway() -> TestResult {
        let (native, view, page) = fixture().await?;
        view.page_session(page.clone()).await?;
        native.kill_after_key_down.store(true, Ordering::SeqCst);

        let pressed = view.input(page).await?.press("Enter").await;
        assert!(
            matches!(pressed, Err(CoreError::Cdp(CdpError::SessionGone))),
            "{pressed:?}"
        );
        // Enter reached the page once. Pressing it again on a new attachment could submit a
        // form twice, so the press reports the lost session instead.
        assert_eq!(
            key_events(&native)?,
            [("session-page".to_owned(), "keyDown".to_owned())]
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_the_focused_field_check_survives_a_dead_page_session() -> TestResult {
        let (native, view, page) = fixture().await?;
        view.page_session(page.clone()).await?;
        native.kill("session-page")?;

        assert!(view.input(page).await?.focused_field_is_sensitive().await);
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_goto_resends_a_navigation_its_dead_session_refused() -> TestResult {
        let (native, view, page) = fixture().await?;
        view.page_session(page.clone()).await?;
        native.kill("session-page")?;
        native.take_calls()?;

        view.nav(page)
            .await?
            .goto("https://local.test/next")
            .await?;
        let calls = native.take_calls()?;
        assert_eq!(
            delivered_on(&native, &calls, "Page.navigate")?,
            ["session-page-2"],
            "{calls:?}"
        );
        Ok(())
    }

    #[test]
    fn tests_that_an_emitted_event_reaches_its_targeted_subscriber_and_not_the_broadcast()
    -> TestResult {
        let native = Native::new();
        let mut broadcast = native.events();
        let mut targeted = native.events_targeted("Runtime.bindingCalled");
        native.emit(CdpEvent {
            method: "Runtime.bindingCalled".into(),
            params: json!({ "name": "probe" }),
            session_id: Some("session-page".into()),
        })?;
        assert_eq!(targeted.try_recv()?.params["name"], "probe");
        assert!(
            broadcast.try_recv().is_err(),
            "a method with a live targeted subscriber must bypass the broadcast"
        );
        Ok(())
    }
}
