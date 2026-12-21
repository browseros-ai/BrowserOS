//! Desktop engines leave ordinary tabs alone. Only an automated close can need a new tab.

use std::sync::{Arc, OnceLock};

use browseros_cdp::CdpError;
use browseros_cdp::browser::{CreateTabResult, GetTabsResult, GetWindowsResult, TabInfo};
use browseros_core::{
    BrowserSession, CloseLease, CoreError, ProtocolSession, SessionId, TabId, TargetId,
};
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::browser::BrowserLink;
use crate::dispatch::{ErrorCode, LeafError, OpCtx, OperationError};

/// Configured only by the desktop embedding. Node and standalone retain their own policies.
pub(crate) struct DesktopClose {
    pub(super) browser: Arc<BrowserLink>,
    pub(super) port: u16,
}

/// Held from the first survivor check through the reply. A pending write
/// transfers its lease to reconciliation even if the caller is cancelled.
#[must_use]
pub(crate) struct ClosePermit {
    session: Arc<BrowserSession>,
    pub(crate) lease: CloseLease,
    // Preserve the original delivery classification through Playwright's Refusal.
    pub(crate) failure: OnceLock<LeafError>,
}

fn unsafe_close() -> LeafError {
    LeafError::definite(OperationError::neo(
        ErrorCode::CDP_ERROR,
        "Could not verify the tab, window and profile for a safe close. Refresh the pages and retry.",
    ))
}

fn inventory_error(error: &CoreError) -> LeafError {
    tracing::debug!(%error, "could not verify browser inventory before close");
    unsafe_close()
}

fn bulk_incomplete() -> LeafError {
    LeafError::definite(OperationError::host(
        ErrorCode::UNSUPPORTED,
        "Could not verify every affected tab. Refresh the list and retry.",
    ))
}

fn bulk_inventory_error(error: &CoreError) -> LeafError {
    tracing::debug!(%error, "could not verify global browser inventory before bulk close");
    bulk_incomplete()
}

impl DesktopClose {
    pub(crate) async fn reserve(&self, tabs: Vec<TabId>) -> Result<ClosePermit, LeafError> {
        let session = self.browser.linked().await;
        let lease = CloseLease::reserve(Arc::clone(&session), self.port, tabs).map_err(|error| {
            tracing::debug!(%error, "desktop close reservation unavailable");
            LeafError::definite(OperationError::host(
                ErrorCode::HOST_ERROR,
                "Cannot reserve the browser for closing tabs. Check for a pending close or unload prompt.",
            ))
        })?;
        Ok(ClosePermit {
            session,
            lease,
            failure: OnceLock::new(),
        })
    }
}

impl ClosePermit {
    pub(crate) fn root<M>(&self, op: &OpCtx<M>) -> Result<ProtocolSession, LeafError> {
        let root = ProtocolSession::root(self.session.connection()).at_connection_epoch();
        if root.connection_epoch() != op.run().epoch() {
            return Err(unsafe_close());
        }
        Ok(root)
    }

    pub(crate) async fn prepare<M>(
        &self,
        op: &OpCtx<M>,
        target: &TargetId,
        unload: Option<&SessionId>,
    ) -> Result<(), LeafError> {
        let root = self.root(op)?;
        let view = op.run().view();
        let page = view
            .page(op.core_page()?.clone())
            .await
            .map_err(|error| inventory_error(&error))?;
        if page.tab_id != op.page()?.tab || &page.target_id != target {
            return Err(unsafe_close());
        }
        let window = page.window_id.ok_or_else(unsafe_close)?.0;
        let windows: GetWindowsResult = root
            .send("Browser.getWindows", json!({}))
            .await
            .map_err(|error| inventory_error(&error))?;
        let tabs = inventory(&root).await?;
        let normal =
            browseros_core::normal_windows(view, &tabs, &windows).ok_or_else(unsafe_close)?;
        let closing = listed(&tabs, page.tab_id.0, target.as_str())?;
        if closing.window_id != Some(window)
            || closing.browser_profile_id.as_ref() != page.browser_profile_id.as_ref().map(|p| &p.0)
            || closing.live_browser_context_id.as_ref()
                != page.live_browser_context_id.as_ref().map(|p| &p.0)
        {
            return Err(unsafe_close());
        }
        let survivor = tabs.tabs.iter().any(|t| {
            t.tab_id != page.tab_id.0
                && !t.is_hidden
                && !op.tabs().has_closed(TabId(t.tab_id))
                && t.window_id.is_some_and(|id| normal.contains(&id))
        });
        if !survivor {
            if op.internal_root() || !normal.contains(&window) {
                return Err(unsafe_close());
            }
            self.open_survivor(op, &root, closing, window, &tabs.tabs)
                .await?;
        }
        if let Some(session) = unload {
            self.lease.watch_unload(session);
        }
        Ok(())
    }

    async fn open_survivor<M>(
        &self,
        op: &OpCtx<M>,
        root: &ProtocolSession,
        closing: &TabInfo,
        window: i64,
        tabs: &[TabInfo],
    ) -> Result<(), LeafError> {
        // This page has no owner. Never claim it for the task, or try to remove
        // it if the user navigates it while beforeunload is deciding.
        let method = "Browser.createTab";
        let params = json!({"windowId":window, "url":"chrome://newtab/", "background":true});
        let view = op.run().view();
        view.native()
            .check_raw(method, &params)
            .map_err(|error| inventory_error(&error))?;
        let send: BoxFuture<'_, _> = if view.binding().is_some() {
            Box::pin(
                view.prepare_close_command(method, params)
                    .await
                    .map_err(|error| inventory_error(&error))?,
            )
        } else {
            Box::pin(root.send_value(method, params))
        };
        op.recheck()?;
        op.mark_sent();
        self.lease.opening(window);
        let reply = send.await;
        if matches!(
            reply,
            Ok(_) | Err(CoreError::Cdp(CdpError::Protocol { .. }))
        ) {
            self.lease.settled();
        }
        let value = reply.map_err(|error| {
            LeafError::ambiguous(OperationError::neo(ErrorCode::CDP_ERROR, error))
        })?;
        let created: CreateTabResult = serde_json::from_value(value).map_err(|error| {
            LeafError::ambiguous(OperationError::neo(ErrorCode::CDP_ERROR, error))
        })?;
        let opened = created.tab;
        let same_window = |tab: &TabInfo| {
            tab.window_id == closing.window_id
                && tab.browser_profile_id == closing.browser_profile_id
                && tab.live_browser_context_id == closing.live_browser_context_id
                && tab.browser_context_id == closing.browser_context_id
        };
        if !same_window(&opened)
            || opened.is_hidden
            || opened.is_active
            || opened.target_id.is_empty()
            || tabs
                .iter()
                .any(|t| t.tab_id == opened.tab_id || t.target_id == opened.target_id)
        {
            return Err(unsafe_close());
        }
        let live = inventory(root).await?;
        let original = listed(&live, closing.tab_id, &closing.target_id)?;
        let survivor = listed(&live, opened.tab_id, &opened.target_id)?;
        if !same_window(original) || !same_window(survivor) || survivor.is_hidden {
            return Err(unsafe_close());
        }
        Ok(())
    }

    /// Checks browser-wide normal-window liveness privately under an active close lease for a
    /// bulk window or group close without exposing foreign profile, window, or tab metadata.
    pub(crate) async fn check_bulk_survivor<M>(
        &self,
        op: &OpCtx<M>,
        reserved_tabs: &[TabId],
        closing: impl Fn(&TabInfo) -> bool,
    ) -> Result<(), LeafError> {
        let root = self.root(op).map_err(|_| bulk_incomplete())?;
        let view = op.run().view();
        let windows: GetWindowsResult = op
            .race_classified(root.send("Browser.getWindows", json!({})))
            .await?
            .map_err(|error| bulk_inventory_error(&error))?;
        let tabs: GetTabsResult = op
            .race_classified(root.send("Browser.getTabs", json!({"includeHidden": true})))
            .await?
            .map_err(|error| bulk_inventory_error(&error))?;
        let normal =
            browseros_core::normal_windows(view, &tabs, &windows).ok_or_else(bulk_incomplete)?;
        let mut all_closing = std::collections::BTreeSet::new();
        let mut visible_closing = std::collections::BTreeSet::new();
        for tab in &tabs.tabs {
            if closing(tab) {
                let id = TabId(tab.tab_id);
                all_closing.insert(id);
                if !tab.is_hidden {
                    visible_closing.insert(id);
                }
            }
        }
        let reserved: std::collections::BTreeSet<TabId> = reserved_tabs.iter().copied().collect();
        if !reserved.is_subset(&all_closing) || !visible_closing.is_subset(&reserved) {
            return Err(LeafError::definite(OperationError::host(
                ErrorCode::UNSUPPORTED,
                "Tab membership changed. Refresh the list and retry.",
            )));
        }
        let survives = tabs.tabs.iter().any(|tab| {
            !closing(tab)
                && !tab.is_hidden
                && !op.tabs().has_closed(TabId(tab.tab_id))
                && tab.window_id.is_some_and(|id| normal.contains(&id))
        });
        if !survives {
            return Err(LeafError::definite(OperationError::host(
                ErrorCode::UNSUPPORTED,
                "Cannot close the last normal browser window.",
            )));
        }
        Ok(())
    }
}

async fn inventory(root: &ProtocolSession) -> Result<GetTabsResult, LeafError> {
    root.send("Browser.getTabs", json!({"includeHidden":true}))
        .await
        .map_err(|error| inventory_error(&error))
}

fn listed<'a>(all: &'a GetTabsResult, tab: i64, target: &str) -> Result<&'a TabInfo, LeafError> {
    let mut matches = all
        .tabs
        .iter()
        .filter(|t| t.tab_id == tab || t.target_id == target);
    let t = matches.next().ok_or_else(unsafe_close)?;
    if matches.next().is_some() || t.tab_id != tab || t.target_id != target || target.is_empty() {
        return Err(unsafe_close());
    }
    Ok(t)
}
