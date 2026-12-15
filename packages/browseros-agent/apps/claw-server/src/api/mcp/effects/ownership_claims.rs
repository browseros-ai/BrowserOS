use crate::AppState;
use crate::api::mcp::dispatch::{
    ToolEffect, ToolEffectContext, ToolIdentity, extract_page_id, result_page_id,
};
use crate::services::sessions::GroupPageInput;
use browseros_core::{BrowserSession, PageId};
use futures_util::future::BoxFuture;
use std::sync::Arc;
use tracing::warn;

/// Updates ownership for successful tab creation and closure results.
pub fn apply(
    context: ToolEffectContext<'_>,
) -> BoxFuture<'_, anyhow::Result<Option<browseros_mcp::ToolResult>>> {
    Box::pin(async move {
        if context.result.is_error {
            return Ok(None);
        }
        let Some(identity) = &context.call.identity else {
            return Ok(None);
        };
        if context.call.flags.new_page {
            let Some(page_id) = result_page_id(context.result) else {
                return Ok(None);
            };
            record_new_page(
                &context.call.state,
                identity,
                context.call.browser_session.as_ref(),
                context.call.session_id.as_str(),
                page_id,
                context.call.started_at_ms,
            )
            .await;
        } else if context.call.flags.close_page
            && let Some(page_id) = extract_page_id(context.call)
        {
            let page_id = PageId(page_id);
            if let Some(page) = &context.call.page_snapshot {
                let target_id = page.target_id.as_str().to_string();
                let session_id = context.call.session_id.as_str().to_string();
                context
                    .call
                    .state
                    .tab_activity
                    .remove_incarnation(page_id.0, &target_id)
                    .await;
                context
                    .call
                    .state
                    .session_tabs
                    .enqueue_release_tab_for_session(page.tab_id.0, session_id);
            }
            if let Err(error) = context
                .call
                .state
                .targets
                .forget_group_page(page_id.0)
                .await
            {
                warn!(%error, "tab group page forget on close failed");
            }
            context
                .call
                .state
                .sessions
                .ownership()
                .remove_page(&page_id)
                .await;
        }
        Ok(None)
    })
}

/// Records a newly created page as owned by the agent: tab activity, the
/// session-tab ownership window, and the page-ownership claim. Shared by the
/// tabs-new effect and the code-mode script hook so a page a script opens is
/// claimed the same way a `tabs new` page is.
pub(crate) async fn record_new_page(
    state: &AppState,
    identity: &ToolIdentity,
    browser: Option<&Arc<BrowserSession>>,
    session_id: &str,
    page_id: u32,
    claimed_at: i64,
) {
    if let Some(browser) = browser
        && let Some(info) = browser.pages.get_info(PageId(page_id)).await
    {
        let target_id = info.target_id.as_str().to_string();
        // Persist the new page under its tab group (when core already placed it in
        // one) so a server restart can reattach the group instead of orphaning it.
        // The grouping effect records pages it places itself; failure is logged only.
        if let Some(group) = &info.group_id {
            if let Err(error) = state
                .targets
                .record_group_page(
                    group,
                    GroupPageInput {
                        page_id,
                        tab_id: info.tab_id.0,
                        target_id: Some(target_id.clone()),
                        url: info.url.clone(),
                        title: info.title.clone(),
                    },
                )
                .await
            {
                warn!(%error, "tab group page persistence failed");
            }
        }
        state
            .tab_activity
            .record_tool(crate::services::cockpit::RecordToolInput {
                target_id: info.target_id,
                tab_id: info.tab_id.0,
                page_id,
                session_id: session_id.to_string(),
                agent_id: identity.session.convo_id().as_str().to_string(),
                slug: identity.agent.slug().to_string(),
                tool_name: "tabs".to_string(),
            })
            .await;
        state.session_tabs.enqueue_claim_tab_for_session(
            info.tab_id.0,
            Some(target_id),
            session_id.to_string(),
            identity.session.convo_id().as_str().to_string(),
            claimed_at,
        );
    }
    state
        .sessions
        .ownership()
        .claim_page(identity.ownership_key.clone(), PageId(page_id))
        .await;
}

const _: ToolEffect = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::session_tabs::SessionTabSnapshot;
    use browseros_cdp::{CdpError, CdpEvent, SessionId, TargetedEvents};
    use browseros_core::{BrowserSession, BrowserSessionHooks, CdpConnection};
    use browseros_mcp::ToolResult;
    use futures_util::future::BoxFuture;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::sync::{broadcast, mpsc};

    struct PageListConnection {
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
    }

    impl PageListConnection {
        fn new() -> Arc<Self> {
            let (events, _) = broadcast::channel(1);
            Arc::new(Self {
                events,
                targeted: TargetedEvents::default(),
            })
        }
    }

    impl CdpConnection for PageListConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
            self.send_at_epoch(1, method, params, session)
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            _params: Value,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                // This fixture's epoch is immutable; validation and any synchronous
                // recorded publication cannot be separated by a reconnect.
                if expected_epoch != 1 {
                    return Err(browseros_cdp::CdpError::ConnectionEpochChanged {
                        expected: expected_epoch,
                        actual: 1,
                    });
                }
                match method {
                    "Browser.getTabs" => Ok(json!({
                        "tabs": [{
                            "tabId": 11,
                            "targetId": "target-a",
                            "url": "https://example.com",
                            "title": "Example",
                            "isActive": true,
                            "isLoading": false,
                            "loadProgress": 1.0,
                            "isPinned": false,
                            "isHidden": false,
                            "windowId": 1,
                            "index": 0
                        }]
                    })),
                    _ => Ok(json!({})),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Ok("{}".to_string()) })
        }

        fn send_raw_json_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params_json: &'a str,
            session: Option<&'a browseros_core::SessionId>,
        ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>> {
            Box::pin(async move {
                let params = serde_json::from_str(params_json).map_err(|error| {
                    browseros_cdp::CdpError::Protocol {
                        code: -1,
                        message: error.to_string(),
                    }
                })?;
                Ok(self
                    .send_at_epoch(expected_epoch, method, params, session)
                    .await?
                    .to_string())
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
            1
        }
    }

    async fn wait_for_claim(
        call: &crate::api::mcp::dispatch::ToolCall,
        released: bool,
    ) -> anyhow::Result<SessionTabSnapshot> {
        for _ in 0..100 {
            if let Some(claim) = call.state.session_tabs.first_session_tab().await?
                && claim.released_at.is_some() == released
            {
                return Ok(claim);
            }
            tokio::task::yield_now().await;
        }
        anyhow::bail!("claim did not reach expected state")
    }

    #[tokio::test]
    async fn new_and_close_write_the_tab_claim_window() -> anyhow::Result<()> {
        let browser =
            BrowserSession::new(PageListConnection::new(), BrowserSessionHooks::default());
        assert_eq!(browser.pages.list().await?.len(), 1);
        let mut new_call =
            crate::api::mcp::test_support::tool_call("tabs", json!({ "action": "new" })).await?;
        new_call.browser_session = Some(browser.clone());
        new_call.started_at_ms = 123;
        let result = ToolResult::text("new page", Some(json!({ "page": 1 })));

        apply(ToolEffectContext {
            call: &new_call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?;
        let claim = wait_for_claim(&new_call, false).await?;
        assert_eq!(claim.tab_id, 11);
        assert_eq!(claim.opened_target_id.as_deref(), Some("target-a"));
        assert_eq!(claim.session_id, "s1");
        assert_eq!(claim.claimed_at, 123);

        let mut close_call = crate::api::mcp::test_support::tool_call(
            "tabs",
            json!({ "action": "close", "page": 1 }),
        )
        .await?;
        close_call.page_snapshot = browser.pages.get_info(PageId(1)).await;
        close_call.state.session_tabs.enqueue_claim_tab_for_session(
            11,
            Some("target-a".to_string()),
            "s1".to_string(),
            "agent".to_string(),
            100,
        );
        close_call.state.session_tabs.drain_writes().await;
        let result = ToolResult::text("closed page", None);
        apply(ToolEffectContext {
            call: &close_call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?;
        let released = close_call
            .state
            .session_tabs
            .session_tab_claimed_at(100)
            .await?
            .unwrap_or_else(|| panic!("close claim missing"));
        for _ in 0..100 {
            let current = close_call
                .state
                .session_tabs
                .session_tab_by_id(released.id)
                .await?
                .unwrap_or_else(|| panic!("close claim missing"));
            if current.released_at.is_some() {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
        anyhow::bail!("close claim was not released")
    }

    #[tokio::test]
    async fn close_page_removes_owned_page() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::tool_call(
            "tabs",
            json!({ "action": "close", "page": 9 }),
        )
        .await?;
        let identity = call.identity.as_ref().unwrap_or_else(|| unreachable!());
        call.state
            .sessions
            .ownership()
            .claim_page(identity.ownership_key.clone(), PageId(9))
            .await;
        let result = ToolResult::text("closed page 9", Some(json!({ "page": 9 })));
        apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await
        .unwrap_or_else(|error| panic!("effect failed: {error}"));
        assert_eq!(call.state.sessions.owner_of_page(&PageId(9)).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn close_page_removes_the_exact_activity_incarnation() -> anyhow::Result<()> {
        let browser =
            BrowserSession::new(PageListConnection::new(), BrowserSessionHooks::default());
        assert_eq!(browser.pages.list().await?.len(), 1);
        let mut call = crate::api::mcp::test_support::tool_call(
            "tabs",
            json!({ "action": "close", "page": 1 }),
        )
        .await?;
        call.page_snapshot = browser.pages.get_info(PageId(1)).await;
        call.state
            .tab_activity
            .record_tool(crate::services::cockpit::RecordToolInput {
                target_id: browser
                    .pages
                    .get_info(PageId(1))
                    .await
                    .unwrap_or_else(|| unreachable!())
                    .target_id,
                tab_id: 11,
                page_id: 1,
                session_id: call.session_id.as_str().to_string(),
                agent_id: "agent".to_string(),
                slug: "codex".to_string(),
                tool_name: "snapshot".to_string(),
            })
            .await;

        apply(ToolEffectContext {
            call: &call,
            result: &ToolResult::text("closed page", None),
            cancelled: false,
            duration_ms: 1,
        })
        .await?;

        assert!(
            call.state
                .tab_activity
                .snapshot(Some(&browser))
                .await
                .is_empty()
        );
        Ok(())
    }
}
