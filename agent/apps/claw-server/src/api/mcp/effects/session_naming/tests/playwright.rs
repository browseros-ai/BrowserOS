use super::*;
use crate::config::{Behavior, ServerMode};

#[tokio::test]
async fn desktop_internal_dispatches_preserve_the_run_reminder_budget() -> anyhow::Result<()> {
    let call = crate::api::mcp::test_support::tool_call_with_behavior(
        "tabs",
        json!({ "action": "list" }),
        ServerMode::Desktop,
        Behavior::default(),
    )
    .await?;
    let success = ToolResult::text("ok", None);
    for _ in 0..6 {
        assert_result_eq(&apply_result(&call, &success).await?, &success);
    }
    let session = &call
        .identity
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("identity missing"))?
        .session;
    for _ in 0..5 {
        assert!(session.take_rename_nudge().await.is_some());
    }
    assert_eq!(session.take_rename_nudge().await, None);
    Ok(())
}
