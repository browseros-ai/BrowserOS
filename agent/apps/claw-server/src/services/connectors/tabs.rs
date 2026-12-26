//! The [`PersonTabs`] port (design section 6), its production [`EngineTabs`] adapter,
//! and a recording [`FakePersonTabs`] fake for unit and acceptance tests.
//!
//! Consent pages belong strictly to the person:
//! - [`PersonTabs::place`] captures the window and **live** profile id (`liveBrowserContextId`,
//!   never the legacy directory name `browserContextId`) of the clicked tab, and only when that
//!   tab currently shows the BrowserOS cockpit.
//! - [`PersonTabs::open_consent`] opens a host-reserved tab (invisible to every agent `run` and
//!   excluded from recordings) in that window, else in the most recent normal window of the same
//!   profile, else returns [`TabError::NoWindow`]. It never crosses profiles, never creates a new
//!   window, and never calls `Browser.createTab` without a target window.
//! - [`PersonTabs::finish`] returns the person to the Connectors page (selecting the starting tab,
//!   or opening Connectors in that window when the tab is gone) and closes the consent tab and its
//!   pop-ups.
//! - [`PersonTabs::close`] closes the consent tab and every pop-up opened from it on every other
//!   ending.

use crate::services::{
    browser::{BrowserService, TabRegistry},
    neo::{EngineState, NeoEngine},
};
use browseros_cdp::browser::{CreateTabResult, GetTabInfoResult, GetWindowsResult, WindowInfo};
use browseros_core::{BrowserSession, SessionId as CdpSessionId, TabId};
use neo_server::hosted::url_scheme::{COCKPIT_EXTENSION_ORIGIN, is_cockpit_page};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use url::Url;

/// Canonical cockpit URL for the Connectors page, used by [`EngineTabs::finish`] when the
/// starting Connectors tab closed while the person was signing in.
pub const CONNECTORS_PAGE_URL: &str =
    "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html#/connectors";

/// The browser location captured from the cockpit tab where the person pressed Continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The cockpit tab that sent Continue (re-selected by [`PersonTabs::finish`]).
    pub tab: TabId,
    /// The browser window holding `tab` when Continue was pressed.
    pub window_id: i64,
    /// The tab's live browser context id (`TabInfo.liveBrowserContextId`), never the legacy
    /// profile directory label (`TabInfo.browserContextId`).
    pub live_profile_id: Option<String>,
}

/// Errors returned by [`PersonTabs::open_consent`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TabError {
    /// No normal window remains in the request's browser profile.
    #[error("no normal browser window remains in this profile")]
    NoWindow,
    /// The browser connection or tab command failed.
    #[error("browser tab operation failed: {0}")]
    Browser(String),
}

/// Port for opening, monitoring, finishing, and closing person-only sign-in tabs.
#[async_trait::async_trait]
pub trait PersonTabs: Send + Sync {
    /// Resolves `clicked` to its window and live profile id, returning `None` if the tab does
    /// not exist, has no window, or does not currently show the BrowserOS cockpit.
    async fn place(&self, clicked: TabId) -> Option<Place>;

    /// Opens `url` as a host-reserved consent tab in `place.window_id`, else in the most recent
    /// normal window of `place.live_profile_id`, else returns [`TabError::NoWindow`].
    async fn open_consent(&self, url: &Url, place: &Place) -> Result<TabId, TabError>;

    /// True while `tab` is still open in the browser.
    async fn is_open(&self, tab: TabId) -> bool;

    /// Success ending: closes `consent` and its pop-ups, and returns the person to the
    /// Connectors page (re-selecting `place.tab` or opening Connectors in the same window).
    async fn finish(&self, consent: TabId, place: &Place);

    /// Every other ending (cancel, timeout, failure, return to `asked`, restart): closes
    /// `consent` and every pop-up opened from it.
    async fn close(&self, consent: TabId);
}

/// Production [`PersonTabs`] adapter talking to the live browser CDP session, the server's
/// recording [`TabRegistry`], and the embedded [`NeoEngine`].
#[derive(Clone)]
pub struct EngineTabs {
    browser: Arc<BrowserService>,
    tab_registry: Arc<TabRegistry>,
    neo: NeoEngine,
}

impl EngineTabs {
    #[must_use]
    pub fn new(
        browser: Arc<BrowserService>,
        tab_registry: Arc<TabRegistry>,
        neo: NeoEngine,
    ) -> Self {
        Self {
            browser,
            tab_registry,
            neo,
        }
    }

    async fn resolve_target_window(
        &self,
        session: &BrowserSession,
        place: &Place,
    ) -> Result<i64, TabError> {
        let raw = session
            .cdp("Browser.getWindows", json!({}), None)
            .await
            .map_err(|err| TabError::Browser(err.to_string()))?;
        let windows: GetWindowsResult =
            serde_json::from_value(raw).map_err(|err| TabError::Browser(err.to_string()))?;

        pick_target_window(&windows.windows, place).ok_or(TabError::NoWindow)
    }

    async fn close_tab_and_popups(&self, session: &BrowserSession, consent: TabId) {
        let mut to_close: Vec<i64> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::from([consent.0]);

        // 1. Pop-ups observed through `TabRegistry`'s CDP target-event listener.
        for tab_id in self.tab_registry.descendants_of(consent.0).await {
            if seen.insert(tab_id) {
                to_close.push(tab_id);
            }
        }

        // 2. Pop-ups observed through the embedded SDK's host-reserved opener tracker.
        for tab_id in self.neo.host_reserved_descendants(consent) {
            if seen.insert(tab_id.0) {
                to_close.push(tab_id.0);
            }
        }

        // 3. Best-effort `Target.getTargets` scan in case a pop-up opened before target events
        //    were drained or when running directly against a scripted CDP connection.
        if let Ok(raw) = session.cdp("Target.getTargets", json!({}), None).await {
            for tab_id in target_info_descendants(&raw, consent.0) {
                if seen.insert(tab_id) {
                    to_close.push(tab_id);
                }
            }
        }

        for popup_tab in to_close {
            let _ = session
                .cdp("Browser.closeTab", json!({ "tabId": popup_tab }), None)
                .await;
        }
        let _ = session
            .cdp("Browser.closeTab", json!({ "tabId": consent.0 }), None)
            .await;
    }

    /// Direct CDP fallback used only when [`NeoEngine`] is explicitly `EngineState::Disabled`
    /// (unit and scripted-browser tests that do not launch QuickJS). Production runs always
    /// go through [`NeoEngine::open_reserved_tab_in`] so the SDK hides the tab behind its
    /// settle barrier before any script can list tabs.
    async fn open_reserved_via_session(
        &self,
        session: &BrowserSession,
        url: &Url,
        window_id: i64,
        live_profile_id: Option<&str>,
    ) -> Result<TabId, TabError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Attached {
            session_id: String,
        }

        let mut create_params = json!({
            "url": "about:blank",
            "background": false,
            "windowId": window_id,
        });
        if let (Some(ctx), Some(map)) = (live_profile_id, create_params.as_object_mut()) {
            map.insert("browserContextId".to_owned(), json!(ctx));
        }

        let raw = session
            .cdp("Browser.createTab", create_params, None)
            .await
            .map_err(|err| TabError::Browser(err.to_string()))?;
        let created: CreateTabResult =
            serde_json::from_value(raw).map_err(|err| TabError::Browser(err.to_string()))?;
        let tab = TabId(created.tab.tab_id);
        let target_id = created.tab.target_id;

        self.tab_registry.reserve_for_host(tab.0).await;

        let attached_raw = session
            .cdp(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )
            .await
            .map_err(|err| TabError::Browser(err.to_string()))?;
        let attached: Attached = serde_json::from_value(attached_raw)
            .map_err(|err| TabError::Browser(err.to_string()))?;
        let cdp_session = CdpSessionId::from(attached.session_id);

        let nav = session
            .cdp(
                "Page.navigate",
                json!({ "url": url.as_str() }),
                Some(&cdp_session),
            )
            .await;
        let _ = session
            .cdp(
                "Target.detachFromTarget",
                json!({ "sessionId": cdp_session.as_str() }),
                None,
            )
            .await;
        nav.map_err(|err| TabError::Browser(err.to_string()))?;

        Ok(tab)
    }
}

#[async_trait::async_trait]
impl PersonTabs for EngineTabs {
    async fn place(&self, clicked: TabId) -> Option<Place> {
        let session = self.browser.session().await?;
        let raw = session
            .cdp("Browser.getTabInfo", json!({ "tabId": clicked.0 }), None)
            .await
            .ok()?;
        let info: GetTabInfoResult = serde_json::from_value(raw).ok()?;
        if !is_cockpit_page(&info.tab.url) {
            return None;
        }
        let window_id = info.tab.window_id?;
        // Never read `info.tab.browser_context_id`: that field is a legacy profile directory
        // label, not a routable live browser context id.
        let mut live_profile_id = normalize_non_empty(info.tab.live_browser_context_id);
        if live_profile_id.is_none()
            && let Ok(raw_windows) = session.cdp("Browser.getWindows", json!({}), None).await
            && let Ok(windows) = serde_json::from_value::<GetWindowsResult>(raw_windows)
        {
            live_profile_id = windows
                .windows
                .into_iter()
                .find(|w| w.window_id == window_id)
                .and_then(|w| normalize_non_empty(w.live_browser_context_id));
        }

        Some(Place {
            tab: clicked,
            window_id,
            live_profile_id,
        })
    }

    async fn open_consent(&self, url: &Url, place: &Place) -> Result<TabId, TabError> {
        let session = self
            .browser
            .session()
            .await
            .ok_or_else(|| TabError::Browser("browser is not connected".to_string()))?;
        let target_window = self.resolve_target_window(&session, place).await?;

        if matches!(self.neo.state(), EngineState::Disabled(_)) {
            self.open_reserved_via_session(
                &session,
                url,
                target_window,
                place.live_profile_id.as_deref(),
            )
            .await
        } else {
            let (tab, _target) = self
                .neo
                .open_reserved_tab_in(
                    url.as_str(),
                    target_window,
                    place.live_profile_id.as_deref(),
                    true,
                )
                .await
                .map_err(|err| TabError::Browser(err.to_string()))?;
            self.tab_registry.reserve_for_host(tab.0).await;
            Ok(tab)
        }
    }

    async fn is_open(&self, tab: TabId) -> bool {
        let Some(session) = self.browser.session().await else {
            return false;
        };
        session
            .cdp("Browser.getTabInfo", json!({ "tabId": tab.0 }), None)
            .await
            .is_ok()
    }

    async fn finish(&self, consent: TabId, place: &Place) {
        let Some(session) = self.browser.session().await else {
            return;
        };

        // Check whether the starting cockpit tab is still open and still shows the cockpit.
        let starting_tab_alive = match session
            .cdp("Browser.getTabInfo", json!({ "tabId": place.tab.0 }), None)
            .await
        {
            Ok(raw) => serde_json::from_value::<GetTabInfoResult>(raw)
                .ok()
                .is_some_and(|info| is_cockpit_page(&info.tab.url)),
            Err(_) => false,
        };

        if starting_tab_alive {
            self.close_tab_and_popups(&session, consent).await;
            let _ = session
                .cdp("Browser.activateTab", json!({ "tabId": place.tab.0 }), None)
                .await;
            return;
        }

        // Starting tab is gone (or navigated away): open the Connectors page in the same window
        // (or same profile's most recent normal window) BEFORE closing the consent tab, so even
        // if the consent tab was the last tab in that window, the window stays open.
        let opened_tab_id =
            if let Ok(target_window) = self.resolve_target_window(&session, place).await {
                let mut create_params = json!({
                    "url": CONNECTORS_PAGE_URL,
                    "windowId": target_window,
                    "background": false,
                });
                if let (Some(ctx), Some(map)) = (
                    place.live_profile_id.as_deref(),
                    create_params.as_object_mut(),
                ) {
                    map.insert("browserContextId".to_owned(), json!(ctx));
                }
                debug_assert!(
                    CONNECTORS_PAGE_URL.starts_with(COCKPIT_EXTENSION_ORIGIN),
                    "Connectors return URL must remain on the cockpit extension origin"
                );
                session
                    .cdp("Browser.createTab", create_params, None)
                    .await
                    .ok()
                    .and_then(|raw| serde_json::from_value::<CreateTabResult>(raw).ok())
                    .map(|created| created.tab.tab_id)
            } else {
                None
            };

        self.close_tab_and_popups(&session, consent).await;

        if let Some(tab_id) = opened_tab_id {
            let _ = session
                .cdp("Browser.activateTab", json!({ "tabId": tab_id }), None)
                .await;
        }
    }

    async fn close(&self, consent: TabId) {
        let Some(session) = self.browser.session().await else {
            return;
        };
        self.close_tab_and_popups(&session, consent).await;
    }
}

/// Selects the target normal window for `place`:
/// 1. `place.window_id` if still open, normal, and matching `place.live_profile_id` (when set);
/// 2. Else the most recent normal window (`is_active` first, then highest `window_id`) in
///    `place.live_profile_id`;
/// 3. Else `None` (never crosses profiles and never creates a new window).
fn pick_target_window(windows: &[WindowInfo], place: &Place) -> Option<i64> {
    let normal_matching_profile = |w: &&WindowInfo| -> bool {
        if w.window_type != "normal" {
            return false;
        }
        match place.live_profile_id.as_deref() {
            Some(expected_live) => {
                normalize_non_empty(w.live_browser_context_id.clone()).as_deref()
                    == Some(expected_live)
            }
            None => true,
        }
    };

    // 1. Prefer the exact starting window while it is still open and normal.
    if windows
        .iter()
        .any(|w| w.window_id == place.window_id && normal_matching_profile(&w))
    {
        return Some(place.window_id);
    }

    // 2. Fallback requires a live profile id so we never accidentally pick another profile's window.
    let expected_live = place.live_profile_id.as_deref()?;
    let candidates: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| {
            w.window_type == "normal"
                && normalize_non_empty(w.live_browser_context_id.clone()).as_deref()
                    == Some(expected_live)
        })
        .collect();
    candidates
        .iter()
        .find(|w| w.is_active)
        .or_else(|| candidates.iter().max_by_key(|w| w.window_id))
        .map(|w| w.window_id)
}

fn normalize_non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Walks `Target.getTargets` `targetInfos` opener chains starting from `root_tab_id`.
fn target_info_descendants(raw: &Value, root_tab_id: i64) -> Vec<i64> {
    let Some(infos) = raw.get("targetInfos").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut tab_by_target: HashMap<String, i64> = HashMap::new();
    let mut opener_by_target: HashMap<String, String> = HashMap::new();
    let mut root_targets: HashSet<String> = HashSet::new();

    for info in infos {
        let Some(target_id) = info.get("targetId").and_then(Value::as_str) else {
            continue;
        };
        if let Some(tab_id) = info.get("tabId").and_then(Value::as_i64) {
            tab_by_target.insert(target_id.to_string(), tab_id);
            if tab_id == root_tab_id {
                root_targets.insert(target_id.to_string());
            }
        }
        if let Some(opener_id) = info.get("openerId").and_then(Value::as_str) {
            opener_by_target.insert(target_id.to_string(), opener_id.to_string());
        }
    }

    if root_targets.is_empty() {
        return Vec::new();
    }

    let mut visited_targets = root_targets;
    let mut descendants = Vec::new();
    loop {
        let mut added = false;
        for (target_id, opener_id) in &opener_by_target {
            if visited_targets.contains(opener_id) && visited_targets.insert(target_id.clone()) {
                if let Some(&tab_id) = tab_by_target.get(target_id)
                    && tab_id != root_tab_id
                {
                    descendants.push(tab_id);
                }
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    descendants
}

/// One operation recorded by [`FakePersonTabs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeTabOp {
    Place {
        clicked: TabId,
        resolved: Option<Place>,
    },
    OpenConsent {
        url: Url,
        place: Place,
        target_window: Option<i64>,
        live_profile_id: Option<String>,
        opened: Option<TabId>,
    },
    IsOpen {
        tab: TabId,
        open: bool,
    },
    Finish {
        consent: TabId,
        place: Place,
    },
    Close {
        consent: TabId,
    },
}

#[derive(Debug, Clone)]
struct FakeWindow {
    window_id: i64,
    live_profile_id: String,
    is_normal: bool,
    is_active: bool,
}

#[derive(Debug, Clone)]
struct FakeTabEntry {
    window_id: i64,
    live_profile_id: Option<String>,
    is_cockpit: bool,
}

struct FakeTabsState {
    windows: Vec<FakeWindow>,
    tabs: HashMap<TabId, FakeTabEntry>,
    open_consent_tabs: HashSet<TabId>,
    next_tab_id: i64,
    ops: Vec<FakeTabOp>,
}

/// In-memory recording fake for [`PersonTabs`], modelling windows, profiles, cockpit vs
/// non-cockpit tabs, and consent tab open/close/finish lifecycle without a real browser.
#[derive(Clone)]
pub struct FakePersonTabs {
    state: Arc<Mutex<FakeTabsState>>,
}

impl Default for FakePersonTabs {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePersonTabs {
    /// Default cockpit tab id registered by [`Self::new`].
    pub const DEFAULT_COCKPIT_TAB: TabId = TabId(1);
    /// Default window id registered by [`Self::new`].
    pub const DEFAULT_WINDOW_ID: i64 = 10;
    /// Default live profile id registered by [`Self::new`].
    pub const DEFAULT_LIVE_PROFILE: &'static str = "live-ctx-default";

    /// Creates a fake pre-seeded with one normal window (`DEFAULT_WINDOW_ID`), one live profile
    /// (`DEFAULT_LIVE_PROFILE`), and one open cockpit tab (`DEFAULT_COCKPIT_TAB`).
    #[must_use]
    pub fn new() -> Self {
        let fake = Self::empty();
        fake.add_window(Self::DEFAULT_WINDOW_ID, Self::DEFAULT_LIVE_PROFILE, true);
        fake.add_cockpit_tab(
            Self::DEFAULT_COCKPIT_TAB,
            Self::DEFAULT_WINDOW_ID,
            Some(Self::DEFAULT_LIVE_PROFILE.to_string()),
        );
        fake
    }

    /// Creates an empty fake with no windows or tabs registered.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeTabsState {
                windows: Vec::new(),
                tabs: HashMap::new(),
                open_consent_tabs: HashSet::new(),
                next_tab_id: 100,
                ops: Vec::new(),
            })),
        }
    }

    pub fn add_window(&self, window_id: i64, live_profile_id: impl Into<String>, is_active: bool) {
        let mut state = self.lock();
        if is_active {
            for win in &mut state.windows {
                win.is_active = false;
            }
        }
        state.windows.retain(|w| w.window_id != window_id);
        state.windows.push(FakeWindow {
            window_id,
            live_profile_id: live_profile_id.into(),
            is_normal: true,
            is_active,
        });
    }

    pub fn remove_window(&self, window_id: i64) {
        let mut state = self.lock();
        state.windows.retain(|w| w.window_id != window_id);
        state.tabs.retain(|_, t| t.window_id != window_id);
    }

    /// Removes `window_id` from the live windows list while leaving any registered cockpit tabs
    /// intact so tests can deterministically trigger `TabError::NoWindow` inside `open_consent`
    /// (simulating a window closing between `place` and `open_consent`).
    pub fn remove_window_only(&self, window_id: i64) {
        self.lock().windows.retain(|w| w.window_id != window_id);
    }

    pub fn add_cockpit_tab(&self, tab: TabId, window_id: i64, live_profile_id: Option<String>) {
        self.lock().tabs.insert(
            tab,
            FakeTabEntry {
                window_id,
                live_profile_id,
                is_cockpit: true,
            },
        );
    }

    pub fn add_web_tab(&self, tab: TabId, window_id: i64, live_profile_id: Option<String>) {
        self.lock().tabs.insert(
            tab,
            FakeTabEntry {
                window_id,
                live_profile_id,
                is_cockpit: false,
            },
        );
    }

    /// Simulates the person closing a tab (either a cockpit tab or an open consent tab).
    pub fn close_tab(&self, tab: TabId) {
        let mut state = self.lock();
        state.tabs.remove(&tab);
        state.open_consent_tabs.remove(&tab);
    }

    #[must_use]
    pub fn open_consent_tabs(&self) -> Vec<TabId> {
        let mut tabs: Vec<TabId> = self.lock().open_consent_tabs.iter().copied().collect();
        tabs.sort_by_key(|t| t.0);
        tabs
    }

    #[must_use]
    pub fn ops(&self) -> Vec<FakeTabOp> {
        self.lock().ops.clone()
    }

    pub fn clear_ops(&self) {
        self.lock().ops.clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeTabsState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl PersonTabs for FakePersonTabs {
    async fn place(&self, clicked: TabId) -> Option<Place> {
        let mut state = self.lock();
        let resolved = state.tabs.get(&clicked).and_then(|entry| {
            if !entry.is_cockpit {
                return None;
            }
            Some(Place {
                tab: clicked,
                window_id: entry.window_id,
                live_profile_id: entry.live_profile_id.clone(),
            })
        });
        state.ops.push(FakeTabOp::Place {
            clicked,
            resolved: resolved.clone(),
        });
        resolved
    }

    async fn open_consent(&self, url: &Url, place: &Place) -> Result<TabId, TabError> {
        let mut state = self.lock();
        let target_window = {
            let exact = state.windows.iter().find(|w| {
                w.is_normal
                    && w.window_id == place.window_id
                    && place
                        .live_profile_id
                        .as_deref()
                        .is_none_or(|live| w.live_profile_id == live)
            });
            if let Some(win) = exact {
                Some(win.window_id)
            } else if let Some(expected_live) = place.live_profile_id.as_deref() {
                let matching: Vec<&FakeWindow> = state
                    .windows
                    .iter()
                    .filter(|w| w.is_normal && w.live_profile_id == expected_live)
                    .collect();
                matching
                    .iter()
                    .find(|w| w.is_active)
                    .or_else(|| matching.iter().max_by_key(|w| w.window_id))
                    .map(|w| w.window_id)
            } else {
                None
            }
        };

        let Some(target_window) = target_window else {
            state.ops.push(FakeTabOp::OpenConsent {
                url: url.clone(),
                place: place.clone(),
                target_window: None,
                live_profile_id: place.live_profile_id.clone(),
                opened: None,
            });
            return Err(TabError::NoWindow);
        };

        let opened = TabId(state.next_tab_id);
        state.next_tab_id += 1;
        state.open_consent_tabs.insert(opened);
        state.ops.push(FakeTabOp::OpenConsent {
            url: url.clone(),
            place: place.clone(),
            target_window: Some(target_window),
            live_profile_id: place.live_profile_id.clone(),
            opened: Some(opened),
        });
        Ok(opened)
    }

    async fn is_open(&self, tab: TabId) -> bool {
        let mut state = self.lock();
        let open = state.open_consent_tabs.contains(&tab);
        state.ops.push(FakeTabOp::IsOpen { tab, open });
        open
    }

    async fn finish(&self, consent: TabId, place: &Place) {
        let mut state = self.lock();
        state.open_consent_tabs.remove(&consent);
        state.ops.push(FakeTabOp::Finish {
            consent,
            place: place.clone(),
        });
    }

    async fn close(&self, consent: TabId) {
        let mut state = self.lock();
        state.open_consent_tabs.remove(&consent);
        state.ops.push(FakeTabOp::Close { consent });
    }
}
