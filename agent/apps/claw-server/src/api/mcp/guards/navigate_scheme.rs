use crate::api::mcp::dispatch::{ToolCall, ToolGuard};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use neo_server::hosted::url_scheme::{self, RefusedPage};
use serde_json::Value;
use tracing::warn;

/// Rejects navigate schemes that must never reach the CDP layer, using the same scheme and
/// person-only document rule as the SDK's `page.goto`.
pub fn guard(call: &ToolCall) -> BoxFuture<'_, Option<ToolResult>> {
    Box::pin(async move {
        if call.tool().name != "navigate" {
            return None;
        }
        let url = call.raw_args.get("url").and_then(Value::as_str)?;
        if let Some(RefusedPage::Cockpit) = url_scheme::refused_page_kind(url) {
            warn!(
                tool = call.tool().name,
                session_id = %call.session_id,
                reason = "blocked cockpit navigate url",
                "cockpit tool dispatch rejected"
            );
            return Some(ToolResult::error(
                RefusedPage::Cockpit.refusal_message("navigate refuses this URL"),
            ));
        }
        let scheme = url_scheme::url_scheme(url)?;
        if matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        warn!(
            tool = call.tool().name,
            session_id = %call.session_id,
            reason = "blocked navigate scheme",
            "cockpit tool dispatch rejected"
        );
        Some(ToolResult::error(format!(
            "navigate refuses {scheme}: URLs; only http(s) is allowed"
        )))
    })
}

const _: ToolGuard = guard;

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ContentBlock;
    use serde_json::json;

    #[tokio::test]
    async fn rejects_trimmed_javascript_scheme_with_ts_text() -> anyhow::Result<()> {
        let call = crate::api::mcp::test_support::pipeline_call(
            "navigate",
            json!({ "url": "  JaVaScRiPt:alert(1)" }),
        )
        .await?;
        let result = guard(&call)
            .await
            .unwrap_or_else(|| ToolResult::error("missing"));
        let text = result.content.iter().find_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        });
        assert_eq!(
            text,
            Some("navigate refuses javascript: URLs; only http(s) is allowed")
        );
        Ok(())
    }

    #[tokio::test]
    async fn rejects_cockpit_and_internal_chrome_urls() -> anyhow::Result<()> {
        for url in [
            "chrome://newtab/",
            "chrome://new-tab-page/",
            "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/index.html",
            "chrome://settings/",
            "file:///etc/hosts",
            "data:text/html,hi",
        ] {
            let call =
                crate::api::mcp::test_support::pipeline_call("navigate", json!({ "url": url }))
                    .await?;
            let result = guard(&call).await;
            assert!(result.is_some(), "navigate guard must reject {url}");
        }
        for allowed in ["https://example.com/", "http://localhost:3000/path"] {
            let call =
                crate::api::mcp::test_support::pipeline_call("navigate", json!({ "url": allowed }))
                    .await?;
            assert!(
                guard(&call).await.is_none(),
                "navigate guard must allow {allowed}"
            );
        }
        Ok(())
    }
}
