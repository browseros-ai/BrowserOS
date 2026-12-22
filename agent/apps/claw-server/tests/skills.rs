#[path = "support/fake_decisions.rs"]
mod fake_decisions;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use claw_server::{
    AppState, build_router,
    config::Config,
    db::{
        audit_log::{DispatchPageFact, RecordToolDispatchInput, bounded_args_json, result_meta},
        skills::RunMode,
    },
    ids::DispatchId,
    services::{
        audit::AuditEvent,
        billing::{Billing, Secret},
        decisions::Decisions,
        skill_draft::redact::sanitize_page,
        skills::{CreateSkill, SkillOrigin},
    },
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct TestApp {
    router: Router,
    _dir: TempDir,
    root: PathBuf,
    state: AppState,
}

async fn test_app() -> anyhow::Result<TestApp> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root.clone(),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: claw_server::config::Behavior {
            playwright_run: false,
            ..Default::default()
        },
        behavior_ignored: Vec::new(),
    });
    let state = AppState::new_with_home(config, dir.path().join("home")).await?;
    Ok(TestApp {
        router: build_router(state.clone()),
        _dir: dir,
        root,
        state,
    })
}

async fn request(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> anyhow::Result<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    let request_body = if let Some(body) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = router.clone().oneshot(builder.body(request_body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, value))
}

#[tokio::test]
async fn skill_crud_round_trips_and_writes_the_canonical_file() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    let (status, list) = request(router, "GET", "/api/v1/skills", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"].as_array().map(Vec::len), Some(0));

    let (status, created) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({
            "name": "neo-inbox-sweep",
            "description": "Check the inbox and draft replies",
            "site": "mail.google.com",
            "steps": ["Open the inbox", "Draft replies", "Leave drafts unsent"],
            "learnedNotes": ["Read the DOM snapshot, not screenshots"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "neo-inbox-sweep");
    assert_eq!(created["origin"], "manual");
    assert_eq!(created["version"].as_i64(), Some(1));
    assert_eq!(created["runCount"].as_i64(), Some(0));
    assert_eq!(created["site"], "mail.google.com");

    let skill_md = app
        .root
        .join("skills")
        .join("neo-inbox-sweep")
        .join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.contains("name: neo-inbox-sweep"));
    assert!(content.contains("tools: browseros-neo"));
    assert!(content.contains("## Steps"));
    assert!(content.contains("Read the DOM snapshot, not screenshots"));

    let (status, detail) = request(router, "GET", "/api/v1/skills/neo-inbox-sweep", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["skill"]["name"], "neo-inbox-sweep");
    assert!(
        detail["body"]
            .as_str()
            .is_some_and(|body| body.contains("name: neo-inbox-sweep"))
    );
    assert_eq!(detail["runs"].as_array().map(Vec::len), Some(0));

    let (_, list) = request(router, "GET", "/api/v1/skills", None).await?;
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1));

    let (status, runs) =
        request(router, "GET", "/api/v1/skills/neo-inbox-sweep/runs", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(runs["items"].as_array().map(Vec::len), Some(0));

    let (status, updated) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-inbox-sweep",
        Some(json!({
            "description": "Updated description",
            "body": "---\nname: neo-inbox-sweep\ndescription: Updated\ntools: browseros-neo\n---\n\n## Steps\n1. A brand new step\n"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["skill"]["version"].as_i64(), Some(2));
    assert_eq!(updated["skill"]["description"], "Updated description");
    assert!(
        updated["body"]
            .as_str()
            .is_some_and(|body| body.contains("A brand new step"))
    );
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.contains("A brand new step"));

    let (status, _) = request(router, "DELETE", "/api/v1/skills/neo-inbox-sweep", None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = request(router, "GET", "/api/v1/skills/neo-inbox-sweep", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!app.root.join("skills").join("neo-inbox-sweep").exists());

    Ok(())
}

#[tokio::test]
async fn skill_structured_edit_re_renders_frontmatter_and_clears_site() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({
            "name": "neo-inbox-sweep",
            "description": "First description",
            "site": "mail.google.com",
            "steps": ["Old step"]
        })),
    )
    .await?;

    let (status, updated) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-inbox-sweep",
        Some(json!({
            "description": "Second description",
            "site": "",
            "steps": ["New step"],
            "learnedNotes": ["Prefer the DOM snapshot"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["skill"]["description"], "Second description");
    assert_eq!(updated["skill"]["version"].as_i64(), Some(2));
    // An empty site string clears the column, so it is omitted from the DTO.
    assert!(updated["skill"]["site"].is_null());

    // The on-disk frontmatter description tracks the column: agents reading the
    // file see the new description, never the stale one.
    let skill_md = app
        .root
        .join("skills")
        .join("neo-inbox-sweep")
        .join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.contains(r#"description: "Second description""#));
    assert!(!content.contains("First description"));
    assert!(content.contains("New step"));
    assert!(content.contains("Prefer the DOM snapshot"));
    assert!(!content.contains("Old step"));

    Ok(())
}

#[tokio::test]
async fn skill_metadata_only_description_edit_patches_frontmatter() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({
            "name": "neo-daily-brief",
            "description": "Old description",
            "steps": ["Keep this step"]
        })),
    )
    .await?;

    let (status, updated) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-daily-brief",
        Some(json!({ "description": "Fresh description" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["skill"]["description"], "Fresh description");

    // Only the frontmatter description line changes; the body is preserved.
    let skill_md = app
        .root
        .join("skills")
        .join("neo-daily-brief")
        .join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.contains(r#"description: "Fresh description""#));
    assert!(!content.contains("Old description"));
    assert!(content.contains("Keep this step"));

    Ok(())
}

#[tokio::test]
async fn skill_update_rejects_ambiguous_field_combinations() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "neo-inbox-sweep", "description": "First", "steps": ["Old step"] })),
    )
    .await?;

    // A raw body plus structured fields is ambiguous: reject it rather than
    // silently discard one representation.
    let (status, _) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-inbox-sweep",
        Some(json!({
            "body": "---\nname: neo-inbox-sweep\ndescription: X\ntools: browseros-neo\n---\n",
            "steps": ["New step"],
            "learnedNotes": []
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Only one of the two structured sections would silently erase the other.
    let (status, _) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-inbox-sweep",
        Some(json!({ "steps": ["New step"] })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The original steps survive both rejected updates.
    let (_, detail) = request(router, "GET", "/api/v1/skills/neo-inbox-sweep", None).await?;
    assert!(
        detail["body"]
            .as_str()
            .is_some_and(|body| body.contains("Old step"))
    );

    Ok(())
}

#[tokio::test]
async fn skill_description_edit_adds_frontmatter_to_a_raw_body() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "neo-raw-note", "description": "First" })),
    )
    .await?;

    // Store a raw body that has no frontmatter fence.
    let (status, _) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-raw-note",
        Some(json!({ "body": "Just prose, no frontmatter\n" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // A description-only edit must still land in the file: a frontmatter block
    // is prepended so linked agents read the new description.
    let (status, _) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-raw-note",
        Some(json!({ "description": "Now described" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let skill_md = app
        .root
        .join("skills")
        .join("neo-raw-note")
        .join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.starts_with("---\nname: neo-raw-note\n"));
    assert!(content.contains(r#"description: "Now described""#));
    assert!(content.contains("Just prose, no frontmatter"));

    Ok(())
}

#[tokio::test]
async fn skill_create_rejects_bad_names_and_duplicates() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "Bad Name", "description": "invalid slug" })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Every user skill is saved under the neo- namespace, so a user-authored
    // "browserclaw" saves cleanly as "neo-browserclaw" and never collides with a
    // product-managed directory.
    let (status, created) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "browserclaw", "description": "no longer collides" })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "neo-browserclaw");

    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "neo-daily-brief", "description": "first" })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "neo-daily-brief", "description": "duplicate" })),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = request(router, "GET", "/api/v1/skills/missing", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn skill_create_escapes_yaml_sensitive_descriptions() -> anyhow::Result<()> {
    let app = test_app().await?;

    let (status, _) = request(
        &app.router,
        "POST",
        "/api/v1/skills",
        Some(json!({
            "name": "neo-tricky-desc",
            "description": "Reply within 24h: keep it brief\nthen stop"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);

    let content = std::fs::read_to_string(
        app.root
            .join("skills")
            .join("neo-tricky-desc")
            .join("SKILL.md"),
    )?;
    // The description is emitted as a quoted scalar, so a raw newline or colon
    // cannot break the frontmatter block.
    assert!(content.contains(r#"description: "Reply within 24h: keep it brief\nthen stop""#));
    assert_eq!(content.matches("---").count(), 2);

    Ok(())
}

#[tokio::test]
async fn skill_create_namespaces_a_bare_name_under_neo() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;

    // A bare name is namespaced under neo- on the way in.
    let (status, created) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({
            "name": "weather",
            "description": "Check today's weather",
            "steps": ["Open the forecast", "Read the high and low"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "neo-weather");

    // The canonical file lives under the prefixed name, and its frontmatter and
    // the mark step both carry the prefixed name so a re-run marks correctly.
    let skill_md = app.root.join("skills").join("neo-weather").join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    assert!(content.contains("name: neo-weather"));
    assert!(content.contains("mark_skill_run tool with name: neo-weather"));
    assert!(!app.root.join("skills").join("weather").exists());

    // The read path is exact: the prefixed name resolves, the bare one does not.
    let (status, _) = request(router, "GET", "/api/v1/skills/neo-weather", None).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(router, "GET", "/api/v1/skills/weather", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Re-posting the already-prefixed name hits the same skill (a duplicate),
    // never nesting into neo-neo-weather.
    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(json!({ "name": "neo-weather", "description": "Now with the hourly view" })),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!app.root.join("skills").join("neo-neo-weather").exists());

    Ok(())
}

fn dispatch(session_id: &str, tool: &str, is_error: bool) -> RecordToolDispatchInput {
    RecordToolDispatchInput {
        agent_id: "convo-run".to_string(),
        slug: "codex".to_string(),
        agent_label: "codex/inbox".to_string(),
        session_id: session_id.to_string(),
        tool_name: tool.to_string(),
        page_id: None,
        tab_id: None,
        target_id: None,
        url: None,
        title: None,
        args_json: bounded_args_json(&json!({})),
        result_meta: result_meta(is_error, false, &json!({}), 0),
        duration_ms: 100,
        created_at: None,
        dispatch_id: DispatchId::new(),
        parent_dispatch_id: None,
        tool_input_token_estimate: 10,
        tool_output_token_estimate: 20,
        token_estimator_version: 1,
    }
}

#[tokio::test]
async fn skill_run_recorded_from_a_marked_session() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;

    state
        .skills
        .create(CreateSkill {
            name: "neo-inbox-sweep".to_string(),
            description: "Check the inbox".to_string(),
            site: None,
            steps: vec!["Read the inbox".to_string()],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;

    // A completed session with one clean dispatch and one that errored.
    state
        .audit_log
        .record_session_start(
            "run-sess",
            "convo-run",
            "codex",
            "codex/inbox",
            "codex",
            "1",
        )
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("run-sess", "read", false))
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("run-sess", "act", true))
        .await?;
    state
        .audit_log
        .record_session_end("run-sess", "closed", None)
        .await?;

    state.skill_runs.mark("run-sess", "neo-inbox-sweep").await?;
    assert!(state.skill_runs.finalize("run-sess").await?);
    // Projecting again is a no-op.
    assert!(!state.skill_runs.finalize("run-sess").await?);

    let detail = state.skills.get("neo-inbox-sweep").await?;
    assert_eq!(detail.runs.len(), 1);
    let run = &detail.runs[0];
    assert_eq!(run.run_number, 1);
    assert_eq!(run.tool_count, Some(2));
    assert_eq!(run.tokens, Some(60));
    assert!(!run.clean);
    assert_eq!(run.errored_tool.as_deref(), Some("act"));
    assert_eq!(detail.view.stats.run_count, 1);
    assert_eq!(detail.view.stats.clean_run_count, 0);

    // A completed but unmarked session records nothing.
    state
        .audit_log
        .record_session_start(
            "plain-sess",
            "convo-run",
            "codex",
            "codex/plain",
            "codex",
            "1",
        )
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("plain-sess", "read", false))
        .await?;
    state
        .audit_log
        .record_session_end("plain-sess", "closed", None)
        .await?;
    assert!(!state.skill_runs.finalize("plain-sess").await?);
    assert_eq!(state.skills.get("neo-inbox-sweep").await?.runs.len(), 1);

    Ok(())
}

async fn stopped_run(
    state: &AppState,
    session_id: &str,
    interrupted: bool,
    mode: &RunMode,
) -> anyhow::Result<bool> {
    state
        .audit_log
        .record_session_start(session_id, "convo-run", "codex", "codex/stop", "codex", "1")
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch(session_id, "read", false))
        .await?;
    if interrupted {
        let mut cut_off = dispatch(session_id, "act", true);
        cut_off.result_meta = result_meta(true, true, &json!({}), 1);
        state.audit_log.record_tool_dispatch(cut_off).await?;
    }
    state
        .audit_log
        .record_session_end(session_id, "cancelled", Some("operator requested stop"))
        .await?;
    state
        .skill_runs
        .mark_as(session_id, "neo-cart-add", mode)
        .await?;
    assert!(state.skill_runs.finalize(session_id).await?);
    let detail = state.skills.get("neo-cart-add").await?;
    let run = detail
        .runs
        .iter()
        .find(|run| run.session_id == session_id)
        .ok_or_else(|| anyhow::anyhow!("run for {session_id} missing"))?;
    Ok(run.clean)
}

#[tokio::test]
async fn a_stop_only_counts_against_a_run_when_it_cut_work_off() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    state
        .skills
        .create(CreateSkill {
            name: "neo-cart-add".to_string(),
            description: "Add an item to the cart".to_string(),
            site: None,
            steps: vec!["Add it".to_string()],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;

    assert!(stopped_run(state, "idle-stop", false, &RunMode::agent()).await?);
    assert!(!stopped_run(state, "mid-call-stop", true, &RunMode::agent()).await?);
    assert!(
        !stopped_run(
            state,
            "handed-back-stop",
            true,
            &RunMode::handed_back(5, "site_changed")
        )
        .await?
    );
    // The flow returned done, so the run finished whatever ended the session afterwards.
    assert!(stopped_run(state, "ultrafast-stop", true, &RunMode::ultrafast()).await?);
    Ok(())
}

#[tokio::test]
async fn mark_rejects_unknown_skill_and_finalize_skips_a_deleted_one() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;

    // A name that does not resolve to a saved skill is rejected at mark time.
    assert!(
        state
            .skill_runs
            .mark("some-session", "not-a-skill")
            .await
            .is_err()
    );

    // A skill deleted between the mark and completion records no run.
    state
        .skills
        .create(CreateSkill {
            name: "neo-brief".to_string(),
            description: "Daily brief".to_string(),
            site: None,
            steps: vec![],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    state
        .audit_log
        .record_session_start(
            "gone-sess",
            "convo-run",
            "codex",
            "codex/brief",
            "codex",
            "1",
        )
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("gone-sess", "read", false))
        .await?;
    state
        .audit_log
        .record_session_end("gone-sess", "closed", None)
        .await?;
    state.skill_runs.mark("gone-sess", "neo-brief").await?;
    state.skills.delete("neo-brief").await?;
    assert!(!state.skill_runs.finalize("gone-sess").await?);

    Ok(())
}

#[tokio::test]
async fn deleting_a_skill_discards_its_run_history() -> anyhow::Result<()> {
    let app = test_app().await?;
    let state = &app.state;
    let new_skill = || CreateSkill {
        name: "neo-inbox-sweep".to_string(),
        description: "Check the inbox".to_string(),
        site: None,
        steps: vec!["Read the inbox".to_string()],
        learned_notes: vec![],
        origin: SkillOrigin::Agent,
        source_session_id: None,
    };

    state.skills.create(new_skill()).await?;

    // One completed, marked run gives the skill some history.
    state
        .audit_log
        .record_session_start(
            "run-sess",
            "convo-run",
            "codex",
            "codex/inbox",
            "codex",
            "1",
        )
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("run-sess", "read", false))
        .await?;
    state
        .audit_log
        .record_session_end("run-sess", "closed", None)
        .await?;
    state.skill_runs.mark("run-sess", "neo-inbox-sweep").await?;
    assert!(state.skill_runs.finalize("run-sess").await?);
    assert_eq!(state.skills.get("neo-inbox-sweep").await?.runs.len(), 1);

    // A second session is marked but not yet finalized: a pending mark.
    state
        .skill_runs
        .mark("pending-sess", "neo-inbox-sweep")
        .await?;

    // Delete, then recreate a task under the same name.
    state.skills.delete("neo-inbox-sweep").await?;
    state.skills.create(new_skill()).await?;

    // The recreated task starts clean: it inherits no runs or counts.
    let detail = state.skills.get("neo-inbox-sweep").await?;
    assert!(detail.runs.is_empty());
    assert_eq!(detail.view.stats.run_count, 0);
    assert_eq!(detail.view.stats.clean_run_count, 0);

    // The deleted task's pending mark is gone, so completing that session
    // records nothing against the recreated task.
    state
        .audit_log
        .record_session_start(
            "pending-sess",
            "convo-run",
            "codex",
            "codex/inbox",
            "codex",
            "1",
        )
        .await?;
    state
        .audit_log
        .record_tool_dispatch(dispatch("pending-sess", "read", false))
        .await?;
    state
        .audit_log
        .record_session_end("pending-sess", "closed", None)
        .await?;
    assert!(!state.skill_runs.finalize("pending-sess").await?);
    assert!(state.skills.get("neo-inbox-sweep").await?.runs.is_empty());

    Ok(())
}

#[tokio::test]
async fn concurrent_upserts_of_a_new_name_keep_one_skill_intact() -> anyhow::Result<()> {
    let app = test_app().await?;
    let skills = app.state.skills.clone();
    let input = |description: &str| CreateSkill {
        name: "neo-race-skill".to_string(),
        description: description.to_string(),
        site: None,
        steps: vec!["Do the thing".to_string()],
        learned_notes: vec![],
        origin: SkillOrigin::Agent,
        source_session_id: None,
    };

    let (first, second) = tokio::join!(skills.upsert(input("A")), skills.upsert(input("B")));
    // Both calls settle without error: one creates, the other updates in place;
    // neither call's rollback removes the other's installed skill.
    first?;
    second?;

    let detail = skills.get("neo-race-skill").await?;
    assert!(
        app.root
            .join("skills")
            .join("neo-race-skill")
            .join("SKILL.md")
            .exists()
    );
    assert!(detail.body.contains("Do the thing"));
    // A create followed by an update leaves the skill at version 2.
    assert_eq!(detail.view.model.version, 2);

    Ok(())
}

/// A finished task with a couple of steps, the kind the app offers to turn into a skill.
async fn finished_task(state: &AppState, session_id: &str) -> anyhow::Result<()> {
    state
        .audit_log
        .record_session_start(
            session_id,
            "convo-hist",
            "claude-code",
            "claude-code",
            "claude-code",
            "1",
        )
        .await?;
    for tool in ["navigate", "act"] {
        let mut row = dispatch(session_id, tool, false);
        row.url = Some("https://www.flipkart.com/search?q=phones".to_string());
        row.title = Some("Mobiles".to_string());
        state.audit_log.record_tool_dispatch(row).await?;
    }
    state
        .audit_log
        .record_session_end(session_id, "closed", None)
        .await?;
    Ok(())
}

fn task_skill(session_id: &str) -> Value {
    json!({
        "name": "neo-flipkart-phones-under-budget",
        "description": "Find phones under a budget on Flipkart",
        "site": "flipkart.com",
        "steps": ["Open flipkart.com and search for phones.", "Set the price filter to {budget}."],
        "learnedNotes": [],
        "sourceSessionId": session_id,
        "summary": "Lists the most popular phones on Flipkart under a price you choose.",
        "inputs": [{ "name": "budget", "label": "Highest price", "example": "30000", "kind": "number" }]
    })
}

#[tokio::test]
async fn a_skill_saved_from_a_task_is_kept_once_and_linked_to_it() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;
    finished_task(&app.state, "hist-sess").await?;

    let (status, draft) = request(
        router,
        "GET",
        "/api/v1/sessions/hist-sess/skill-draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(draft["status"], "none");

    let (status, created) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(task_skill("hist-sess")),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["origin"], "history");
    assert_eq!(created["sourceSessionId"], "hist-sess");

    let body = std::fs::read_to_string(
        app.root
            .join("skills/neo-flipkart-phones-under-budget/SKILL.md"),
    )?;
    assert!(body.contains("Lists the most popular phones"), "{body}");
    assert!(body.contains("## Inputs"), "{body}");
    assert!(
        body.contains("- {budget}: Highest price (number), for example 30000"),
        "{body}"
    );
    assert!(body.contains("mark_skill_run"), "{body}");

    // Saving the same task again, under any name, returns the skill already saved.
    let mut again = task_skill("hist-sess");
    again["name"] = json!("neo-something-else");
    let (status, existing) = request(router, "POST", "/api/v1/skills", Some(again)).await?;
    assert_eq!(status, StatusCode::OK, "{existing}");
    assert_eq!(existing["name"], "neo-flipkart-phones-under-budget");
    let (_, list) = request(router, "GET", "/api/v1/skills", None).await?;
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1));

    let (_, draft) = request(
        router,
        "GET",
        "/api/v1/sessions/hist-sess/skill-draft",
        None,
    )
    .await?;
    assert_eq!(draft["status"], "saved");
    assert_eq!(draft["skillName"], "neo-flipkart-phones-under-budget");
    let (_, detail) = request(router, "GET", "/api/v1/sessions/hist-sess", None).await?;
    assert_eq!(
        detail["session"]["skillName"],
        "neo-flipkart-phones-under-budget"
    );
    let (_, sessions) = request(router, "GET", "/api/v1/sessions", None).await?;
    assert_eq!(
        sessions["items"][0]["skillName"],
        "neo-flipkart-phones-under-budget"
    );

    // Undo frees the task, so it can be saved again.
    let (status, _) = request(
        router,
        "DELETE",
        "/api/v1/skills/neo-flipkart-phones-under-budget",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(task_skill("hist-sess")),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    Ok(())
}

#[tokio::test]
async fn drafting_a_skill_needs_the_plan_and_a_known_task() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;
    finished_task(&app.state, "hist-sess").await?;

    let (status, refused) = request(
        router,
        "POST",
        "/api/v1/sessions/hist-sess/skill-draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refused["code"], "not_entitled");

    let (status, _) = request(router, "GET", "/api/v1/sessions/nope/skill-draft", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn two_tasks_with_the_same_draft_name_both_save() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;
    finished_task(&app.state, "hist-one").await?;
    finished_task(&app.state, "hist-two").await?;

    let (status, first) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(task_skill("hist-one")),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["name"], "neo-flipkart-phones-under-budget");

    let (status, second) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(task_skill("hist-two")),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(second["name"], "neo-flipkart-phones-under-budget-2");
    assert_eq!(second["sourceSessionId"], "hist-two");
    Ok(())
}

#[tokio::test]
async fn editing_a_task_skill_keeps_its_summary_and_inputs() -> anyhow::Result<()> {
    let app = test_app().await?;
    let router = &app.router;
    finished_task(&app.state, "hist-sess").await?;
    let (status, _) = request(
        router,
        "POST",
        "/api/v1/skills",
        Some(task_skill("hist-sess")),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);

    let (status, edited) = request(
        router,
        "PUT",
        "/api/v1/skills/neo-flipkart-phones-under-budget",
        Some(json!({
            "site": "flipkart.com",
            "steps": ["Open flipkart.com and search for phones.", "Sort by popularity under {budget}."],
            "learnedNotes": []
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");

    let body = std::fs::read_to_string(
        app.root
            .join("skills/neo-flipkart-phones-under-budget/SKILL.md"),
    )?;
    assert!(body.contains("Sort by popularity"), "{body}");
    assert!(body.contains("Lists the most popular phones"), "{body}");
    assert!(
        body.contains("- {budget}: Highest price (number), for example 30000"),
        "{body}"
    );
    assert_eq!(body.matches("## Inputs").count(), 1, "{body}");
    Ok(())
}

#[tokio::test]
async fn playwright_catalog_skill_draft_retains_steps_pages_and_search_without_exposing_session_detail()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root.clone(),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: claw_server::config::Behavior {
            playwright_run: true,
            ..Default::default()
        },
        behavior_ignored: Vec::new(),
    });
    let mut state = AppState::new_with_home(config, dir.path().join("home")).await?;
    let gateway = fake_gateway::FakeGateway::start().await?;
    gateway.set_plan(Some(fake_gateway::FakeGateway::active_plan()));
    let billing =
        Arc::new(Billing::open(Some(gateway.config()?), root, CancellationToken::new()).await);
    billing
        .activate(Secret::new(fake_gateway::KEY.to_string()), None)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    state.billing = billing;
    let decisions = fake_decisions::FakeDecisions::start().await?;
    state.decisions = Arc::new(Decisions::new(Some(decisions.url()?)));
    state.sync_ultrafast_with_plan().await;
    let router = build_router(state.clone());

    let session_id = "pw-catalog-sess";
    state
        .audit_log
        .record_session_start(
            session_id,
            "convo-pw",
            "claude-code",
            "Claude Code",
            "claude-code",
            "1",
        )
        .await?;
    let base = fake_gateway::now_ms();

    let sdk_parent_event = |dispatch_id: &DispatchId, created_at: i64, sdk_run_id: &str| {
        AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: "run".to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": sdk_run_id,
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 80,
            created_at: Some(created_at),
            dispatch_id: dispatch_id.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 10,
            tool_output_token_estimate: 10,
            token_estimator_version: 1,
        })
    };

    let sdk_child_event = |parent: &DispatchId,
                           created_at: i64,
                           tool_name: &str,
                           site_host: Option<&str>,
                           fact: Option<DispatchPageFact>| {
        let event = AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            page_id: None,
            tab_id: Some(77),
            target_id: None,
            url: None,
            title: None,
            args_json: json!(["[redacted]"]).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "siteHost": site_host,
            })
            .to_string(),
            duration_ms: 15,
            created_at: Some(created_at),
            dispatch_id: DispatchId::new(),
            parent_dispatch_id: Some(parent.clone()),
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        });
        match fact {
            Some(fact) => event.with_page_fact(fact),
            None => event,
        }
    };

    let scrubbed = |url: &str, title: Option<&str>| -> anyhow::Result<DispatchPageFact> {
        let page =
            sanitize_page(url, title).ok_or_else(|| anyhow::anyhow!("rejected url {url}"))?;
        Ok(DispatchPageFact {
            host: page.host,
            path: page.path,
            title: page.title,
            search_term: page.search_term,
        })
    };

    let run_one = DispatchId::new();
    state
        .audit_worker
        .submit(sdk_parent_event(&run_one, base + 10, "sdk-run-1"))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_one,
            base + 20,
            "pages.newPage",
            None,
            None,
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_one,
            base + 30,
            "nav.goto",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://user:secret@127.0.0.1:4173/catalog?session=tok_abc123456789xyz012#secret-frag",
                Some("Books Catalog | Order 4111 1111 1111 1111"),
            )?),
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_one,
            base + 40,
            "input.fill",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://127.0.0.1:4173/catalog",
                Some("Books Catalog"),
            )?),
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_one,
            base + 50,
            "input.press",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://127.0.0.1:4173/catalog/search?q=Navigation&email=jane%40example.com",
                Some("Search Results - jane@example.com"),
            )?),
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_one,
            base + 60,
            "sdk.operation",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://127.0.0.1:4173/catalog/search?q=Navigation",
                None,
            )?),
        ))
        .await?;

    let run_two = DispatchId::new();
    state
        .audit_worker
        .submit(sdk_parent_event(&run_two, base + 100, "sdk-run-2"))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_two,
            base + 110,
            "input.click",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://127.0.0.1:4173/catalog/books/itm9876543?token=a1b2c3d4e5f6g7h8i9j0",
                Some("Book Detail"),
            )?),
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_two,
            base + 120,
            "read",
            Some("127.0.0.1"),
            Some(scrubbed(
                "http://127.0.0.1:4173/catalog/books/itm9876543",
                Some("Book Detail"),
            )?),
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_two,
            base + 130,
            "input.fill",
            None,
            None,
        ))
        .await?;
    state
        .audit_worker
        .submit(sdk_child_event(
            &run_two,
            base + 140,
            "pages.close",
            Some("127.0.0.1"),
            None,
        ))
        .await?;

    state.audit_worker.flush_session(session_id).await?;
    state
        .audit_log
        .set_task_summary(session_id, "Search local book catalog")
        .await?;
    state
        .audit_log
        .record_session_end(session_id, "closed", None)
        .await?;

    decisions.script(
        "/v1/skills/draft",
        200,
        json!({
            "draft": {
                "name": "catalog-book-search",
                "title": "Search the local book catalog",
                "description": "Searches the book catalog for a topic and opens a matching book.",
                "site": "127.0.0.1",
                "steps": [
                    "Open the catalog and search for {query}.",
                    "Open a matching book and read its details."
                ],
                "inputs": [{
                    "name": "query",
                    "label": "Search topic",
                    "example": "Navigation",
                    "kind": "text"
                }],
                "notes": [],
                "effects": "read",
                "confidence": "high"
            }
        }),
    );

    let (status, drafted) = request(
        &router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/skill-draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["status"], "ready", "{drafted}");
    assert_eq!(drafted["draft"]["site"], "127.0.0.1");
    assert_eq!(drafted["draft"]["name"], "catalog-book-search");

    let logged = decisions.requests();
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].path, "/v1/skills/draft");
    let sent = &logged[0].body;
    assert_eq!(sent["site"], "127.0.0.1");
    assert_eq!(
        sent["steps"],
        json!([
            "Opened Books Catalog | Order [removed]",
            "Typed into Books Catalog",
            "Pressed a key on Search Results - [removed]",
            "Clicked on Book Detail",
            "Read Book Detail",
            "Typed into the page",
        ])
    );
    assert_eq!(
        sent["pages"],
        json!([
            {
                "host": "127.0.0.1",
                "path": "/catalog",
                "title": "Books Catalog | Order [removed]",
            },
            {
                "host": "127.0.0.1",
                "path": "/catalog/search",
                "title": "Search Results - [removed]",
            },
            {
                "host": "127.0.0.1",
                "path": "/catalog/books/{id}",
                "title": "Book Detail",
            },
        ])
    );
    assert_eq!(
        sent["fields"],
        json!([{
            "label": "Search",
            "kind": "search",
            "value": "Navigation",
        }])
    );
    let mut sent_without_id = sent.clone();
    if let Some(obj) = sent_without_id.as_object_mut() {
        obj.remove("requestId");
    }
    let sent_text = sent_without_id.to_string();
    for leaked in [
        "secret",
        "tok_abc",
        "4111",
        "jane",
        "example.com",
        "itm9876543",
        "a1b2c3",
        "secret-frag",
        "user",
        "await page.",
    ] {
        assert!(!sent_text.contains(leaked), "{leaked} leaked: {sent_text}");
    }

    let (status, detail) = request(
        &router,
        "GET",
        &format!("/api/v1/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let dispatches = detail["dispatches"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing dispatches array"))?;
    assert_eq!(dispatches.len(), 11);
    for row in dispatches {
        assert!(row["url"].is_null(), "url exposed on wire: {row}");
        assert!(row["title"].is_null(), "title exposed on wire: {row}");
        if row["parentDispatchId"].is_null() {
            assert_eq!(row["toolName"], "run");
            assert_eq!(row["argsJson"].as_str(), Some(r#"{"code":"[redacted]"}"#));
        } else {
            assert_eq!(row["argsJson"].as_str(), Some(r#"["[redacted]"]"#));
        }
    }
    let detail_text = detail.to_string();
    for withheld in [
        "/catalog",
        "Books Catalog",
        "Search Results",
        "Book Detail",
        "Navigation",
        "secret",
        "jane",
        "itm9876543",
    ] {
        assert!(
            !detail_text.contains(withheld),
            "{withheld} exposed in session detail: {detail_text}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn playwright_skill_draft_masks_grouped_ibans_and_address_titles_with_public_controls()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root.clone(),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: claw_server::config::Behavior {
            playwright_run: true,
            ..Default::default()
        },
        behavior_ignored: Vec::new(),
    });
    let mut state = AppState::new_with_home(config, dir.path().join("home")).await?;
    let gateway = fake_gateway::FakeGateway::start().await?;
    gateway.set_plan(Some(fake_gateway::FakeGateway::active_plan()));
    let billing =
        Arc::new(Billing::open(Some(gateway.config()?), root, CancellationToken::new()).await);
    billing
        .activate(Secret::new(fake_gateway::KEY.to_string()), None)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    state.billing = billing;
    let decisions = fake_decisions::FakeDecisions::start().await?;
    state.decisions = Arc::new(Decisions::new(Some(decisions.url()?)));
    state.sync_ultrafast_with_plan().await;
    let router = build_router(state.clone());

    let session_id = "pw-redaction-regression-sess";
    let base = fake_gateway::now_ms();
    state
        .audit_log
        .record_session_start(
            session_id,
            "convo-pw-redact",
            "claude-code",
            "Claude Code",
            "claude-code",
            "1",
        )
        .await?;

    let run_id = DispatchId::new();
    state
        .audit_worker
        .submit(AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-redact".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: "run".to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-redaction-1",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 80,
            created_at: Some(base),
            dispatch_id: run_id.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 10,
            tool_output_token_estimate: 10,
            token_estimator_version: 1,
        }))
        .await?;

    let child = |created_at: i64, tool_name: &str, fact: DispatchPageFact| {
        AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-redact".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            page_id: None,
            tab_id: Some(91),
            target_id: None,
            url: None,
            title: None,
            args_json: json!(["[redacted]"]).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "siteHost": null,
            })
            .to_string(),
            duration_ms: 15,
            created_at: Some(created_at),
            dispatch_id: DispatchId::new(),
            parent_dispatch_id: Some(run_id.clone()),
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        })
        .with_page_fact(fact)
    };

    let scrubbed = |url: &str, title: Option<&str>| -> anyhow::Result<DispatchPageFact> {
        let page =
            sanitize_page(url, title).ok_or_else(|| anyhow::anyhow!("rejected url {url}"))?;
        Ok(DispatchPageFact {
            host: page.host,
            path: page.path,
            title: page.title,
            search_term: page.search_term,
        })
    };

    let iban = "MT84 MALT 0110 0001 2345 MTLC AST0 01S";
    let mixed_case_iban = "MT84 MALT 0110 0001 2345 mtlc ast0 01s";
    let alpha_iban = "LU46 001A BCDE FGHI JKLM";
    let missing_space_iban = "LU46001A BCDE FGHI JKLM";
    let merged_prefix_iban = "LU46001ABCDEFGHI JKLM";
    let malformed_de_iban = "DE89 3704 0044 0532 013X 00";
    let echoed_url = "https://catalog.test/search?q=Navigation&session=rosebud#private";
    state
        .audit_worker
        .submit(child(
            base + 10,
            "nav.goto",
            scrubbed(
                &format!("https://catalog.test/account?q={iban}"),
                Some(iban),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 15,
            "nav.goto",
            scrubbed(
                &format!("https://catalog.test/lu-account?q={alpha_iban}"),
                Some(alpha_iban),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 18,
            "nav.goto",
            scrubbed(
                &format!("https://catalog.test/mixed-account?q={mixed_case_iban}"),
                Some(mixed_case_iban),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 19,
            "nav.goto",
            scrubbed(
                &format!("https://catalog.test/missing-space?q={missing_space_iban}"),
                Some(missing_space_iban),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 20,
            "nav.goto",
            scrubbed(
                &format!("https://catalog.test/malformed-de?q={malformed_de_iban}"),
                Some(malformed_de_iban),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 25,
            "nav.goto",
            scrubbed(echoed_url, Some(echoed_url))?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 30,
            "input.click",
            scrubbed(
                "https://catalog.test/courses?q=CS10+Fall+2024",
                Some("CS10 Fall 2024"),
            )?,
        ))
        .await?;
    // Also persist unredacted sidecar rows directly to verify draft-read defense in depth.
    state
        .audit_worker
        .submit(child(
            base + 40,
            "read",
            DispatchPageFact {
                host: "catalog.test".to_string(),
                path: "/raw-defense".to_string(),
                title: Some(
                    "catalog.test/raw-defense?q=Navigation&session=rosebud#private".to_string(),
                ),
                search_term: Some(missing_space_iban.to_string()),
            },
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 50,
            "read",
            DispatchPageFact {
                host: "catalog.test".to_string(),
                path: "/raw-mixed".to_string(),
                title: Some(merged_prefix_iban.to_string()),
                search_term: Some(malformed_de_iban.to_string()),
            },
        ))
        .await?;

    state.audit_worker.flush_session(session_id).await?;
    state
        .audit_log
        .set_task_summary(session_id, "Search catalog courses")
        .await?;
    state
        .audit_log
        .record_session_end(session_id, "closed", None)
        .await?;

    let persisted = state
        .audit_log
        .local_dispatch_page_facts(session_id)
        .await?;
    let persisted_children = state
        .audit_log
        .dispatches_with_parent(run_id.as_str())
        .await?;
    assert_eq!(persisted_children.len(), 9);
    for idx in 0..7 {
        let fact_debug = format!("{:?}", persisted[&persisted_children[idx].id]);
        for leaked in [
            "DE89", "3704", "013X", "LU46", "001A", "BCDE", "FGHI", "JKLM", "MT84", "MALT", "MTLC",
            "mtlc", "AST0", "ast0", "01S", "01s", "rosebud", "private",
        ] {
            assert!(
                !fact_debug.contains(leaked),
                "{leaked} leaked into sanitized sidecar row {idx}: {fact_debug}"
            );
        }
    }
    assert_eq!(
        persisted[&persisted_children[6].id].title.as_deref(),
        Some("CS10 Fall 2024")
    );

    decisions.script(
        "/v1/skills/draft",
        200,
        json!({
            "draft": {
                "name": "catalog-course-search",
                "title": "Search catalog courses",
                "description": "Searches the catalog for a course and opens its details.",
                "site": "catalog.test",
                "steps": [
                    "Open the catalog and search for a course.",
                    "Select the matching course and read its details."
                ],
                "inputs": [],
                "notes": [],
                "effects": "read",
                "confidence": "high"
            }
        }),
    );

    let (status, drafted) = request(
        &router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/skill-draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["status"], "ready", "{drafted}");

    let logged = decisions.requests();
    assert_eq!(logged.len(), 1);
    let sent = &logged[0].body;
    assert_eq!(sent["site"], "catalog.test");
    assert_eq!(
        sent["steps"],
        json!([
            "Opened catalog.test",
            "Clicked on CS10 Fall 2024",
            "Read catalog.test",
        ])
    );
    assert_eq!(
        sent["pages"],
        json!([
            {
                "host": "catalog.test",
                "path": "/account",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/lu-account",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/mixed-account",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/missing-space",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/malformed-de",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/search",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/courses",
                "title": "CS10 Fall 2024",
            },
            {
                "host": "catalog.test",
                "path": "/raw-defense",
                "title": "",
            },
            {
                "host": "catalog.test",
                "path": "/raw-mixed",
                "title": "",
            },
        ])
    );
    assert_eq!(
        sent["fields"],
        json!([
            {
                "label": "Search",
                "kind": "search",
                "value": "Navigation",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "CS10 Fall 2024",
            },
        ])
    );
    let mut sent_without_id = sent.clone();
    if let Some(obj) = sent_without_id.as_object_mut() {
        obj.remove("requestId");
    }
    let sent_text = sent_without_id.to_string();
    for leaked in [
        "DE89", "3704", "013X", "LU46", "001A", "BCDE", "FGHI", "JKLM", "MT84", "MALT", "MTLC",
        "mtlc", "AST0", "ast0", "01S", "01s", "rosebud", "private", "session=",
    ] {
        assert!(!sent_text.contains(leaked), "{leaked} leaked: {sent_text}");
    }

    let (status, detail) = request(
        &router,
        "GET",
        &format!("/api/v1/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let detail_text = detail.to_string();
    for withheld in [
        "DE89",
        "013X",
        "LU46",
        "MT84",
        "rosebud",
        "CS10 Fall 2024",
        "Navigation",
        "/courses",
        "/lu-account",
        "/mixed-account",
        "/missing-space",
        "/malformed-de",
        "/raw-defense",
        "/raw-mixed",
    ] {
        assert!(
            !detail_text.contains(withheld),
            "{withheld} exposed in session detail: {detail_text}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn playwright_skill_draft_strips_embedded_url_search_terms_at_write_and_readback()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root.clone(),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: claw_server::config::Behavior {
            playwright_run: true,
            ..Default::default()
        },
        behavior_ignored: Vec::new(),
    });
    let mut state = AppState::new_with_home(config, dir.path().join("home")).await?;
    let gateway = fake_gateway::FakeGateway::start().await?;
    gateway.set_plan(Some(fake_gateway::FakeGateway::active_plan()));
    let billing =
        Arc::new(Billing::open(Some(gateway.config()?), root, CancellationToken::new()).await);
    billing
        .activate(Secret::new(fake_gateway::KEY.to_string()), None)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    state.billing = billing;
    let decisions = fake_decisions::FakeDecisions::start().await?;
    state.decisions = Arc::new(Decisions::new(Some(decisions.url()?)));
    state.sync_ultrafast_with_plan().await;
    let router = build_router(state.clone());

    let session_id = "pw-search-url-scrub-sess";
    let base = fake_gateway::now_ms();
    state
        .audit_log
        .record_session_start(
            session_id,
            "convo-pw-search-url",
            "claude-code",
            "Claude Code",
            "claude-code",
            "1",
        )
        .await?;

    let run_id = DispatchId::new();
    state
        .audit_worker
        .submit(AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-search-url".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: "run".to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-search-url-1",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 80,
            created_at: Some(base),
            dispatch_id: run_id.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 10,
            tool_output_token_estimate: 10,
            token_estimator_version: 1,
        }))
        .await?;

    let child = |created_at: i64, tool_name: &str, fact: DispatchPageFact| {
        AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-search-url".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            page_id: None,
            tab_id: Some(92),
            target_id: None,
            url: None,
            title: None,
            args_json: json!(["[redacted]"]).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "siteHost": null,
            })
            .to_string(),
            duration_ms: 15,
            created_at: Some(created_at),
            dispatch_id: DispatchId::new(),
            parent_dispatch_id: Some(run_id.clone()),
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        })
        .with_page_fact(fact)
    };

    let scrubbed = |url: &str, title: Option<&str>| -> anyhow::Result<DispatchPageFact> {
        let page =
            sanitize_page(url, title).ok_or_else(|| anyhow::anyhow!("rejected url {url}"))?;
        Ok(DispatchPageFact {
            host: page.host,
            path: page.path,
            title: page.title,
            search_term: page.search_term,
        })
    };

    state
        .audit_worker
        .submit(child(
            base + 10,
            "nav.goto",
            scrubbed(
                "http://127.0.0.1:4173/catalog/search?q=https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                Some("Search Results"),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 20,
            "nav.goto",
            scrubbed(
                "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                Some("Search Results"),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 30,
            "input.click",
            scrubbed(
                "http://127.0.0.1:4173/catalog/books?q=Navigation",
                Some("Books Catalog"),
            )?,
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 40,
            "read",
            scrubbed(
                "http://127.0.0.1:4173/catalog/books?q=phones+under+30000",
                Some("Books Catalog"),
            )?,
        ))
        .await?;
    // Persist older unredacted sidecar rows directly to verify draft-read defense in depth.
    let older_standalone = "https://127.0.0.1:4173/reset?token=rosebud#private";
    let older_embedded = "lookup 127.0.0.1:4173/reset?token=rosebud#private";
    state
        .audit_worker
        .submit(child(
            base + 50,
            "read",
            DispatchPageFact {
                host: "127.0.0.1".to_string(),
                path: "/catalog/older-standalone".to_string(),
                title: Some("Older Search".to_string()),
                search_term: Some(older_standalone.to_string()),
            },
        ))
        .await?;
    state
        .audit_worker
        .submit(child(
            base + 60,
            "read",
            DispatchPageFact {
                host: "127.0.0.1".to_string(),
                path: "/catalog/older-embedded".to_string(),
                title: Some("Older Embedded".to_string()),
                search_term: Some(older_embedded.to_string()),
            },
        ))
        .await?;

    state.audit_worker.flush_session(session_id).await?;
    state
        .audit_log
        .set_task_summary(session_id, "Search local book catalog")
        .await?;
    state
        .audit_log
        .record_session_end(session_id, "closed", None)
        .await?;

    let persisted = state
        .audit_log
        .local_dispatch_page_facts(session_id)
        .await?;
    let persisted_children = state
        .audit_log
        .dispatches_with_parent(run_id.as_str())
        .await?;
    assert_eq!(persisted_children.len(), 6);
    assert_eq!(persisted[&persisted_children[0].id].search_term, None);
    assert_eq!(
        persisted[&persisted_children[1].id].search_term.as_deref(),
        Some("check [removed]")
    );
    for idx in 0..4 {
        let fact_debug = format!("{:?}", persisted[&persisted_children[idx].id]);
        for leaked in ["rosebud", "private", "token=", "/reset"] {
            assert!(
                !fact_debug.contains(leaked),
                "{leaked} leaked into sidecar row {idx}: {fact_debug}"
            );
        }
    }

    decisions.script(
        "/v1/skills/draft",
        200,
        json!({
            "draft": {
                "name": "catalog-search-clean",
                "title": "Search local book catalog",
                "description": "Searches the local catalog and reads matching books.",
                "site": "127.0.0.1",
                "steps": [
                    "Open the local catalog and enter a search term.",
                    "Read the matching book results."
                ],
                "inputs": [],
                "notes": [],
                "effects": "read",
                "confidence": "high"
            }
        }),
    );

    let (status, drafted) = request(
        &router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/skill-draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["status"], "ready", "{drafted}");

    let logged = decisions.requests();
    assert_eq!(logged.len(), 1);
    let sent = &logged[0].body;
    assert_eq!(sent["site"], "127.0.0.1");
    assert_eq!(
        sent["fields"],
        json!([
            {
                "label": "Search",
                "kind": "search",
                "value": "check [removed]",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "Navigation",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "phones under 30000",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "lookup [removed]",
            },
        ])
    );
    let mut sent_without_id = sent.clone();
    if let Some(obj) = sent_without_id.as_object_mut() {
        obj.remove("requestId");
    }
    let sent_text = sent_without_id.to_string();
    for leaked in ["rosebud", "private", "token=", "/reset"] {
        assert!(!sent_text.contains(leaked), "{leaked} leaked: {sent_text}");
    }

    let (status, detail) = request(
        &router,
        "GET",
        &format!("/api/v1/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let detail_text = detail.to_string();
    for withheld in [
        "rosebud",
        "Navigation",
        "phones under 30000",
        "/catalog/search",
        "/catalog/older-standalone",
    ] {
        assert!(
            !detail_text.contains(withheld),
            "{withheld} exposed in session detail: {detail_text}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn playwright_skill_draft_scrubs_detached_assignments_and_split_tails_in_worker_payload()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49361,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root.clone(),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        mode: Default::default(),
        behavior: claw_server::config::Behavior {
            playwright_run: true,
            ..Default::default()
        },
        behavior_ignored: Vec::new(),
    });
    let mut state = AppState::new_with_home(config, dir.path().join("home")).await?;
    let gateway = fake_gateway::FakeGateway::start().await?;
    gateway.set_plan(Some(fake_gateway::FakeGateway::active_plan()));
    let billing =
        Arc::new(Billing::open(Some(gateway.config()?), root, CancellationToken::new()).await);
    billing
        .activate(Secret::new(fake_gateway::KEY.to_string()), None)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    state.billing = billing;
    let decisions = fake_decisions::FakeDecisions::start().await?;
    state.decisions = Arc::new(Decisions::new(Some(decisions.url()?)));
    state.sync_ultrafast_with_plan().await;
    let router = build_router(state.clone());

    let session_id = "pw-r7-detached-scrub-sess";
    let base = fake_gateway::now_ms();
    state
        .audit_log
        .record_session_start(
            session_id,
            "convo-pw-r7",
            "claude-code",
            "Claude Code",
            "claude-code",
            "1",
        )
        .await?;

    let run_id = DispatchId::new();
    state
        .audit_worker
        .submit(AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-r7".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: "run".to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: json!({ "code": "[redacted]" }).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "sdkRunId": "sdk-r7-worker",
                "contentSummary": "1 block(s)",
            })
            .to_string(),
            duration_ms: 80,
            created_at: Some(base),
            dispatch_id: run_id.clone(),
            parent_dispatch_id: None,
            tool_input_token_estimate: 10,
            tool_output_token_estimate: 10,
            token_estimator_version: 1,
        }))
        .await?;

    let child = |created_at: i64, tool_name: &str, fact: DispatchPageFact| {
        AuditEvent::without_preview(RecordToolDispatchInput {
            agent_id: "convo-pw-r7".to_string(),
            slug: "claude-code".to_string(),
            agent_label: "Claude Code".to_string(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            page_id: None,
            tab_id: Some(94),
            target_id: None,
            url: None,
            title: None,
            args_json: json!(["[redacted]"]).to_string(),
            result_meta: json!({
                "isError": false,
                "cancelled": false,
                "siteHost": null,
            })
            .to_string(),
            duration_ms: 15,
            created_at: Some(created_at),
            dispatch_id: DispatchId::new(),
            parent_dispatch_id: Some(run_id.clone()),
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        })
        .with_page_fact(fact)
    };

    let scrubbed_echo = |path: &str, raw: &str| -> anyhow::Result<DispatchPageFact> {
        let mut url = url::Url::parse(&format!("http://127.0.0.1:4173{path}"))?;
        url.query_pairs_mut().append_pair("q", raw);
        let page = sanitize_page(url.as_str(), Some(raw))
            .ok_or_else(|| anyhow::anyhow!("rejected url for {raw}"))?;
        Ok(DispatchPageFact {
            host: page.host,
            path: page.path,
            title: page.title,
            search_term: page.search_term,
        })
    };

    let write_cases = [
        ("nav.goto", "/catalog/amp", "check &token=rosebud"),
        (
            "nav.goto",
            "/catalog/bracket-filter",
            "check &filters[name]=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/encoded-bracket",
            "check %26filters%5Bname%5D%3Drosebud",
        ),
        (
            "nav.goto",
            "/catalog/nested-bracket",
            "check &filters[user][email]=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/repeated-key",
            "check &token[]=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/fragment",
            "check #access_token=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/fragment-bracket",
            "check #user[name]=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/split-hash",
            "check https://127.0.0.1/my report#rosebud",
        ),
        (
            "nav.goto",
            "/catalog/split-query",
            "check https://127.0.0.1/my report?rosebud",
        ),
        (
            "nav.goto",
            "/catalog/triple",
            "https%253A%252F%252F127.0.0.1%252Freset%253Ftoken%253Drosebud",
        ),
        ("input.click", "/catalog/code", "C# async #1 guide"),
        ("read", "/catalog/rd", "R&D &str x&=1"),
        ("read", "/catalog/books", "Navigation"),
    ];
    for (idx, (tool, path, raw)) in write_cases.iter().enumerate() {
        state
            .audit_worker
            .submit(child(
                base + ((idx as i64 + 1) * 10),
                tool,
                scrubbed_echo(path, raw)?,
            ))
            .await?;
    }

    // Persist older unredacted sidecar rows directly to verify readback across title and search.
    let older_cases = [
        ("/catalog/older-amp", "older &token=rosebud"),
        ("/catalog/older-bracket", "older &filters[name]=rosebud"),
        (
            "/catalog/older-encoded-bracket",
            "older %26filters%5Bname%5D%3Drosebud",
        ),
        ("/catalog/older-repeat", "older &token[]=rosebud"),
        ("/catalog/older-user", "older #user[name]=rosebud"),
        ("/catalog/older-hash", "reset#access_token=rosebud"),
        (
            "/catalog/older-split",
            "older https://127.0.0.1/my report#access_token=rosebud",
        ),
    ];
    for (idx, (path, raw)) in older_cases.iter().enumerate() {
        state
            .audit_worker
            .submit(child(
                base + 200 + ((idx as i64 + 1) * 10),
                "read",
                DispatchPageFact {
                    host: "127.0.0.1".to_string(),
                    path: (*path).to_string(),
                    title: Some((*raw).to_string()),
                    search_term: Some((*raw).to_string()),
                },
            ))
            .await?;
    }

    state.audit_worker.flush_session(session_id).await?;
    state
        .audit_log
        .set_task_summary(session_id, "Search local catalog")
        .await?;
    state
        .audit_log
        .record_session_end(session_id, "closed", None)
        .await?;

    let persisted = state
        .audit_log
        .local_dispatch_page_facts(session_id)
        .await?;
    let persisted_children = state
        .audit_log
        .dispatches_with_parent(run_id.as_str())
        .await?;
    assert_eq!(
        persisted_children.len(),
        write_cases.len() + older_cases.len()
    );
    for idx in 0..write_cases.len() {
        let fact_debug = format!("{:?}", persisted[&persisted_children[idx].id]);
        for leaked in ["rosebud", "access_token", "token="] {
            assert!(
                !fact_debug.contains(leaked),
                "{leaked} leaked into sidecar row {idx}: {fact_debug}"
            );
        }
    }

    decisions.script(
        "/v1/skills/draft",
        200,
        json!({
            "draft": {
                "name": "catalog-detached-clean",
                "title": "Search local catalog",
                "description": "Searches the local catalog cleanly.",
                "site": "127.0.0.1",
                "steps": [
                    "Open the local catalog and enter a search term.",
                    "Read matching catalog entries."
                ],
                "inputs": [],
                "notes": [],
                "effects": "read",
                "confidence": "high"
            }
        }),
    );

    let (status, drafted) = request(
        &router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/skill-draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["status"], "ready", "{drafted}");

    let logged = decisions.requests();
    assert_eq!(logged.len(), 1);
    let sent = &logged[0].body;
    assert_eq!(sent["site"], "127.0.0.1");
    assert_eq!(
        sent["fields"],
        json!([
            {
                "label": "Search",
                "kind": "search",
                "value": "check [removed]",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "C# async #1 guide",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "R&D &str x&=1",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "Navigation",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "older [removed]",
            },
        ])
    );
    let pages_text = sent["pages"].to_string();
    let steps_text = sent["steps"].to_string();
    assert!(pages_text.contains("C# async #1 guide"), "{pages_text}");
    assert!(pages_text.contains("R&D &str x&=1"), "{pages_text}");
    assert!(steps_text.contains("C# async #1 guide"), "{steps_text}");
    assert!(steps_text.contains("R&D &str x&=1"), "{steps_text}");

    let mut sent_without_id = sent.clone();
    if let Some(obj) = sent_without_id.as_object_mut() {
        obj.remove("requestId");
    }
    let sent_text = sent_without_id.to_string();
    for leaked in ["rosebud", "access_token", "token="] {
        assert!(!sent_text.contains(leaked), "{leaked} leaked: {sent_text}");
    }

    let (status, detail) = request(
        &router,
        "GET",
        &format!("/api/v1/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let detail_text = detail.to_string();
    for withheld in [
        "rosebud",
        "C# async #1 guide",
        "R&D &str x&=1",
        "Navigation",
        "/catalog/amp",
        "/catalog/older-amp",
    ] {
        assert!(
            !detail_text.contains(withheld),
            "{withheld} exposed in session detail: {detail_text}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn playwright_skill_draft_reopens_sqlite_and_scrubs_spaced_brackets_and_leading_bang_keys()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let home = dir.path().join("home");
    let make_config = || {
        Arc::new(Config {
            server_port: 9200,
            cdp_port: 49361,
            proxy_port: None,
            resources_dir: dir.path().join("resources"),
            browserclaw_dir: root.clone(),
            session_idle: Duration::from_secs(300),
            session_complete_idle: Duration::from_secs(300),
            mcp_transport_idle: Duration::from_secs(300),
            session_retention: Duration::from_secs(7_200),
            session_sweep_interval: Duration::from_secs(60),
            replay_retention_days: 7,
            dev_mode: false,
            native: Default::default(),
            mode: Default::default(),
            behavior: claw_server::config::Behavior {
                playwright_run: true,
                ..Default::default()
            },
            behavior_ignored: Vec::new(),
        })
    };

    let session_id = "pw-postci-reopen-sess";
    let base = fake_gateway::now_ms();
    let run_id = DispatchId::new();
    let write_cases = [
        (
            "nav.goto",
            "/catalog/spaced-bracket",
            "check &filters[first name]=rosebud",
        ),
        ("nav.goto", "/catalog/leading-bang", "check &key!=rosebud"),
        (
            "nav.goto",
            "/catalog/spaced-hash",
            "check #user[first name]=rosebud",
        ),
        (
            "nav.goto",
            "/catalog/spaced-bang",
            "check &filters[first name]!=rosebud",
        ),
        (
            "input.click",
            "/catalog/cmp",
            "a[0]&=1 mask&flag!=0 C#!=Java C#==F#",
        ),
        ("read", "/catalog/cmp2", "mask&flag<=0 mask&flag>=0"),
        ("read", "/catalog/books", "Navigation"),
    ];
    let older_cases = [
        (
            "/catalog/older-spaced-bracket",
            "older &filters[first name]=rosebud",
        ),
        ("/catalog/older-leading-bang", "older &key!=rosebud"),
        (
            "/catalog/older-spaced-hash",
            "older #user[first name]=rosebud",
        ),
    ];

    {
        let writer_state = AppState::new_with_home(make_config(), home.clone()).await?;
        writer_state
            .audit_log
            .record_session_start(
                session_id,
                "convo-pw-postci",
                "claude-code",
                "Claude Code",
                "claude-code",
                "1",
            )
            .await?;
        writer_state
            .audit_worker
            .submit(AuditEvent::without_preview(RecordToolDispatchInput {
                agent_id: "convo-pw-postci".to_string(),
                slug: "claude-code".to_string(),
                agent_label: "Claude Code".to_string(),
                session_id: session_id.to_string(),
                tool_name: "run".to_string(),
                page_id: None,
                tab_id: None,
                target_id: None,
                url: None,
                title: None,
                args_json: json!({ "code": "[redacted]" }).to_string(),
                result_meta: json!({
                    "isError": false,
                    "cancelled": false,
                    "sdkRunId": "sdk-postci-reopen",
                    "contentSummary": "1 block(s)",
                })
                .to_string(),
                duration_ms: 80,
                created_at: Some(base),
                dispatch_id: run_id.clone(),
                parent_dispatch_id: None,
                tool_input_token_estimate: 10,
                tool_output_token_estimate: 10,
                token_estimator_version: 1,
            }))
            .await?;

        let child = |created_at: i64, tool_name: &str, fact: DispatchPageFact| {
            AuditEvent::without_preview(RecordToolDispatchInput {
                agent_id: "convo-pw-postci".to_string(),
                slug: "claude-code".to_string(),
                agent_label: "Claude Code".to_string(),
                session_id: session_id.to_string(),
                tool_name: tool_name.to_string(),
                page_id: None,
                tab_id: Some(95),
                target_id: None,
                url: None,
                title: None,
                args_json: json!(["[redacted]"]).to_string(),
                result_meta: json!({
                    "isError": false,
                    "cancelled": false,
                    "siteHost": null,
                })
                .to_string(),
                duration_ms: 15,
                created_at: Some(created_at),
                dispatch_id: DispatchId::new(),
                parent_dispatch_id: Some(run_id.clone()),
                tool_input_token_estimate: 0,
                tool_output_token_estimate: 0,
                token_estimator_version: 1,
            })
            .with_page_fact(fact)
        };

        for (idx, (tool, path, raw)) in write_cases.iter().enumerate() {
            let mut url = url::Url::parse(&format!("http://127.0.0.1:4173{path}"))?;
            url.query_pairs_mut().append_pair("q", raw);
            let page = sanitize_page(url.as_str(), Some(raw))
                .ok_or_else(|| anyhow::anyhow!("rejected url for {raw}"))?;
            writer_state
                .audit_worker
                .submit(child(
                    base + ((idx as i64 + 1) * 10),
                    tool,
                    DispatchPageFact {
                        host: page.host,
                        path: page.path,
                        title: page.title,
                        search_term: page.search_term,
                    },
                ))
                .await?;
        }

        // Persist older unredacted rows before closing SQLite to verify reopened readback.
        for (idx, (path, raw)) in older_cases.iter().enumerate() {
            writer_state
                .audit_worker
                .submit(child(
                    base + 200 + ((idx as i64 + 1) * 10),
                    "read",
                    DispatchPageFact {
                        host: "127.0.0.1".to_string(),
                        path: (*path).to_string(),
                        title: Some((*raw).to_string()),
                        search_term: Some((*raw).to_string()),
                    },
                ))
                .await?;
        }

        writer_state.audit_worker.flush_session(session_id).await?;
        writer_state
            .audit_log
            .set_task_summary(session_id, "Search local catalog")
            .await?;
        writer_state
            .audit_log
            .record_session_end(session_id, "closed", None)
            .await?;
        writer_state.audit_worker.shutdown().await?;
    }

    let db_path = root.join(claw_server::db::DATABASE_FILENAME);
    let reopened_db = claw_server::db::Database::open(&db_path).await?;
    let reopened_audit = claw_server::db::audit_log::AuditLog::new(reopened_db);
    let persisted = reopened_audit.local_dispatch_page_facts(session_id).await?;
    let persisted_children = reopened_audit
        .dispatches_with_parent(run_id.as_str())
        .await?;
    assert_eq!(
        persisted_children.len(),
        write_cases.len() + older_cases.len()
    );
    for idx in 0..write_cases.len() {
        let fact_debug = format!("{:?}", persisted[&persisted_children[idx].id]);
        for leaked in ["rosebud", "first name", "&key!="] {
            assert!(
                !fact_debug.contains(leaked),
                "{leaked} persisted on SQLite reopen in row {idx}: {fact_debug}"
            );
        }
    }

    let mut reopened_state = AppState::new_with_home(make_config(), home).await?;
    let gateway = fake_gateway::FakeGateway::start().await?;
    gateway.set_plan(Some(fake_gateway::FakeGateway::active_plan()));
    let billing =
        Arc::new(Billing::open(Some(gateway.config()?), root, CancellationToken::new()).await);
    billing
        .activate(Secret::new(fake_gateway::KEY.to_string()), None)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    reopened_state.billing = billing;
    let decisions = fake_decisions::FakeDecisions::start().await?;
    reopened_state.decisions = Arc::new(Decisions::new(Some(decisions.url()?)));
    reopened_state.sync_ultrafast_with_plan().await;
    let router = build_router(reopened_state);

    decisions.script(
        "/v1/skills/draft",
        200,
        json!({
            "draft": {
                "name": "catalog-reopen-clean",
                "title": "Search local catalog",
                "description": "Searches the local catalog cleanly.",
                "site": "127.0.0.1",
                "steps": [
                    "Open the local catalog and enter a search term.",
                    "Read matching catalog entries."
                ],
                "inputs": [],
                "notes": [],
                "effects": "read",
                "confidence": "high"
            }
        }),
    );

    let (status, drafted) = request(
        &router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/skill-draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["status"], "ready", "{drafted}");

    let logged = decisions.requests();
    assert_eq!(logged.len(), 1);
    let sent = &logged[0].body;
    assert_eq!(sent["site"], "127.0.0.1");
    assert_eq!(
        sent["fields"],
        json!([
            {
                "label": "Search",
                "kind": "search",
                "value": "check [removed]",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "a[0]&=1 mask&flag!=0 C#!=Java C#==F#",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "mask&flag<=0 mask&flag>=0",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "Navigation",
            },
            {
                "label": "Search",
                "kind": "search",
                "value": "older [removed]",
            },
        ])
    );
    let pages_text = sent["pages"].to_string();
    let steps_text = sent["steps"].to_string();
    assert!(
        pages_text.contains("a[0]&=1 mask&flag!=0 C#!=Java C#==F#"),
        "{pages_text}"
    );
    assert!(
        pages_text.contains("mask&flag<=0 mask&flag>=0"),
        "{pages_text}"
    );
    assert!(
        steps_text.contains("a[0]&=1 mask&flag!=0 C#!=Java C#==F#"),
        "{steps_text}"
    );
    assert!(
        steps_text.contains("mask&flag<=0 mask&flag>=0"),
        "{steps_text}"
    );

    let mut sent_without_id = sent.clone();
    if let Some(obj) = sent_without_id.as_object_mut() {
        obj.remove("requestId");
    }
    let sent_text = sent_without_id.to_string();
    for leaked in ["rosebud", "first name", "&key!="] {
        assert!(!sent_text.contains(leaked), "{leaked} leaked: {sent_text}");
    }

    let (status, detail) = request(
        &router,
        "GET",
        &format!("/api/v1/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let detail_text = detail.to_string();
    for withheld in [
        "rosebud",
        "Navigation",
        "mask&flag!=0",
        "/catalog/spaced-bracket",
        "/catalog/older-spaced-bracket",
    ] {
        assert!(
            !detail_text.contains(withheld),
            "{withheld} exposed in session detail: {detail_text}"
        );
    }

    Ok(())
}
