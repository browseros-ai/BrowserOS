//! Immutable execution views over a shared browser runtime. Task hosts own logical binding;
//! views capture it once and keep management callable even when normal admission fails.
use crate::{
    BrowserContextId, BrowserProfileId, BrowserSession, CoreError, NativeCapabilities,
    NativeFeature, PageId, SessionId, TabId, TargetError, WindowId,
};
use crate::{
    input::Input,
    navigation::Navigation,
    observer::Observer,
    page_signals::PageSignals,
    pages::{MovePageOptions, NewPageOptions, PageCreation, PageInfo, PageSession},
    pointer::Pointer,
    profiles::{
        BrowserProfileInfo, LoadProfileOutcome, ProfileSelector, unbound_profile,
        unbound_profile_missing,
    },
    screenshot::{ScreenshotBackground, ScreenshotCaptureOptions, ScreenshotCaptureResult},
    windows::WindowInfo,
};
use browseros_cdp::{CdpError, CdpEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum WindowSelection {
    Working {
        #[serde(rename = "windowId")]
        window_id: WindowId,
    },
    Pinned {
        #[serde(rename = "windowId")]
        window_id: WindowId,
    },
}
/// Host-owned saved-profile intent. The directory guards native handle reuse; a working window
/// chooses placement, while a pin restricts every page/window capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetIntent {
    pub browser_profile_id: BrowserProfileId,
    /// Guards against stale process-lifetime handle reuse; name is display only.
    pub directory: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowSelection>,
}
/// Revision of an intent copied at call admission; core never reads the host store mid-call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetBinding {
    #[serde(flatten)]
    pub intent: TargetIntent,
    pub revision: u64,
}
/// Live identity and placement frozen for one call. Loading or creating a window requires a
/// later capture to use its new context or placement; this scope never refreshes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedScope {
    pub binding: TargetBinding,
    pub profile: BrowserProfileInfo,
    pub context_id: Option<BrowserContextId>,
    pub placement_window: Option<WindowId>,
    pub connection_epoch: u64,
    pub source: TargetSource,
}
/// Where a capture's target came from. An explicit binding is the task host's saved override;
/// the default (the original Default profile) is resolved again from the live catalog on every
/// capture, so its process-lifetime handles are always fresh and it is never persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSource {
    Explicit,
    Default,
}
pub struct PageListing {
    pub pages: Vec<PageInfo>,
    /// Complete inventory after global reconciliation, including pages hidden by this view.
    pub live_page_ids: BTreeSet<PageId>,
    pub hidden: usize,
}
/// Synchronous admission hook used before and after native attachment. Implementations must
/// validate the supplied incarnation rather than authorize only the reusable PageId.
pub trait PageAdmission: Send + Sync {
    fn admit(&self, fresh: &PageInfo) -> Result<(), CoreError>;
}
/// A tab [`BrowserView::open_page`] opened, and how loading its URL went.
#[derive(Debug)]
pub struct OpenedPage {
    pub page: PageInfo,
    /// `None` for about:blank, which the tab shows from the start. Otherwise what `goto`
    /// reported: the status, a download, or why the URL did not load.
    pub load: Option<Result<crate::navigation::GotoOutcome, CoreError>>,
}

/// Task execution capability over global infrastructure. Bound views expose guarded handles
/// and projected inventories; profile management can recover an invalid captured intent.
#[derive(Clone)]
pub struct BrowserView {
    session: Arc<BrowserSession>,
    pointer: Option<Pointer>,
    binding: Option<TargetBinding>,
    /// A saved binding this view did not apply because the native browser lacks profile
    /// targeting. Routing is unbound; hosts only disclose it, and it stays persisted so a
    /// capable browser retries it later.
    unapplied: Option<TargetBinding>,
    /// Which target this capture used; None for unbound views (host infrastructure, and every
    /// call on a native without profile targeting).
    source: Option<TargetSource>,
    capture: Result<Option<CapturedScope>, TargetError>,
    unbound_default_window: Option<WindowId>,
    signals: Arc<PageSignals>,
    signal_windows: Arc<std::sync::RwLock<BTreeSet<WindowId>>>,
    // Ordinary unbound calls follow the live connection. Supplied snapshots without a
    // creation receipt retain call-entry epoch; native creations retain their own later epoch.
    initial_epoch: u64,
    expected_created_page: Option<PageInfo>,
    expected_creation_epoch: Option<u64>,
    // Caller hooks and response snapshots can await before deriving a creation capability.
    // View clones share immutable native creation identities/epochs; global reconciliation
    // can replace a PageId's registry entry without rewriting this call's creation authority.
    creation_receipts: Arc<std::sync::RwLock<HashMap<PageId, PageCreation>>>,
    // The window this admitted view opened for a windowless profile. Placement is captured once
    // and never refreshes, so without this every page opened through the same call (Promise.all
    // in a run) would open its own window. Shared by clones; coordinated with the session's
    // per-profile lock so concurrent captures reuse the same single window.
    default_window: Arc<tokio::sync::Mutex<Option<WindowId>>>,
    /// Allows a windowless, loaded explicit profile capture without a window pin to create one
    /// inactive normal window lazily on first tab creation. Off by default for legacy callers.
    lazy_explicit_window: bool,
    /// Loaded Default scope published once a deferred Default capture loads on first browser
    /// operation. Shared across clones of the same view so every operation in the run reuses
    /// the same frozen live context.
    resolved_default: Arc<std::sync::RwLock<Option<CapturedScope>>>,
    /// Allows an unloaded Default capture to load lazily on first browser operation that needs
    /// a live context. Explicit unloaded bindings never auto-load.
    lazy_default_load: bool,
    /// Hosted viewport modes; `None` keeps every page's geometry as it is.
    viewports: Option<Arc<crate::viewport::Viewports>>,
    /// Features the host withholds for this call (a plan limit). Every gate reads them through
    /// [`Self::native`], so tools, run discovery and raw CDP refuse them alike.
    withheld: crate::WithheldFeatures,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetStatus {
    pub profile: Option<BrowserProfileInfo>,
    pub windows: Vec<WindowId>,
    pub placement_window_id: Option<WindowId>,
    pub error: Option<String>,
}
mod cdp_policy;
mod events;
pub(crate) mod page_access;
use page_access::PageAccess;

/// Event attribution reads the native frame-tree shape, which lists only local frames.
fn contains_frame(tree: &Value, id: &str) -> bool {
    tree["frame"]["id"] == id
        || tree["childFrames"]
            .as_array()
            .is_some_and(|children| children.iter().any(|child| contains_frame(child, id)))
}

/// Native window plus the identity sidecar from the same reply. Keeping the raw value avoids
/// treating the legacy directory label as a context while the generated protocol evolves.
#[derive(Clone)]
struct NativeWindow {
    info: WindowInfo,
    meta: crate::ProfileMeta,
    raw: Value,
}

struct LiveScope {
    scope: CapturedScope,
    windows: Vec<NativeWindow>,
}

impl WindowSelection {
    fn id(self) -> WindowId {
        match self {
            Self::Working { window_id } | Self::Pinned { window_id } => window_id,
        }
    }
}
impl CapturedScope {
    /// The failure once this capture's live identity can no longer be trusted (connection epoch
    /// changed, handle or context gone). An explicit binding needs explicit reselection; the
    /// default has no saved handle to repair, so the next call simply resolves it afresh.
    fn gone(&self) -> TargetError {
        match self.source {
            TargetSource::Explicit => {
                TargetError::ProfileGone(self.profile.browser_profile_id.clone())
            }
            TargetSource::Default => TargetError::DefaultProfileUnavailable(
                "the Default profile or browser connection changed during this call".into(),
            ),
        }
    }
    fn pin(&self) -> Option<WindowId> {
        match self.binding.intent.window {
            Some(WindowSelection::Pinned { window_id }) => Some(window_id),
            _ => None,
        }
    }
    fn context(&self) -> Result<&BrowserContextId, TargetError> {
        self.context_id
            .as_ref()
            .ok_or_else(|| TargetError::ProfileNotLoaded(self.profile.browser_profile_id.clone()))
    }
    fn window_matches(&self, window: &NativeWindow) -> bool {
        eligible(window, &self.profile)
            && self.pin().is_none_or(|pin| pin.0 == window.info.window_id)
    }
    fn page_matches(&self, page: &PageInfo, windows: &[NativeWindow]) -> bool {
        !crate::connection::EXCLUDED_URL_PREFIXES
            .iter()
            .any(|prefix| page.url.starts_with(prefix))
            && page.browser_profile_id.as_ref() == Some(&self.profile.browser_profile_id)
            && self.context_id.is_some()
            && page.live_browser_context_id == self.context_id
            && page.window_id.is_some_and(|id| {
                windows
                    .iter()
                    .any(|window| window.info.window_id == id.0 && self.window_matches(window))
            })
    }
    fn admit_page(&self, page: &PageInfo, windows: &[NativeWindow]) -> Result<(), CoreError> {
        if self.page_matches(page, windows) {
            Ok(())
        } else {
            Err(TargetError::PageOutOfScope(page.page_id.clone()).into())
        }
    }
}

fn eligible(window: &NativeWindow, profile: &BrowserProfileInfo) -> bool {
    window.raw["windowType"] == "normal"
        && window.meta.browser_profile_id.as_ref() == Some(&profile.browser_profile_id)
        && profile.browser_context_id.is_some()
        && window.meta.live_browser_context_id == profile.browser_context_id
}

/// The window check of [`BrowserView::validate_live`] against a `LiveScope` already fetched
/// by this admission pass, so nested placement/admission checks need not repeat the scope read.
fn validate_window_in_live(live: &LiveScope, id: WindowId) -> Result<(), CoreError> {
    live.scope.context()?;
    if !live
        .windows
        .iter()
        .any(|window| window.info.window_id == id.0 && live.scope.window_matches(window))
    {
        return Err(TargetError::WindowOutOfScope(id).into());
    }
    Ok(())
}
/// Deterministic fallback among live eligible normal windows: active window first, else the
/// highest `windowId`.
fn pick_eligible_window(eligible: &[&NativeWindow]) -> Option<WindowId> {
    eligible
        .iter()
        .find(|window| window.info.is_active)
        .map(|window| window.info.window_id)
        .or_else(|| eligible.iter().map(|window| window.info.window_id).max())
        .map(WindowId)
}

/// Resolves the ordinary normal-window placement for `profile` at `epoch`: keeps the session's
/// retained placement when it is still live and eligible for the same live context so focus
/// changes do not bounce placement between user windows, else picks deterministically from live
/// eligible windows and optionally retains the choice.
fn resolve_ordinary_window(
    session: &BrowserSession,
    epoch: u64,
    profile: &BrowserProfileInfo,
    eligible: &[&NativeWindow],
    retain: bool,
) -> Option<WindowId> {
    let context_id = profile.browser_context_id.as_ref()?;
    if let Some(retained) =
        session.retained_profile_placement(&profile.browser_profile_id, epoch, context_id)
        && eligible
            .iter()
            .any(|window| window.info.window_id == retained.0)
    {
        return Some(retained);
    }
    let chosen = pick_eligible_window(eligible);
    if retain {
        match chosen {
            Some(window_id) => session.retain_profile_placement(
                &profile.browser_profile_id,
                epoch,
                context_id.clone(),
                window_id,
            ),
            None => session.clear_profile_placement(&profile.browser_profile_id, epoch),
        }
    }
    chosen
}
fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CoreError> {
    serde_json::from_value(value).map_err(|err| CoreError::Message(err.to_string()))
}
fn native_missing(err: CoreError) -> CoreError {
    match &err {
        CoreError::Cdp(CdpError::Protocol { code, message })
            if *code == -32601
                || message.to_ascii_lowercase().contains("method not found")
                || message.contains("wasn't found") =>
        {
            TargetError::UnsupportedNative.into()
        }
        _ => err,
    }
}
fn capture_error(error: CoreError, id: &BrowserProfileId) -> TargetError {
    match error {
        CoreError::Target(error) => error,
        _ => TargetError::ProfileGone(id.clone()),
    }
}
/// Every failure to resolve the default is the same recoverable state for the agent: select
/// a profile explicitly, or retry once the browser settles. The reason is kept for diagnosis.
fn default_capture_error(error: CoreError) -> TargetError {
    match error {
        CoreError::Target(TargetError::DefaultProfileUnavailable(reason)) => {
            TargetError::DefaultProfileUnavailable(reason)
        }
        error => TargetError::DefaultProfileUnavailable(error.to_string()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefaultLoadPolicy {
    Eager,
    Never,
    Deferred,
}

impl BrowserView {
    /// Admits one call. Precedence: an explicit saved binding, then (with no binding) the
    /// browser's original Default profile; both run through the same scoped execution. Natives
    /// without profile targeting keep the unbound routing they always had. The result is
    /// immutable: rebinding, loading or reconnecting later never refreshes this view.
    pub async fn capture(
        session: Arc<BrowserSession>,
        binding: Option<TargetBinding>,
        unbound_default_window: Option<WindowId>,
    ) -> Self {
        Self::capture_with(
            session,
            binding,
            unbound_default_window,
            DefaultLoadPolicy::Eager,
            crate::WithheldFeatures::none(),
        )
        .await
    }
    /// [`Self::capture`] or [`Self::capture_for_management`] for a host that withholds native
    /// features this call. With profile targeting withheld, an unbound call still runs in the
    /// original Default profile (the browser decides that, not the user), while a task bound to
    /// another profile fails admission with [`TargetError::ProfileWithheld`] and sends nothing:
    /// acting in a different signed-in account is worse than stopping.
    pub async fn capture_withholding(
        session: Arc<BrowserSession>,
        binding: Option<TargetBinding>,
        unbound_default_window: Option<WindowId>,
        manages_target: bool,
        withheld: crate::WithheldFeatures,
    ) -> Self {
        let policy = if manages_target {
            DefaultLoadPolicy::Never
        } else {
            DefaultLoadPolicy::Eager
        };
        Self::capture_with(session, binding, unbound_default_window, policy, withheld).await
    }
    /// Captures a run view without eagerly loading an unloaded Default profile.
    ///
    /// Profile management (discovery, inspection, selection, and loading) runs with zero side
    /// effects on an unloaded Default. Ordinary Default browser operations lazily load the
    /// frozen Default profile on first use, serialized per profile on the session, while
    /// explicit unloaded bindings keep strict refusal.
    pub async fn capture_deferred_default(
        session: Arc<BrowserSession>,
        binding: Option<TargetBinding>,
        unbound_default_window: Option<WindowId>,
        withheld: crate::WithheldFeatures,
    ) -> Self {
        Self::capture_with(
            session,
            binding,
            unbound_default_window,
            DefaultLoadPolicy::Deferred,
            withheld,
        )
        .await
    }
    /// Admission for profile management (discovery and selection). Same precedence as
    /// [`Self::capture`], but an unloaded Default is captured as it is instead of being loaded:
    /// choosing or listing profiles must never load an unrelated profile as a side effect.
    pub async fn capture_for_management(
        session: Arc<BrowserSession>,
        binding: Option<TargetBinding>,
        unbound_default_window: Option<WindowId>,
    ) -> Self {
        Self::capture_with(
            session,
            binding,
            unbound_default_window,
            DefaultLoadPolicy::Never,
            crate::WithheldFeatures::none(),
        )
        .await
    }
    async fn capture_with(
        session: Arc<BrowserSession>,
        binding: Option<TargetBinding>,
        unbound_default_window: Option<WindowId>,
        load_policy: DefaultLoadPolicy,
        withheld: crate::WithheldFeatures,
    ) -> Self {
        let mut view = Self::unbound(session, unbound_default_window);
        view.withheld = withheld;
        if withheld.contains(NativeFeature::ProfileTargeting)
            && view
                .session
                .native()
                .implements(NativeFeature::ProfileTargeting)
            && let Some(binding) = binding
                .as_ref()
                .filter(|binding| binding.intent.directory != crate::DEFAULT_PROFILE_DIRECTORY)
        {
            view.capture = Err(TargetError::ProfileWithheld {
                name: binding.intent.name.clone(),
            });
            view.source = Some(TargetSource::Explicit);
            view.binding = Some(binding.clone());
            return view;
        }
        // Older natives cannot honor regular-profile routing (they ignore the context params),
        // so they keep the unbound path, send no getProfiles, and only disclose an explicit
        // binding saved on a newer browser. A capable browser retries it on a later capture.
        if !view
            .session
            .native()
            .implements(NativeFeature::ProfileTargeting)
        {
            view.unapplied = binding;
            return view;
        }
        // No lock or host store is retained. Rebinding later cannot change this call's context
        // or chosen placement; a failed capture still carries an explicit intent for management.
        let (binding, capture) = match binding {
            Some(binding) => {
                let capture = view
                    .capture_scope(&binding, TargetSource::Explicit)
                    .await
                    .map(Some)
                    .map_err(|err| capture_error(err, &binding.intent.browser_profile_id));
                view.source = Some(TargetSource::Explicit);
                (Some(binding), capture)
            }
            None => {
                view.source = Some(TargetSource::Default);
                let eager_load = load_policy == DefaultLoadPolicy::Eager;
                let retain = load_policy != DefaultLoadPolicy::Never;
                match view.capture_default(eager_load, retain).await {
                    Ok(scope) => {
                        if load_policy == DefaultLoadPolicy::Deferred && scope.context_id.is_none()
                        {
                            view.lazy_default_load = true;
                        }
                        (Some(scope.binding.clone()), Ok(Some(scope)))
                    }
                    // No silent fallback to the focused window or another profile: ordinary
                    // calls fail admission, while profile management stays usable.
                    Err(err) => (None, Err(default_capture_error(err))),
                }
            }
        };
        view.capture = capture;
        view.binding = binding;
        let initial_scope = view.scope().ok().flatten().cloned();
        let resolved_default = view.resolved_default.clone();
        let pages = view.session.pages.clone();
        let connection = view.session.connection();
        let windows = view.signal_windows.clone();
        view.signals = PageSignals::scoped(
            &view.session.page_signals,
            Arc::new(move |page| {
                let scope = resolved_default
                    .read()
                    .ok()
                    .and_then(|guard| guard.clone())
                    .or_else(|| initial_scope.clone());
                let Some(scope) = scope else {
                    return false;
                };
                connection.is_connected()
                    && connection.connection_epoch() == scope.connection_epoch
                    && windows
                        .read()
                        .ok()
                        .is_some_and(|windows| pages.admitted_cached(page, &scope, &windows))
            }),
        );
        if view.scope().ok().flatten().is_some() {
            let _ = view.validate_live().await;
        }
        view
    }
    pub fn unbound(session: Arc<BrowserSession>, unbound_default_window: Option<WindowId>) -> Self {
        Self {
            initial_epoch: session.connection().connection_epoch(),
            expected_created_page: None,
            expected_creation_epoch: None,
            creation_receipts: Arc::new(std::sync::RwLock::new(HashMap::new())),
            default_window: Arc::new(tokio::sync::Mutex::new(None)),
            lazy_explicit_window: false,
            resolved_default: Arc::new(std::sync::RwLock::new(None)),
            lazy_default_load: false,
            viewports: None,
            signals: session.page_signals.clone(),
            signal_windows: Arc::new(std::sync::RwLock::new(BTreeSet::new())),
            session,
            pointer: None,
            binding: None,
            unapplied: None,
            source: None,
            capture: Ok(None),
            unbound_default_window,
            withheld: crate::WithheldFeatures::none(),
        }
    }
    /// Withholds `withheld` from this view's calls on top of what the browser lacks: discovery,
    /// typed calls and raw CDP all refuse them. For views that are not captured per task (a
    /// script engine's own view); captured views take it through `capture_withholding`.
    #[must_use]
    pub fn withholding(mut self, withheld: crate::WithheldFeatures) -> Self {
        self.withheld = withheld;
        self
    }
    /// Allows a windowless, loaded explicit profile capture without a window pin to open one
    /// inactive normal window lazily on first tab creation, using the same single-flight lock
    /// as the default profile. Legacy callers keep `no_profile_window` unless they opt in.
    #[must_use]
    pub fn with_lazy_profile_window(mut self) -> Self {
        self.lazy_explicit_window = true;
        self
    }
    pub(super) fn can_create_profile_window(&self, scope: &CapturedScope) -> bool {
        scope.pin().is_none()
            && (scope.source == TargetSource::Default || self.lazy_explicit_window)
    }
    #[must_use]
    pub fn with_pointer(mut self, pointer: Pointer) -> Self {
        self.pointer = Some(pointer);
        self
    }
    /// Enables viewport modes for this view's calls. Without it, `set_viewport` is refused and
    /// `prepare_viewport` does nothing.
    #[must_use]
    pub fn with_viewports(mut self, viewports: Arc<crate::viewport::Viewports>) -> Self {
        self.viewports = Some(viewports);
        self
    }
    #[must_use]
    pub fn offers_viewport(&self) -> bool {
        self.viewports.is_some()
    }
    pub async fn set_viewport(
        &self,
        page: PageId,
        request: crate::viewport::ViewportRequest,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<crate::viewport::ViewportReport, CoreError> {
        match &self.viewports {
            Some(viewports) => viewports.set(self, page, request, cancel).await,
            None => Err(CoreError::Message(
                "setViewport is only available on a hosted BrowserOS neo server".to_string(),
            )),
        }
    }
    /// The request this tab's fixed viewport mode was set with, exactly as given, whether or
    /// not its current page session has it applied yet. `None` while the tab is in the default
    /// mode, and on a view without `Viewports`. Setting it again restores the same mode, which
    /// is how a takeover's fit puts back the agent's own emulation when it releases the tab.
    #[must_use]
    pub fn current_viewport(&self, page: &PageId) -> Option<crate::viewport::ViewportRequest> {
        self.viewports.as_ref()?.current(page)
    }
    /// The script's configured viewport, independent of a temporary owner fit. It stays
    /// with the tab across runs; a tab with no Playwright override returns `None`.
    #[must_use]
    pub fn playwright_viewport(&self, page: &PageId) -> Option<crate::viewport::Size> {
        self.viewports.as_ref()?.playwright_size(page)
    }
    /// Admits and locks a Playwright resize without sending it. The caller checks permission
    /// after this await, then immediately applies the change. Fits keep their measured path.
    pub async fn prepare_playwright_viewport(
        &self,
        page: PageId,
        request: crate::viewport::ViewportRequest,
    ) -> Result<crate::viewport::ViewportChange, CoreError> {
        match &self.viewports {
            Some(viewports) => viewports.prepare_change(self, page, request).await,
            None => Err(CoreError::Message(
                "setViewport is only available on a hosted BrowserOS neo server".to_owned(),
            )),
        }
    }
    /// Holds the page without changing anything, for work outside a page operation that must
    /// not overlap viewport changes, such as a background screenshot: a capture
    /// rewrites the page's emulation until it finishes.
    pub async fn hold_viewport(&self, page: PageId) -> crate::viewport::ViewportLease {
        match &self.viewports {
            Some(viewports) => viewports.hold(self, page).await,
            None => crate::viewport::ViewportLease::default(),
        }
    }
    /// A caller's raw `method` can replace what a fixed viewport set on its page session. The
    /// guard, dropped when the call ends however it ends, makes that tab's next operation put
    /// its mode back.
    async fn viewport_reapply(
        &self,
        method: &str,
        page: Option<PageId>,
        session: Option<&SessionId>,
    ) -> Option<crate::viewport::Reapply> {
        let viewports = self.viewports.as_ref()?;
        if !crate::viewport::overrides(method) {
            return None;
        }
        let page = match page {
            Some(page) => page,
            None => self.session.pages.page_for_session(session?).await?.page_id,
        };
        Some(viewports.reapply(page))
    }
    /// Puts back a fixed viewport the page lost before a page operation; never touches the
    /// window. Hold the lease until the operation, including its readback, is done.
    pub async fn prepare_viewport(
        &self,
        page: PageId,
    ) -> Result<crate::viewport::ViewportLease, CoreError> {
        match &self.viewports {
            Some(viewports) => viewports.prepare(self, page).await,
            None => Ok(crate::viewport::ViewportLease::default()),
        }
    }
    pub fn binding(&self) -> Option<&TargetBinding> {
        self.binding.as_ref()
    }
    pub fn scope(&self) -> Result<Option<&CapturedScope>, TargetError> {
        self.capture
            .as_ref()
            .map(Option::as_ref)
            .map_err(Clone::clone)
    }
    /// Returns the active scope for this view, including a deferred Default profile once loaded
    /// during this run.
    pub fn active_scope(&self) -> Result<Option<CapturedScope>, TargetError> {
        self.effective_scope()
    }
    /// Internal helper returning the active scope (including a deferred Default once loaded).
    pub(crate) fn effective_scope(&self) -> Result<Option<CapturedScope>, TargetError> {
        match &self.capture {
            Err(error) => Err(error.clone()),
            Ok(None) => Ok(None),
            Ok(Some(initial)) => {
                if initial.context_id.is_none()
                    && self.lazy_default_load
                    && let Some(loaded) = self
                        .resolved_default
                        .read()
                        .ok()
                        .and_then(|guard| guard.clone())
                {
                    return Ok(Some(loaded));
                }
                Ok(Some(initial.clone()))
            }
        }
    }
    /// Whether this view deferred loading an unloaded Default profile until the first browser
    /// operation that requires a live context. Explicit unloaded bindings always return `false`.
    #[must_use]
    pub fn needs_default_load(&self) -> bool {
        self.lazy_default_load
            && matches!(
                self.effective_scope(),
                Ok(Some(scope))
                    if scope.source == TargetSource::Default && scope.context_id.is_none()
            )
    }
    /// The effective placement window for this view, including a window opened lazily during
    /// this run for a windowless profile.
    pub async fn placement_window(&self) -> Option<WindowId> {
        let scope = self.effective_scope().ok().flatten()?;
        if let Some(window) = scope.placement_window {
            return Some(window);
        }
        *self.default_window.lock().await
    }
    /// Lazily loads a deferred unloaded Default profile on first browser operation that needs
    /// a live browser context. Serialized per profile on the session; preserves the frozen
    /// Default handle, directory, and connection epoch. Explicit unloaded bindings are untouched.
    pub async fn ensure_default_loaded(&self) -> Result<(), CoreError> {
        if !self.needs_default_load() {
            return Ok(());
        }
        let Some(initial) = self.scope()? else {
            return Ok(());
        };
        let profile_lock = self
            .session
            .profile_load_lock(&initial.profile.browser_profile_id);
        let _profile_guard = profile_lock.lock().await;
        if self
            .resolved_default
            .read()
            .ok()
            .is_some_and(|guard| guard.is_some())
        {
            return Ok(());
        }
        self.check_epoch(initial)?;
        let guard = crate::connection::EpochGuard {
            expected: initial.connection_epoch,
            invalidated: initial.gone(),
        };
        let mut catalog = self.read_catalog(&guard).await?;
        let profile = catalog
            .iter()
            .find(|profile| {
                profile.browser_profile_id == initial.profile.browser_profile_id
                    && profile.directory == initial.binding.intent.directory
            })
            .cloned()
            .ok_or_else(|| initial.gone())?;
        if !profile.loaded || profile.browser_context_id.is_none() {
            crate::ProtocolSession::root(self.session.connection())
                .with_epoch_guard(Some(guard.clone()))
                .send_value(
                    "Browser.loadProfile",
                    json!({"browserProfileId": initial.profile.browser_profile_id.as_str()}),
                )
                .await
                .map_err(|err| match err {
                    CoreError::Cdp(CdpError::Protocol { .. }) => {
                        TargetError::DefaultProfileUnavailable(format!(
                            "loading the Default profile failed: {err}"
                        ))
                        .into()
                    }
                    other => other,
                })?;
            catalog = self.read_catalog(&guard).await?;
        }
        let loaded = self
            .scope_in_catalog(
                catalog,
                &initial.binding,
                TargetSource::Default,
                guard,
                true,
            )
            .await?;
        if loaded.context_id.is_none() {
            return Err(TargetError::DefaultProfileUnavailable(
                "loading the Default profile returned no live browser context".into(),
            )
            .into());
        }
        if let Ok(mut slot) = self.resolved_default.write() {
            *slot = Some(loaded);
        }
        let _ = self.validate_live().await;
        Ok(())
    }
    pub fn admission_error(&self) -> Option<&TargetError> {
        self.capture.as_ref().err()
    }
    /// The saved binding capture left unapplied on a native without profile targeting.
    pub fn unapplied_binding(&self) -> Option<&TargetBinding> {
        self.unapplied.as_ref()
    }
    /// Explicit binding or the implicit default; None for unbound views. With the default,
    /// `binding()` is the effective (unsaved) binding, so every scoped reader treats it alike.
    #[must_use]
    pub fn target_source(&self) -> Option<TargetSource> {
        self.source
    }
    /// The browser's capabilities as this call sees them: what it implements, less what the
    /// host withholds.
    #[must_use]
    pub fn native(&self) -> NativeCapabilities {
        self.session.native().withholding(self.withheld)
    }
    #[must_use]
    pub fn supports(&self, feature: NativeFeature) -> bool {
        self.native().supports(feature)
    }
    pub fn require(&self, feature: NativeFeature) -> Result<(), CoreError> {
        self.native().require(feature)
    }

    /// Derive before spawning creation follow-up work, then carry this same view through every
    /// awaited helper and MCP dispatch. PageId/native tab/window IDs can survive target reuse;
    /// a creation receipt validates even a snapshot read after ownership/response awaits.
    /// Preserving that original incarnation guards title/expansion writes as well as final add.
    /// For ordinary unbound calls, a native creation receipt also retains its creation epoch.
    pub fn with_expected_created_page(&self, created: &PageInfo) -> Result<Self, CoreError> {
        if created.window_id.is_none() {
            return Err(TargetError::PageOutOfScope(created.page_id.clone()).into());
        }
        if let Some(scope) = self.effective_scope()? {
            scope.context()?;
            self.check_epoch(&scope)?;
            if created.browser_profile_id.as_ref() != Some(&scope.profile.browser_profile_id)
                || created.live_browser_context_id != scope.context_id
                || scope
                    .pin()
                    .is_some_and(|pin| created.window_id != Some(pin))
            {
                return Err(TargetError::PageOutOfScope(created.page_id.clone()).into());
            }
        }
        let receipt = self
            .creation_receipts
            .read()
            .map_err(|_| CoreError::Message("creation receipt lock poisoned".into()))?
            .get(&created.page_id)
            .cloned();
        if let Some(original) = &receipt
            && !original.original.same_incarnation(created)
        {
            return Err(TargetError::PageTargetChanged(original.original.page_id.clone()).into());
        }
        if let Some(expected) = &self.expected_created_page
            && !expected.same_incarnation(created)
        {
            return Err(TargetError::PageTargetChanged(expected.page_id.clone()).into());
        }
        let mut derived = self.clone();
        if let Some(receipt) = receipt {
            derived.expected_created_page = Some(receipt.original);
            derived.expected_creation_epoch = Some(receipt.guard.expected);
        } else {
            derived.expected_created_page = Some(created.clone());
        }
        if let Some(guard) = derived.epoch_guard()? {
            guard.check(derived.session.connection().as_ref())?;
        }
        Ok(derived)
    }

    /// Publish native creation authority before returning to the host. Bound creation records
    /// it before readiness; unbound readiness retains the same private authority in PageManager.
    /// Later reads may refresh presentation fields, but cannot replace this target or epoch.
    fn retain_created_page(&self, creation: PageCreation) -> Result<(), CoreError> {
        let mut receipts = self
            .creation_receipts
            .write()
            .map_err(|_| CoreError::Message("creation receipt lock poisoned".into()))?;
        creation.guard.check(self.session.connection().as_ref())?;
        if let Some(original) = receipts.get(&creation.original.page_id) {
            if !original.original.same_incarnation(&creation.original)
                || original.guard.expected != creation.guard.expected
            {
                return Err(
                    TargetError::PageTargetChanged(original.original.page_id.clone()).into(),
                );
            }
        } else {
            receipts.insert(creation.original.page_id.clone(), creation);
        }
        Ok(())
    }

    pub(super) fn epoch_guard(&self) -> Result<Option<crate::connection::EpochGuard>, CoreError> {
        if let Some(scope) = self.effective_scope()? {
            return Ok(Some(crate::connection::EpochGuard {
                expected: scope.connection_epoch,
                invalidated: scope.gone(),
            }));
        }
        Ok(self
            .expected_created_page
            .as_ref()
            .map(|page| crate::connection::EpochGuard {
                expected: self.expected_creation_epoch.unwrap_or(self.initial_epoch),
                invalidated: TargetError::PageTargetChanged(page.page_id.clone()),
            }))
    }

    /// Every page the registry knows, as of its last reconciliation.
    pub(crate) async fn known_page_ids(&self) -> BTreeSet<PageId> {
        self.session.pages.known_page_ids().await
    }
    /// Policy-free native discovery/cleanup still uses the capture's atomic transport guard.
    /// Callers own routing admission; using this helper does not authorize a new root method.
    pub(crate) async fn send_at_capture(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CoreError> {
        let endpoint = match session {
            Some(session) => {
                crate::ProtocolSession::for_session(self.session.connection(), session.clone())
            }
            None => crate::ProtocolSession::root(self.session.connection()),
        };
        endpoint
            .with_epoch_guard(self.epoch_guard()?)
            .send_value(method, params)
            .await
    }

    async fn validate_expected_created_page(&self) -> Result<(), CoreError> {
        self.validate_expected_created_page_with(None).await
    }

    /// Validates the creation receipt against the live tab. When the caller already refreshed
    /// that same page as part of this admission (a page refresh), its fresh reply is the live
    /// state this check would otherwise read again with a second `Browser.getTabInfo`; reuse
    /// it, keeping every incarnation field checked against the creation receipt.
    async fn validate_expected_created_page_with(
        &self,
        refreshed: Option<&PageInfo>,
    ) -> Result<(), CoreError> {
        let Some(expected) = &self.expected_created_page else {
            return Ok(());
        };
        let fresh = match refreshed {
            Some(fresh) if fresh.page_id == expected.page_id => fresh.clone(),
            _ => self
                .session
                .pages
                .refresh_with_epoch(expected.page_id.clone(), self.epoch_guard()?)
                .await?
                .ok_or_else(|| TargetError::PageTargetChanged(expected.page_id.clone()))?,
        };
        if !expected.same_incarnation(&fresh) {
            return Err(TargetError::PageTargetChanged(expected.page_id.clone()).into());
        }
        Ok(())
    }

    /// Every profile management path (load, resolve, status) reads the catalog here first,
    /// so this is where an unsupported native is refused before `Browser.getProfiles`.
    pub async fn list_profiles(&self) -> Result<Vec<BrowserProfileInfo>, CoreError> {
        self.require(NativeFeature::ProfileTargeting)?;
        #[derive(Deserialize)]
        struct Reply {
            profiles: Vec<BrowserProfileInfo>,
        }
        let value = self
            .session
            .cdp("Browser.getProfiles", json!({}), None)
            .await
            .map_err(native_missing)?;
        Ok(decode::<Reply>(value)?.profiles)
    }
    /// Validates `id` against the live profile catalog and returns the send future for
    /// `Browser.loadProfile`. Hosts finish validation before recording a write as sent so a
    /// vanished profile reports `not_sent` while transport errors preserve ambiguity.
    pub async fn prepare_load_profile(
        &self,
        id: &BrowserProfileId,
    ) -> Result<impl Future<Output = Result<LoadProfileOutcome, CoreError>> + Send + '_, CoreError>
    {
        // Management deliberately ignores the view's capture. A stale view must be recoverable,
        // but loading it does not refresh that already admitted execution into a new context.
        crate::resolve_profile(
            &self.list_profiles().await?,
            &ProfileSelector::Id(id.clone()),
        )?;
        let session = Arc::clone(&self.session);
        let expected = id.clone();
        Ok(async move {
            let value = session
                .cdp(
                    "Browser.loadProfile",
                    json!({"browserProfileId": expected.as_str()}),
                    None,
                )
                .await
                .map_err(|err| match err {
                    CoreError::Cdp(CdpError::Protocol { .. }) => {
                        TargetError::ProfileLoadFailed(err.to_string()).into()
                    }
                    other => other,
                })?;
            let outcome: LoadProfileOutcome = decode(value)?;
            if outcome.profile.browser_profile_id != expected
                || !outcome.profile.loaded
                || outcome.profile.browser_context_id.is_none()
            {
                return Err(TargetError::ProfileLoadFailed(
                    "native returned an inconsistent loaded profile".into(),
                )
                .into());
            }
            Ok(outcome)
        })
    }
    pub async fn load_profile(
        &self,
        id: &BrowserProfileId,
    ) -> Result<LoadProfileOutcome, CoreError> {
        self.prepare_load_profile(id).await?.await
    }
    async fn read_windows(&self) -> Result<Vec<NativeWindow>, CoreError> {
        self.read_windows_with_epoch(None).await
    }

    async fn read_windows_with_epoch(
        &self,
        guard: Option<crate::connection::EpochGuard>,
    ) -> Result<Vec<NativeWindow>, CoreError> {
        let value = crate::ProtocolSession::root(self.session.connection())
            .with_epoch_guard(guard)
            .send_value("Browser.getWindows", json!({}))
            .await?;
        value["windows"]
            .as_array()
            .ok_or_else(|| CoreError::Message("missing native windows".into()))?
            .iter()
            .map(|raw| {
                Ok(NativeWindow {
                    info: decode(raw.clone())?,
                    meta: decode(raw.clone())?,
                    raw: raw.clone(),
                })
            })
            .collect()
    }
    pub async fn resolve_intent(
        &self,
        selector: &ProfileSelector,
        window: Option<WindowSelection>,
    ) -> Result<TargetIntent, CoreError> {
        let profile = crate::resolve_profile(&self.list_profiles().await?, selector)?;
        if let Some(selection) = window {
            let windows = self.read_windows().await?;
            let native = windows
                .iter()
                .find(|window| window.info.window_id == selection.id().0)
                .ok_or(TargetError::WindowIneligible(selection.id()))?;
            if native.raw["windowType"] != "normal"
                || native.meta.browser_profile_id.is_none()
                || native.meta.live_browser_context_id.is_none()
            {
                return Err(TargetError::WindowIneligible(selection.id()).into());
            }
            if !eligible(native, &profile) {
                return Err(TargetError::WindowOutOfScope(selection.id()).into());
            }
        }
        Ok(TargetIntent {
            browser_profile_id: profile.browser_profile_id,
            directory: profile.directory,
            name: profile.name,
            window,
        })
    }
    pub async fn intent_for_window(
        &self,
        window: WindowSelection,
    ) -> Result<TargetIntent, CoreError> {
        // Older natives' windows lack the identity sidecar; refuse as unsupported rather
        // than reporting every window as ineligible.
        self.require(NativeFeature::ProfileTargeting)?;
        let windows = self.read_windows().await?;
        let native = windows
            .iter()
            .find(|native| native.info.window_id == window.id().0)
            .ok_or(TargetError::WindowIneligible(window.id()))?;
        if native.raw["windowType"] != "normal" || native.meta.live_browser_context_id.is_none() {
            return Err(TargetError::WindowIneligible(window.id()).into());
        }
        let id = native
            .meta
            .browser_profile_id
            .clone()
            .ok_or(TargetError::WindowIneligible(window.id()))?;
        self.resolve_intent(&ProfileSelector::Id(id), Some(window))
            .await
    }
    async fn read_catalog(
        &self,
        guard: &crate::connection::EpochGuard,
    ) -> Result<Vec<BrowserProfileInfo>, CoreError> {
        let catalog = crate::ProtocolSession::root(self.session.connection())
            .with_epoch_guard(Some(guard.clone()))
            .send_value("Browser.getProfiles", json!({}))
            .await
            .map_err(native_missing)?;
        decode(catalog["profiles"].clone())
    }
    async fn capture_scope(
        &self,
        binding: &TargetBinding,
        source: TargetSource,
    ) -> Result<CapturedScope, CoreError> {
        self.capture_scope_with_retention(binding, source, true)
            .await
    }

    async fn capture_scope_with_retention(
        &self,
        binding: &TargetBinding,
        source: TargetSource,
        retain: bool,
    ) -> Result<CapturedScope, CoreError> {
        let epoch = self.session.connection().connection_epoch();
        let guard = crate::connection::EpochGuard {
            expected: epoch,
            invalidated: TargetError::ProfileGone(binding.intent.browser_profile_id.clone()),
        };
        let catalog = self.read_catalog(&guard).await?;
        self.scope_in_catalog(catalog, binding, source, guard, retain)
            .await
    }
    /// Resolves the original Default profile afresh for this call. Its handles are process
    /// lifetime, so they are never saved: each capture reads the live catalog, loads Default if
    /// needed and allowed (an existing profile only; loading opens no window), and then
    /// captures it like an explicit binding, including placement and the epoch guard.
    async fn capture_default(&self, load: bool, retain: bool) -> Result<CapturedScope, CoreError> {
        let epoch = self.session.connection().connection_epoch();
        let guard = crate::connection::EpochGuard {
            expected: epoch,
            invalidated: TargetError::DefaultProfileUnavailable(
                "the browser connection changed while resolving the Default profile".into(),
            ),
        };
        let mut catalog = self.read_catalog(&guard).await?;
        let choice_withheld = self.withheld.contains(NativeFeature::ProfileTargeting);
        let profile = unbound_profile(&catalog, choice_withheld)
            .cloned()
            .ok_or_else(|| {
                TargetError::DefaultProfileUnavailable(unbound_profile_missing(&catalog))
            })?;
        if load && (!profile.loaded || profile.browser_context_id.is_none()) {
            // A concurrent capture may load it too; the native joins that load. Cancellation
            // can leave the load running, which only leaves Default loaded for the next call.
            crate::ProtocolSession::root(self.session.connection())
                .with_epoch_guard(Some(guard.clone()))
                .send_value(
                    "Browser.loadProfile",
                    json!({"browserProfileId": profile.browser_profile_id.as_str()}),
                )
                .await
                .map_err(|err| {
                    TargetError::DefaultProfileUnavailable(format!(
                        "loading the Default profile failed: {err}"
                    ))
                })?;
            catalog = self.read_catalog(&guard).await?;
        }
        // The effective binding uses this capture's live handle. Revision 0 never collides with
        // a saved override, whose revisions start at 1; nothing writes it to the host store.
        let binding = TargetBinding {
            intent: TargetIntent {
                browser_profile_id: profile.browser_profile_id,
                directory: profile.directory,
                name: profile.name,
                window: None,
            },
            revision: 0,
        };
        self.scope_in_catalog(catalog, &binding, TargetSource::Default, guard, retain)
            .await
    }
    async fn scope_in_catalog(
        &self,
        catalog: Vec<BrowserProfileInfo>,
        binding: &TargetBinding,
        source: TargetSource,
        guard: crate::connection::EpochGuard,
        retain: bool,
    ) -> Result<CapturedScope, CoreError> {
        let epoch = guard.expected;
        let profile = catalog
            .into_iter()
            .find(|profile| {
                profile.browser_profile_id == binding.intent.browser_profile_id
                    && profile.directory == binding.intent.directory
            })
            .ok_or_else(|| TargetError::ProfileGone(binding.intent.browser_profile_id.clone()))?;
        let windows = self.read_windows_with_epoch(Some(guard)).await?;
        let eligible = windows
            .iter()
            .filter(|window| eligible(window, &profile))
            .collect::<Vec<_>>();
        let selected = match binding.intent.window {
            Some(WindowSelection::Pinned { window_id }) => Some(
                eligible
                    .iter()
                    .find(|window| window.info.window_id == window_id.0)
                    .ok_or(TargetError::PinnedWindowClosed(window_id))?
                    .info
                    .window_id,
            ),
            Some(WindowSelection::Working { window_id }) => eligible
                .iter()
                .find(|window| window.info.window_id == window_id.0)
                .map(|window| window.info.window_id),
            None => None,
        };
        let placement_window = match selected {
            Some(window_id) => Some(WindowId(window_id)),
            None => resolve_ordinary_window(&self.session, epoch, &profile, &eligible, retain),
        };
        if epoch != self.session.connection().connection_epoch() || !self.session.is_connected() {
            return Err(TargetError::ProfileGone(binding.intent.browser_profile_id.clone()).into());
        }
        Ok(CapturedScope {
            binding: binding.clone(),
            context_id: profile.browser_context_id.clone(),
            profile,
            placement_window,
            connection_epoch: epoch,
            source,
        })
    }
    pub async fn status(&self, binding: &TargetBinding) -> TargetStatus {
        let profile = match self.list_profiles().await {
            Ok(profiles) => profiles.into_iter().find(|profile| {
                profile.browser_profile_id == binding.intent.browser_profile_id
                    && profile.directory == binding.intent.directory
            }),
            Err(err) => {
                return TargetStatus {
                    profile: None,
                    windows: Vec::new(),
                    placement_window_id: None,
                    error: Some(err.to_string()),
                };
            }
        };
        let windows = match (&profile, self.read_windows().await) {
            (Some(profile), Ok(windows)) => windows
                .into_iter()
                .filter(|window| eligible(window, profile))
                .map(|window| WindowId(window.info.window_id))
                .collect(),
            (_, Err(err)) => {
                return TargetStatus {
                    profile,
                    windows: Vec::new(),
                    placement_window_id: None,
                    error: Some(err.to_string()),
                };
            }
            _ => Vec::new(),
        };
        match self
            .capture_scope_with_retention(binding, TargetSource::Explicit, false)
            .await
        {
            Ok(scope) => TargetStatus {
                profile,
                windows,
                placement_window_id: scope.placement_window,
                error: None,
            },
            Err(err) => TargetStatus {
                profile,
                windows,
                placement_window_id: None,
                error: Some(err.to_string()),
            },
        }
    }
    async fn validate_live(&self) -> Result<Option<LiveScope>, CoreError> {
        self.validate_live_with(None).await
    }

    /// [`Self::validate_live`] with the page a caller refreshed just before admission, so the
    /// creation receipt check reuses that reply instead of issuing a duplicate tab read.
    async fn validate_live_with(
        &self,
        refreshed: Option<&PageInfo>,
    ) -> Result<Option<LiveScope>, CoreError> {
        let Some(scope) = self.effective_scope()? else {
            self.validate_expected_created_page_with(refreshed).await?;
            return Ok(None);
        };
        if let Ok(mut windows) = self.signal_windows.write() {
            windows.clear();
        }
        self.check_epoch(&scope)?;
        let catalog = self
            .send_at_capture("Browser.getProfiles", json!({}), None)
            .await
            .map_err(native_missing)?;
        let current = decode::<Vec<BrowserProfileInfo>>(catalog["profiles"].clone())?
            .into_iter()
            .find(|profile| {
                profile.browser_profile_id == scope.profile.browser_profile_id
                    && profile.directory == scope.binding.intent.directory
            })
            .ok_or_else(|| scope.gone())?;
        // Catalog discovery is an async handoff. A restart invalidates the saved identity
        // even when its returned handle/directory happen to match an unloaded capture.
        self.check_epoch(&scope)?;
        // Live identity is never refreshed in place. Even a successful load in this run requires
        // a fresh call to capture the new context; old sessions cannot start using it silently.
        // A deferred Default that has not been loaded by this run yet keeps its unloaded
        // read-only view even if another run loaded Default concurrently.
        let deferred_unloaded = self.lazy_default_load
            && scope.source == TargetSource::Default
            && scope.context_id.is_none();
        if !deferred_unloaded
            && (current.browser_context_id != scope.context_id
                || current.loaded != scope.profile.loaded)
        {
            // Loading does not remove the saved profile: this call still lacks a captured
            // live context. Preserve that recovery error instead of misclassifying it as gone.
            let error = if !scope.profile.loaded && scope.context_id.is_none() {
                TargetError::ProfileNotLoaded(scope.profile.browser_profile_id.clone())
            } else {
                scope.gone()
            };
            return Err(error.into());
        }
        let windows = self.read_windows_with_epoch(self.epoch_guard()?).await?;
        if let Some(pin) = scope.pin()
            && !windows
                .iter()
                .any(|window| window.info.window_id == pin.0 && scope.window_matches(window))
        {
            return Err(TargetError::PinnedWindowClosed(pin).into());
        }
        self.check_epoch(&scope)?;
        self.validate_expected_created_page_with(refreshed).await?;
        if let Ok(mut signal_windows) = self.signal_windows.write() {
            *signal_windows = windows
                .iter()
                .filter(|window| scope.window_matches(window))
                .map(|window| WindowId(window.info.window_id))
                .collect();
        }
        Ok(Some(LiveScope { scope, windows }))
    }
    fn check_epoch(&self, scope: &CapturedScope) -> Result<(), CoreError> {
        if !self.session.is_connected()
            || self.session.connection().connection_epoch() != scope.connection_epoch
        {
            return Err(scope.gone().into());
        }
        Ok(())
    }
    async fn validate_window(&self, id: WindowId) -> Result<(), CoreError> {
        if let Some(live) = self.validate_live().await? {
            validate_window_in_live(&live, id)?;
        }
        Ok(())
    }
    pub async fn list_pages(&self) -> Result<PageListing, CoreError> {
        Ok(self.list_pages_with_live().await?.0)
    }
    /// [`Self::list_pages`] plus the live scope that projected it, so a reply filter can use
    /// that same admission pass instead of re-reading profiles and windows immediately after.
    async fn list_pages_with_live(&self) -> Result<(PageListing, Option<LiveScope>), CoreError> {
        self.scope()?;
        // Reconciliation owns detachment and tab ownership. It must see every profile before
        // projection, otherwise listing one profile would erase the others from shared state.
        let all = self
            .session
            .pages
            .list_with_epoch(self.epoch_guard()?)
            .await?;
        let live_page_ids = all.iter().map(|page| page.page_id.clone()).collect();
        let count = all.len();
        let live = self.validate_live().await?;
        let pages = if let Some(live) = &live {
            all.into_iter()
                .filter(|page| live.scope.page_matches(page, &live.windows))
                .collect()
        } else {
            all
        };
        Ok((
            PageListing {
                hidden: count - pages.len(),
                pages,
                live_page_ids,
            },
            live,
        ))
    }
    pub async fn refresh_page(&self, page: PageId) -> Result<Option<PageInfo>, CoreError> {
        Ok(self.refresh_page_live(page).await?.0)
    }
    /// A page refresh and its live-scope admission, returned together so a caller that
    /// immediately acquires a session can reuse both reads for admission instead of
    /// validating and refreshing the same tab a second time.
    async fn refresh_page_live(
        &self,
        page: PageId,
    ) -> Result<(Option<PageInfo>, Option<LiveScope>), CoreError> {
        self.scope()?;
        let fresh = self
            .session
            .pages
            .refresh_with_epoch(page, self.epoch_guard()?)
            .await?;
        // The page refresh is this admission's live tab read: the creation receipt check
        // reuses it rather than spending a second `Browser.getTabInfo` on every send.
        let live = self.validate_live_with(fresh.as_ref()).await?;
        if let Some(live) = &live {
            live.scope.context()?;
            if let Some(page) = &fresh {
                live.scope.admit_page(page, &live.windows)?;
            }
        }
        Ok((fresh, live))
    }
    pub async fn page(&self, page: PageId) -> Result<PageInfo, CoreError> {
        self.refresh_page(page.clone())
            .await?
            .ok_or(CoreError::UnknownPage(page))
    }
    async fn page_access(&self, page: PageId) -> Result<Option<Arc<PageAccess>>, CoreError> {
        if self.epoch_guard()?.is_none() {
            return Ok(None);
        }
        let fresh = self.page(page).await?;
        Ok(Some(Arc::new(PageAccess::new(self.clone(), fresh))))
    }
    async fn page_access_live(
        &self,
        page: PageId,
    ) -> Result<Option<(Arc<PageAccess>, PageInfo, Option<LiveScope>)>, CoreError> {
        if self.epoch_guard()?.is_none() {
            return Ok(None);
        }
        let (fresh, live) = self.refresh_page_live(page.clone()).await?;
        let fresh = fresh.ok_or(CoreError::UnknownPage(page))?;
        let access = Arc::new(PageAccess::new(self.clone(), fresh.clone()));
        Ok(Some((access, fresh, live)))
    }
    pub async fn page_session(&self, page: PageId) -> Result<PageSession, CoreError> {
        match self.page_access_live(page.clone()).await? {
            Some((access, fresh, live)) => {
                access.session_admitted_prefetched(None, fresh, live).await
            }
            None => self.session.pages.get_session(page).await,
        }
    }
    /// Acquires a session after this view's policy and a caller's native-incarnation check.
    /// The additional check brackets attachment; returned sessions retain this view's existing
    /// protocol guards. The callback is borrowed only for acquisition, not retained for sends.
    pub async fn page_session_admitted(
        &self,
        page: PageId,
        additional: &dyn PageAdmission,
    ) -> Result<PageSession, CoreError> {
        match self.page_access_live(page.clone()).await? {
            Some((access, fresh, live)) => {
                access
                    .session_admitted_prefetched(Some(additional), fresh, live)
                    .await
            }
            None => {
                self.session
                    .pages
                    .get_session_admitted(page, additional)
                    .await
            }
        }
    }
    /// Repairs an interrupted viewport before an SDK operation uses its admitted session.
    /// This configures no new request. Call before taking a viewport lease; legacy callers
    /// that already hold one continue using `prepare_viewport`'s existing repair path.
    pub async fn repair_viewport(
        &self,
        page: &PageId,
        session: &PageSession,
    ) -> Result<(), CoreError> {
        if let Some(viewports) = &self.viewports
            && self.signals().pending_dialog(page).is_none()
        {
            viewports.repair_pending(self, page, session).await?;
        }
        Ok(())
    }
    /// A frame endpoint admitted through this page capability, including same-process children.
    pub async fn frame_session(
        &self,
        page: PageId,
        frame: crate::FrameId,
    ) -> Result<crate::ProtocolSession, CoreError> {
        let access = Arc::new(PageAccess::new(
            self.clone(),
            self.page(page.clone()).await?,
        ));
        let root = access.session().await?.session;
        let tree = root.send_value("Page.getFrameTree", json!({})).await?;
        if tree["frameTree"]["frame"]["id"] == frame.as_str() {
            return Ok(root);
        }
        fn children(node: &Value, frames: &mut Vec<crate::FrameId>) {
            if matches!(
                node["nodeName"].as_str(),
                Some("IFRAME" | "FRAME" | "OBJECT" | "EMBED" | "FENCEDFRAME")
            ) && let Some(id) = node["frameId"].as_str()
            {
                frames.push(crate::FrameId(id.to_owned()));
            }
            for key in ["children", "shadowRoots"] {
                for child in node[key].as_array().into_iter().flatten() {
                    children(child, frames);
                }
            }
            if let Some(document) = node.get("contentDocument") {
                children(document, frames);
            }
        }
        let mut pending = vec![root];
        let mut visited = BTreeSet::new();
        while let Some(parent) = pending.pop() {
            if !visited.insert(parent.session_id().cloned()) {
                continue;
            }
            // Page.getFrameTree omits remote children. Piercing DOM includes their owners,
            // including those under closed shadow roots, without granting a foreign target.
            let document = parent
                .send_value("DOM.getDocument", json!({"depth":-1,"pierce":true}))
                .await?;
            let mut frames = Vec::new();
            children(&document["root"], &mut frames);
            for child in frames {
                let owner = parent
                    .send_value("DOM.getFrameOwner", json!({"frameId":child.as_str()}))
                    .await?;
                let backend = owner["backendNodeId"]
                    .as_i64()
                    .ok_or_else(|| CoreError::Message("Frame owner has no backend node".into()))?;
                let described = parent
                    .send_value(
                        "DOM.describeNode",
                        json!({"backendNodeId":backend,"depth":1}),
                    )
                    .await?;
                let cross_process = described["node"].get("contentDocument").is_none();
                let target = self
                    .session
                    .frames()
                    .resolve_frame_target_with_epoch(
                        page.clone(),
                        Some(child.clone()),
                        Some(&parent),
                        cross_process,
                        access.epoch_guard()?,
                    )
                    .await?;
                let session = access
                    .frame_capability(target.session, child.clone(), parent.clone(), backend)
                    .await?;
                if child == frame {
                    return Ok(session);
                }
                if cross_process && !session.same_session(&parent) {
                    pending.push(session);
                }
            }
        }
        Err(CoreError::Message(format!(
            "Frame {} is no longer part of page {page:?}",
            frame.as_str()
        )))
    }
    pub async fn observe(&self, page: PageId) -> Result<Arc<Observer>, CoreError> {
        let access = self.page_access(page.clone()).await?;
        let observer = self.session.observe(page).await;
        Ok(match access {
            Some(access) => Arc::new(observer.with_access(access)),
            None => observer,
        })
    }
    /// The factor core multiplies pointer coordinates by before it dispatches them on `page`'s
    /// root session. A zoomed mobile preview takes them in its scaled on-screen space, so the
    /// factor is its zoom divided by 100. Every other page, and every view without viewport
    /// modes, uses 1.0. OOPIF sessions take their own coordinates unscaled. Callers that send
    /// `Input.dispatchMouseEvent` themselves apply it so their input lands where core's would.
    /// It reads cached state and does not admit the page.
    #[must_use]
    pub fn pointer_scale(&self, page: &PageId) -> f64 {
        self.viewports
            .as_ref()
            .map_or(1.0, |viewports| viewports.pointer_scale(page))
    }
    pub async fn input(&self, page: PageId) -> Result<Input, CoreError> {
        let access = self.page_access(page.clone()).await?;
        let observer = self.session.observe(page.clone()).await;
        let scale = self.pointer_scale(&page);
        let input = match access {
            Some(access) => Input::new(
                Arc::new(observer.with_access(access.clone())),
                self.session.pages.clone(),
                page,
            )
            .with_access(access),
            None => Input::new(observer, self.session.pages.clone(), page),
        };
        Ok(input.with_pointer(self.pointer).with_pointer_scale(scale))
    }
    pub async fn nav(&self, page: PageId) -> Result<Navigation, CoreError> {
        let access = self.page_access(page.clone()).await?;
        let nav = self.session.nav(page);
        Ok(match access {
            Some(access) => nav.with_access(access),
            None => nav,
        })
    }
    /// Captures under this view's target admission and checks freshness before returning pixels.
    pub async fn screenshot(
        &self,
        page: PageId,
        o: ScreenshotCaptureOptions,
    ) -> Result<ScreenshotCaptureResult, CoreError> {
        if self.epoch_guard()?.is_none() {
            let session = self.session.pages.get_session(page.clone()).await?;
            let observer = self.session.observe(page).await;
            return crate::screenshot::capture_screenshot_with_annotations(
                session.session,
                observer,
                o,
            )
            .await;
        }
        let access = self
            .page_access(page.clone())
            .await?
            .ok_or_else(|| cdp_policy::unsupported("Page.captureScreenshot"))?;
        let session = access.session().await?;
        let observer = Arc::new(self.session.observe(page).await.with_access(access.clone()));
        let capture =
            crate::screenshot::capture_screenshot_with_annotations(session.session, observer, o)
                .await?;
        access.fresh().await?;
        Ok(capture)
    }

    /// Captures caller-normalized `Page.captureScreenshot` parameters, retaining the view's
    /// native target/profile admission and freshness checks. The SDK uses this when Playwright
    /// geometry differs from core's viewport/full-page presets; both paths share the capture
    /// queue and pointer hiding.
    pub async fn screenshot_cdp(&self, page: PageId, params: Value) -> Result<String, CoreError> {
        self.screenshot_cdp_with_background(page, params, ScreenshotBackground::Default)
            .await
    }

    /// A normalized capture with a temporary background. Core holds its shared capture lock
    /// through set, capture and reset, so concurrent audit/desktop images cannot see it.
    pub async fn screenshot_cdp_with_background(
        &self,
        page: PageId,
        params: Value,
        background: ScreenshotBackground,
    ) -> Result<String, CoreError> {
        let capture = self.begin_screenshot(page, background).await?;
        let data = capture.capture(params).await;
        capture.finish().await;
        data
    }

    /// Begin one admitted capture sequence. The returned lease shares audit/desktop capture
    /// serialization and can capture multiple PNG tiles without releasing temporary state.
    pub async fn begin_screenshot(
        &self,
        page: PageId,
        background: ScreenshotBackground,
    ) -> Result<crate::screenshot::ScreenshotCapture, CoreError> {
        if self.epoch_guard()?.is_none() {
            let session = self.session.pages.get_session(page).await?;
            return crate::screenshot::ScreenshotCapture::acquire(
                session.session,
                None,
                background,
            )
            .await;
        }
        let access = self
            .page_access(page)
            .await?
            .ok_or_else(|| cdp_policy::unsupported("Page.captureScreenshot"))?;
        let session = access.session().await?;
        crate::screenshot::ScreenshotCapture::acquire(session.session, Some(access), background)
            .await
    }

    pub async fn active_page(&self) -> Result<Option<PageInfo>, CoreError> {
        let Some(scope) = self.effective_scope()? else {
            if self.expected_created_page.is_some() {
                let result = self.cdp("Browser.getActiveTab", json!({}), None).await?;
                let target = result["tab"]["targetId"].as_str();
                return Ok(self
                    .list_pages()
                    .await?
                    .pages
                    .into_iter()
                    .find(|page| Some(page.target_id.as_str()) == target));
            }
            return self.session.pages.get_active().await;
        };
        scope.context()?;
        let window = match scope.placement_window {
            Some(window) => window,
            None => (*self.default_window.lock().await).ok_or_else(|| {
                TargetError::NoProfileWindow(scope.profile.browser_profile_id.clone())
            })?,
        };
        let result = self
            .cdp("Browser.getActiveTab", json!({"windowId":window.0}), None)
            .await?;
        let Some(target) = result["tab"]["targetId"].as_str() else {
            return Ok(None);
        };
        Ok(self
            .list_pages()
            .await?
            .pages
            .into_iter()
            .find(|page| page.target_id.as_str() == target))
    }
    /// Opens a tab on `url`. A URL that fails to load still leaves the tab open; use
    /// [`Self::open_page`] to learn how the load went.
    pub async fn new_page(&self, url: &str, opts: NewPageOptions) -> Result<PageInfo, CoreError> {
        Ok(self.open_page(url, opts).await?.page)
    }

    /// Opens a tab on about:blank, then navigates it to `url` the way `goto` does, as
    /// Playwright's `newPage` and `goto`.
    ///
    /// Creating the tab at `url` hid how the load went: `Browser.createTab` answers before the
    /// page commits, so a creation had to wait out a placeholder about:blank, and a URL that
    /// failed showed Chrome's error page as if it had loaded. Navigating the open tab reports
    /// the failure, a download or the HTTP status in [`OpenedPage::load`]. Creation has
    /// succeeded once the tab exists, so whatever happens while it loads, the tab being
    /// replaced or closed included, is reported there rather than as an error.
    pub async fn open_page(
        &self,
        url: &str,
        mut opts: NewPageOptions,
    ) -> Result<OpenedPage, CoreError> {
        // An explicit context asks createTab for profile routing, the same gated behavior the
        // raw guard refuses; older natives would ignore it and open in the last-active window.
        if opts.browser_context_id.is_some() {
            self.require(NativeFeature::ProfileTargeting)?;
        }
        if self.needs_default_load() {
            self.ensure_default_loaded().await?;
        }
        let Some(scope) = self.effective_scope()? else {
            if self.expected_created_page.is_some() {
                return Err(cdp_policy::unsupported("Browser.createTab"));
            }
            opts.window_id = opts.window_id.or(self.unbound_default_window);
            let (creation, fresh) = self.session.pages.new_page_info(opts).await?;
            let original = creation.original.clone();
            self.retain_created_page(creation)?;
            // An unbound view resolves pages by ID, which would follow a reconciliation or a
            // reconnect onto another target. Load through the creation's own incarnation.
            let creating_view = self.with_expected_created_page(&original)?;
            let access = Arc::new(PageAccess::new(creating_view, original));
            return self.load_opened(fresh, access, url).await;
        };
        scope.context()?;
        if opts
            .browser_context_id
            .as_ref()
            .is_some_and(|id| Some(id) != scope.context_id.as_ref())
        {
            return Err(TargetError::CdpUnsupported {
                method: "Browser.createTab".into(),
            }
            .into());
        }
        let window = match opts.window_id.or(scope.placement_window) {
            Some(window) => window,
            None if self.can_create_profile_window(&scope) => self.ensure_profile_window().await?,
            None => {
                return Err(
                    TargetError::NoProfileWindow(scope.profile.browser_profile_id.clone()).into(),
                );
            }
        };
        if let Some(group) = &opts.tab_group_id {
            self.validate_window(window).await?;
            self.validate_group(group, Some(window)).await?;
        }
        // The shared registry's creation turn spans the native create reply until the tab is
        // registered (and no further): concurrent opens queue for creation, then load in
        // parallel, and no other creation's listing/readback can race this tab's registration.
        let creation = self.session.pages.creation_turn().await;
        let created = self
            .cdp(
                "Browser.createTab",
                json!({"url":crate::pages::BLANK_URL,"windowId":window.0,"background":true}),
                None,
            )
            .await?;
        let created_target = created["tab"]["targetId"].as_str().map(str::to_owned);
        let opened = self
            .finish_created_page(created, opts.tab_group_id, url, creation)
            .await;
        if opened.is_err()
            && let Some(target) = created_target
        {
            // The tab exists but the open failed, so nothing will ever own or close it.
            self.discard_failed_open(&target).await;
        }
        opened
    }

    /// Closes a tab a failed open created and drops what the registry kept for it.
    async fn discard_failed_open(&self, target: &str) {
        let _ = self
            .cdp("Browser.closeTab", json!({"targetId": target}), None)
            .await;
        if let Ok(mut receipts) = self.creation_receipts.write() {
            receipts.retain(|_, creation| creation.original.target_id.as_str() != target);
        }
        if let Ok(guard) = self.epoch_guard() {
            let _ = self.session.pages.list_with_epoch(guard).await;
        }
    }

    /// Registers a tab `open_page` just created, groups it and loads `url` into it.
    async fn finish_created_page(
        &self,
        created: Value,
        tab_group_id: Option<String>,
        url: &str,
        creation_turn: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<OpenedPage, CoreError> {
        let guard = self
            .epoch_guard()?
            .ok_or_else(|| CoreError::Message("missing bound page epoch".into()))?;
        let creation = self
            .session
            .pages
            .adopt_created(created["tab"].clone(), crate::pages::BLANK_URL, guard)
            .await?;
        // The tab is registered: release creation's turn before grouping and loading so
        // parallel opens proceed concurrently from here.
        drop(creation_turn);
        self.retain_created_page(creation.clone())?;
        // Seed the capability from the native create reply BEFORE its first refresh. Asking
        // page_access(PageId) here would adopt a replacement reconciled during that await.
        let original = creation.original.clone();
        let creating_view = self.with_expected_created_page(&original)?;
        let access = PageAccess::new(creating_view.clone(), original.clone());
        if let Some(group) = tab_group_id {
            let fresh = access.fresh().await?;
            let joined = creating_view
                .cdp(
                    "Browser.addTabsToGroup",
                    json!({"groupId":group,"tabIds":[fresh.tab_id.0]}),
                    None,
                )
                .await;
            if let Err(error) = joined {
                // Chromium can drop the group between the admission check and the join, and
                // then answers with a plain CDP error. Report that as the group being gone.
                return Err(match self.validate_group(&group, None).await {
                    Err(gone @ CoreError::Target(TargetError::GroupOutOfScope(_))) => gone,
                    _ => error,
                });
            }
        }
        // A blank open returns the settled page; a navigation's own first admission already
        // refreshes and validates the creation receipt, so a refresh here would be repeated.
        if url.is_empty() || url == crate::pages::BLANK_URL {
            let settled = access.fresh().await?;
            return self.load_opened(settled, Arc::new(access), url).await;
        }
        self.load_opened(original, Arc::new(access), url).await
    }

    /// Loads `url` into a tab just opened on about:blank, reporting how the load went.
    ///
    /// `access` is seeded from the creation reply, never resolved anew by page ID: a tab
    /// reconciled onto a new target meanwhile is neither navigated nor adopted. The load then
    /// reports `PageTargetChanged`, and the page keeps the identity its creation returned.
    async fn load_opened(
        &self,
        page: PageInfo,
        access: Arc<PageAccess>,
        url: &str,
    ) -> Result<OpenedPage, CoreError> {
        if url.is_empty() || url == crate::pages::BLANK_URL {
            return Ok(OpenedPage { page, load: None });
        }
        let load = self
            .session
            .nav(page.page_id.clone())
            .with_access(access.clone())
            .goto(url)
            .await;
        // The page as the load left it: the registry still holds the about:blank it was
        // created on. If admission failed because reconciliation pruned the entry and
        // re-added the same tab under a new id (#4030), re-resolve the live handle by tab so
        // the caller never receives an already-dead PageId; a replacement target is still
        // never adopted (the creation's identity is returned for it).
        let page = match access.fresh().await {
            Ok(fresh) => fresh,
            Err(_) => self.live_opened_page(page).await,
        };
        Ok(OpenedPage {
            page,
            load: Some(load),
        })
    }

    /// The live registry handle for a tab whose load just ended without usable admission.
    /// Keeps the creation identity when the tab was rebound to a replacement target; only a
    /// pruned entry for the same target is re-resolved (by PageId, then by tab id, listing
    /// once if the registry has not seen it return yet).
    async fn live_opened_page(&self, original: PageInfo) -> PageInfo {
        if let Some(current) = self.session.pages.get_info(original.page_id.clone()).await {
            return if current.tab_id == original.tab_id && current.target_id == original.target_id {
                current
            } else {
                original
            };
        }
        let same_live_tab = |current: &PageInfo| {
            current.tab_id == original.tab_id && current.target_id == original.target_id
        };
        if let Some(current) = self
            .session
            .pages
            .get_info_by_tab(original.tab_id.clone())
            .await
            && same_live_tab(&current)
        {
            return current;
        }
        if self.session.pages.list().await.is_ok()
            && let Some(current) = self
                .session
                .pages
                .get_info_by_tab(original.tab_id.clone())
                .await
            && same_live_tab(&current)
        {
            return current;
        }
        original
    }
    /// Opens at most one inactive normal window for a windowless profile when creating a tab.
    /// Serializes per profile on [`BrowserSession`] and re-checks live eligible windows under
    /// the lock so concurrent runs on the same profile reuse the window the first run opened
    /// instead of spawning duplicate windows.
    pub(super) async fn ensure_profile_window(&self) -> Result<WindowId, CoreError> {
        let profile_id = self
            .effective_scope()?
            .ok_or_else(|| cdp_policy::unsupported("Browser.createWindow"))?
            .profile
            .browser_profile_id;
        let profile_lock = self.session.profile_window_lock(&profile_id);
        let _profile_guard = profile_lock.lock().await;
        let mut opened = self.default_window.lock().await;
        if let Some(window) = *opened
            && self.validate_window(window).await.is_ok()
        {
            return Ok(window);
        }
        if let Some(live) = self.validate_live().await? {
            let eligible_windows: Vec<&NativeWindow> = live
                .windows
                .iter()
                .filter(|window| live.scope.window_matches(window))
                .collect();
            if let Some(existing) = resolve_ordinary_window(
                &self.session,
                live.scope.connection_epoch,
                &live.scope.profile,
                &eligible_windows,
                true,
            ) {
                *opened = Some(existing);
                return Ok(existing);
            }
        }
        let created = Box::pin(self.scoped_root_cdp("Browser.createWindow", json!({}))).await?;
        let window = created["window"]["windowId"]
            .as_i64()
            .map(WindowId)
            .ok_or_else(|| cdp_policy::unsupported("Browser.createWindow"))?;
        if let Ok(Some(scope)) = self.effective_scope()
            && let Some(context_id) = scope.context_id.as_ref()
        {
            self.session.retain_profile_placement(
                &scope.profile.browser_profile_id,
                scope.connection_epoch,
                context_id.clone(),
                window,
            );
        }
        *opened = Some(window);
        Ok(window)
    }
    pub async fn close_page(&self, page: PageId) -> Result<(), CoreError> {
        if self.epoch_guard()?.is_none() {
            return self.session.pages.close(page).await;
        }
        let fresh = self.page(page).await?;
        self.cdp(
            "Browser.closeTab",
            json!({"targetId":fresh.target_id.as_str()}),
            None,
        )
        .await?;
        self.session
            .pages
            .list_with_epoch(self.epoch_guard()?)
            .await?;
        Ok(())
    }
    pub async fn move_page(
        &self,
        page: PageId,
        opts: MovePageOptions,
    ) -> Result<PageInfo, CoreError> {
        if self.epoch_guard()?.is_none() {
            return self.session.pages.move_page(page, opts).await;
        }
        let fresh = self.page(page.clone()).await?;
        let window = opts
            .window_id
            .or(fresh.window_id)
            .ok_or(TargetError::PageOutOfScope(page.clone()))?;
        let mut params = json!({"targetId":fresh.target_id.as_str(),"windowId":window.0});
        if let Some(index) = opts.index {
            params["index"] = json!(index);
        }
        self.cdp("Browser.moveTab", params, None).await?;
        self.page(page).await
    }
    pub async fn resolve_tab_ids(
        &self,
        tabs: &[TabId],
    ) -> Result<HashMap<TabId, PageId>, CoreError> {
        self.scope()?;
        let all = self
            .session
            .pages
            .list_with_epoch(self.epoch_guard()?)
            .await?;
        let mut resolved = HashMap::new();
        for tab in tabs {
            if let Some(page) = all.iter().find(|page| &page.tab_id == tab) {
                let admitted = self.page(page.page_id.clone()).await?;
                resolved.insert(admitted.tab_id, admitted.page_id);
            } else if self.binding.is_some() {
                return Err(cdp_policy::unsupported("Browser.resolveTabIds"));
            }
        }
        Ok(resolved)
    }
    pub async fn tab_id_of(&self, page: PageId) -> Option<TabId> {
        self.session.pages.get_tab_id(page).await
    }
    /// Whether core opened this tab for the agent, as
    /// [`PageManager::is_agent_created`](crate::pages::PageManager::is_agent_created) defines
    /// it. Any other tab, such as a popup or the user's own tab, keeps its real focus state, so
    /// a caller that needs focus emulation there turns it on per action. It reads the registry
    /// and does not admit the page.
    pub async fn is_agent_created(&self, page: &PageId) -> bool {
        self.session.pages.is_agent_created(page).await
    }
    pub fn signals(&self) -> &Arc<PageSignals> {
        // This synchronous API exposes a read-only cache projection. Callers must perform the
        // relevant async page admission before readback; it cannot refresh native ownership.
        &self.signals
    }
    /// One file-transfer implementation for granular tools and embedded scripts, retaining
    /// this capture's profile, window and connection admission through asynchronous work.
    pub fn files(&self) -> crate::file_transfers::FileTransfers {
        crate::file_transfers::FileTransfers {
            view: self.clone(),
            state: self.session.file_transfers.clone(),
        }
    }
    pub fn cdp_events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.scoped_events()
    }
    pub async fn list_windows(&self) -> Result<Vec<WindowInfo>, CoreError> {
        match self.validate_live().await? {
            Some(live) => Ok(live
                .windows
                .into_iter()
                .filter(|window| live.scope.window_matches(window))
                .map(|window| window.info)
                .collect()),
            None if self.expected_created_page.is_some() => Ok(self
                .read_windows_with_epoch(self.epoch_guard()?)
                .await?
                .into_iter()
                .map(|window| window.info)
                .collect()),
            None => self.session.windows.list().await,
        }
    }
    pub async fn create_window(&self) -> Result<WindowInfo, CoreError> {
        if self.epoch_guard()?.is_none() {
            return self.session.windows.create().await;
        }
        let result = self.cdp("Browser.createWindow", json!({}), None).await?;
        decode(result["window"].clone())
    }
    pub async fn close_window(&self, w: WindowId) -> Result<(), CoreError> {
        if self.epoch_guard()?.is_none() {
            return self.session.windows.close(w).await;
        }
        self.cdp("Browser.closeWindow", json!({"windowId":w.0}), None)
            .await?;
        Ok(())
    }
    pub async fn cdp(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CoreError> {
        // Raw CDP passes the native gate before any routing. Only methods and (method,
        // parameter) pairs a FEATURES row lists can be refused; internal calls never send them.
        self.native().check_raw(method, &params)?;
        let _reapply = self.viewport_reapply(method, None, session).await;
        if self.scope()?.is_none() {
            if self.expected_created_page.is_some() {
                // An unbound creation callback remains global in routing, but it cannot
                // replace its original page or connection after an awaited lookup.
                self.validate_expected_created_page().await?;
                let result = self.send_at_capture(method, params, session).await?;
                self.validate_expected_created_page().await?;
                return Ok(result);
            }
            return self.session.cdp(method, params, session).await;
        }
        if let Some(session) = session {
            let page = self
                .session
                .pages
                .page_for_session(session)
                .await
                .ok_or_else(|| cdp_policy::unsupported(method))?;
            let admitted = self.page_session(page.page_id).await?;
            if &admitted.session_id != session {
                return Err(cdp_policy::unsupported(method));
            }
            return admitted.session.send_value(method, params).await;
        }
        self.scoped_root_cdp(method, params).await
    }
    /// The page whose attached CDP session is `session`, if the registry knows it.
    pub async fn page_for_session(&self, session: &SessionId) -> Option<PageId> {
        self.session
            .pages
            .page_for_session(session)
            .await
            .map(|page| page.page_id)
    }

    pub async fn cdp_json_for_page(
        &self,
        page: PageId,
        method: &str,
        params_json: &str,
    ) -> Result<String, CoreError> {
        self.native().check_raw_json(method, params_json)?;
        let _reapply = self
            .viewport_reapply(method, Some(page.clone()), None)
            .await;
        if self.epoch_guard()?.is_none() {
            return self
                .session
                .cdp_json_for_page(page, method, params_json)
                .await;
        }
        self.page_session(page)
            .await?
            .session
            .send_raw_json(method, params_json)
            .await
    }
    pub async fn evaluate_extension_workers(
        &self,
        expression: &str,
    ) -> Result<Vec<Value>, CoreError> {
        let cancel = tokio_util::sync::CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let view = self.clone();
        let expression = expression.to_string();
        // Keep the attach request owned until its response arrives, even if its caller drops.
        // Otherwise native could create a session after cancellation and lose its ID before
        // cleanup. Cancellation stops evaluation; this owned task always completes detachment.
        tokio::spawn(async move { view.evaluate_workers_owned(&expression, &cancel).await })
            .await
            .map_err(|err| CoreError::Message(format!("extension evaluation task failed: {err}")))?
    }

    async fn evaluate_workers_owned(
        &self,
        expression: &str,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<Value>, CoreError> {
        let live = self.validate_live().await?;
        let context = live.as_ref().map(|live| live.scope.context()).transpose()?;
        // This adapter owns a short-lived root/session pair. Even an unbound evaluation
        // cannot carry its attached session ID onto a replacement socket during cleanup.
        let worker_guard = self
            .epoch_guard()?
            .unwrap_or(crate::connection::EpochGuard {
                expected: self.session.connection().connection_epoch(),
                invalidated: TargetError::CdpUnsupported {
                    method: "evaluate_extension_workers".into(),
                },
            });
        let root = crate::ProtocolSession::root(self.session.connection())
            .with_epoch_guard(Some(worker_guard.clone()));
        let targets = root.send_value("Target.getTargets", json!({})).await?;
        let mut values = Vec::new();
        for target in targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|target| {
                target["type"] == "service_worker"
                    && target["url"]
                        .as_str()
                        .is_some_and(|url| url.starts_with("chrome-extension://"))
                    && context.is_none_or(|context| target["browserContextId"] == context.as_str())
            })
        {
            self.validate_live().await?;
            if cancel.is_cancelled() {
                return Err(CoreError::Message("extension evaluation cancelled".into()));
            }
            let attached = match root
                .send_value(
                    "Target.attachToTarget",
                    json!({"targetId":target["targetId"],"flatten":true}),
                )
                .await
            {
                Ok(attached) => attached,
                Err(err @ CoreError::Target(_)) => return Err(err),
                Err(_) => continue,
            };
            let session = attached["sessionId"]
                .as_str()
                .map(SessionId::from)
                .ok_or_else(|| CoreError::Message("missing extension sessionId".into()))?;
            // Attachment belongs to this adapter, not the global page registry. Always detach,
            // including failed evaluation/admission; callers receive only by-value candidates.
            let evaluation = async {
                if cancel.is_cancelled() {
                    return Err(CoreError::Message("extension evaluation cancelled".into()));
                }
                self.validate_live().await?;
                let fresh_targets = root.send_value("Target.getTargets", json!({})).await?;
                let fresh = fresh_targets["targetInfos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|fresh| fresh["targetId"] == target["targetId"])
                    .ok_or_else(|| cdp_policy::unsupported("Runtime.evaluate"))?;
                if fresh["type"] != "service_worker"
                    || !fresh["url"]
                        .as_str()
                        .is_some_and(|url| url.starts_with("chrome-extension://"))
                    || context.is_some_and(|context| fresh["browserContextId"] != context.as_str())
                {
                    return Err(cdp_policy::unsupported("Runtime.evaluate"));
                }
                let worker =
                    crate::ProtocolSession::for_session(self.session.connection(), session.clone())
                        .with_epoch_guard(Some(worker_guard.clone()));
                // A service worker has a single JavaScript context, which is what the page
                // world names for it.
                let result = crate::PageJs::page_world(&worker)
                    .eval_value(expression)
                    .await?;
                self.validate_live().await?;
                Ok::<_, CoreError>(result)
            };
            let evaluation = tokio::select! {
                result = evaluation => result,
                _ = cancel.cancelled() => Err(CoreError::Message("extension evaluation cancelled".into())),
            };
            // Session IDs belong to one websocket. Disconnect already releases the attachment;
            // never detach an old ID on a new connection that might have reused its value.
            let detach = root
                .send_value("Target.detachFromTarget", json!({"sessionId":session}))
                .await;
            detach?;
            match evaluation {
                Ok(result) => {
                    if let Some(value) = result.value {
                        values.push(value);
                    }
                }
                Err(CoreError::Target(err)) => return Err(err.into()),
                _ => {}
            }
        }
        if values.is_empty() {
            Err(CoreError::Message(
                "No extension worker could be evaluated".into(),
            ))
        } else {
            Ok(values)
        }
    }
}

#[cfg(test)]
mod tests;

#[path = "native_operation.rs"]
mod native_operation;
pub use native_operation::NativeActions;

#[path = "credential_routing.rs"]
mod credentials;

#[path = "payment_card_routing.rs"]
mod payment_cards;
