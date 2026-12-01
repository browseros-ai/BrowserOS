//! Playwright flows through the SDK: what the host forwards for each mode, and how the SDK's
//! reply turns into an outcome. The SDK is a fake MCP endpoint that answers what a flow script
//! returns in each mode.

use super::*;
use crate::{
    api::mcp::test_support,
    config::Behavior,
    services::{
        flow::{new_row, store::FlowStep},
        neo::NeoEngine,
        skills::{CreateSkill, SkillOrigin},
    },
};
use tokio::sync::mpsc;

const SKILL: &str = "neo-shop-search";

/// One forwarded run: the tool arguments and the host's run metadata.
struct Forwarded {
    args: Value,
    meta: Value,
}

/// A fake SDK answering by the composed flow's mode; `fail` makes every run an SDK error.
async fn fake_sdk(fail: bool) -> anyhow::Result<(u16, mpsc::UnboundedReceiver<Forwarded>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (sent, received) = mpsc::unbounded_channel();
    let app = axum::Router::new().route(
        "/mcp",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let sent = sent.clone();
            async move {
                let args = body["params"]["arguments"].clone();
                let code = args["code"].as_str().unwrap_or_default().to_string();
                // The host also sends its own tab census through run; only flows are recorded.
                if compose::is_flow_script(&code) {
                    let _ = sent.send(Forwarded {
                        args,
                        meta: body["params"]["_meta"]["com.browseros.neo/run"].clone(),
                    });
                }
                let value = if code.contains(r#""mode":"parse""#) {
                    json!({ "status": "parsed", "steps": 2 })
                } else {
                    json!({ "status": "done", "output": { "price": "$4" }, "done": [{ "n": 1 }, { "n": 2 }], "durationMs": 30 })
                };
                let (structured, is_error, status) = if fail {
                    (json!({ "error": { "message": "the engine lost the browser" } }), true, "error")
                } else {
                    (json!({ "value": value }), false, "ok")
                };
                axum::Json(json!({
                    "jsonrpc": "2.0", "id": body["id"], "result": {
                        "content": [{ "type": "text", "text": "reply" }],
                        "structuredContent": structured, "isError": is_error,
                        "_meta": { "com.browseros.neo/run": {
                            "id": "fake-run", "status": status, "effects": "none", "tasks": []
                        }}
                    }
                }))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((port, received))
}

struct Setup {
    service: ClawMcpService,
    started: StartedSession,
    forwarded: mpsc::UnboundedReceiver<Forwarded>,
}

fn playwright_flow() -> FlowDoc {
    FlowDoc {
        meta: store::FlowMeta {
            name: SKILL.to_string(),
            flow_version: 1,
            engine: Engine::Playwright,
            effects: Effects::Read,
            hosts: vec!["shop.test".to_string()],
            inputs: [("query".to_string(), "string".to_string())].into(),
            output: [("price".to_string(), "string".to_string())].into(),
            examples: ["soap", "tea", "milk"]
                .iter()
                .enumerate()
                .map(|(index, query)| store::Example {
                    input: json!({ "query": query })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    source: if index == 0 { "original" } else { "agent" }.to_string(),
                    expect: "done".to_string(),
                })
                .collect(),
            source_session: None,
            prose_hash: None,
        },
        steps: vec![
            FlowStep {
                n: 1,
                commit: false,
                src: "async ({ context, inputs, state }) => { state.page = await context.newPage(); await state.page.goto(`https://shop.test/s?q=${inputs.query}`) }".to_string(),
            },
            FlowStep {
                n: 2,
                commit: false,
                src: "async ({ state }) => ({ price: await state.page.getByTestId('price').innerText() })".to_string(),
            },
        ],
    }
}

async fn setup(playwright: bool, fail: bool) -> anyhow::Result<Setup> {
    let (port, forwarded) = fake_sdk(fail).await?;
    setup_on(port, forwarded, playwright).await
}

async fn setup_on(
    port: u16,
    forwarded: mpsc::UnboundedReceiver<Forwarded>,
    playwright: bool,
) -> anyhow::Result<Setup> {
    let mut call = test_support::tool_call_with_behavior(
        "tabs",
        json!({}),
        crate::config::ServerMode::Desktop,
        Behavior {
            playwright_run: playwright,
            ..Behavior::default()
        },
    )
    .await?;
    call.state.neo = NeoEngine::for_test_endpoint(port)?;
    let session = call
        .identity
        .as_ref()
        .map(|identity| identity.session.clone())
        .ok_or_else(|| anyhow::anyhow!("session missing"))?;
    let state = call.state.clone();
    state.ultrafast.set(true);
    state
        .skills
        .create(CreateSkill {
            name: SKILL.to_string(),
            description: "Look up a price".to_string(),
            site: Some("shop.test".to_string()),
            steps: vec![
                "Search the shop.".to_string(),
                "Read the price.".to_string(),
            ],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    store::write(&state.skills.skill_dir(SKILL), &playwright_flow())?;
    let mut row = new_row(SKILL, FlowStatus::Verified);
    row.effects = Some("read".to_string());
    row.flow_version = 1;
    state.skills.put_flow_row(row).await?;
    Ok(Setup {
        service: ClawMcpService::new(state),
        started: StartedSession {
            session,
            agent_label: "Claude Code".to_string(),
        },
        forwarded,
    })
}

#[tokio::test]
async fn run_skill_sends_a_playwright_flow_as_one_sdk_run_in_the_callers_task() -> anyhow::Result<()>
{
    let mut setup = setup(true, false).await?;
    let result = setup
        .service
        .call_run_skill(
            &setup.started,
            &json!({ "name": SKILL, "inputs": { "query": "soap" } }),
            CancellationToken::new(),
        )
        .await;
    let structured = result.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["status"], "done", "{structured}");
    assert_eq!(structured["output"], json!({ "price": "$4" }));
    let sent = setup
        .forwarded
        .recv()
        .await
        .ok_or_else(|| anyhow::anyhow!("nothing forwarded"))?;
    let code = sent.args["code"].as_str().unwrap_or_default();
    assert!(compose::is_flow_script(code));
    assert!(code.contains("__ultrafast.run({ page, context, browser, neo }, "));
    let policy = setup.service.state.config.behavior.run_policy;
    assert_eq!(
        sent.args["timeout"],
        json!(policy.wall_timeout().as_millis() as u64)
    );
    let task = setup
        .service
        .state
        .neo
        .current_task(setup.started.session.convo_id());
    assert_eq!(sent.meta["taskId"], task.as_str());
    assert!(sent.meta.get("access").is_none(), "{}", sent.meta);
    Ok(())
}

#[tokio::test]
async fn verification_parses_read_only_then_runs_every_example() -> anyhow::Result<()> {
    let mut setup = setup(true, false).await?;
    let exec =
        setup
            .service
            .flow_exec(&setup.started, Engine::Playwright, CancellationToken::new());
    let doc = playwright_flow();
    let labels = vec![
        "Search the shop.".to_string(),
        "Read the price.".to_string(),
    ];
    let pass = verify::verify(exec.as_ref(), &doc, &labels).await;
    assert!(pass.is_ok(), "{pass:?}");
    let parse = setup
        .forwarded
        .recv()
        .await
        .ok_or_else(|| anyhow::anyhow!("no parse run"))?;
    assert_eq!(parse.meta["access"], "read");
    let mut examples = 0;
    while let Ok(sent) = setup.forwarded.try_recv() {
        assert!(sent.meta.get("access").is_none(), "{}", sent.meta);
        examples += 1;
    }
    assert_eq!(examples, doc.meta.examples.len());
    Ok(())
}

#[tokio::test]
async fn sdk_errors_and_a_missing_engine_become_run_failures() -> anyhow::Result<()> {
    let failing = setup(true, true).await?;
    let exec = failing.service.flow_exec(
        &failing.started,
        Engine::Playwright,
        CancellationToken::new(),
    );
    let outcome = exec
        .exec(&playwright_flow(), &Map::new(), Mode::Live, None)
        .await;
    assert_eq!(
        outcome,
        Outcome::RunFailed("the engine lost the browser".to_string())
    );

    let catalog_only = setup(false, false).await?;
    let exec = catalog_only.service.flow_exec(
        &catalog_only.started,
        Engine::Playwright,
        CancellationToken::new(),
    );
    let outcome = exec
        .exec(&playwright_flow(), &Map::new(), Mode::Live, None)
        .await;
    assert_eq!(outcome, Outcome::RunFailed(ENGINE_MISMATCH.to_string()));
    Ok(())
}

/// One agent `run` through the Playwright path, as the agent's own call goes.
async fn agent_run(setup: &Setup, code: &str) -> CallToolResult {
    super::super::super::playwright::run::call(
        &setup.service.state,
        &setup.started,
        json!({ "code": code })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn sdk_runs_are_journaled_only_while_ultrafast_is_on_and_never_flows_or_secrets()
-> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let state = &setup.service.state;
    let dir = state.config.browserclaw_dir.clone();
    let session = setup.started.session.id().as_str().to_string();
    state.ultrafast.set(false);
    agent_run(&setup, "return await page.title()").await;
    assert!(run_journal::read(&dir, &session).is_empty());

    state.ultrafast.set(true);
    agent_run(&setup, "return await page.title()").await;
    agent_run(&setup, "/*__ultrafast__*/\nreturn 1").await;
    agent_run(
        &setup,
        "await page.getByLabel('Password').fill('hunter2-secret'); return 1",
    )
    .await;
    let kept = run_journal::read(&dir, &session);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].code, "return await page.title()");
    assert!(kept[0].ok);
    assert!(
        kept[0]
            .value
            .as_deref()
            .is_some_and(|value| value.contains("price"))
    );
    Ok(())
}

#[tokio::test]
async fn a_playwright_sessions_first_save_returns_a_brief_of_its_scripts() -> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    agent_run(
        &setup,
        "const page = await context.newPage(); await page.goto('https://shop.test/s?q=soap'); await page.getByRole('button', { name: 'Search' }).click()",
    )
    .await;
    let saved = setup
        .service
        .call_save_skill(
            &setup.started,
            &json!({
                "name": "shop-price",
                "description": "Look up a price",
                "steps": ["Search the shop.", "Read the price."]
            }),
            CancellationToken::new(),
        )
        .await;
    let structured = saved.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["ultrafast"], "pending", "{structured}");
    let brief = &structured["brief"];
    assert_eq!(brief["journal"], "ok", "{brief}");
    assert!(
        brief["runs"][0]["code"]
            .as_str()
            .is_some_and(|code| code.contains("context.newPage()")),
        "{brief}"
    );
    assert_eq!(brief["runs"][0]["tag"], "golden", "{brief}");
    assert!(
        brief["hints"]
            .to_string()
            .contains("reached https://shop.test/s?q=soap by URL"),
        "{brief}"
    );
    assert_eq!(brief["template"], brief::TEMPLATE_PLAYWRIGHT);
    Ok(())
}

#[tokio::test]
async fn a_flow_saved_beside_the_playwright_run_is_written_for_it() -> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let doc = playwright_flow();
    let flow: Vec<Value> = doc
        .steps
        .iter()
        .map(|step| json!({ "step": step.n, "fn": step.src }))
        .collect();
    let examples: Vec<Value> = doc
        .meta
        .examples
        .iter()
        .map(|example| Value::Object(example.input.clone()))
        .collect();
    let saved = setup
        .service
        .call_save_skill(
            &setup.started,
            &json!({
                "name": SKILL, "flow": flow, "effects": "read",
                "inputs": { "query": "string" }, "output": { "price": "string" },
                "examples": examples,
            }),
            CancellationToken::new(),
        )
        .await;
    let structured = saved.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["ultrafast"], "verified", "{structured}");
    let stored = store::read(&setup.service.state.skills.skill_dir(SKILL))?
        .ok_or_else(|| anyhow::anyhow!("no flow on disk"))?;
    assert_eq!(stored.meta.engine, Engine::Playwright);
    Ok(())
}

#[tokio::test]
async fn a_legacy_flow_is_repaired_whole_not_patched_on_the_playwright_surface()
-> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let mut legacy = playwright_flow();
    legacy.meta.engine = Engine::Catalog;
    store::write(&setup.service.state.skills.skill_dir(SKILL), &legacy)?;
    let patched = setup
        .service
        .call_save_skill(
            &setup.started,
            &json!({ "name": SKILL, "patch": [{ "step": 2, "fn": "async () => ({ price: '1' })" }] }),
            CancellationToken::new(),
        )
        .await;
    assert_eq!(patched.is_error, Some(true));
    let text = patched
        .content
        .first()
        .and_then(|block| block.as_text())
        .map(|text| text.text.clone())
        .unwrap_or_default();
    assert!(
        text.contains("send the whole flow written for the Playwright run"),
        "{text}"
    );
    let stored = store::read(&setup.service.state.skills.skill_dir(SKILL))?
        .ok_or_else(|| anyhow::anyhow!("no flow on disk"))?;
    assert_eq!(stored, legacy, "a refused patch leaves the flow as it was");
    Ok(())
}

/// run_skill end to end on a real Neo SDK server over its fake browser: the composed flow runs in
/// the SDK realm, in the caller's task, and its result comes back through the host.
#[test]
fn run_skill_runs_a_read_flow_on_a_real_sdk_server() -> anyhow::Result<()> {
    neo_server::App::runtime()?.block_on(async {
        let dir = tempfile::tempdir()?;
        let app = neo_server::App::start_with_fake_browser(
            neo_server::test_support::test_config(dir.path()),
            neo_server::test_support::FakeCdp::new(),
        )
        .await?;
        let port = app.local_addr()?.port();
        tokio::spawn(app.serve());
        let (_sent, unused) = mpsc::unbounded_channel();
        let setup = setup_on(port, unused, true).await?;
        let mut doc = playwright_flow();
        doc.meta.inputs = Default::default();
        doc.meta.output = Default::default();
        doc.steps[0].src =
            "async ({ context, state }) => { state.page = await context.newPage() }".to_string();
        doc.steps[1].src =
            "async ({ state }) => ({ tab: typeof state.page.tabId, task: state.page.taskId !== null })"
                .to_string();
        store::write(&setup.service.state.skills.skill_dir(SKILL), &doc)?;
        let mut last = Value::Null;
        for _ in 0..100 {
            let result = setup
                .service
                .call_run_skill(&setup.started, &json!({ "name": SKILL }), CancellationToken::new())
                .await;
            last = result.structured_content.clone().unwrap_or_default();
            if last["status"] == "done" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(last["status"], "done", "{last}");
        assert_eq!(last["output"], json!({ "tab": "number", "task": true }), "{last}");
        Ok(())
    })
}

#[tokio::test]
async fn a_playwright_flow_is_refused_where_the_playwright_run_is_not_served() -> anyhow::Result<()>
{
    let setup = setup(false, false).await?;
    let result = setup
        .service
        .call_run_skill(
            &setup.started,
            &json!({ "name": SKILL, "inputs": { "query": "soap" } }),
            CancellationToken::new(),
        )
        .await;
    let structured = result.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["status"], "refused", "{structured}");
    assert_eq!(structured["reason"], "engine_mismatch", "{structured}");
    Ok(())
}

/// The skill's flow written for the old run, as a legacy skill on disk has it.
fn catalog_flow() -> FlowDoc {
    let mut doc = playwright_flow();
    doc.meta.engine = Engine::Catalog;
    doc.steps[0].src = "async ({ browser, inputs, state }) => { state.page = await browser.open(`https://shop.test/s?q=${inputs.query}`) }".to_string();
    doc.steps[1].src =
        "async ({ state }) => ({ price: await state.page.read('[data-price]') })".to_string();
    doc
}

/// Sends the Playwright version of the skill's flow, as an agent answering a port brief does.
async fn send_port(setup: &Setup) -> CallToolResult {
    let doc = playwright_flow();
    let flow: Vec<Value> = doc
        .steps
        .iter()
        .map(|step| json!({ "step": step.n, "fn": step.src }))
        .collect();
    let examples: Vec<Value> = doc
        .meta
        .examples
        .iter()
        .map(|example| Value::Object(example.input.clone()))
        .collect();
    setup
        .service
        .call_save_skill(
            &setup.started,
            &json!({
                "name": SKILL, "flow": flow, "effects": "read",
                "inputs": { "query": "string" }, "output": { "price": "string" },
                "examples": examples,
            }),
            CancellationToken::new(),
        )
        .await
}

#[tokio::test]
async fn a_finished_catalog_run_offers_a_port_once_until_it_is_due_again() -> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let legacy = catalog_flow();
    store::write(&setup.service.state.skills.skill_dir(SKILL), &legacy)?;
    let brief = setup
        .service
        .offer_port(SKILL, &legacy)
        .await
        .ok_or_else(|| anyhow::anyhow!("no port offered"))?;
    assert_eq!(brief["oldSteps"]["1"], legacy.steps[0].src);
    let row = setup.service.state.skills.flow_row(SKILL).await?;
    assert!(row.as_ref().and_then(|row| row.port_offered_at).is_some());
    assert!(
        setup.service.offer_port(SKILL, &legacy).await.is_none(),
        "just offered"
    );
    assert!(
        setup
            .service
            .offer_port(SKILL, &playwright_flow())
            .await
            .is_none(),
        "a Playwright flow has nothing to port"
    );
    let catalog_surface = self::setup(false, false).await?;
    assert!(
        catalog_surface
            .service
            .offer_port(SKILL, &legacy)
            .await
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_verified_port_replaces_the_flow_and_keeps_the_old_one() -> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let dir = setup.service.state.skills.skill_dir(SKILL);
    let legacy = catalog_flow();
    store::write(&dir, &legacy)?;
    let saved = send_port(&setup).await;
    let structured = saved.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["ported"], true, "{structured}");
    assert_eq!(
        store::read(&dir)?.map(|doc| doc.meta.engine),
        Some(Engine::Playwright)
    );
    assert_eq!(store::read_backup(&dir)?, Some(legacy));
    let row = setup
        .service
        .state
        .skills
        .flow_row(SKILL)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no row"))?;
    assert!(row.ported_at.is_some());
    assert_eq!(row.status, "verified");
    Ok(())
}

#[tokio::test]
async fn a_failed_port_leaves_the_old_flow_exactly_as_it_was() -> anyhow::Result<()> {
    let setup = setup(true, true).await?;
    let dir = setup.service.state.skills.skill_dir(SKILL);
    store::write(&dir, &catalog_flow())?;
    let before = std::fs::read(store::flow_path(&dir))?;
    let row_before = setup.service.state.skills.flow_row(SKILL).await?;
    let saved = send_port(&setup).await;
    let structured = saved.structured_content.clone().unwrap_or_default();
    assert_eq!(structured["ultrafast"], "port_failed", "{structured}");
    assert_eq!(std::fs::read(store::flow_path(&dir))?, before);
    assert!(store::read_backup(&dir)?.is_none());
    let row = setup
        .service
        .state
        .skills
        .flow_row(SKILL)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no row"))?;
    let row_before = row_before.ok_or_else(|| anyhow::anyhow!("no row before"))?;
    assert_eq!(row.status, "verified");
    assert_eq!(row.attempts, row_before.attempts);
    assert_eq!(row.port_attempts, 1);
    Ok(())
}

#[tokio::test]
async fn a_port_that_breaks_in_its_first_runs_gives_the_old_flow_back() -> anyhow::Result<()> {
    let setup = setup(true, false).await?;
    let dir = setup.service.state.skills.skill_dir(SKILL);
    store::write(&dir, &catalog_flow())?;
    let original = std::fs::read(store::flow_path(&dir))?;
    send_port(&setup).await;
    let ported = store::read(&dir)?.ok_or_else(|| anyhow::anyhow!("no flow"))?;
    for _ in 0..lifecycle::BREAK_AFTER {
        setup
            .service
            .apply_event(SKILL, Event::Handover(Cause::SiteChanged), Some(&ported))
            .await;
    }
    assert_eq!(std::fs::read(store::flow_path(&dir))?, original);
    assert!(store::read_backup(&dir)?.is_none());
    let row = setup
        .service
        .state
        .skills
        .flow_row(SKILL)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no row"))?;
    assert_eq!(row.status, "verified");
    assert_eq!(row.port_attempts, 1);
    assert!(row.ported_at.is_none());
    Ok(())
}

#[test]
fn a_ported_write_flow_asks_the_user_once_more() {
    let labels = vec![
        "Search the shop.".to_string(),
        "Add it to the cart.".to_string(),
    ];
    let mut legacy = catalog_flow();
    legacy.meta.effects = Effects::Write;
    legacy.steps[1].commit = true;
    legacy.steps[1].src = "async ({ state }) => { await state.page.click(state.ref) }".to_string();
    let mut ported = playwright_flow();
    ported.meta.effects = Effects::Write;
    ported.steps[1].commit = true;
    ported.steps[1].src =
        "async ({ state }) => { await state.page.getByRole('button', { name: 'Add to cart' }).click() }"
            .to_string();
    let mut row = new_row(SKILL, FlowStatus::Verified);
    row.write_approved = true;
    row.approved_commit = consent::commit_fingerprint(&legacy, &labels);
    assert_eq!(
        consent::decision(Some(&row), &legacy, &labels),
        consent::Decision::WithoutAgent
    );
    assert_eq!(
        consent::decision(Some(&row), &ported, &labels),
        consent::Decision::Undecided
    );
    assert!(consent::is_reask(Some(&row), &ported, &labels));
}
