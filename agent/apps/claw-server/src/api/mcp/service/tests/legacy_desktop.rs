use super::*;
use crate::config::Behavior;

// legacy-desktop-surface: Only the desktop catalog promises a group through name_session.
#[tokio::test]
async fn desktop_catalog_respects_grouping_text() -> anyhow::Result<()> {
    assert_grouping_text(
        ServerMode::Desktop,
        Behavior {
            playwright_run: false,
            ..Behavior::defaults(ServerMode::Desktop)
        },
    )
    .await?;
    let call = crate::api::mcp::test_support::tool_call("tabs", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    assert!(service.listed_tools(true).iter().any(|tool| {
        tool.name == NAME_SESSION_TOOL_NAME
            && tool
                .description
                .as_deref()
                .is_some_and(|text| text.contains(NAME_SESSION_GROUPING))
    }));
    Ok(())
}
