use super::*;
use crate::api::mcp::test_support::hosted_tool_call;

// Hosted keeps the scrubbed audit row but never stores a local copy of the script.
#[tokio::test]
async fn hosted_catalog_never_keeps_run_source() -> anyhow::Result<()> {
    let source = "return await browser.tabs();";
    let call = hosted_tool_call(
        "run",
        json!({"code": source, "password": "synthetic-pass", "text": "synthetic-text"}),
    )
    .await?;
    assert_catalog_source_storage(call, source, false).await
}
