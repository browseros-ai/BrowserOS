//! Desktop engines leave ordinary tabs alone. Only an automated close can need a new tab.

use std::sync::{Arc, OnceLock};

use browseros_cdp::CdpError;
use browseros_cdp::browser::{CreateTabResult, GetTabsResult, GetWindowsResult, TabInfo};
use browseros_core::pages::PageInfo;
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
        let tabs = inventory(&root, &page).await?;
        let normal = browseros_core::normal_windows(&tabs, &windows).ok_or_else(unsafe_close)?;
        let survivor = tabs.tabs.iter().any(|t| {
            t.tab_id != page.tab_id.0 && !t.is_hidden && !op.tabs().has_closed(TabId(t.tab_id))
        });
        if !survivor {
            if op.internal_root() || !normal.contains(&window) {
                return Err(unsafe_close());
            }
            self.open_survivor(op, &root, &page, window, &tabs.tabs)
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
        page: &PageInfo,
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
        if !same_window(&opened, page)
            || opened.is_hidden
            || opened.is_active
            || opened.target_id.is_empty()
            || tabs
                .iter()
                .any(|t| t.tab_id == opened.tab_id || t.target_id == opened.target_id)
            || !inventory(root, page).await?.tabs.iter().any(|t| {
                t.tab_id == opened.tab_id
                    && t.target_id == opened.target_id
                    && same_window(t, page)
                    && !t.is_hidden
            })
        {
            return Err(unsafe_close());
        }
        Ok(())
    }
}

fn same_window(tab: &TabInfo, page: &PageInfo) -> bool {
    tab.window_id == page.window_id.map(|w| w.0)
        && tab.browser_profile_id.as_deref().is_some_and(|id| {
            !id.is_empty() && page.browser_profile_id.as_ref().is_some_and(|p| p.0 == id)
        })
        && tab.live_browser_context_id.as_deref().is_some_and(|id| {
            !id.is_empty()
                && page
                    .live_browser_context_id
                    .as_ref()
                    .is_some_and(|p| p.0 == id)
        })
}

async fn inventory(root: &ProtocolSession, page: &PageInfo) -> Result<GetTabsResult, LeafError> {
    let all: GetTabsResult = root
        .send("Browser.getTabs", json!({"includeHidden":true}))
        .await
        .map_err(|error| inventory_error(&error))?;
    let mut matches = all
        .tabs
        .iter()
        .filter(|t| t.tab_id == page.tab_id.0 || t.target_id == page.target_id.as_str());
    let t = matches.next().ok_or_else(unsafe_close)?;
    if matches.next().is_some()
        || t.tab_id != page.tab_id.0
        || t.target_id != page.target_id.as_str()
        || t.target_id.is_empty()
        || !same_window(t, page)
    {
        return Err(unsafe_close());
    }
    Ok(all)
}
