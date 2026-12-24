use super::*;

#[tokio::test]
async fn run_groups_an_opened_page_without_public_tab_tools() -> anyhow::Result<()> {
    let fixture = Fixture::new(TabGrouping::Automatic).await?;
    let tools = fixture.service.listed_tools(false);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "run");

    let host = fixture.host(None);
    host.tab_opened(TabId(101));
    finish(&host, &[101]).await?;

    assert_eq!(fixture.activity().await, [(101, 1)]);
    assert_eq!(
        fixture.writes(),
        [(
            "Browser.createTabGroup".into(),
            json!({"title": "codex/agile-alpaca", "tabIds": [101]})
        )]
    );
    Ok(())
}

/// Exercise the MCP reply after the SDK run and its tab census have completed.
#[tokio::test]
async fn only_successful_runs_with_automatic_grouping_get_the_enabled_cleanup_tip()
-> anyhow::Result<()> {
    use crate::services::agent_settings::AgentSettingsUpdate;
    use rmcp::{
        handler::server::ServerHandler,
        model::{CallToolRequestParams, CallToolResponse, RequestId},
        service::RequestContext,
    };

    const TIP: &str = "Tip: When you finish this task, close your task’s tab group.";
    for grouping in [TabGrouping::Automatic, TabGrouping::Explicit] {
        let mut fixture = Fixture::new(grouping).await?;
        let (_client, transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(
            ClawMcpService::new(fixture.service.state.clone()),
            transport,
            None,
        );
        for enabled in [false, true] {
            fixture
                .service
                .state
                .agent_settings
                .update(AgentSettingsUpdate {
                    task_cleanup_tip_enabled: Some(enabled),
                    ..Default::default()
                })
                .await?;
            for status in [RunStatus::Ok, RunStatus::Error] {
                let context = RequestContext::new(RequestId::Number(1), running.peer().clone());
                let request = CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"code":"return 1"}))?);
                let sdk = async {
                    let (_, reply) = fixture.request().await?;
                    let mut result = outcome(status, Value::Null);
                    result.reply.is_error = Some(status == RunStatus::Error);
                    assert!(reply.send(result).is_ok());
                    let (_, census) = fixture.request().await?;
                    assert!(census.send(outcome(RunStatus::Ok, json!([]))).is_ok());
                    anyhow::Ok(())
                };
                let (response, completed) =
                    tokio::join!(running.service().call_tool(request, context), sdk);
                completed?;
                let CallToolResponse::Complete(reply) = response? else {
                    anyhow::bail!("expected completed run")
                };
                assert_eq!(reply.is_error, Some(status == RunStatus::Error));
                let tips = reply
                    .content
                    .iter()
                    .filter_map(|block| block.as_text())
                    .filter(|text| text.text == TIP)
                    .count();
                assert_eq!(
                    tips,
                    usize::from(enabled && grouping.is_automatic() && status == RunStatus::Ok)
                );
            }
        }
        running.cancel().await?;
    }
    Ok(())
}
