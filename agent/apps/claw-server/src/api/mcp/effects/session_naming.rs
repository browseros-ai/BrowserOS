use crate::api::mcp::{
    dispatch::{ToolEffect, ToolEffectContext},
    hosted::rename_tip,
    naming::session_group_title,
};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use rmcp::model::ContentBlock;

/// Appends a bounded rename reminder while the generated session label remains active.
/// The SDK run owns its reminder. Its internal pursue dispatches must leave that budget alone.
pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        if context.call.state.config.mode.is_desktop() {
            return Ok(None);
        }
        if context.result.is_error {
            return Ok(None);
        }
        let Some(identity) = &context.call.identity else {
            return Ok(None);
        };
        let Some(label) = identity.session.take_rename_nudge().await else {
            return Ok(None);
        };
        let title = session_group_title(&identity.session, &label);
        let mut result = context.result.clone();
        result.content.push(ContentBlock::text(rename_tip(&title)));
        Ok(Some(result))
    })
}

const _: ToolEffect = apply;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn apply_result(
        call: &crate::api::mcp::dispatch::ToolCall,
        result: &ToolResult,
    ) -> anyhow::Result<ToolResult> {
        Ok(apply(ToolEffectContext {
            call,
            result,
            cancelled: false,
            duration_ms: 1,
        })
        .await?
        .unwrap_or_else(|| result.clone()))
    }

    fn assert_result_eq(actual: &ToolResult, expected: &ToolResult) {
        assert_eq!(actual.content, expected.content);
        assert_eq!(actual.is_error, expected.is_error);
        assert_eq!(actual.structured_content, expected.structured_content);
    }

    #[tokio::test]
    async fn hosted_tips_point_at_the_task_name_argument() -> anyhow::Result<()> {
        let call =
            crate::api::mcp::test_support::hosted_tool_call("tabs", json!({ "action": "list" }))
                .await?;
        let result = apply_result(&call, &ToolResult::text("ok", None)).await?;
        let tip = result
            .content
            .last()
            .and_then(ContentBlock::as_text)
            .map(|text| text.text.clone())
            .unwrap_or_default();
        assert!(tip.contains("taskName="), "{tip}");
        assert!(!tip.contains("name_session"), "{tip}");
        Ok(())
    }

    mod playwright;
}
