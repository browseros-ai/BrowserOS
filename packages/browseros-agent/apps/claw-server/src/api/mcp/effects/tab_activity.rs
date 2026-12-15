use crate::api::mcp::dispatch::{ToolEffect, ToolEffectContext, extract_page_id};
use crate::services::sessions::GroupPageInput;
use browseros_core::{PageId, pages::PageInfo};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use tracing::warn;

/// Records successful page-targeted dispatches in the activity registry.
pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        if context.result.is_error || context.call.flags.close_page {
            return Ok(None);
        }
        let (Some(identity), Some(page_id)) = (
            context.call.identity.as_ref(),
            extract_page_id(context.call),
        ) else {
            return Ok(None);
        };
        let Some(info) = context
            .call
            .page_snapshot
            .as_ref()
            .filter(|info| info.page_id.0 == page_id)
        else {
            return Ok(None);
        };
        context
            .call
            .state
            .tab_activity
            .record_tool(crate::services::cockpit::RecordToolInput {
                target_id: info.target_id.clone(),
                tab_id: info.tab_id.0,
                page_id,
                session_id: context.call.session_id.as_str().to_string(),
                agent_id: identity.session.convo_id().as_str().to_string(),
                slug: identity.agent.slug().to_string(),
                tool_name: context.call.tool().name.to_string(),
            })
            .await;
        // Refresh the persisted tab-group page view from the post-dispatch page, so a
        // navigation (or any page-targeted call) is what a later server restart
        // reconciles against. Falls back to the pre-dispatch snapshot when the live
        // page cannot be read. Persistence failure is logged, never surfaced: this
        // effect must not change the call's result.
        let fresh = match &context.call.browser_session {
            Some(browser) => browser.pages.get_info(PageId(page_id)).await,
            None => None,
        };
        let owned: PageInfo;
        let current: &PageInfo = match &fresh {
            Some(fresh_page) => {
                owned = fresh_page.clone();
                &owned
            }
            None => info,
        };
        if !current.url.is_empty() || current.group_id.is_some() {
            let input = GroupPageInput {
                page_id,
                tab_id: current.tab_id.0,
                target_id: Some(current.target_id.as_str().to_string()),
                url: current.url.clone(),
                title: current.title.clone(),
            };
            let persisted = match &current.group_id {
                Some(group) => {
                    context
                        .call
                        .state
                        .targets
                        .record_group_page(group, input)
                        .await
                }
                None => context.call.state.targets.record_page_seen(input).await,
            };
            if let Err(error) = persisted {
                warn!(%error, "tab group page persistence failed");
            }
        }
        Ok(None)
    })
}

const _: ToolEffect = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use browseros_core::{PageId, TabId, TargetId, pages::PageInfo};
    use serde_json::json;

    fn page_info(target_id: &str) -> PageInfo {
        PageInfo {
            page_id: PageId(1),
            target_id: TargetId::from(target_id.to_string()),
            tab_id: TabId(101),
            url: "https://example.com".to_string(),
            title: "Example".to_string(),
            is_active: true,
            is_loading: false,
            load_progress: 1.0,
            is_pinned: false,
            window_id: None,
            index: None,
            group_id: None,
            browser_profile_id: None,
            live_browser_context_id: None,
        }
    }

    #[tokio::test]
    async fn error_result_does_not_record_activity() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 1 })).await?;
        let result = ToolResult::error("failed");
        apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?;
        assert!(
            call.state
                .tab_activity
                .snapshot(call.browser_session.as_deref())
                .await
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn successful_dispatch_records_the_starting_target_incarnation() -> anyhow::Result<()> {
        let mut call =
            crate::api::mcp::test_support::tool_call("navigate", json!({ "page": 1 })).await?;
        call.page_snapshot = Some(page_info("target-old"));
        let result = ToolResult::text("navigated", None);

        apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?;

        assert!(
            call.state
                .tab_activity
                .remove_incarnation(1, "target-old")
                .await
        );
        Ok(())
    }

    #[tokio::test]
    async fn close_dispatch_does_not_restore_removed_activity() -> anyhow::Result<()> {
        let mut call = crate::api::mcp::test_support::tool_call(
            "tabs",
            json!({ "action": "close", "page": 1 }),
        )
        .await?;
        call.page_snapshot = Some(page_info("target-old"));
        let result = ToolResult::text("closed", None);

        apply(ToolEffectContext {
            call: &call,
            result: &result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?;

        assert!(
            !call
                .state
                .tab_activity
                .remove_incarnation(1, "target-old")
                .await
        );
        Ok(())
    }
}
