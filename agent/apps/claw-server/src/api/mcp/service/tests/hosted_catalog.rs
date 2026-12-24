use super::*;
use crate::api::mcp::test_support::hosted_tool_call;

#[tokio::test]
async fn hosted_catalog_matches_the_tool_golden() -> anyhow::Result<()> {
    let call = hosted_tool_call("tabs", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    crate::free_path::assert_unchanged("hosted-tools.txt", &catalog_surface(&service)?)
        .map_err(|error| anyhow::anyhow!("{error}"))
}
