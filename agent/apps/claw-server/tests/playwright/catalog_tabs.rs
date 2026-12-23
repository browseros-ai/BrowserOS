use super::*;

/// The hosted catalog retains the original tabs handler. Its argument parser
/// must reject focus independently of the desktop migration hint.
#[tokio::test]
async fn catalog_tabs_rejects_focus() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = hosted_catalog(&mock, TabGrouping::Explicit).await?;
    let reply = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({"name":"tabs", "arguments":{"action":"focus"}}),
        Some("Codex"),
    )
    .await?;
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"]["content"][0]["text"].as_str().is_some_and(
            |text| text.contains("Invalid arguments for tabs: action: unknown variant `focus`")
        ),
        "{reply}"
    );
    Ok(())
}
