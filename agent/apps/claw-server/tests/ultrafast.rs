use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use claw_server::{
    AppState, build_router,
    config::Config,
    db::{
        audit_log::{RecordToolDispatchInput, bounded_args_json, result_meta},
        skills::RunMode,
    },
    ids::DispatchId,
    services::{
        flow::{self, FlowStatus},
        skills::{CreateSkill, Publish, SkillOrigin},
    },
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tempfile::TempDir;
use tower::ServiceExt;

struct TestApp {
    router: Router,
    _dir: TempDir,
    state: AppState,
}

async fn test_app() -> anyhow::Result<TestApp> {
    test_app_with(true).await
}

async fn test_app_with(ultrafast: bool) -> anyhow::Result<TestApp> {
    let dir = tempfile::tempdir()?;
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: dir.path().join("browserclaw"),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: Default::default(),
        behavior_ignored: Vec::new(),
    });
    let state = AppState::new_with_home(config, dir.path().join("home")).await?;
    state.ultrafast.set(ultrafast);
    Ok(TestApp {
        router: build_router(state.clone()),
        _dir: dir,
        state,
    })
}

async fn get(router: &Router, uri: &str) -> anyhow::Result<(StatusCode, Value)> {
    let request = Request::builder()
        .method("GET")
        .uri(uri)
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, value))
}

async fn create_skill(state: &AppState, name: &str) -> anyhow::Result<()> {
    state
        .skills
        .create(CreateSkill {
            name: name.to_string(),
            description: "Add a product to the shop cart".to_string(),
            site: None,
            steps: vec!["Open the search".to_string(), "Add it".to_string()],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    Ok(())
}

fn dispatch(session_id: &str) -> RecordToolDispatchInput {
    RecordToolDispatchInput {
        agent_id: "convo-run".to_string(),
        slug: "codex".to_string(),
        agent_label: "codex/shop".to_string(),
        session_id: session_id.to_string(),
        tool_name: "run".to_string(),
        page_id: None,
        tab_id: None,
        target_id: None,
        url: None,
        title: None,
        args_json: bounded_args_json(&json!({})),
        result_meta: result_meta(false, false, &json!({}), 0),
        duration_ms: 100,
        created_at: None,
        dispatch_id: DispatchId::new(),
        parent_dispatch_id: None,
        tool_input_token_estimate: 10,
        tool_output_token_estimate: 20,
        token_estimator_version: 1,
    }
}

async fn finished_session(state: &AppState, session: &str) -> anyhow::Result<()> {
    state
        .audit_log
        .record_session_start(session, "convo-run", "codex", "codex/shop", "codex", "1")
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch(session))
        .await?;
    state
        .audit_log
        .record_session_end(session, "closed", None)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_handed_back_run_keeps_its_mode_even_when_the_agent_marks_it_too() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    finished_session(state, "uf-sess").await?;

    state
        .skill_runs
        .mark_as(
            "uf-sess",
            "neo-shop-add",
            &RunMode::handed_back(2, "site_changed"),
        )
        .await?;
    // The agent finishing by hand marks the run as well; that must not erase the handover.
    state.skill_runs.mark("uf-sess", "neo-shop-add").await?;
    assert!(state.skill_runs.finalize("uf-sess").await?);

    let run = &state.skills.get("neo-shop-add").await?.runs[0];
    assert_eq!(run.mode, "handed_back");
    assert_eq!(run.handover_step, Some(2));
    assert_eq!(run.handover_cause.as_deref(), Some("site_changed"));

    let (status, runs) = get(&app.router, "/api/v1/skills/neo-shop-add/runs").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(runs["items"][0]["mode"], "handed_back");
    assert_eq!(runs["items"][0]["handoverStep"], 2);
    assert_eq!(runs["items"][0]["handoverCause"], "site_changed");
    Ok(())
}

#[tokio::test]
async fn a_plain_agent_run_is_recorded_as_agent() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    finished_session(state, "plain-sess").await?;
    state.skill_runs.mark("plain-sess", "neo-shop-add").await?;
    assert!(state.skill_runs.finalize("plain-sess").await?);
    let run = &state.skills.get("neo-shop-add").await?.runs[0];
    assert_eq!(run.mode, "agent");
    assert_eq!(run.handover_step, None);
    Ok(())
}

#[tokio::test]
async fn ultrafast_state_is_reported_on_skills() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;

    let (_, detail) = get(&app.router, "/api/v1/skills/neo-shop-add").await?;
    assert_eq!(detail["skill"]["ultrafast"]["status"], "none");

    let mut row = flow::new_row("neo-shop-add", FlowStatus::Verified);
    row.flow_version = 2;
    row.effects = Some("write".to_string());
    row.p50_ms = Some(1_200);
    state.skills.put_flow_row(row).await?;
    let (_, list) = get(&app.router, "/api/v1/skills").await?;
    let ultrafast = &list["items"][0]["ultrafast"];
    assert_eq!(ultrafast["status"], "verified");
    assert_eq!(ultrafast["flowVersion"], 2);
    assert_eq!(ultrafast["effects"], "write");
    assert_eq!(ultrafast["writeApproved"], flow::WRITES_ALLOWED_BY_DEFAULT);
    assert_eq!(ultrafast["p50Ms"], 1_200);

    state.skills.delete("neo-shop-add").await?;
    assert!(state.skills.flow_row("neo-shop-add").await?.is_none());
    Ok(())
}

async fn put(router: &Router, uri: &str, body: Value) -> anyhow::Result<(StatusCode, Value)> {
    let request = Request::builder()
        .method("PUT")
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn two_step_flow() -> flow::store::FlowDoc {
    use flow::store::{Effects, FlowDoc, FlowMeta, FlowStep};
    FlowDoc {
        meta: FlowMeta {
            dialect: flow::store::Dialect::Playwright,
            name: "neo-shop-add".to_string(),
            flow_version: 1,
            effects: Effects::Read,
            hosts: vec![],
            inputs: [("query".to_string(), "string".to_string())].into(),
            output: Default::default(),
            examples: vec![],
            source_session: None,
            prose_hash: None,
        },
        steps: (1..=2)
            .map(|n| FlowStep {
                n,
                confirm: false,
                commit: false,
                src: match n {
                    1 => "async ({ page, inputs }) => page.goto('https://shop.test/?q=' + inputs.query)",
                    _ => "async ({ page }) => page.title()",
                }.into(),
            })
            .collect(),
    }
}

#[tokio::test]
async fn editing_steps_keeps_run_it_fast_only_while_they_line_up() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    flow::store::write(&state.skills.skill_dir("neo-shop-add"), &two_step_flow())?;
    state
        .skills
        .put_flow_row(flow::new_row("neo-shop-add", FlowStatus::Verified))
        .await?;

    let (status, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "steps": ["Open the search", "Add the first match"], "learnedNotes": [] }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let body = detail["body"].as_str().unwrap_or_default();
    assert!(body.contains("## Run it fast"), "{body}");
    assert!(body.contains("1. Open the search"), "{body}");

    let (_, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "steps": ["Open", "Look", "Add"], "learnedNotes": [] }),
    )
    .await?;
    assert_eq!(detail["skill"]["ultrafast"]["status"], "off");
    let body = detail["body"].as_str().unwrap_or_default();
    assert!(!body.contains("Run it fast"), "{body}");
    assert!(
        body.contains("neo.markSkillRun") && body.contains("1. Open"),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn a_handover_example_lands_on_the_newest_flow() -> anyhow::Result<()> {
    let app = test_app().await?;
    let skills = &app.state.skills;
    create_skill(&app.state, "neo-shop-add").await?;
    // A run starts from version 1; a repair from another session saves version 2 meanwhile.
    let started_from = two_step_flow();
    flow::store::write(&skills.skill_dir("neo-shop-add"), &started_from)?;
    let mut repaired = started_from.clone();
    repaired.meta.flow_version = 2;
    repaired
        .patch_step(2, "async () => { return 'repaired' }")
        .map_err(anyhow::Error::msg)?;
    flow::store::write(&skills.skill_dir("neo-shop-add"), &repaired)?;

    let handover = |input: Value| flow::store::Example {
        input: input.as_object().cloned().unwrap_or_default(),
        source: "handover".to_string(),
        expect: "done".to_string(),
    };
    skills
        .add_flow_example("neo-shop-add", handover(json!({ "query": "dove soap" })))
        .await?;
    skills
        .add_flow_example("neo-shop-add", handover(json!({ "query": 7 })))
        .await?;

    let on_disk = flow::store::read(&skills.skill_dir("neo-shop-add"))?
        .ok_or_else(|| anyhow::anyhow!("the flow file is missing"))?;
    assert_eq!(on_disk.meta.flow_version, 2);
    assert!(on_disk.steps[1].src.contains("repaired"));
    assert_eq!(on_disk.meta.examples.len(), 1);
    assert_eq!(on_disk.meta.examples[0].input["query"], "dove soap");
    Ok(())
}

#[tokio::test]
async fn rewriting_a_step_switches_the_flow_off_even_when_the_count_holds() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    let verified_against = vec![
        "Open the search".to_string(),
        "Add the first match".to_string(),
    ];
    let mut doc = two_step_flow();
    doc.meta.prose_hash = Some(flow::prose::fingerprint(&verified_against));
    flow::store::write(&state.skills.skill_dir("neo-shop-add"), &doc)?;
    state
        .skills
        .put_flow_row(flow::new_row("neo-shop-add", FlowStatus::Verified))
        .await?;

    let (_, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "steps": verified_against, "learnedNotes": ["The grid fills late."] }),
    )
    .await?;
    assert_eq!(detail["skill"]["ultrafast"]["status"], "verified");
    assert!(
        detail["body"]
            .as_str()
            .unwrap_or_default()
            .contains("## Run it fast")
    );

    let (_, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "steps": ["Open the search", "Save the first match for later"], "learnedNotes": [] }),
    )
    .await?;
    assert_eq!(detail["skill"]["ultrafast"]["status"], "off");
    let body = detail["body"].as_str().unwrap_or_default();
    assert!(!body.contains("Run it fast"), "{body}");
    Ok(())
}

#[tokio::test]
async fn a_raw_edit_keeps_its_own_sections_when_run_it_fast_comes_back() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    flow::store::write(&state.skills.skill_dir("neo-shop-add"), &two_step_flow())?;
    state
        .skills
        .put_flow_row(flow::new_row("neo-shop-add", FlowStatus::Verified))
        .await?;

    let raw = "---\nname: neo-shop-add\ndescription: \"Add to cart\"\ntools: browseros-neo\n---\n\n## Steps\n1. Open the search\n2. Add the first match\n\n## Before you start\n- Sign in to the India store.\n";
    let (status, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "body": raw }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let body = detail["body"].as_str().unwrap_or_default();
    assert!(body.contains("## Run it fast"), "{body}");
    assert!(
        body.contains("## Before you start\n- Sign in to the India store.\n"),
        "{body}"
    );
    Ok(())
}

fn handover_example(query: &str) -> flow::store::Example {
    flow::store::Example {
        input: json!({ "query": query })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        source: "handover".to_string(),
        expect: "done".to_string(),
    }
}

#[tokio::test]
async fn a_flow_verified_against_edited_steps_is_not_saved() -> anyhow::Result<()> {
    let app = test_app().await?;
    let skills = &app.state.skills;
    create_skill(&app.state, "neo-shop-add").await?;
    let mut doc = two_step_flow();
    // Verification started from these steps; the skill now says "Open the search", "Add it".
    doc.meta.prose_hash = Some(flow::prose::fingerprint(&[
        "Open the search".to_string(),
        "Send it to a friend".to_string(),
    ]));
    let published = skills
        .publish_flow(
            "neo-shop-add",
            &mut doc,
            flow::new_row("neo-shop-add", FlowStatus::Verified),
            false,
        )
        .await?;
    assert_eq!(published, Publish::StepsChanged);
    assert!(flow::store::read(&skills.skill_dir("neo-shop-add"))?.is_none());
    assert!(skills.flow_row("neo-shop-add").await?.is_none());

    doc.meta.prose_hash = Some(flow::prose::fingerprint(&[
        "Open the search".to_string(),
        "Add it".to_string(),
    ]));
    let published = skills
        .publish_flow(
            "neo-shop-add",
            &mut doc,
            flow::new_row("neo-shop-add", FlowStatus::Verified),
            false,
        )
        .await?;
    assert_eq!(published, Publish::Saved);
    assert!(flow::store::read(&skills.skill_dir("neo-shop-add"))?.is_some());
    assert!(skills.flow_row("neo-shop-add").await?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_repair_keeps_handover_inputs_added_while_it_was_verified() -> anyhow::Result<()> {
    let app = test_app().await?;
    let skills = &app.state.skills;
    create_skill(&app.state, "neo-shop-add").await?;
    let dir = skills.skill_dir("neo-shop-add");
    let mut on_disk = two_step_flow();
    on_disk.meta.examples.push(handover_example("colgate"));
    flow::store::write(&dir, &on_disk)?;
    // The repair read the flow before the handover; meanwhile two more inputs were kept.
    let mut repair = on_disk.clone();
    repair
        .patch_step(2, "async () => { return 'repaired' }")
        .map_err(anyhow::Error::msg)?;
    on_disk.meta.examples.push(handover_example("dove soap"));
    on_disk.meta.examples.push(flow::store::Example {
        input: json!({ "query": 7 })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        source: "handover".to_string(),
        expect: "done".to_string(),
    });
    flow::store::write(&dir, &on_disk)?;

    let published = skills
        .publish_flow(
            "neo-shop-add",
            &mut repair.clone(),
            flow::new_row("neo-shop-add", FlowStatus::Verified),
            true,
        )
        .await?;
    assert_eq!(published, Publish::Saved);
    let saved = flow::store::read(&dir)?.ok_or_else(|| anyhow::anyhow!("no flow"))?;
    assert!(saved.steps[1].src.contains("repaired"));
    let queries: Vec<&Value> = saved
        .meta
        .examples
        .iter()
        .map(|example| &example.input["query"])
        .collect();
    assert_eq!(queries, [&json!("colgate"), &json!("dove soap")]);

    // A brand-new flow starts from its own examples.
    flow::store::write(&dir, &on_disk)?;
    skills
        .publish_flow(
            "neo-shop-add",
            &mut repair,
            flow::new_row("neo-shop-add", FlowStatus::Verified),
            false,
        )
        .await?;
    let saved = flow::store::read(&dir)?.ok_or_else(|| anyhow::anyhow!("no flow"))?;
    assert_eq!(saved.meta.examples.len(), 1);
    Ok(())
}

async fn post(router: &Router, uri: &str) -> anyhow::Result<StatusCode> {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    Ok(router.clone().oneshot(request).await?.status())
}

async fn verified_write_flow(state: &AppState) -> anyhow::Result<()> {
    state
        .skills
        .create(CreateSkill {
            name: "neo-shop-add".into(),
            description: "Add to cart".into(),
            site: Some("shop.test".into()),
            steps: vec![
                "Open the search".into(),
                "Add the first match".into(),
                "Check the cart".into(),
            ],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    let doc =
        flow::store::parse(include_str!("fixtures/cart-flow.md")).map_err(anyhow::Error::msg)?;
    flow::store::write(&state.skills.skill_dir("neo-shop-add"), &doc)?;
    let mut row = flow::new_row("neo-shop-add", FlowStatus::Verified);
    row.effects = Some("write".to_string());
    state.skills.put_flow_row(row).await?;
    Ok(())
}

#[tokio::test]
async fn skills_carry_no_ultrafast_state_while_it_is_off() -> anyhow::Result<()> {
    let app = test_app_with(false).await?;
    verified_write_flow(&app.state).await?;

    let (status, list) = get(&app.router, "/api/v1/skills").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"][0]["name"], "neo-shop-add");
    assert!(list["items"][0].get("ultrafast").is_none(), "{list}");
    let (status, detail) = get(&app.router, "/api/v1/skills/neo-shop-add").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(detail["skill"].get("ultrafast").is_none(), "{detail}");

    let row = app.state.skills.flow_row("neo-shop-add").await?;
    assert_eq!(
        row.map(|row| row.status),
        Some(FlowStatus::Verified.as_str().to_string())
    );
    Ok(())
}

#[tokio::test]
async fn flow_routes_answer_not_found_while_ultrafast_is_off() -> anyhow::Result<()> {
    let app = test_app_with(false).await?;
    verified_write_flow(&app.state).await?;

    let (status, body) = get(&app.router, "/api/v1/skills/neo-shop-add/flow").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "skill_not_found", "{body}");
    let status = post(
        &app.router,
        "/api/v1/skills/neo-shop-add/ultrafast/approve-write",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let row = app.state.skills.flow_row("neo-shop-add").await?;
    assert_eq!(row.map(|row| row.write_approved), Some(false));
    Ok(())
}

#[tokio::test]
async fn skill_files_follow_the_switch_and_keep_hand_written_sections() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    verified_write_flow(state).await?;
    let raw = "---\nname: neo-shop-add\ndescription: \"Add to cart\"\ntools: browseros-neo\n---\n\n## Steps\n1. Open the search\n2. Add the first match\n3. Check the cart\n\n## Before you start\n- Sign in to the India store.\n";
    let (_, detail) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "body": raw }),
    )
    .await?;
    assert!(
        detail["body"]
            .as_str()
            .is_some_and(|body| body.contains("## Run it fast"))
    );

    state.skills.sync_skill_md(false).await?;
    let plain = state.skills.get("neo-shop-add").await?;
    assert!(!plain.body.contains("Run it fast"), "{}", plain.body);
    assert!(!plain.body.contains("neo.runSkill"), "{}", plain.body);
    assert!(
        plain
            .body
            .contains("## Before you start\n- Sign in to the India store.\n"),
        "{}",
        plain.body
    );
    state.skills.sync_skill_md(false).await?;
    let again = state.skills.get("neo-shop-add").await?;
    assert_eq!(again.view.model.version, plain.view.model.version);
    assert!(flow::store::read(&state.skills.skill_dir("neo-shop-add"))?.is_some());

    state.skills.sync_skill_md(true).await?;
    let fast = state.skills.get("neo-shop-add").await?;
    assert!(fast.body.contains("## Run it fast"), "{}", fast.body);
    assert!(fast.body.contains("## Before you start"), "{}", fast.body);
    Ok(())
}

#[tokio::test]
async fn skill_files_without_a_running_flow_are_left_as_written() -> anyhow::Result<()> {
    let app = test_app_with(false).await?;
    let state = &app.state;
    create_skill(state, "neo-shop-add").await?;
    state
        .skills
        .put_flow_row(flow::new_row("neo-shop-add", FlowStatus::Off))
        .await?;
    let raw = "---\nname: neo-shop-add\ndescription: \"Add to cart\"\ntools: browseros-neo\n---\n\n## Steps\n1. Open the search\n   - Use the India store, never the global one.\n2. Add the first match\n   ```js\n   await page.click('[data-add]')\n   ```\n";
    let (status, _) = put(
        &app.router,
        "/api/v1/skills/neo-shop-add",
        json!({ "body": raw }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let path = state.skills.get("neo-shop-add").await?.view.model.body_path;
    let before = tokio::fs::read(&path).await?;

    state.skills.sync_skill_md(false).await?;

    assert_eq!(tokio::fs::read(&path).await?, before);
    Ok(())
}
