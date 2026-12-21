//! Coordinate destructive desktop operations across clients of one local browser.

use crate::{BrowserSession, ProtocolSession, SessionId, TabId};
use browseros_cdp::{
    CdpEvent,
    browser::{GetTabsResult, GetWindowsResult, TabInfo},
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
    unload: OnceLock<Unload>,
}

enum Pending {
    Opening(i64),
    Closing,
}

struct Unload {
    session: SessionId,
    events: broadcast::Receiver<Arc<CdpEvent>>,
}

impl CloseLease {
    /// Reserve before inspecting survivors. Drop after the last confirmed removal.
    pub fn reserve(browser: Arc<BrowserSession>, port: u16, tabs: Vec<TabId>) -> io::Result<Self> {
        Ok(Self {
            browser,
            socket: Some(UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?),
            tabs,
            pending: Mutex::default(),
            unload: OnceLock::new(),
        })
    }

    /// Subscribe before Page.close. The user can veto before its reply arrives.
    pub fn watch_unload(&self, session: &SessionId) {
        let _ = self.unload.set(Unload {
            session: session.clone(),
            events: self.browser.cdp_events(),
        });
    }

    /// A late creation on a cancelled call must not be retried blindly.
    pub fn opening(&self, window: i64) {
        self.set_pending(Some(Pending::Opening(window)));
    }

    /// Call immediately before dispatch. A cancelled write may still land.
    pub fn sent(&self) {
        self.set_pending(Some(Pending::Closing));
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
        let unload = self.unload.take();
        tokio::spawn(async move {
            let _socket = socket;
            tokio::select! {
                () = wait_for_veto(unload) => {}
                () = pending.reconcile(&browser, &tabs) => {}
            }
        });
    }
}

async fn wait_for_veto(unload: Option<Unload>) {
    if let Some(mut dialog) = unload {
        let mut before_unload = false;
        while let Ok(event) = dialog.events.recv().await {
            if event.session_id.as_ref() != Some(&dialog.session) {
                continue;
            }
            match event.method.as_str() {
                "Page.javascriptDialogOpening" => {
                    before_unload = event.params["type"] == "beforeunload";
                }
                "Page.javascriptDialogClosed" if before_unload => {
                    if event
                        .params
                        .get("result")
                        .and_then(serde_json::Value::as_bool)
                        == Some(false)
                    {
                        return;
                    }
                    before_unload = false;
                }
                _ => {}
            }
        }
    }
    std::future::pending::<()>().await;
}

impl Pending {
    async fn reconcile(&self, browser: &BrowserSession, tabs: &[TabId]) {
        let mut events = browser.cdp_events();
        let root = ProtocolSession::root(browser.connection());
        loop {
            let listing =
                root.send::<_, GetTabsResult>("Browser.getTabs", json!({"includeHidden":true}));
            if let Ok(Ok(all)) = time::timeout(Duration::from_secs(5), listing).await {
                let pending = |t: &TabInfo| tabs.contains(&TabId(t.tab_id));
                if !all.tabs.iter().any(pending)
                    || matches!(self, Self::Opening(id) if all.tabs.iter().any(|t| !pending(t) && !t.is_hidden && t.window_id == Some(*id)))
                {
                    return;
                }
            }
            // Reconcile on target changes, with a fallback for missed events
            // and connections that do not subscribe to target discovery.
            let _ = time::timeout(Duration::from_secs(5), async {
                while let Ok(event) = events.recv().await {
                    if matches!(
                        event.method.as_str(),
                        "Target.targetDestroyed" | "Target.targetCreated"
                    ) {
                        break;
                    }
                }
            })
            .await;
        }
    }
}

/// Return normal windows only if the two listings agree on identities and counts.
/// A popup is not a survivor for a window or group close.
pub fn normal_windows(tabs: &GetTabsResult, windows: &GetWindowsResult) -> Option<BTreeSet<i64>> {
    let mut counts = BTreeMap::new();
    for window in &windows.windows {
        if counts.insert(window.window_id, (window, 0)).is_some() {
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
            || tab.browser_profile_id.as_ref().is_none_or(String::is_empty)
            || tab
                .live_browser_context_id
                .as_ref()
                .is_none_or(String::is_empty)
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
