use super::*;
use crate::api::mcp::service::playwright::surface;
use crate::api::mcp::test_support::desktop_playwright_call;
use crate::services::{
    agent_settings::HumanHelp,
    neo::methods::{
        AWAIT_HELP_TOOL_NAME, MARK_SKILL_RUN_TOOL_NAME, PURSUE_TOOL_NAME, REQUEST_HELP_TOOL_NAME,
        RUN_SKILL_TOOL_NAME, SAVE_SKILL_TOOL_NAME,
    },
};
use serde_json::json;

#[tokio::test]
async fn desktop_refuses_stale_solver_and_viewport_calls_before_session_start() -> anyhow::Result<()>
{
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    let (_client, transport) = tokio::io::duplex(4096);
    let running = rmcp::service::serve_directly(service, transport, None);
    let service = running.service();
    let sessions = service.state.sessions.count().await;
    for (name, args) in [
        ("solve_captcha", json!({"page": 1})),
        ("setViewport", json!({"page": 1, "mode": "mobile"})),
    ] {
        assert!(
            !service
                .listed_tools(true)
                .iter()
                .any(|tool| tool.name == name)
        );
        assert!(service.get_tool(name).is_none());
        let context =
            RequestContext::new(rmcp::model::RequestId::Number(1), running.peer().clone());
        let response = service
            .call_tool(
                CallToolRequestParams::new(name).with_arguments(serde_json::from_value(args)?),
                context,
            )
            .await?;
        let CallToolResponse::Complete(result) = response else {
            anyhow::bail!("expected tool refusal")
        };
        assert_eq!(result.is_error, Some(true));
        assert!(text_of(&result).contains("run"));
        assert_eq!(service.state.sessions.count().await, sessions);
    }
    running.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn live_projection_shows_first_run_before_it_returns_without_a_browser() -> anyhow::Result<()>
{
    use crate::services::cockpit::{LiveActivityState, LiveSessionFilters};

    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state.clone());
    let started = service
        .ensure_session_started(SessionId::new("first-run"))
        .await?;
    let filters = LiveSessionFilters::default();
    assert!(call.state.cockpit.list(&filters).await?.is_empty());

    let gate = call.state.targets.pause_resolution_for_testing().await;
    let run = super::super::playwright::run::call(
        &service,
        &started,
        serde_json::from_value(json!({"code": "return 1"}))?,
        CancellationToken::new(),
    );
    tokio::pin!(run);
    assert!(futures_util::poll!(&mut run).is_pending());
    assert_eq!(started.session.active_dispatch_count().await, 1);
    let rows = call.state.cockpit.list(&filters).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task.session_id, started.session.id().as_str());
    assert_eq!(rows[0].task.dispatch_count, 0);
    assert_eq!(rows[0].live.state, LiveActivityState::Active);
    assert!(rows[0].live.browser_tabs.is_empty());

    // The disabled engine returns an error, with no tab activity to keep the card active.
    drop(gate);
    let reply = run.await;
    assert_eq!(reply.is_error, Some(true));
    assert!(text_of(&reply).contains("Playwright engine has not been started"));
    assert_eq!(started.session.active_dispatch_count().await, 0);
    assert_eq!(
        call.state.cockpit.list(&filters).await?[0].live.state,
        LiveActivityState::Active
    );
    Ok(())
}

#[tokio::test]
async fn queued_run_times_out_with_typed_stage_and_retry_metadata() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let mut state = call.state;
    let gate = std::sync::Arc::new(crate::services::neo::RunGate::new(
        1,
        std::time::Duration::from_millis(40),
    ));
    state.run_gate = std::sync::Arc::clone(&gate);
    let service = ClawMcpService::new(state);
    let started = service
        .ensure_session_started(SessionId::new("queued-run"))
        .await?;
    let held = gate
        .acquire(&CancellationToken::new())
        .await
        .map_err(|_| anyhow::anyhow!("first permit"))?;
    let reply = super::super::playwright::run::call(
        &service,
        &started,
        serde_json::from_value(json!({"code": "return 1"}))?,
        CancellationToken::new(),
    )
    .await;
    drop(held);
    assert_eq!(reply.is_error, Some(true));
    let meta = reply
        .meta
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing run meta"))?;
    assert_eq!(
        meta.get("com.browseros.neo/stage"),
        Some(&json!("queue_timeout"))
    );
    assert_eq!(
        meta.get("com.browseros.neo/retryAfterMs"),
        Some(&json!(1000))
    );
    assert!(
        meta.get("com.browseros.neo/requestId")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );
    assert!(text_of(&reply).contains("[neo run error: stage=queue_timeout"));
    assert_eq!(started.session.active_dispatch_count().await, 0);
    Ok(())
}

#[tokio::test]
async fn desktop_run_keeps_sdk_arguments_and_host_session_decorators() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    let sdk = service.state.neo.tool_snapshot();
    for modern in [false, true] {
        let run = service
            .listed_tools(modern)
            .into_iter()
            .find(|tool| tool.name == "run")
            .ok_or_else(|| anyhow::anyhow!("run missing"))?;
        assert!(
            run.description
                .as_deref()
                .unwrap_or_default()
                .starts_with(&sdk.description)
        );
        for field in ["code", "timeout"] {
            assert_eq!(
                run.input_schema["properties"][field],
                sdk.input_schema["properties"][field]
            );
        }
        assert_eq!(run.input_schema["properties"]["session"]["type"], "string");
        assert_eq!(run.input_schema["additionalProperties"], false);
        assert_eq!(
            run.input_schema["properties"].get(AGENT_NAME_ARG).is_some(),
            modern
        );
    }
    let run = service
        .get_tool("run")
        .ok_or_else(|| anyhow::anyhow!("run lookup missing"))?;
    assert_eq!(
        run.input_schema["properties"]["code"],
        sdk.input_schema["properties"]["code"]
    );
    assert_eq!(run.input_schema["properties"]["session"]["type"], "string");
    Ok(())
}

#[tokio::test]
async fn initialize_info_uses_browseros_neo_identity_and_prompt() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    let info = service.get_info();
    assert_eq!(info.server_info.name, SERVER_NAME);
    assert_eq!(info.server_info.version, VERSION);
    assert_eq!(info.server_info.title.as_deref(), Some(SERVER_TITLE));
    let instructions = info.instructions.unwrap_or_default();
    assert!(instructions.contains("The run description is the manual"));
    assert!(instructions.contains("page.tabId"));
    Ok(())
}

#[tokio::test]
async fn instructions_and_run_description_follow_grouping_policy() -> anyhow::Result<()> {
    use crate::config::{Behavior, TabGrouping};
    for tab_grouping in [TabGrouping::Automatic, TabGrouping::Explicit] {
        let call = crate::api::mcp::test_support::tool_call_with_behavior(
            "run",
            json!({}),
            Behavior {
                tab_grouping,
                ..Behavior::default()
            },
        )
        .await?;
        let service = ClawMcpService::new(call.state);
        let instructions = service.get_info().instructions.unwrap_or_default();
        assert!(instructions.contains("page.tabId"));
        assert_eq!(
            instructions.contains("Tabs are grouped as"),
            tab_grouping.is_automatic()
        );
        for tool in service.listed_tools(true) {
            assert!(tool.input_schema["properties"].get("taskName").is_none());
            assert_eq!(
                tool.description
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Tabs are grouped as <client>/<name>"),
                tab_grouping.is_automatic()
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn desktop_surface_never_advertises_task_name() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    for tool in service.listed_tools(true) {
        let schema = Value::Object(tool.input_schema.as_ref().clone());
        assert_eq!(schema["properties"]["taskName"], Value::Null);
        let agent_name = schema["properties"][AGENT_NAME_ARG]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            agent_name.contains("Name your task with neo.createTask(name) in run."),
            "{agent_name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn desktop_lists_only_run_and_describes_available_methods() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let mut state = call.state;
    for worker in [None, Some("http://127.0.0.1:9/".parse()?)] {
        state.decisions = Arc::new(crate::services::decisions::Decisions::new(worker.clone()));
        let service = ClawMcpService::new(state.clone());
        for fast in [false, true] {
            state.ultrafast.set(fast);
            for help in [HumanHelp::Off, HumanHelp::On] {
                state.agent_settings.set_human_help(help).await?;
                for modern in [false, true] {
                    let tools = service.listed_tools(modern);
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0].name, "run");
                    let description = tools[0].description.as_deref().unwrap_or_default();
                    assert_eq!(
                        service.get_tool("run").and_then(|tool| tool.description),
                        tools[0].description
                    );
                    for (tool, method, offered) in [
                        (REQUEST_HELP_TOOL_NAME, "neo.requestHelp", help.is_enabled()),
                        (AWAIT_HELP_TOOL_NAME, "neo.awaitHelp", help.is_enabled()),
                        (PURSUE_TOOL_NAME, "neo.pursue", fast && worker.is_some()),
                        (SAVE_SKILL_TOOL_NAME, "neo.saveSkill", true),
                        (MARK_SKILL_RUN_TOOL_NAME, "neo.markSkillRun", true),
                        (RUN_SKILL_TOOL_NAME, "neo.runSkill", fast),
                    ] {
                        assert!(service.get_tool(tool).is_none());
                        // An offered method has one line of its own. Another listed method's
                        // line may name it, but nothing names a method that is not offered.
                        let own_line = format!("\n- {method}(");
                        assert_eq!(
                            description.matches(&own_line).count(),
                            usize::from(offered),
                            "{method}"
                        );
                        assert_eq!(description.contains(method), offered, "{method}");
                    }
                }
            }
        }
    }
    let service = ClawMcpService::new(state);
    for name in surface::removed_tools() {
        assert!(
            service.get_tool(name).is_none(),
            "{name} leaked through lookup"
        );
    }
    Ok(())
}

#[tokio::test]
async fn desktop_host_descriptions_do_not_teach_removed_tools() -> anyhow::Result<()> {
    fn descriptions(value: &Value, texts: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    if key == "description"
                        && let Some(text) = value.as_str()
                    {
                        texts.push(text.to_owned());
                    } else {
                        descriptions(value, texts);
                    }
                }
            }
            Value::Array(values) => {
                for value in values {
                    descriptions(value, texts);
                }
            }
            _ => {}
        }
    }
    let call = desktop_playwright_call("run", json!({})).await?;
    let mut state = call.state;
    state.ultrafast.set(true);
    state.decisions = Arc::new(crate::services::decisions::Decisions::new(Some(
        "http://127.0.0.1:9/".parse()?,
    )));
    let service = ClawMcpService::new(state);
    let mut texts = vec![service.state.neo.tool_snapshot().description];
    for modern in [false, true] {
        for tool in service.listed_tools(modern) {
            let mut input = Value::Object(tool.input_schema.as_ref().clone());
            if tool.name == "run" {
                // SDK fields and prose are upstream-owned. Only host decorators
                // belong to this policy's wording contract.
                if let Some(Value::Object(properties)) = input.get_mut("properties") {
                    properties.remove("code");
                    properties.remove("timeout");
                }
            }
            texts.push(tool.description.unwrap_or_default().into_owned());
            descriptions(&input, &mut texts);
            if let Some(schema) = tool.output_schema {
                descriptions(&Value::Object(schema.as_ref().clone()), &mut texts);
            }
        }
    }
    for text in texts {
        assert_eq!(surface::removed_tool_reference(&text), None, "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn internal_name_session_schema_and_annotations_remain_available() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    assert!(service.get_tool(NAME_SESSION_TOOL_NAME).is_none());
    let method = crate::services::neo::methods::by_name("neo.describeTask")
        .ok_or_else(|| anyhow::anyhow!("missing neo.describeTask"))?;
    assert_eq!(method.tool, NAME_SESSION_TOOL_NAME);
    assert!(method.writes && method.gate.is_none());
    assert!(method.description.starts_with("({ category?, summary? })"));
    let run = service
        .get_tool("run")
        .ok_or_else(|| anyhow::anyhow!("missing run"))?;
    assert!(
        run.description
            .as_deref()
            .unwrap_or_default()
            .contains(method.description)
    );
    Ok(())
}

#[tokio::test]
async fn internal_save_skill_keeps_its_annotations() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    assert!(service.get_tool(SAVE_SKILL_TOOL_NAME).is_none());
    let method = crate::services::neo::methods::by_name("neo.saveSkill")
        .ok_or_else(|| anyhow::anyhow!("missing neo.saveSkill"))?;
    assert_eq!(method.tool, SAVE_SKILL_TOOL_NAME);
    assert!(method.writes && method.gate.is_none());
    assert!(
        method
            .description
            .starts_with("({ name, description, steps?, learnedNotes?, site? })")
    );
    let run = service
        .get_tool("run")
        .ok_or_else(|| anyhow::anyhow!("missing run"))?;
    assert!(
        run.description
            .as_deref()
            .unwrap_or_default()
            .contains(method.description)
    );
    Ok(())
}

#[tokio::test]
async fn internal_mark_skill_run_keeps_its_annotations() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state);
    assert!(service.get_tool(MARK_SKILL_RUN_TOOL_NAME).is_none());
    let method = crate::services::neo::methods::by_name("neo.markSkillRun")
        .ok_or_else(|| anyhow::anyhow!("missing neo.markSkillRun"))?;
    assert_eq!(method.tool, MARK_SKILL_RUN_TOOL_NAME);
    assert!(method.writes && method.gate.is_none());
    assert!(method.description.starts_with("({ name })"));
    let run = service
        .get_tool("run")
        .ok_or_else(|| anyhow::anyhow!("missing run"))?;
    assert!(
        run.description
            .as_deref()
            .unwrap_or_default()
            .contains(method.description)
    );
    Ok(())
}

#[tokio::test]
async fn run_skill_and_flow_fields_follow_the_ultrafast_switch() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let service = ClawMcpService::new(call.state.clone());
    let offered = |service: &ClawMcpService| {
        let names = tool_names(service, false);
        let save = service
            .get_tool(SAVE_SKILL_TOOL_NAME)
            .map(|tool| tool.input_schema["properties"].get("flow").is_some());
        (
            names.contains(&RUN_SKILL_TOOL_NAME.to_string()),
            service.get_tool(RUN_SKILL_TOOL_NAME).is_some(),
            save,
        )
    };

    assert_eq!(offered(&service), (false, false, None));
    call.state.ultrafast.set(true);
    assert_eq!(offered(&service), (false, false, None));
    Ok(())
}

#[tokio::test]
async fn pursue_and_its_guidance_follow_the_ultrafast_switch() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let mut state = call.state.clone();
    state.decisions = Arc::new(crate::services::decisions::Decisions::new(Some(
        "http://127.0.0.1:9/".parse()?,
    )));
    let service = ClawMcpService::new(state.clone());
    let check = |service: &ClawMcpService, expected: bool| -> anyhow::Result<()> {
        let tools = service.listed_tools(false);
        assert_eq!(tools.len(), 1);
        assert!(service.get_tool(PURSUE_TOOL_NAME).is_none());
        let run = tools
            .iter()
            .find(|tool| tool.name == "run")
            .ok_or_else(|| anyhow::anyhow!("run missing"))?;
        let description = run.description.as_deref().unwrap_or_default();
        let sdk = service.state.neo.tool_snapshot();
        assert!(description.starts_with(&sdk.description));
        assert_eq!(description.contains("neo.pursue"), expected);
        let instructions = service.get_info().instructions.unwrap_or_default();
        assert_eq!(instructions.contains("neo.pursue"), expected);
        Ok(())
    };
    check(&service, false)?;
    state.ultrafast.set(true);
    check(&service, true)?;
    state.ultrafast.set(false);
    check(&service, false)?;
    state.decisions = Arc::new(crate::services::decisions::Decisions::new(None));
    state.ultrafast.set(true);
    check(&ClawMcpService::new(state), false)?;
    Ok(())
}

/// The tools, descriptions and instructions an agent without pursue sees stay as they were
/// before pursue steering: off the plan, and on it without a decisions worker.
#[tokio::test]
async fn tools_without_pursue_stay_as_they_were() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let mut state = call.state.clone();
    let surface = |service: &ClawMcpService| -> anyhow::Result<String> {
        let mut text = String::new();
        for tool in service.listed_tools(false) {
            text.push_str(&format!(
                "## {}\n{}\n{}\n\n",
                tool.name,
                tool.description.as_deref().unwrap_or_default(),
                serde_json::to_string(&tool.input_schema)?
            ));
        }
        let instructions = service.get_info().instructions.unwrap_or_default();
        Ok(format!("{text}=== instructions\n{instructions}\n"))
    };

    state.decisions = Arc::new(crate::services::decisions::Decisions::new(Some(
        "http://127.0.0.1:9/".parse()?,
    )));
    let free = ClawMcpService::new(state.clone());
    assert!(free.get_tool(PURSUE_TOOL_NAME).is_none());
    crate::free_path::assert_unchanged("playwright-tools.txt", &surface(&free)?)
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    state.decisions = Arc::new(crate::services::decisions::Decisions::new(None));
    state.ultrafast.set(true);
    let without_worker = ClawMcpService::new(state);
    assert!(without_worker.get_tool(PURSUE_TOOL_NAME).is_none());
    crate::free_path::assert_unchanged(
        "playwright-tools-ultrafast-without-pursue.txt",
        &surface(&without_worker)?,
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

mod write_flows;
