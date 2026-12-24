use crate::api::mcp::dispatch::{ToolEffect, ToolEffectContext};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;

/// Only the enclosing SDK run may spend a rename reminder. Private Pursue
/// dispatches pass through this stage without touching the session or result.
pub fn apply(_: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async { Ok(None) })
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

    mod playwright;
}
