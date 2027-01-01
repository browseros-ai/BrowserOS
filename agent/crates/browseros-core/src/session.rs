use crate::{
    CoreError, NativeCapabilities, PageId, SessionId, TabId, TargetId,
    connection::CdpConnection,
    frames::FrameRegistry,
    input::Input,
    navigation::Navigation,
    observer::Observer,
    page_signals::PageSignals,
    pages::{PageManager, PageManagerHooks},
    screenshot::{
        ScreenshotCaptureOptions, ScreenshotCaptureResult, capture_screenshot_with_annotations,
    },
    windows::WindowManager,
};
use browseros_cdp::{CdpError, CdpEvent, RawReply, TargetedReceiver};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use tokio::sync::{Mutex, broadcast, mpsc};

/// Whether core sends `Accessibility.enable` on each page and OOPIF session it attaches. With
/// the domain on, Blink builds a complete accessibility tree for every document the session's
/// frame loads afterwards and keeps it current until the session ends: about 80 MB of renderer
/// RSS on a 116k-element page. `Accessibility.getFullAXTree` answers either way, because Blink
/// builds the tree on demand. Blink also keeps a tree it built for a read until the session
/// ends, so a host that reads on every snapshot holds one anyway; that host keeps the domain on
/// and its attach unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccessibilityDomain {
    /// Hosted Neo, which never reads the tree.
    #[default]
    Off,
    /// The desktop server, whose observer reads the tree for each snapshot, ref and annotated
    /// screenshot.
    Enabled,
}

#[derive(Clone, Default)]
pub struct BrowserSessionHooks {
    pub page_manager: PageManagerHooks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RetainedProfilePlacement {
    pub(crate) epoch: u64,
    pub(crate) context_id: crate::BrowserContextId,
    pub(crate) window_id: crate::WindowId,
}

/// Shared process runtime and global page/frame registries. Hosts use this for infrastructure;
/// task execution receives a BrowserView so capture and admission cannot be bypassed.
pub struct BrowserSession {
    connection: Arc<dyn CdpConnection>,
    /// Native identity of the browser behind `connection`, fixed for the session. Every view
    /// reads it through its session, so capture, dispatch and raw CDP share one gate decision;
    /// hosts derive discovery from the same value they pass in here.
    native: NativeCapabilities,
    pub(crate) file_transfers: Arc<crate::file_transfers::TransferState>,
    pub pages: Arc<PageManager>,
    pub page_signals: Arc<PageSignals>,
    pub windows: Arc<WindowManager>,
    frames: Arc<FrameRegistry>,
    observers: std::sync::Mutex<HashMap<PageId, Arc<Observer>>>,
    /// Per-profile single-flight gate for lazy normal-window creation across concurrent views.
    /// Weak so entries for profiles nobody is creating/loading drop at the next lookup.
    profile_window_locks:
        std::sync::Mutex<HashMap<crate::BrowserProfileId, Weak<Mutex<()>>>>,
    /// Per-profile single-flight gate for deferred Default loading across concurrent views.
    profile_load_locks: std::sync::Mutex<HashMap<crate::BrowserProfileId, Weak<Mutex<()>>>>,
    /// Retained ordinary normal window per profile so focus changes do not bounce placement.
    profile_placements:
        std::sync::Mutex<HashMap<crate::BrowserProfileId, RetainedProfilePlacement>>,
}

impl BrowserSession {
    /// A session whose native identity is unknown, so no gated native feature is used.
    /// Hosts that know the browser's version use [`Self::new_with_native`].
    #[must_use]
    pub fn new(connection: Arc<dyn CdpConnection>, hooks: BrowserSessionHooks) -> Arc<Self> {
        Self::new_with_native(connection, hooks, NativeCapabilities::default())
    }

    /// A session over a browser of known native identity. Attach leaves the accessibility
    /// domain off; hosts that read the tree on every snapshot use
    /// [`Self::new_with_accessibility`].
    #[must_use]
    pub fn new_with_native(
        connection: Arc<dyn CdpConnection>,
        hooks: BrowserSessionHooks,
        native: NativeCapabilities,
    ) -> Arc<Self> {
        Self::new_with_accessibility(connection, hooks, native, AccessibilityDomain::Off)
    }

    /// Like [`Self::new_with_native`], with the host choosing whether attach keeps each page's
    /// and OOPIF's accessibility tree live ([`AccessibilityDomain`]).
    #[must_use]
    pub fn new_with_accessibility(
        connection: Arc<dyn CdpConnection>,
        hooks: BrowserSessionHooks,
        native: NativeCapabilities,
        accessibility: AccessibilityDomain,
    ) -> Arc<Self> {
        let session = Arc::new_cyclic(|session| {
            Self::assemble(
                Arc::new(EvictingConnection {
                    inner: connection,
                    session: session.clone(),
                }),
                hooks,
                native,
                accessibility,
                session.clone(),
            )
        });
        Self::spawn_detach_listener(session.clone());
        session
    }

    /// Builds the registries over the evicting `connection`. Every registry must get this one,
    /// because a registry handed the host's connection would keep routing to dead ids.
    fn assemble(
        connection: Arc<dyn CdpConnection>,
        hooks: BrowserSessionHooks,
        native: NativeCapabilities,
        accessibility: AccessibilityDomain,
        session_weak: Weak<BrowserSession>,
    ) -> Self {
        let file_transfers = crate::file_transfers::TransferState::new(connection.clone());
        let frames = FrameRegistry::with_accessibility(connection.clone(), accessibility);
        let page_signals = PageSignals::new(connection.clone());
        let frame_hook = {
            let frames = frames.clone();
            let page_signals = page_signals.clone();
            let user_hook = hooks.page_manager.on_session_attached.clone();
            Arc::new(
                move |session: crate::ProtocolSession,
                      page_id: PageId,
                      session_id: crate::SessionId| {
                    let frames = frames.clone();
                    let page_signals = page_signals.clone();
                    let user_hook = user_hook.clone();
                    Box::pin(async move {
                        page_signals.attach_page(page_id.clone(), session_id.clone());
                        frames
                            .register_page(session.clone(), page_id.clone(), session_id.clone())
                            .await?;
                        if let Some(user_hook) = user_hook {
                            user_hook(session, page_id, session_id).await?;
                        }
                        Ok(())
                    })
                        as futures_util::future::BoxFuture<'static, Result<(), CoreError>>
                },
            )
        };
        let detach_hook = {
            let page_signals = page_signals.clone();
            let session_weak = session_weak.clone();
            let user_hook = hooks.page_manager.on_page_detached.clone();
            Arc::new(move |page_id: PageId, tab: TabId, target: TargetId| {
                if let Some(session) = session_weak.upgrade() {
                    session
                        .observers
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .remove(&page_id);
                }
                page_signals.forget_page(&page_id);
                if let Some(user_hook) = &user_hook {
                    user_hook(page_id, tab, target);
                }
            })
        };
        let page_hooks = PageManagerHooks {
            on_session_attached: Some(frame_hook),
            on_page_detached: Some(detach_hook),
            on_page_removed: hooks.page_manager.on_page_removed.clone(),
        };
        let pages = Arc::new(
            PageManager::new(connection.clone(), page_hooks)
                .with_file_transfers(file_transfers.clone())
                .with_accessibility(accessibility),
        );
        let windows = Arc::new(WindowManager::new(connection.clone()));
        Self {
            connection,
            native,
            file_transfers,
            pages,
            page_signals,
            windows,
            frames,
            observers: std::sync::Mutex::new(HashMap::new()),
            profile_window_locks: std::sync::Mutex::new(HashMap::new()),
            profile_load_locks: std::sync::Mutex::new(HashMap::new()),
            profile_placements: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Returns the shared single-flight lock for lazy window creation in `profile`. The map
    /// holds weak references and prunes dead entries, so idle profiles do not accumulate.
    pub(crate) fn profile_window_lock(&self, profile: &crate::BrowserProfileId) -> Arc<Mutex<()>> {
        let mut locks = self
            .profile_window_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(profile).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(profile.clone(), Arc::downgrade(&lock));
        lock
    }

    /// Returns the shared single-flight lock for deferred Default loading of `profile`.
    pub(crate) fn profile_load_lock(&self, profile: &crate::BrowserProfileId) -> Arc<Mutex<()>> {
        let mut locks = self
            .profile_load_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(profile).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(profile.clone(), Arc::downgrade(&lock));
        lock
    }

    /// Returns the retained ordinary placement window for `profile` when it matches the live
    /// connection `epoch` and `context_id`. Callers must still revalidate it against live windows.
    pub(crate) fn retained_profile_placement(
        &self,
        profile: &crate::BrowserProfileId,
        epoch: u64,
        context_id: &crate::BrowserContextId,
    ) -> Option<crate::WindowId> {
        let mut placements = self
            .profile_placements
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        placements.retain(|_, retained| retained.epoch >= epoch);
        let matched = placements.get(profile).and_then(|retained| {
            (retained.epoch == epoch && &retained.context_id == context_id)
                .then_some(retained.window_id)
        });
        if matched.is_none()
            && placements
                .get(profile)
                .is_some_and(|retained| retained.epoch == epoch)
        {
            placements.remove(profile);
        }
        matched
    }

    /// Records the ordinary placement window for `profile` at `epoch` and `context_id`.
    pub(crate) fn retain_profile_placement(
        &self,
        profile: &crate::BrowserProfileId,
        epoch: u64,
        context_id: crate::BrowserContextId,
        window_id: crate::WindowId,
    ) {
        let mut placements = self
            .profile_placements
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        placements.retain(|_, retained| retained.epoch >= epoch);
        if placements
            .get(profile)
            .is_some_and(|retained| retained.epoch > epoch)
        {
            return;
        }
        placements.insert(
            profile.clone(),
            RetainedProfilePlacement {
                epoch,
                context_id,
                window_id,
            },
        );
    }

    /// Drops a stale ordinary placement for `profile` recorded at or before `epoch`.
    pub(crate) fn clear_profile_placement(&self, profile: &crate::BrowserProfileId, epoch: u64) {
        let mut placements = self
            .profile_placements
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if placements
            .get(profile)
            .is_some_and(|retained| retained.epoch <= epoch)
        {
            placements.remove(profile);
        }
    }

    #[must_use]
    pub fn native(&self) -> NativeCapabilities {
        self.native
    }

    /// The registry of every attached page's frame endpoints. Libraries that drive frames
    /// themselves, such as neo-playwright's frame hops, resolve sessions here, so OOPIF
    /// attachment and its fixes stay in one table.
    #[must_use]
    pub fn frames(&self) -> &Arc<FrameRegistry> {
        &self.frames
    }

    pub async fn observe(&self, page_id: PageId) -> Arc<Observer> {
        let mut observers = self
            .observers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(observer) = observers.get(&page_id) {
            return observer.clone();
        }
        let observer = Arc::new(Observer::new(
            self.pages.clone(),
            self.frames.clone(),
            page_id.clone(),
        ));
        observers.insert(page_id, observer.clone());
        observer
    }

    /// Number of cached per-page observers (for lifecycle tests and memory gauges).
    #[doc(hidden)]
    #[must_use]
    pub fn cached_observer_count(&self) -> usize {
        self.observers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// Live weak profile single-flight locks still in the cache.
    #[doc(hidden)]
    #[must_use]
    pub fn cached_profile_lock_count(&self, load: bool) -> usize {
        let locks = if load {
            &self.profile_load_locks
        } else {
            &self.profile_window_locks
        };
        let mut locks = locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        locks.len()
    }

    /// Retained ordinary profile placements (stale epochs are pruned on lookup/retain).
    #[doc(hidden)]
    #[must_use]
    pub fn cached_profile_placement_count(&self) -> usize {
        self.profile_placements
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    pub async fn input(&self, page_id: PageId) -> Input {
        Input::new(
            self.observe(page_id.clone()).await,
            self.pages.clone(),
            page_id,
        )
    }

    #[must_use]
    pub fn nav(&self, page_id: PageId) -> Navigation {
        Navigation::new(self.pages.clone(), self.page_signals.clone(), page_id)
    }

    pub async fn screenshot(
        &self,
        page_id: PageId,
        options: ScreenshotCaptureOptions,
    ) -> Result<ScreenshotCaptureResult, CoreError> {
        let page = self.pages.get_session(page_id.clone()).await?;
        capture_screenshot_with_annotations(page.session, self.observe(page_id).await, options)
            .await
    }

    /// Captures only while the reusable page id still names the expected target incarnation.
    /// The checks bracket CDP capture so a rebind can neither capture the replacement nor
    /// publish a result for the old target after it closes.
    pub async fn screenshot_for_target(
        &self,
        page_id: PageId,
        target_id: &TargetId,
        options: ScreenshotCaptureOptions,
    ) -> Result<Option<ScreenshotCaptureResult>, CoreError> {
        let live = self.pages.refresh(page_id.clone()).await?;
        if live
            .as_ref()
            .is_none_or(|page| page.target_id.as_str() != target_id.as_str())
        {
            return Ok(None);
        }
        let page = self.pages.get_session(page_id.clone()).await?;
        if page.target_id.as_str() != target_id.as_str() {
            return Ok(None);
        }
        let capture = capture_screenshot_with_annotations(
            page.session,
            self.observe(page_id.clone()).await,
            options,
        )
        .await?;
        let live = self.pages.refresh(page_id).await?;
        if live
            .as_ref()
            .is_none_or(|page| page.target_id.as_str() != target_id.as_str())
        {
            return Ok(None);
        }
        Ok(Some(capture))
    }

    /// A protocol handle for a session the host attached itself, such as an extension service
    /// worker, outside the page registry. Scripts on it still go through [`crate::PageJs`].
    #[must_use]
    pub fn protocol_session(&self, session_id: crate::SessionId) -> crate::ProtocolSession {
        crate::ProtocolSession::for_session(self.connection.clone(), session_id)
    }

    /// The page's main-frame document identity (`<frame id>:<loader id>`, as
    /// snapshot refs carry it). A cross-document navigation changes it; a
    /// same-document one keeps it.
    pub async fn main_document_id(
        &self,
        page_id: PageId,
    ) -> Result<Option<crate::snapshot::DocumentId>, CoreError> {
        let page = self.pages.get_session(page_id).await?;
        crate::observer::main_document_id(&page.session).await
    }

    pub async fn cdp(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&crate::SessionId>,
    ) -> Result<Value, CoreError> {
        self.connection
            .send(method, params, session_id)
            .await
            .map_err(CoreError::from)
    }

    pub async fn cdp_json(
        &self,
        method: &str,
        params_json: &str,
        session_id: Option<&crate::SessionId>,
    ) -> Result<String, CoreError> {
        self.connection
            .send_raw_json(method, params_json, session_id)
            .await
            .map_err(CoreError::from)
    }

    pub async fn cdp_json_for_page(
        &self,
        page_id: PageId,
        method: &str,
        params_json: &str,
    ) -> Result<String, CoreError> {
        let page = self.pages.get_session(page_id).await?;
        self.connection
            .send_raw_json(method, params_json, Some(&page.session_id))
            .await
            .map_err(CoreError::from)
    }

    #[must_use]
    /// The raw protocol connection, for work that addresses a target directly
    /// rather than a page.
    pub fn connection(&self) -> Arc<dyn CdpConnection> {
        self.connection.clone()
    }

    pub fn cdp_events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.connection.events()
    }

    /// See [`crate::connection::CdpConnection::events_broadcast`].
    #[must_use]
    pub fn cdp_events_broadcast(&self) -> u64 {
        self.connection.events_broadcast()
    }

    /// See [`crate::connection::CdpConnection::events_counted`].
    #[must_use]
    pub fn cdp_events_counted(&self) -> (broadcast::Receiver<Arc<CdpEvent>>, u64) {
        self.connection.events_counted()
    }

    /// See [`crate::connection::CdpConnection::events_targeted_counted`].
    #[must_use]
    pub fn cdp_events_targeted_counted(
        &self,
        method: &str,
    ) -> (mpsc::UnboundedReceiver<CdpEvent>, u64) {
        self.connection.events_targeted_counted(method)
    }

    /// See [`crate::connection::CdpConnection::events_targeted_delivered`].
    #[must_use]
    pub fn cdp_events_targeted_delivered(&self, method: &str) -> u64 {
        self.connection.events_targeted_delivered(method)
    }

    /// See [`crate::connection::CdpConnection::events_targeted`].
    #[must_use]
    pub fn cdp_events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.connection.events_targeted(method)
    }

    /// See [`crate::connection::CdpConnection::events_targeted_bounded`].
    #[must_use]
    pub fn cdp_events_targeted_bounded(&self, method: &str) -> TargetedReceiver {
        self.connection.events_targeted_bounded(method)
    }

    /// See [`crate::connection::CdpConnection::events_targeted_bounded_counted`].
    #[must_use]
    pub fn cdp_events_targeted_bounded_counted(
        &self,
        method: &str,
    ) -> (TargetedReceiver, u64) {
        self.connection.events_targeted_bounded_counted(method)
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connection.is_connected()
    }

    pub async fn dispose(&self) {}

    /// Drops `session_id` from every cache that routes commands by session. The detach listener
    /// and the connection's refusal path both use it. Removal is by value, so a late refusal
    /// for a dead session never evicts the session that replaced it. It sends nothing, so the
    /// connection can run it from inside a send without recursing. It takes the page, frame,
    /// signal and file-transfer registry locks, so no code may hold one of those locks across a
    /// send on this session's connection.
    pub(crate) async fn forget_session(&self, session_id: &SessionId) {
        let page_id = self.page_signals.page_for_session(session_id);
        self.page_signals.detach_session(session_id);
        if let Some(page_id) = page_id {
            self.observers
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(&page_id);
        }
        crate::page_js::forget_session_cache(session_id);
        self.file_transfers.forget_session(session_id);
        self.pages.detach_session(session_id).await;
        self.frames.forget_session(session_id).await;
    }

    fn spawn_detach_listener(session: Arc<Self>) {
        let mut events = session.connection.events();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if event.method == "Target.detachedFromTarget" {
                            handle_detached_event(&session, &event).await;
                        }
                    }
                    // Survive a CDP event-buffer overflow on a frame-heavy page instead of
                    // leaving detached sessions uncleaned for the rest of the session.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
}

async fn handle_detached_event(session: &BrowserSession, event: &CdpEvent) {
    let session_id = event
        .params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(SessionId::from);
    if let Some(session_id) = session_id {
        session.forget_session(&session_id).await;
    }
}

/// The host's connection as this session's registries see it. A detach event is not the only
/// notice that a session died. The event can be lost to a lagged listener, or land before the
/// attach that caches the id, and the registries would then route every later command on the
/// tab to the dead id. Chromium still refuses each such command with "no session with given
/// id", so a refusal forgets the session it was sent on before the caller sees it, and the
/// caller's next attempt attaches anew. Hosts pass their own connection and never see this.
struct EvictingConnection {
    inner: Arc<dyn CdpConnection>,
    /// Weak because the session owns this connection through its registries.
    session: Weak<BrowserSession>,
}

impl EvictingConnection {
    /// Awaits one send, forgetting the session it went to when Chromium refused it as gone.
    async fn evicting<T>(
        &self,
        session: Option<&SessionId>,
        names_other: impl FnOnce() -> bool,
        reply: BoxFuture<'_, Result<T, CdpError>>,
    ) -> Result<T, CdpError> {
        let reply = reply.await;
        if matches!(reply, Err(CdpError::SessionGone))
            && let Some(session_id) = session
            && !names_other()
            && let Some(owner) = self.session.upgrade()
        {
            owner.forget_session(session_id).await;
        }
        reply
    }
}

/// Whether `params` name a session other than the one the command went to, as
/// `Target.detachFromTarget` sent on a parent does. Chromium's refusal is then about the named
/// session, so the one the command was sent on stays.
fn names_other_session(params: &Value, session: Option<&SessionId>) -> bool {
    params
        .get("sessionId")
        .and_then(Value::as_str)
        .is_some_and(|named| session.is_none_or(|session| session.as_str() != named))
}

fn raw_names_other_session(params_json: &str, session: Option<&SessionId>) -> bool {
    serde_json::from_str::<Value>(params_json)
        .is_ok_and(|params| names_other_session(&params, session))
}

impl CdpConnection for EvictingConnection {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        let names_other = names_other_session(&params, session);
        Box::pin(self.evicting(
            session,
            move || names_other,
            self.inner.send(method, params, session),
        ))
    }

    fn send_raw_json<'a>(
        &'a self,
        method: &'a str,
        params_json: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(self.evicting(
            session,
            move || raw_names_other_session(params_json, session),
            self.inner.send_raw_json(method, params_json, session),
        ))
    }

    fn send_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        let names_other = names_other_session(&params, session);
        Box::pin(
            self.evicting(
                session,
                move || names_other,
                self.inner
                    .send_at_epoch(expected_epoch, method, params, session),
            ),
        )
    }

    fn attach_observer_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        target: &'a str,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        // Root attaches have no prior session to evict.
        self.inner.attach_observer_at_epoch(expected_epoch, target)
    }

    fn send_raw_json_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params_json: &'a str,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(
            self.evicting(
                session,
                move || raw_names_other_session(params_json, session),
                self.inner
                    .send_raw_json_at_epoch(expected_epoch, method, params_json, session),
            ),
        )
    }

    fn send_raw<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<RawReply, CdpError>> {
        let names_other = names_other_session(&params, session);
        Box::pin(self.evicting(
            session,
            move || names_other,
            self.inner.send_raw(method, params, session),
        ))
    }

    fn send_raw_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<RawReply, CdpError>> {
        let names_other = names_other_session(&params, session);
        Box::pin(
            self.evicting(
                session,
                move || names_other,
                self.inner
                    .send_raw_at_epoch(expected_epoch, method, params, session),
            ),
        )
    }

    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.inner.events()
    }

    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.inner.events_targeted(method)
    }

    fn events_broadcast(&self) -> u64 {
        self.inner.events_broadcast()
    }

    fn events_counted(&self) -> (broadcast::Receiver<Arc<CdpEvent>>, u64) {
        self.inner.events_counted()
    }

    fn events_targeted_counted(&self, method: &str) -> (mpsc::UnboundedReceiver<CdpEvent>, u64) {
        self.inner.events_targeted_counted(method)
    }

    fn events_targeted_delivered(&self, method: &str) -> u64 {
        self.inner.events_targeted_delivered(method)
    }

    fn events_targeted_bounded(&self, method: &str) -> TargetedReceiver {
        self.inner.events_targeted_bounded(method)
    }

    fn events_targeted_bounded_counted(&self, method: &str) -> (TargetedReceiver, u64) {
        self.inner.events_targeted_bounded_counted(method)
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    fn connection_epoch(&self) -> u64 {
        self.inner.connection_epoch()
    }
}

#[cfg(test)]
mod tests {
    use super::{AccessibilityDomain, BrowserSession, BrowserSessionHooks};
    use crate::{NativeCapabilities, testing::TestConnection};
    use serde_json::json;
    use std::{error::Error, sync::Arc, time::Duration};

    /// Attaches one listed page, then an OOPIF under it, and returns the sessions that got
    /// `Accessibility.enable` in send order, with the page's session named `page`.
    async fn accessibility_enabled_sessions(
        build: impl FnOnce(Arc<TestConnection>) -> Arc<BrowserSession>,
    ) -> Result<Vec<String>, Box<dyn Error>> {
        let connection = TestConnection::new([]);
        connection.always(
            "Browser.getTabs",
            json!({ "tabs": [{
                "tabId": 7, "targetId": "target-7", "url": "https://example.com",
                "title": "Example", "isActive": true, "isLoading": false, "loadProgress": 1.0,
                "isPinned": false, "isHidden": false, "windowId": 3
            }] }),
        )?;
        for method in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Runtime.runIfWaitingForDebugger",
            "Target.setAutoAttach",
        ] {
            connection.always(method, json!({}))?;
        }
        let session = build(connection.clone());
        let pages = session.pages.list().await?;
        let page_id = pages.first().ok_or("no listed page")?.page_id.clone();
        let page_session = session.pages.get_session(page_id).await?.session_id;
        connection.emit(
            "Target.attachedToTarget",
            json!({ "sessionId": "oopif-1", "waitingForDebugger": false, "targetInfo": {
                "targetId": "frame-1", "type": "iframe", "title": "", "url": "https://ads.test",
                "attached": true, "canAccessOpener": false
            }}),
            Some(page_session.clone()),
        );
        // OOPIF setup runs on the registry's event listener and ends by re-arming auto-attach.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let armed = connection.calls().is_ok_and(|calls| {
                    calls.iter().any(|call| {
                        call.method == "Target.setAutoAttach"
                            && call
                                .session
                                .as_ref()
                                .is_some_and(|id| id.as_str() == "oopif-1")
                    })
                });
                if armed {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        Ok(connection
            .calls()?
            .into_iter()
            .filter(|call| call.method == "Accessibility.enable")
            .map(|call| match call.session {
                Some(id) if id == page_session => "page".to_owned(),
                Some(id) => id.as_str().to_owned(),
                None => "browser".to_owned(),
            })
            .collect())
    }

    #[tokio::test]
    async fn only_a_host_that_asks_keeps_page_and_oopif_trees_live() -> Result<(), Box<dyn Error>> {
        type Build = fn(Arc<TestConnection>) -> Arc<BrowserSession>;
        let cases: [(&str, Build, &[&str]); 4] = [
            (
                "new",
                |connection| BrowserSession::new(connection, BrowserSessionHooks::default()),
                &[],
            ),
            (
                "new_with_native",
                |connection| {
                    BrowserSession::new_with_native(
                        connection,
                        BrowserSessionHooks::default(),
                        NativeCapabilities::default(),
                    )
                },
                &[],
            ),
            (
                "Off",
                |connection| {
                    BrowserSession::new_with_accessibility(
                        connection,
                        BrowserSessionHooks::default(),
                        NativeCapabilities::default(),
                        AccessibilityDomain::Off,
                    )
                },
                &[],
            ),
            (
                "Enabled",
                |connection| {
                    BrowserSession::new_with_accessibility(
                        connection,
                        BrowserSessionHooks::default(),
                        NativeCapabilities::default(),
                        AccessibilityDomain::Enabled,
                    )
                },
                &["page", "oopif-1"],
            ),
        ];
        for (name, build, expected) in cases {
            let enabled = accessibility_enabled_sessions(build).await?;
            assert_eq!(enabled, expected, "{name}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn forgetting_a_session_releases_its_observer_and_page_js_caches()
    -> Result<(), Box<dyn Error>> {
        let connection = TestConnection::new([]);
        connection.always(
            "Browser.getTabs",
            json!({ "tabs": [{
                "tabId": 7, "targetId": "target-7", "url": "https://example.com",
                "title": "Example", "isActive": true, "isLoading": false, "loadProgress": 1.0,
                "isPinned": false, "isHidden": false, "windowId": 3
            }] }),
        )?;
        for method in [
            "Page.enable",
            "DOM.enable",
            "Target.setAutoAttach",
            "Runtime.runIfWaitingForDebugger",
        ] {
            connection.always(method, json!({}))?;
        }
        let session = BrowserSession::new_with_accessibility(
            connection.clone(),
            BrowserSessionHooks::default(),
            NativeCapabilities::default(),
            AccessibilityDomain::Off,
        );
        let pages = session.pages.list().await?;
        let page_id = pages.first().ok_or("no listed page")?.page_id.clone();
        let page_session = session.pages.get_session(page_id.clone()).await?.session_id;
        let _observer = session.observe(page_id.clone()).await;
        assert_eq!(session.cached_observer_count(), 1);
        session.forget_session(&page_session).await;
        assert_eq!(session.cached_observer_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn profile_locks_and_stale_placements_drop_dead_and_old_entries() {
        let connection = TestConnection::new([]);
        let session = BrowserSession::new(connection, BrowserSessionHooks::default());
        let profile = crate::BrowserProfileId("eng".into());
        let lock = session.profile_window_lock(&profile);
        assert_eq!(session.cached_profile_lock_count(false), 1);
        drop(lock);
        // A new lookup prunes the dead weak entry before inserting its replacement.
        let lock = session.profile_window_lock(&profile);
        assert_eq!(session.cached_profile_lock_count(false), 1);
        drop(lock);
        let load = session.profile_load_lock(&profile);
        assert_eq!(session.cached_profile_lock_count(true), 1);
        drop(load);
        assert_eq!(session.cached_profile_lock_count(true), 0);

        let context = crate::BrowserContextId::from("ctx-1".to_string());
        let window = crate::WindowId::from(1);
        session.retain_profile_placement(&profile, 4, context.clone(), window);
        assert_eq!(session.cached_profile_placement_count(), 1);
        assert_eq!(
            session.retained_profile_placement(&profile, 4, &context),
            Some(window)
        );
        // A newer epoch prunes the stale placement.
        assert_eq!(
            session.retained_profile_placement(&profile, 5, &context),
            None
        );
        assert_eq!(session.cached_profile_placement_count(), 0);
    }
}
