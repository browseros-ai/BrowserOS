//! MCP session behaviour through desktop run scripts and the cockpit's HTTP routes.

// This suite uses a single profile, so it needs only part of the CDP fixture.
#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;
#[path = "support/fake_decisions.rs"]
mod fake_decisions;
#[path = "playwright/tabs_focus.rs"]
mod tabs_focus;

use claw_server::{db::run_error_budget::utc_day, ids::SessionId, services::sessions::Session};
use desktop::{DesktopHarness, DesktopOptions, World, normal_window, parse_mcp_body, profile, tab};
use fake_decisions::FakeDecisions;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn world() -> World {
    World::new(
        vec![profile("home", "Home", "Default", true)],
        vec![normal_window(10, "home", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("home"),
            Some("Default"),
            "https://home.synthetic.test/",
        )],
    )
}

async fn live_session(harness: &DesktopHarness, id: &str) -> anyhow::Result<Arc<Session>> {
    harness
        .state
        .sessions
        .lookup(&SessionId::new(id))
        .await
        .ok_or_else(|| anyhow::anyhow!("session {id} is not live"))
}

async fn run(harness: &DesktopHarness, session: &str, code: &str) -> anyhow::Result<Value> {
    let result = harness.run(session, code).await?;
    assert_eq!(result["isError"], false, "{result}");
    Ok(DesktopHarness::run_json(&result))
}

/// A stateless client has only the handle in the result to carry into the next call.
async fn stateless_run(
    harness: &DesktopHarness,
    code: &str,
    session: Option<&str>,
) -> anyhow::Result<(String, Value)> {
    let mut args = json!({"code": code});
    if let Some(session) = session {
        args["session"] = json!(session);
    }
    let response = harness
        .http
        .post(&harness.base_url)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "run")
        .json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "run", "arguments": args, "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {"name": "claude-code", "version": "1.0"}
            }}
        }))
        .send()
        .await?
        .error_for_status()?;
    assert!(!response.headers().contains_key("mcp-session-id"));
    let body = parse_mcp_body(&response.text().await?)?;
    let result = &body["result"];
    assert_eq!(result["isError"], false, "{body}");
    let handle = result["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing session handle: {body}"))?;
    assert_eq!(handle.len(), 8);
    assert!(
        result["content"]
            .to_string()
            .contains(&format!("[browseros-neo session: {handle}")),
        "{body}"
    );
    Ok((handle.to_owned(), DesktopHarness::run_json(result)))
}

fn api(harness: &DesktopHarness, path: &str) -> anyhow::Result<url::Url> {
    Ok(url::Url::parse(&harness.base_url)?.join(path)?)
}

async fn assert_listed_name(
    harness: &DesktopHarness,
    session: &str,
    expected: &str,
) -> anyhow::Result<()> {
    for path in ["/api/v1/sessions", "/api/v1/sessions?status=live"] {
        let body: Value = harness
            .http
            .get(api(harness, path)?)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let row = body["items"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["sessionId"] == session))
            .ok_or_else(|| anyhow::anyhow!("{path} does not list {session}: {body}"))?;
        assert_eq!(row["name"], expected, "{path}: {row}");
    }
    Ok(())
}

const OPEN_NAMED_TAB: &str = "
    const task = await neo.createTask('Daily headlines');
    return (await task.newPage()).tabId;
";
const NAME_TASK: &str = "return (await neo.createTask('Daily headlines')).id;";

#[tokio::test]
async fn an_unnamed_live_session_lists_its_task_title() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    // Naming a different task without passing its handle must not label the next call.
    let (named, _) = stateless_run(&harness, NAME_TASK, None).await?;
    let (id, _) = stateless_run(&harness, "return 1", None).await?;
    assert_ne!(named, id);
    let session = live_session(&harness, &id).await?;
    harness.state.audit_worker.flush_session(&id).await?;
    let title = harness
        .state
        .audit_log
        .get_task_summary(&id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing task"))?
        .title;
    assert_ne!(title, session.generated_label());
    assert_ne!(title, "daily-headlines");
    assert_listed_name(&harness, &id, &title).await?;
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_named_live_session_lists_the_agents_name() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let (id, _) = stateless_run(&harness, NAME_TASK, None).await?;
    assert_eq!(
        stateless_run(&harness, "return 1", Some(&id)).await?,
        (id.clone(), json!(1))
    );
    harness.state.audit_worker.flush_session(&id).await?;
    assert_listed_name(&harness, &id, "daily-headlines").await?;
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_quiet_task_completes_and_its_next_call_continues_it() -> anyhow::Result<()> {
    let harness = DesktopHarness::start_configured(
        world(),
        false,
        DesktopOptions {
            session_complete_idle: Duration::from_millis(200),
            ..Default::default()
        },
    )
    .await?;
    let transport = harness.connect("Codex").await?;
    let opened = run(&harness, &transport, OPEN_NAMED_TAB).await?;
    let group = group_for_tab(&harness, &opened).await?;
    let first = live_session(&harness, &transport).await?;
    assert_eq!(first.label().await, "daily-headlines");

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(harness.state.sessions.sweep_idle().await?, 1);
    assert!(!harness.state.sessions.contains(first.id()).await);
    // The next call supplies no name. Only the completed task can supply the label and group.
    let pages = run(
        &harness,
        &transport,
        "return context.pages().map(p => p.tabId);",
    )
    .await?;
    assert!(
        pages
            .as_array()
            .is_some_and(|pages| pages.contains(&opened)),
        "{pages}"
    );
    let id = harness
        .state
        .sessions
        .replacement_of(first.id())
        .await
        .ok_or_else(|| anyhow::anyhow!("the next call minted no successor"))?;
    let successor = live_session(&harness, id.as_str()).await?;
    assert_ne!(successor.convo_id(), first.convo_id());
    assert_eq!(successor.label().await, "daily-headlines");
    let ownership = harness.state.sessions.ownership();
    assert_eq!(
        ownership.tab_group_ref(successor.convo_id()).await,
        Some(group)
    );
    assert_eq!(ownership.group(first.convo_id()).await, None);
    harness.shutdown().await;
    Ok(())
}

/// The SDK places each new page asynchronously. Check native group membership
/// after placement, including calls that echo the original, now stale handle.
async fn open_grouped_page(
    harness: &DesktopHarness,
    handle: Option<&str>,
) -> anyhow::Result<(String, String)> {
    let (id, opened) = stateless_run(harness, OPEN_NAMED_TAB, handle).await?;
    let group = group_for_tab(harness, &opened).await?;
    Ok((id, group))
}

async fn group_for_tab(harness: &DesktopHarness, opened: &Value) -> anyhow::Result<String> {
    let tab = opened
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("no tab: {opened}"))?;
    let group = harness
        .cdp
        .wait_for_group_with_tab(tab)
        .await
        .ok_or_else(|| anyhow::anyhow!("tab {tab} has no group"))?;
    Ok(group.group_id)
}

#[tokio::test]
async fn same_named_tasks_keep_separate_groups_across_two_pauses() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let (original, group) = open_grouped_page(&harness, None).await?;
    let mut current = original.clone();
    for _ in 0..2 {
        let done = SessionId::new(&current);
        assert!(
            harness
                .state
                .sessions
                .remove(&done, "closed", Some("completed"))
                .await?
        );
        let (_, other_group) = open_grouped_page(&harness, None).await?;
        assert_ne!(other_group, group);
        assert_eq!(harness.state.sessions.replacement_of(&done).await, None);
        let (next, resumed_group) = open_grouped_page(&harness, Some(&original)).await?;
        assert_ne!(next, current);
        assert_eq!(resumed_group, group);
        current = next;
    }
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn cockpit_stop_cancels_an_in_flight_run() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let session = harness.connect("Codex").await?;
    // Hold the SDK's profile read so the stop races neither admission nor a completed run.
    let (entered, release) = harness.cdp.hold_next("Browser.getProfiles");
    let script = harness.run(&session, "return (await context.newPage()).tabId;");
    let stop = async {
        entered.notified().await;
        let url = api(&harness, &format!("/api/v1/sessions/{session}/cancel"))?;
        let body: Value = harness
            .http
            .post(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(body["status"], "cancelled");
        assert_eq!(body["cancelledDispatches"], 1);
        anyhow::Ok(())
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(script, stop)
    })
    .await??;
    release.notify_one();
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(
        result["content"][0]["text"],
        "Operation cancelled by the User"
    );
    assert!(harness.cdp.calls("Browser.createTab").is_empty());

    let dispatches = harness
        .state
        .audit_log
        .list_dispatches(Default::default())
        .await?;
    let meta = dispatches
        .rows
        .iter()
        .find(|row| row.tool_name == "run")
        .and_then(|row| row.result_meta.as_deref())
        .ok_or_else(|| anyhow::anyhow!("missing run cancellation audit"))?;
    let meta: Value = serde_json::from_str(meta)?;
    assert_eq!(meta["cancelled"], true);
    assert_eq!(meta["cancellationKind"], "cockpit.operator-cancelled");
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn turning_human_help_off_over_http_refuses_a_script_request() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    harness
        .http
        .put(api(&harness, "/api/v1/settings/agent")?)
        .json(&json!({"humanHelpEnabled":false}))
        .send()
        .await?
        .error_for_status()?;
    let session = harness.connect("Codex").await?;
    let reply = harness
        .run(
            &session,
            r#"
            const page = await context.newPage();
            return await neo.requestHelp({ page, reason: 'Choose a sample' });
            "#,
        )
        .await?;
    assert_eq!(reply["isError"], true, "{reply}");
    assert!(
        reply["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("turned off")),
        "{reply}"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn mcp_tool_calls_are_counted_for_the_day() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let session = harness.connect("Codex").await?;
    let today = || -> anyhow::Result<String> {
        Ok(utc_day(i64::try_from(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
        )?))
    };
    let started = today()?;
    for (code, error) in [
        ("return 1", false),
        ("return 2", false),
        ("throw Error('synthetic')", true),
    ] {
        let result = harness.run(&session, code).await?;
        assert_eq!(result["isError"], error, "{result}");
    }
    // Count both days if the calls straddle UTC midnight.
    let mut days = vec![started, today()?];
    days.dedup();
    let (mut calls, mut errors) = (0, 0);
    for day in days {
        for count in harness.state.tool_calls_daily.counts(&day).await? {
            assert_eq!(count.tool_name, "run");
            calls += count.calls;
            errors += count.error_calls;
        }
    }
    assert_eq!((calls, errors), (3, 1));
    harness.shutdown().await;
    Ok(())
}

// Model an offer the client saw before the plan lapsed. The fixture's discovery
// flag is independent of billing. The real plan check must still refuse to start.
async fn pursue_fixture() -> anyhow::Result<(DesktopHarness, FakeDecisions)> {
    let worker = FakeDecisions::start().await?;
    let harness = DesktopHarness::start_configured(
        world(),
        true,
        DesktopOptions {
            decisions_url: Some(worker.url()?),
            ..Default::default()
        },
    )
    .await?;
    Ok((harness, worker))
}

const PURSUE: &str = "
    const page = await context.newPage();
    return await neo.pursue({ page, goal: 'Open the synthetic timetable' });
";

async fn pursue(harness: &DesktopHarness, session: &str) -> anyhow::Result<Value> {
    let reply = run(harness, session, PURSUE).await?;
    assert_eq!(reply["outcome"], "handed_back", "{reply}");
    assert_eq!(reply["continueWith"], "run");
    assert_eq!(reply["decisions"], 0);
    Ok(reply)
}

#[tokio::test]
async fn a_lapsed_plan_hands_back_to_run_without_asking_the_worker() -> anyhow::Result<()> {
    let (harness, worker) = pursue_fixture().await?;
    let session = harness.connect("Codex").await?;
    let reply = pursue(&harness, &session).await?;
    assert_eq!(reply["status"], "not_started");
    assert!(
        reply["said"]
            .as_str()
            .is_some_and(|s| s.contains("not on this plan")),
        "{reply}"
    );
    // Once discovery catches up, cached scripts are stopped one step earlier,
    // at the host method gate. They still receive the same recovery advice.
    harness.state.ultrafast.set(false);
    let gated = harness.run(&session, PURSUE).await?;
    assert_eq!(gated["isError"], true, "{gated}");
    let text = gated["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("not on this plan") && text.contains("Carry on with run"),
        "{gated}"
    );
    assert!(worker.requests().is_empty());
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn once_pursue_has_handed_a_task_back_it_does_not_take_it_again() -> anyhow::Result<()> {
    let (harness, worker) = pursue_fixture().await?;
    let session = harness.connect("Codex").await?;
    let other = harness.connect("Codex").await?;
    run(&harness, &session, NAME_TASK).await?;
    live_session(&harness, &session)
        .await?
        .mark_pursue_handed_back();
    let locked = pursue(&harness, &session).await?;
    assert_eq!(locked["status"], "already_handed_back");
    assert_eq!(pursue(&harness, &other).await?["status"], "not_started");
    assert!(worker.requests().is_empty());
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn naming_a_new_task_offers_pursue_again() -> anyhow::Result<()> {
    let (harness, worker) = pursue_fixture().await?;
    let session = harness.connect("Codex").await?;
    run(&harness, &session, NAME_TASK).await?;
    let task = live_session(&harness, &session).await?;
    task.mark_pursue_handed_back();
    assert_eq!(
        pursue(&harness, &session).await?["status"],
        "already_handed_back"
    );

    run(
        &harness,
        &session,
        "return (await neo.createTask('Timetable search')).id;",
    )
    .await?;
    assert!(!task.pursue_handed_back());
    // Fresh task reaches the plan check again, without making a decision request.
    assert_eq!(pursue(&harness, &session).await?["status"], "not_started");
    assert!(worker.requests().is_empty());
    harness.shutdown().await;
    Ok(())
}
