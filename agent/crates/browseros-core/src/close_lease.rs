//! Coordinate destructive desktop operations across clients of one local browser.

use crate::{
    BrowserSession, BrowserView, CoreError, NativeFeature, ProtocolSession, SessionId, TabId,
};
use browseros_cdp::{
    CdpEvent,
    browser::{GetTabsResult, GetWindowsResult},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io, mem,
    net::{Ipv4Addr, UdpSocket},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};
use tokio::{sync::broadcast, time};

/// HTTP and stdio can have different homes, state directories and runtimes.
/// Binding loopback UDP at the browser's TCP port gives both an exclusive
/// process-owned lease without exchanging data. A busy port refuses the close.
#[must_use]
pub struct CloseLease {
    browser: Arc<BrowserSession>,
    socket: Option<UdpSocket>,
    tabs: Vec<TabId>,
    pending: Mutex<Option<Pending>>,
    sessions: OnceLock<BTreeMap<SessionId, TabId>>,
}

enum Pending {
    Opening(i64),
    Closing {
        epoch: u64,
        events: broadcast::Receiver<Arc<CdpEvent>>,
    },
}

impl CloseLease {
    /// Reserve before inspecting survivors. Drop after the last confirmed removal.
    pub fn reserve(browser: Arc<BrowserSession>, port: u16, tabs: Vec<TabId>) -> io::Result<Self> {
        Ok(Self {
            browser,
            socket: Some(UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?),
            tabs,
            pending: Mutex::default(),
            sessions: OnceLock::new(),
        })
    }

    /// A single Page.close or orphan removal may be vetoed by its own renderer.
    pub fn watch_unload(&self, session: &SessionId) {
        if let [tab] = self.tabs.as_slice() {
            let _ = self.sessions.set(BTreeMap::from([(session.clone(), *tab)]));
        }
    }

    /// Subscribe through the admitted view before the host's final membership
    /// read. Each member may independently veto the close or disappear.
    pub async fn watch_members(&self, view: &BrowserView) -> Result<(), CoreError> {
        let pages = view.list_pages().await?.pages;
        let mut sessions = BTreeMap::new();
        for tab in &self.tabs {
            let page = pages
                .iter()
                .find(|page| page.tab_id == *tab)
                .ok_or_else(|| CoreError::Message("Close member is no longer visible".into()))?;
            let attached = view.page_session(page.page_id.clone()).await?;
            if attached.target_id != page.target_id
                || sessions.insert(attached.session_id, *tab).is_some()
            {
                return Err(crate::TargetError::PageTargetChanged(page.page_id.clone()).into());
            }
        }
        let _ = self.sessions.set(sessions);
        Ok(())
    }

    /// A late creation on a cancelled call must not be retried blindly.
    pub fn opening(&self, window: i64) {
        self.set_pending(Some(Pending::Opening(window)));
    }

    /// Call immediately before dispatch. A cancelled write may still land.
    pub fn sent(&self) {
        self.set_pending(Some(Pending::Closing {
            epoch: self.browser.connection().connection_epoch(),
            events: self.browser.cdp_events(),
        }));
    }

    /// The write was rejected or its effect has been observed.
    pub fn settled(&self) {
        self.set_pending(None);
    }

    fn set_pending(&self, pending: Option<Pending>) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = pending;
    }
}

impl Drop for CloseLease {
    fn drop(&mut self) {
        let Some(pending) = self
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        // A command can return before the tab disappears. Keep the lease
        // through cancellation too, without ever replaying the command.
        let socket = self.socket.take();
        let browser = Arc::clone(&self.browser);
        let tabs = mem::take(&mut self.tabs);
        let sessions = self.sessions.take().unwrap_or_default();
        tokio::spawn(async move {
            let _socket = socket;
            pending.reconcile(&browser, tabs, sessions).await;
        });
    }
}

impl Pending {
    async fn reconcile(
        self,
        browser: &BrowserSession,
        mut tabs: Vec<TabId>,
        sessions: BTreeMap<SessionId, TabId>,
    ) {
        let (opening, epoch, mut events) = match self {
            Self::Opening(window) => (Some(window), None, browser.cdp_events()),
            Self::Closing { epoch, events } => (None, Some(epoch), events),
        };
        let mut dialogs = BTreeSet::new();
        let root = ProtocolSession::root(browser.connection());
        loop {
            let listing =
                root.send::<_, GetTabsResult>("Browser.getTabs", json!({"includeHidden":true}));
            if let Ok(Ok(all)) = time::timeout(Duration::from_secs(5), listing).await {
                tabs.retain(|tab| all.tabs.iter().any(|t| t.tab_id == tab.0));
                if tabs.is_empty()
                    || opening.is_some_and(|id| {
                        all.tabs.iter().any(|t| {
                            !tabs.contains(&TabId(t.tab_id))
                                && !t.is_hidden
                                && t.window_id == Some(id)
                        })
                    })
                {
                    return;
                }
            }
            // A timeout or an unrelated dialog proves nothing. Re-list on
            // target changes and periodically if the connection missed one.
            let _ = time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = match events.recv().await {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            dialogs.clear();
                            break;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            return std::future::pending().await;
                        }
                    };
                    if matches!(
                        event.method.as_str(),
                        "Target.targetDestroyed" | "Target.targetCreated"
                    ) {
                        break;
                    }
                    if epoch != Some(root.connection_epoch()) {
                        continue;
                    }
                    let Some(session) = &event.session_id else {
                        continue;
                    };
                    let Some(tab) = sessions.get(session) else {
                        continue;
                    };
                    match event.method.as_str() {
                        "Page.javascriptDialogOpening" => {
                            if event.params["type"] == "beforeunload" {
                                dialogs.insert(*tab);
                            } else {
                                dialogs.remove(tab);
                            }
                        }
                        "Page.javascriptDialogClosed"
                            if dialogs.remove(tab)
                                && event.params["result"].as_bool() == Some(false) =>
                        {
                            tabs.retain(|id| id != tab);
                            if tabs.is_empty() {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            })
            .await;
            if tabs.is_empty() {
                return;
            }
        }
    }
}

/// Return normal windows only if the two listings agree on identities and counts.
/// A popup is not a survivor for a window or group close.
pub fn normal_windows(
    view: &BrowserView,
    tabs: &GetTabsResult,
    windows: &GetWindowsResult,
) -> Option<BTreeSet<i64>> {
    // Before profile targeting, browserContextId on a tab/window was a directory
    // label. Use it only for comparison, never as a live routing handle.
    let legacy = !view.native().implements(NativeFeature::ProfileTargeting)
        && view.binding().is_none()
        && view.unapplied_binding().is_none()
        && windows
            .windows
            .iter()
            .all(|w| w.browser_profile_id.is_none() && w.live_browser_context_id.is_none());
    let mut counts = BTreeMap::new();
    for window in &windows.windows {
        let incomplete = if legacy {
            window
                .browser_context_id
                .as_ref()
                .is_none_or(String::is_empty)
        } else {
            window
                .browser_profile_id
                .as_ref()
                .is_none_or(String::is_empty)
                || window
                    .live_browser_context_id
                    .as_ref()
                    .is_none_or(String::is_empty)
        };
        if incomplete || counts.insert(window.window_id, (window, 0)).is_some() {
            return None;
        }
    }
    let mut ids = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for tab in &tabs.tabs {
        let (window, count) = counts.get_mut(&tab.window_id?)?;
        if !ids.insert(tab.tab_id)
            || tab.target_id.is_empty()
            || !targets.insert(&tab.target_id)
            || tab.browser_profile_id != window.browser_profile_id
            || tab.live_browser_context_id != window.live_browser_context_id
            || (legacy && tab.browser_context_id != window.browser_context_id)
        {
            return None;
        }
        *count += 1;
    }
    if counts
        .values()
        .any(|(window, count)| window.tab_count != *count)
    {
        return None;
    }
    Some(
        windows
            .windows
            .iter()
            .filter(|w| w.window_type == "normal")
            .map(|w| w.window_id)
            .collect(),
    )
}
