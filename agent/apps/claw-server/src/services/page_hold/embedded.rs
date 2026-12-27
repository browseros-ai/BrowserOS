use super::{PageHoldService, labels};
use crate::ids::{DispatchId, SessionId};
use browseros_core::{BrowserSession, PageId, ProtocolSession, TabId, overlay};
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

impl PageHoldService {
    /// Escape can still be queued in the page when a Pursue decision returns.
    pub(crate) async fn drain_overlay_events(&self, browser: &BrowserSession, page: &PageId) {
        if !self.enabled() || !self.holds.lock().await.contains_key(page) {
            return;
        }
        if let Ok(session) = browser.pages.get_session(page.clone()).await {
            self.handle_reply(page, overlay::beat(&session.session).await)
                .await;
        }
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
                Some(info) => {
                    if neo_server::hosted::url_scheme::refuses_page(&info.url) {
                        return None;
                    }
                    info.page_id
                }
                None => {
                    let page = browser
                        .pages
                        .resolve_tab_ids(&[tab])
                        .await
                        .ok()?
                        .remove(&tab)?;
                    if browser
                        .pages
                        .get_info(page.clone())
                        .await
                        .is_some_and(|info| neo_server::hosted::url_scheme::refuses_page(&info.url))
                    {
                        return None;
                    }
                    page
                }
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
                .await;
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
