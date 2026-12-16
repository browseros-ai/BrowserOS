use super::{PageHoldService, labels};
use crate::ids::{DispatchId, SessionId};
use browseros_core::{BrowserSession, PageId, ProtocolSession, TabId};
use futures_util::future::BoxFuture;
use neo_server::hosted::{OverlayGuard, OverlayOp, WorkingOverlay};
use serde_json::Value;
use std::sync::Arc;

struct HoldGuard {
    service: Arc<PageHoldService>,
    browser: Arc<BrowserSession>,
    page: PageId,
    dispatch: DispatchId,
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        let service = self.service.clone();
        let browser = self.browser.clone();
        let page = self.page.clone();
        let dispatch = self.dispatch.clone();
        tokio::spawn(async move { service.end_action(&browser, page, &dispatch).await });
    }
}

struct DrawingSession {
    session: ProtocolSession,
    _hold: Option<HoldGuard>,
}

impl OverlayGuard for DrawingSession {
    fn session(&self) -> &ProtocolSession {
        &self.session
    }
}

impl WorkingOverlay for PageHoldService {
    fn enter(
        self: Arc<Self>,
        tab: TabId,
        host_data: &Value,
        action: OverlayOp,
    ) -> BoxFuture<'static, Option<Box<dyn OverlayGuard>>> {
        let owner = host_data["session"].as_str().map(SessionId::new);
        Box::pin(async move {
            let owner = owner?;
            if !self.enabled() {
                return None;
            }
            let browser = self.browser.session().await?;
            let page = match browser.pages.get_info_by_tab(tab).await {
                Some(info) => info.page_id,
                None => browser
                    .pages
                    .resolve_tab_ids(&[tab])
                    .await
                    .ok()?
                    .remove(&tab)?,
            };
            let hold = if let OverlayOp::Action(method) = action {
                let hold = HoldGuard {
                    service: self.clone(),
                    browser: browser.clone(),
                    page: page.clone(),
                    dispatch: DispatchId::new(),
                };
                self.begin_action(
                    &browser,
                    page.clone(),
                    &owner,
                    &hold.dispatch,
                    labels::for_script(method),
                    None,
                )
                .await
                .ok()?;
                Some(hold)
            } else {
                None
            };
            let session = browser.pages.get_attached_session(page).await?;
            Some(Box::new(DrawingSession {
                session,
                _hold: hold,
            }) as Box<dyn OverlayGuard>)
        })
    }
}
