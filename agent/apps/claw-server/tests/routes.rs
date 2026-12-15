use axum::{
    Router,
    body::{Body, BodyDataStream, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use browseros_core::{NativeCapabilities, PageId, TargetId, screenshot::ScreenshotCaptureOptions};
use claw_server::{
    AppState, build_router,
    config::{Config, NativeIdentity, ServerMode},
    db::audit_log::{RecordToolDispatchInput, TaskStatus, bounded_args_json, result_meta},
    identity::{ClientIdentity, ConversationIdentity},
    ids::{ConvoId, DispatchId, ProfileId, SessionId},
    services::sessions::Session,
    services::{cockpit::RecordToolInput, sessions::PageOwnership},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use tower::ServiceExt;

#[path = "support/contract_fixtures.rs"]
mod contract_fixtures;

struct TestApp {
    router: Router,
    state: AppState,
    _dir: TempDir,
    _browser_task: Option<JoinHandle<()>>,
}

async fn test_app() -> anyhow::Result<TestApp> {
    test_app_with_cdp_port(49337, false).await
}

/// The first native release with profile targeting; the default harness models it.
fn current_native() -> NativeCapabilities {
    NativeCapabilities::from_browseros_version(Some("0.51.1.3"))
}

async fn test_app_with_cdp_port(cdp_port: u16, start_browser: bool) -> anyhow::Result<TestApp> {
    test_app_with_native(cdp_port, start_browser, current_native()).await
}

/// `MockCdp` serves tabs but no profile catalog, windows or identity sidecars, which is what
/// a native without profile targeting (before BrowserOS 0.51.1.3) offers. Saying so keeps
/// these session/tab tests on that native's unbound routing instead of the Default profile.
async fn mock_native_app(mock: &MockCdp) -> anyhow::Result<TestApp> {
    test_app_with_native(
        mock.cdp_port,
        false,
        NativeCapabilities::from_browseros_version(Some("0.51.1.2")),
    )
    .await
}

async fn test_app_with_native(
    cdp_port: u16,
    start_browser: bool,
    native: NativeCapabilities,
) -> anyhow::Result<TestApp> {
    test_app_with_native_and_mode(cdp_port, start_browser, native, ServerMode::Desktop).await
}

async fn hosted_test_app() -> anyhow::Result<TestApp> {
    test_app_with_native_and_mode(49337, false, current_native(), ServerMode::Hosted).await
}

async fn test_app_with_native_and_mode(
    cdp_port: u16,
    start_browser: bool,
    native: NativeCapabilities,
    mode: ServerMode,
) -> anyhow::Result<TestApp> {
    test_app_with_behavior(
        cdp_port,
        start_browser,
        native,
        mode,
        claw_server::config::Behavior::defaults(mode),
    )
    .await
}

/// A server whose behaviour differs from its mode's defaults, as a behaviour file sets it.
async fn test_app_with_behavior(
    cdp_port: u16,
    start_browser: bool,
    native: NativeCapabilities,
    mode: ServerMode,
    behavior: claw_server::config::Behavior,
) -> anyhow::Result<TestApp> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("browserclaw");
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port,
        proxy_port: None,
        resources_dir: dir.path().join("resources"),
        browserclaw_dir: root,
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: NativeIdentity {
            capabilities: native,
            asserted: false,
        },
        mode,
        behavior,
        behavior_ignored: Vec::new(),
    });
    let state = AppState::new_with_home(config, dir.path().join("home")).await?;
    let browser_task = if start_browser {
        Some(state.browser.start())
    } else {
        None
    };
    Ok(TestApp {
        router: build_router(state.clone()),
        state,
        _dir: dir,
        _browser_task: browser_task,
    })
}

async fn request_json(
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

async fn request_json_with_headers(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> anyhow::Result<(StatusCode, HeaderMap, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    let mut has_session_header = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("mcp-session-id") {
            has_session_header = true;
        }
        builder = builder.header(*name, *value);
    }
    if has_session_header {
        builder = builder.header("mcp-protocol-version", "2025-06-18");
    }
    let request_body = if let Some(body) = body {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = router.clone().oneshot(builder.body(request_body)?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value = response_body_value(&headers, &bytes)?;
    Ok((status, headers, value))
}

async fn request_status(router: &Router, method: &str, uri: &str) -> anyhow::Result<StatusCode> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    Ok(router.clone().oneshot(request).await?.status())
}

fn response_body_value(headers: &HeaderMap, bytes: &[u8]) -> anyhow::Result<Value> {
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let body = std::str::from_utf8(bytes)?;
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"))
    {
        return sse_json(body);
    }
    serde_json::from_str(body).or_else(|_| Ok(Value::String(body.to_string())))
}

fn sse_json(body: &str) -> anyhow::Result<Value> {
    for line in body.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let data = data.trim();
            if !data.is_empty() {
                return Ok(serde_json::from_str(data)?);
            }
        }
    }
    Err(anyhow::anyhow!("SSE response had no JSON data: {body:?}"))
}

struct McpSseStream {
    body: BodyDataStream,
    pending: Vec<u8>,
}

impl McpSseStream {
    async fn open(router: &Router, session_id: &str) -> anyhow::Result<Self> {
        let request = Request::builder()
            .method("GET")
            .uri("/mcp")
            .header(header::HOST, "localhost")
            .header(header::ACCEPT, "text/event-stream")
            .header("mcp-session-id", session_id)
            .header("mcp-protocol-version", "2025-06-18")
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        Ok(Self {
            body: response.into_body().into_data_stream(),
            pending: Vec::new(),
        })
    }

    async fn next_method(&mut self, method: &str) -> anyhow::Result<Value> {
        loop {
            while let Some(event) = take_sse_event(&mut self.pending) {
                let event = std::str::from_utf8(&event)?;
                let data = event
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if data.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(&data)?;
                if value.get("method").and_then(Value::as_str) == Some(method) {
                    return Ok(value);
                }
            }
            let chunk = self
                .body
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("MCP SSE stream ended before {method}"))??;
            self.pending.extend_from_slice(&chunk);
        }
    }
}

fn take_sse_event(pending: &mut Vec<u8>) -> Option<Vec<u8>> {
    let delimiter = pending
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| (index, 4))
        .or_else(|| {
            pending
                .windows(2)
                .position(|window| window == b"\n\n")
                .map(|index| (index, 2))
        })?;
    let event = pending[..delimiter.0].to_vec();
    pending.drain(..delimiter.0 + delimiter.1);
    Some(event)
}

#[tokio::test]
async fn health_survives_cdp_down_and_says_the_link_is_down() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, body) = request_json(&app.router, "GET", "/system/health", None).await?;

    // 200 is load bearing: the supervising browser restarts this process after two
    // non-200 replies here, and a restart cannot restore a link the OS tore down.
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("ok"));
    // The body is what makes the 200 honest rather than blind.
    assert_eq!(body["browser"]["connected"], json!(false));
    Ok(())
}

#[tokio::test]
async fn readiness_refuses_while_the_browser_link_is_down() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, body) = request_json(&app.router, "GET", "/system/ready", None).await?;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["browser"]["connected"], json!(false));
    Ok(())
}

#[tokio::test]
async fn system_shutdown_preserves_contract_body_and_defers_runtime_teardown() -> anyhow::Result<()>
{
    let app = test_app().await?;
    app.state
        .sessions
        .insert_for_testing(test_session(
            SessionId::new("shutdown-session"),
            "shutdown-agent",
            "shutdown-convo",
        ))
        .await;
    let request = Request::builder()
        .method("POST")
        .uri("/system/shutdown")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;

    let response = app.router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    assert_eq!(bytes.as_ref(), br#"{"status":"ok"}"#);
    tokio::time::timeout(Duration::from_secs(1), app.state.shutdown.requested()).await?;
    assert_eq!(app.state.sessions.count().await, 1);

    let retry = Request::builder()
        .method("POST")
        .uri("/system/shutdown")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let retry_response = app.router.clone().oneshot(retry).await?;
    let retry_bytes = to_bytes(retry_response.into_body(), usize::MAX).await?;
    assert_eq!(retry_bytes.as_ref(), br#"{"status":"ok"}"#);
    assert_eq!(app.state.sessions.shutdown().await?, 1);
    Ok(())
}

#[tokio::test]
async fn mcp_hygiene_rejects_browser_originated_requests() -> anyhow::Result<()> {
    let app = test_app().await?;

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})),
        &[("origin", "http://evil.example")],
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "unsupported request" }));

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "GET",
        "/mcp",
        None,
        &[("sec-fetch-site", "cross-site")],
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "unsupported request" }));

    // Hygiene applies to /mcp only: the same origin header is fine elsewhere.
    let (status, _headers, _body) = request_json_with_headers(
        &app.router,
        "GET",
        "/system/health",
        None,
        &[("origin", "http://evil.example")],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // CORS preflight stays 204 like every other route (TS cors layer
    // answers OPTIONS before hygiene runs).
    let (status, _headers, _body) = request_json_with_headers(
        &app.router,
        "OPTIONS",
        "/mcp",
        None,
        &[("origin", "http://evil.example")],
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    Ok(())
}

#[tokio::test]
async fn mcp_hygiene_rejects_non_json_writes() -> anyhow::Result<()> {
    let app = test_app().await?;
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("hello"))?;
    let response = app.router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body, json!({ "error": "unsupported content type" }));
    Ok(())
}

/// The launch config names an older native: discovery and instructions offer no profile
/// surface from the very first list, because the identity is known before any MCP session.
#[tokio::test]
async fn older_native_lists_and_teaches_no_profile_surface() -> anyhow::Result<()> {
    for native in [
        NativeCapabilities::from_browseros_version(Some("0.51.1.2")),
        NativeCapabilities::default(),
    ] {
        let app = test_app_with_native(49337, false, native).await?;
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "Codex", "version": "1.0" }
            }
        });
        let (status, headers, body) =
            request_json_with_headers(&app.router, "POST", "/mcp", Some(initialize), &[]).await?;
        assert_eq!(status, StatusCode::OK, "{body:?}");
        let instructions = body["result"]["instructions"].as_str().unwrap_or_default();
        assert!(instructions.starts_with("BrowserOS neo — the browser for agents"));
        assert!(!instructions.contains("browser_profiles"), "{native}");
        assert!(!instructions.contains("browser_target"), "{native}");
        let session_id = headers
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("missing mcp-session-id"))?;
        send_initialized(&app.router, &session_id).await?;
        wait_for_session_registration(&app, &session_id).await?;

        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} });
        let (status, _headers, body) = request_json_with_headers(
            &app.router,
            "POST",
            "/mcp",
            Some(list),
            &[("mcp-session-id", &session_id)],
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let tools = body["result"]["tools"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("tools not array"))?;
        let names = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert!(!names.contains(&"browser_profiles"), "{native}: {names:?}");
        assert!(!names.contains(&"browser_target"), "{native}: {names:?}");
        assert!(names.contains(&"run") && names.contains(&"tabs"));
        for tool in tools {
            let description = tool["description"].as_str().unwrap_or_default();
            assert!(
                !description.contains("browser_profiles")
                    && !description.contains("browser_target"),
                "{native}: {} still teaches profile tools",
                tool["name"]
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn mcp_initialize_list_guard_audit_and_delete() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session_id = initialize_mcp(&app).await?;

    let list = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(list),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<&str> = body["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("tools not array"))?
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    // Free: choosing a browser profile comes with ultrafast, so the profile tools are not listed.
    let expected = vec![
        "tabs",
        "tab_groups",
        "history",
        "navigate",
        "snapshot",
        "diff",
        "act",
        "download",
        "upload",
        "read",
        "read_output",
        "grep",
        "screenshot",
        "pdf",
        "wait",
        "windows",
        "evaluate_in_page",
        "run",
        "name_session",
        "save_skill",
        "mark_skill_run",
        "request_human_help",
        "await_human_help",
    ];
    assert_eq!(listed, expected);

    let blocked = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "navigate",
            "arguments": { "page": 1, "url": "javascript:alert(1)" }
        }
    });
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(blocked),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true, "navigate body: {body:?}");
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing text"))?
            .contains("javascript")
    );

    let dispatches = app
        .state
        .audit_log
        .list_dispatches(Default::default())
        .await?;
    assert!(
        dispatches.rows.is_empty(),
        "guard rejections must skip audit effects"
    );

    let (status, _headers, _body) = request_json_with_headers(
        &app.router,
        "DELETE",
        "/mcp",
        None,
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED);

    let (status, _headers, stale) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}})),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        stale
            .as_str()
            .is_some_and(|body| body.contains("Session not found"))
    );
    Ok(())
}

// Send actual stateless wire requests, not typed handler calls. rmcp extracts
// metadata during decoding, and each request must carry its own protocol signals.
/// The cockpit switch and MCP share one setting: turning it off over HTTP is what the next
/// initialize, tools/list, and tools/call see.
#[tokio::test]
async fn tests_that_turning_human_help_off_over_http_reaches_mcp_agents() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "PUT",
        "/api/v1/settings/agent",
        Some(json!({ "humanHelpEnabled": false })),
        &[],
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "settings body: {body:?}");

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "Codex", "version": "1.0" }
        }
    });
    let (status, headers, body) =
        request_json_with_headers(&app.router, "POST", "/mcp", Some(initialize), &[]).await?;
    assert_eq!(status, StatusCode::OK, "initialize body: {body:?}");
    let instructions = body["result"]["instructions"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing instructions"))?;
    assert!(instructions.contains("stop and tell\nthe user in your chat what you need"));
    assert!(!instructions.contains("request_human_help"));
    let session_id = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("missing mcp-session-id"))?;
    send_initialized(&app.router, &session_id).await?;
    wait_for_session_registration(&app, &session_id).await?;

    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} });
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(list),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<&str> = body["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("tools not array"))?
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(listed.contains(&"run"), "{listed:?}");
    assert!(!listed.contains(&"request_human_help"), "{listed:?}");
    assert!(!listed.contains(&"await_human_help"), "{listed:?}");

    let ask = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "request_human_help",
            "arguments": { "reason": "Enter the code" }
        }
    });
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(ask),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true, "call body: {body:?}");
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("turned off")),
        "call body: {body:?}"
    );
    Ok(())
}

#[tokio::test]
async fn run_skill_is_refused_even_for_a_skill_with_a_verified_flow() -> anyhow::Result<()> {
    let app = test_app().await?;
    app.state
        .skills
        .create(claw_server::services::skills::CreateSkill {
            name: "neo-shop-add".to_string(),
            description: "Add a product to the cart".to_string(),
            site: None,
            steps: vec!["Open the search".to_string(), "Add it".to_string()],
            learned_notes: vec![],
            origin: claw_server::services::skills::SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    app.state
        .skills
        .put_flow_row(claw_server::services::flow::new_row(
            "neo-shop-add",
            claw_server::services::flow::FlowStatus::Verified,
        ))
        .await?;
    let session_id = initialize_mcp(&app).await?;

    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "run_skill", "arguments": { "name": "neo-shop-add" } }
    });
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(call),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], -32601, "{body}");
    assert!(body["result"].is_null(), "{body}");

    let runs = app.state.skills.get("neo-shop-add").await?.runs;
    assert!(runs.is_empty());
    Ok(())
}

async fn stateless_mcp_request(
    router: &Router,
    method: &str,
    mut params: Value,
    client_name: Option<&str>,
) -> anyhow::Result<Value> {
    let mut meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    if let Some(name) = client_name {
        meta["io.modelcontextprotocol/clientInfo"] = json!({ "name": name, "version": "1.0" });
    }
    params["_meta"] = meta;
    let tool_name = params["name"].as_str().unwrap_or_default().to_string();
    let mut headers = vec![
        ("mcp-protocol-version", "2026-07-28"),
        ("mcp-method", method),
    ];
    if method == "tools/call" {
        headers.push(("mcp-name", tool_name.as_str()));
    }
    let (status, response_headers, body) = request_json_with_headers(
        router,
        "POST",
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })),
        &headers,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!response_headers.contains_key("mcp-session-id"));
    assert!(body["error"].is_null(), "{body}");
    Ok(body)
}

#[tokio::test]
async fn tests_that_cleanup_tip_is_included_only_when_enabled() -> anyhow::Result<()> {
    const TIP: &str = "Tip: When you finish this task, close your task’s tab group.";
    let app = test_app().await?;
    let session_id = initialize_mcp(&app).await?;
    let mut modern_handle = Value::Null;

    for (index, enabled) in [false, true, true, false, true].into_iter().enumerate() {
        let (status, _) = request_json(
            &app.router,
            "PUT",
            "/api/v1/settings/agent",
            Some(json!({ "humanHelpEnabled": true, "taskCleanupTipEnabled": enabled })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        for name in ["cleanup-test", "!!!"] {
            let (_, _, legacy) = request_json_with_headers(
                &app.router,
                "POST",
                "/mcp",
                Some(name_session_request(index as u64 + 10, name)),
                &[("mcp-session-id", &session_id)],
            )
            .await?;
            let modern = stateless_mcp_request(
                &app.router,
                "tools/call",
                json!({
                    "name": "name_session",
                    "arguments": { "name": name, "session": modern_handle }
                }),
                Some("Codex"),
            )
            .await?;
            modern_handle = modern["result"]["_meta"]["com.browseros.neo/session"].clone();
            for reply in [legacy, modern] {
                assert_eq!(reply["result"]["isError"], name == "!!!", "{reply}");
                let tips = reply["result"]["content"]
                    .as_array()
                    .ok_or_else(|| anyhow::anyhow!("missing content: {reply}"))?
                    .iter()
                    .filter(|block| block["text"] == TIP)
                    .count();
                assert_eq!(tips, usize::from(enabled && name != "!!!"), "{reply}");
            }
        }
    }
    Ok(())
}

/// The tip asks the agent to close the group the server made for it, so a server that makes
/// none never sends it, even with the setting on.
#[tokio::test]
async fn tests_that_explicit_grouping_never_sends_the_cleanup_tip() -> anyhow::Result<()> {
    use claw_server::config::{Behavior, TabGrouping};
    let app = test_app_with_behavior(
        49337,
        false,
        current_native(),
        ServerMode::Desktop,
        Behavior {
            tab_grouping: TabGrouping::Explicit,
            ..Behavior::default()
        },
    )
    .await?;
    let (status, _) = request_json(
        &app.router,
        "PUT",
        "/api/v1/settings/agent",
        Some(json!({ "taskCleanupTipEnabled": true })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let reply = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "cleanup-test" } }),
        Some("Codex"),
    )
    .await?;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let text = reply["result"]["content"].to_string();
    assert!(!text.contains("tab group"), "{reply}");
    Ok(())
}

#[tokio::test]
async fn mcp_tool_calls_are_counted_for_the_day() -> anyhow::Result<()> {
    let app = test_app().await?;
    let started_ms = epoch_ms()?;
    for arguments in [
        json!({ "name": "first" }),
        json!({ "name": "second" }),
        json!({ "name": 5 }),
    ] {
        stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": "name_session", "arguments": arguments }),
            Some("Codex"),
        )
        .await?;
    }

    // The calls may straddle UTC midnight, so add up every day the test spanned.
    let mut days = vec![
        claw_server::db::run_error_budget::utc_day(started_ms),
        claw_server::db::run_error_budget::utc_day(epoch_ms()?),
    ];
    days.dedup();
    let (mut calls, mut error_calls) = (0, 0);
    for day in days {
        for count in app.state.tool_calls_daily.counts(&day).await? {
            assert_eq!(count.tool_name, "name_session");
            calls += count.calls;
            error_calls += count.error_calls;
        }
    }
    assert_eq!((calls, error_calls), (3, 1));
    Ok(())
}

fn epoch_ms() -> anyhow::Result<i64> {
    Ok(i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?)
}

#[tokio::test]
async fn mcp_stateless_product_precedence_fallback_and_reuse() -> anyhow::Result<()> {
    let app = test_app().await?;
    for (reported, declared, expected) in [
        (Some("Claude Code"), Some("cld-messaging"), "claude/task"),
        (Some("codex-mcp-client"), Some("claude"), "codex/task"),
        (Some("unknown-proxy"), Some("OpenCode"), "opencode/task"),
        (None, Some("VS Code"), "vscode/task"),
        (None, Some("cld-account2"), "cld-account2/task"),
        (Some("custom-mcp-proxy"), None, "custom-mcp-proxy/task"),
        (None, None, "agent/task"),
    ] {
        let mut arguments = json!({ "name": "task" });
        if let Some(name) = declared {
            arguments["agentName"] = json!(name);
        }
        let body = stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": "name_session", "arguments": arguments }),
            reported,
        )
        .await?;
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.starts_with(&format!("renamed to {expected} ")),
            "{body}"
        );
    }

    let first = stateless_mcp_request(&app.router, "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "first task", "agentName": "cld-messaging" } }),
        Some("Claude Code")).await?;
    let handle = first["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing application session handle: {first}"))?;
    for reported in [None, Some("codex-mcp-client")] {
        let reused = stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": "name_session", "arguments": {
                "session": handle, "name": "second task", "agentName": "different-worker"
            } }),
            reported,
        )
        .await?;
        let text = reused["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.starts_with("renamed to claude/second-task"),
            "{reused}"
        );
        assert_eq!(
            reused["result"]["_meta"]["com.browseros.neo/session"],
            handle
        );
    }
    Ok(())
}

#[tokio::test]
async fn mcp_declared_product_survives_profile_resolution_and_reuse() -> anyhow::Result<()> {
    let app = test_app().await?;
    let profiles_dir = app.state.config.browserclaw_dir.join("agents");
    tokio::fs::create_dir_all(&profiles_dir).await?;
    tokio::fs::write(
        profiles_dir.join("codex-profile.json"),
        json!({
            "id": "codex-profile", "name": "Codex", "slug": "mcp",
            "harness": "Codex", "loginMode": "profile", "selectedSites": [],
            "approvals": {}, "aclRuleIds": [], "customAclRules": [],
            "mcpUrl": "http://127.0.0.1:9200/mcp", "status": "configured",
            "createdAt": "now", "updatedAt": "now"
        })
        .to_string(),
    )
    .await?;

    let first = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "profile task", "agentName": "Codex" } }),
        Some("unknown-proxy"),
    ).await?;
    let text = first["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.starts_with("renamed to codex/profile-task"), "{first}");
    let handle = first["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing session handle: {first}"))?;
    let session = app
        .state
        .sessions
        .lookup(&SessionId::new(handle))
        .await
        .ok_or_else(|| anyhow::anyhow!("missing session"))?;
    assert_eq!(
        session.agent().profile_id().map(ProfileId::as_str),
        Some("codex-profile")
    );
    assert_eq!(session.agent().slug(), "mcp");
    assert!(session.convo_id().as_str().starts_with("mcp-"));
    assert_eq!(session.client_name(), "unknown-proxy");

    let reused = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "continued task", "session": handle, "agentName": "claude" } }),
        None,
    ).await?;
    assert_eq!(
        reused["result"]["_meta"]["com.browseros.neo/session"],
        handle
    );
    let text = reused["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.starts_with("renamed to codex/continued-task"),
        "{reused}"
    );
    Ok(())
}

/// Claude Code hands the model only `structuredContent` for a tool that declares an
/// outputSchema, so the handle line in `content` never reached it: an agent opening with
/// `run` calls sent no `session`, and each call started another empty cockpit session.
#[tokio::test]
async fn mcp_stateless_structured_results_carry_the_session_handle() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let listed =
        stateless_mcp_request(&app.router, "tools/list", json!({}), Some("claude-code")).await?;
    let tools = listed["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing tools: {listed}"))?;
    let with_output: Vec<&Value> = tools
        .iter()
        .filter(|tool| tool["outputSchema"].is_object())
        .collect();
    assert!(
        with_output.iter().any(|tool| tool["name"] == "run"),
        "{listed}"
    );
    for tool in with_output {
        assert_eq!(
            tool["outputSchema"]["properties"]["session"]["type"], "string",
            "{tool}"
        );
    }

    let first = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "run", "arguments": { "code": "return 1" } }),
        Some("claude-code"),
    )
    .await?;
    let handle = first["result"]["_meta"]["com.browseros.neo/session"].clone();
    assert!(handle.is_string(), "{first}");
    assert_eq!(handle.as_str().map(str::len), Some(8), "{first}");
    let structured = &first["result"]["structuredContent"];
    assert_eq!(structured["session"], handle, "{first}");
    assert_eq!(structured["value"], 1, "{first}");
    assert!(
        first["result"]["content"]
            .to_string()
            .contains("Pass this exact value"),
        "{first}"
    );

    // What the model saw is enough to stay in the same session.
    let second = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({
            "name": "run",
            "arguments": { "code": "return 2", "session": structured["session"] }
        }),
        Some("claude-code"),
    )
    .await?;
    assert_eq!(
        second["result"]["_meta"]["com.browseros.neo/session"], handle,
        "{second}"
    );
    assert_eq!(second["result"]["structuredContent"]["session"], handle);
    assert_eq!(second["result"]["structuredContent"]["value"], 2);
    let compact = format!(
        "[browseros-neo session: {}]",
        handle.as_str().unwrap_or_default()
    );
    assert!(
        second["result"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|block| block["text"] == compact)),
        "{second}"
    );
    assert!(
        !second["result"]["content"]
            .to_string()
            .contains("Pass this exact value"),
        "{second}"
    );

    // A tool without an outputSchema carries the handle in `_meta` and content only, so a
    // client that prefers structuredContent still shows its model the real result text.
    let tabs = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({
            "name": "tabs",
            "arguments": { "action": "list", "session": structured["session"] }
        }),
        Some("claude-code"),
    )
    .await?;
    assert!(tabs["result"].get("structuredContent").is_none(), "{tabs}");
    assert_eq!(
        tabs["result"]["_meta"]["com.browseros.neo/session"], handle,
        "{tabs}"
    );
    assert!(
        tabs["result"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|block| block["text"] == compact)),
        "{tabs}"
    );
    Ok(())
}

#[tokio::test]
async fn mcp_stateless_tool_schema_has_one_optional_product_fallback() -> anyhow::Result<()> {
    let app = test_app().await?;
    let anonymous = stateless_mcp_request(&app.router, "tools/list", json!({}), None).await?;
    let identified =
        stateless_mcp_request(&app.router, "tools/list", json!({}), Some("Claude Code")).await?;
    assert_eq!(anonymous["result"]["tools"], identified["result"]["tools"]);
    let tools = anonymous["result"]["tools"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing tools: {anonymous}"))?;
    assert!(!tools.is_empty());
    for tool in tools {
        let schema = &tool["inputSchema"];
        assert_eq!(schema["properties"]["agentName"]["type"], "string");
        assert!(
            !schema["required"]
                .as_array()
                .is_some_and(|required| required.contains(&json!("agentName"))),
            "{tool}"
        );
        let description = schema["properties"]["agentName"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(description.contains("client application"), "{description}");
        assert!(
            description.contains("Put your task name in name_session"),
            "{description}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mcp_stateless_metadata_names_session_without_agent_argument() -> anyhow::Result<()> {
    let app = test_app().await?;
    // Exercise the real JSON decoding and rmcp dispatch seam: incoming _meta is
    // moved into RequestContext, which a direct resolver call cannot reproduce.
    let (status, headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.modelcontextprotocol/clientInfo": {
                        "name": "codex-mcp-client", "version": "1.0"
                    }
                },
                "name": "name_session",
                "arguments": { "name": "metadata check" }
            }
        })),
        &[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "name_session"),
        ],
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!headers.contains_key("mcp-session-id"));
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing tool text: {body}"))?;
    assert!(
        text.starts_with("renamed to codex/metadata-check"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn mcp_name_session_lists_and_renames_while_disconnected() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session_id = initialize_mcp(&app).await?;
    let headers = [("mcp-session-id", session_id.as_str())];

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} })),
        &headers,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    // SEP-2549 ttlMs/cacheScope are 2026-07-28-only; a legacy (2025-06-18) peer must
    // not receive them (they are emitted only when the negotiated revision is 2026-07-28).
    assert!(
        body["result"]["ttlMs"].is_null(),
        "ttlMs leaked to legacy peer"
    );
    assert!(
        body["result"]["cacheScope"].is_null(),
        "cacheScope leaked to legacy peer"
    );
    let tool = body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "name_session"))
        .ok_or_else(|| anyhow::anyhow!("name_session missing"))?;
    assert_eq!(
        tool["description"],
        "Name this browser session at the start of a task: a small lowercase 2-3 word label for what it is doing, e.g. \"invoice processing\", a `category` for the kind of task, and a short `summary`. Tabs are grouped as <client>/<name>; the label stays on this machine, the summary powers audit search and is also recorded for analytics, and the category is used for anonymous aggregate analytics. Call again to update."
    );
    assert_eq!(
        tool["inputSchema"],
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "maxLength": 64 },
                "category": {
                    "type": "string",
                    "enum": [
                        "shopping",
                        "research",
                        "email-and-messaging",
                        "form-filling",
                        "data-extraction",
                        "testing-and-qa",
                        "dev-tools",
                        "social-media",
                        "finance-and-admin",
                        "internal-tools",
                        "other"
                    ],
                    "description": "The kind of task, for anonymous aggregate analytics only; the free-form name is never sent. Pick the closest fit from the list."
                },
                "summary": {
                    "type": "string",
                    "maxLength": 200,
                    "description": "One or two short lines saying what this task is, phrased so you can find it again by searching later. No names, emails, URLs, file paths, or account numbers."
                },
                "session": {
                    "type": "string",
                    "description": claw_server::api::mcp::SESSION_ARG_DESCRIPTION
                }
            },
            "required": ["name"]
        })
    );
    assert_eq!(
        tool["annotations"],
        json!({
            "title": "Name session",
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true
        })
    );
    assert!(
        app.state
            .audit_log
            .list_tasks(Default::default())
            .await?
            .tasks
            .is_empty()
    );

    let session = app
        .state
        .sessions
        .lookup(&SessionId::new(session_id.clone()))
        .await
        .ok_or_else(|| anyhow::anyhow!("session not minted"))?;
    let generated = session.generated_label().to_string();
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(name_session_request(3, "  Invoice Processing!!!  ")),
        &headers,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false);
    assert_eq!(
        body["result"]["content"][0]["text"],
        format!("renamed to codex/invoice-processing (was codex/{generated})")
    );
    assert_eq!(session.label().await, "invoice-processing");
    app.state.audit_worker.flush_session(&session_id).await?;
    let first_task = app
        .state
        .audit_log
        .get_task(session_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("name_session dispatch missing"))?;
    assert_eq!(first_task.summary.dispatch_count, 1);
    assert_eq!(first_task.summary.tool_sequence, ["name_session"]);
    assert_eq!(first_task.dispatches[0].tool_name, "name_session");
    assert_eq!(
        first_task.dispatches[0].args_json.as_deref(),
        Some(r#"{"name":"  Invoice Processing!!!  "}"#)
    );
    let (status, live) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(live["items"][0]["sessionId"], session_id);
    assert_eq!(live["items"][0]["dispatchCount"], 1);
    assert_eq!(live["items"][0]["toolSequence"], json!(["name_session"]));

    let (_status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(name_session_request(4, "Quarterly Reporting")),
        &headers,
    )
    .await?;
    assert_eq!(
        body["result"]["content"][0]["text"],
        "renamed to codex/quarterly-reporting (was codex/invoice-processing)"
    );
    app.state.audit_worker.flush_session(&session_id).await?;
    assert_eq!(
        app.state
            .audit_log
            .get_task_summary(session_id.as_str())
            .await?
            .map(|task| (task.dispatch_count, task.tool_sequence)),
        Some((
            2,
            vec!["name_session".to_string(), "name_session".to_string()]
        ))
    );

    for (id, invalid, message) in [
        (
            5,
            "!!!".to_string(),
            "name must contain a usable session name",
        ),
        (6, "x".repeat(65), "name must be at most 64 characters"),
    ] {
        let (_status, _headers, body) = request_json_with_headers(
            &app.router,
            "POST",
            "/mcp",
            Some(name_session_request(id, &invalid)),
            &headers,
        )
        .await?;
        assert_eq!(body["result"]["isError"], true);
        assert_eq!(body["result"]["content"][0]["text"], message);
        assert_eq!(session.label().await, "quarterly-reporting");
    }
    assert_eq!(
        app.state
            .audit_log
            .get_task_summary(session_id.as_str())
            .await?
            .map(|task| task.dispatch_count),
        Some(2)
    );
    Ok(())
}

#[tokio::test]
async fn mcp_session_naming_appends_five_tips_without_elicitation() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    // The cleanup tip would otherwise be the last block.
    let (status, _) = request_json(
        &app.router,
        "PUT",
        "/api/v1/settings/agent",
        Some(json!({ "taskCleanupTipEnabled": false })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "Claude Code", "version": "1.0" }
        }
    });
    let (status, headers, body) =
        request_json_with_headers(&app.router, "POST", "/mcp", Some(initialize), &[]).await?;
    assert_eq!(status, StatusCode::OK, "initialize body: {body:?}");
    let session_id = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| anyhow::anyhow!("missing mcp-session-id"))?
        .to_string();
    send_initialized(&app.router, &session_id).await?;

    wait_for_session_registration(&app, &session_id).await?;
    let session = app
        .state
        .sessions
        .lookup(&SessionId::new(session_id.clone()))
        .await
        .ok_or_else(|| anyhow::anyhow!("session not minted"))?;
    let generated = session.generated_label().to_string();
    assert_eq!(session.label().await, generated);

    let mut stream = McpSseStream::open(&app.router, &session_id).await?;
    let tip = format!(
        "Tip: this session is \"claude/{generated}\" — rename it with name_session name=\"<2-3 word task label>\""
    );
    for id in 3..=7 {
        let (status, _headers, body) = request_json_with_headers(
            &app.router,
            "POST",
            "/mcp",
            Some(tabs_new_request(id)),
            &[("mcp-session-id", &session_id)],
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], false, "tabs_new body: {body:?}");
        assert_eq!(
            body["result"]["content"]
                .as_array()
                .and_then(|content| content.last())
                .and_then(|block| block["text"].as_str()),
            Some(tip.as_str())
        );
    }
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_new_request(8)),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false, "tabs_new body: {body:?}");
    assert!(!body.to_string().contains("Tip: this session is"));
    match tokio::time::timeout(
        Duration::from_millis(250),
        stream.next_method("elicitation/create"),
    )
    .await
    {
        Err(_) => {}
        Ok(Ok(request)) => anyhow::bail!("unexpected elicitation: {request:?}"),
        Ok(Err(error)) => return Err(error),
    }
    assert!(!mock.group_updates.lock().await.is_empty());
    drop(mock);
    Ok(())
}

#[tokio::test]
async fn mcp_tabs_new_roundtrips_through_mock_cdp() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let session_id = initialize_mcp(&app).await?;

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_new_request(10)),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false, "tabs_new body: {body:?}");
    assert!(
        body["result"].get("structuredContent").is_none(),
        "a tool without an outputSchema must keep its result in content: {body}"
    );
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("opened page 1")),
        "{body}"
    );
    assert!(body["result"].get("_meta").is_none());

    let tabs_list = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "tabs", "arguments": { "action": "list" } }
    });
    let (status, _headers, list_body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_list.clone()),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_body["result"]["isError"], false);
    assert!(list_body["result"].get("structuredContent").is_none());

    // Machine clients opt in per request and get the structured envelope back.
    let (status, _headers, opted_in) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp?structured=1",
        Some(tabs_list),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        opted_in["result"]["structuredContent"]["pages"][0]["page"], 1,
        "{opted_in}"
    );
    assert!(
        list_body["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("Your tabs:\n[1] https://example.com"))
    );

    let wait = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "wait",
            "arguments": { "page": 1, "for": "time", "value": 1 }
        }
    });
    let (status, _headers, wait_body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(wait),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wait_body["result"]["isError"], false);
    app.state.audit_worker.flush_session(&session_id).await?;

    let dispatches = app
        .state
        .audit_log
        .list_dispatches(Default::default())
        .await?;
    let rows = &dispatches.rows;
    assert!(
        rows.iter()
            .any(|row| row.tool_name == "tabs" && row.dispatch_id.is_some())
    );
    let screenshot = rows
        .iter()
        .find(|row| row.has_screenshot)
        .ok_or_else(|| anyhow::anyhow!("no dispatch had a session screenshot"))?;
    assert_eq!(
        tokio::fs::read(app.state.screenshots.path_for(&session_id, screenshot.id)).await?,
        b"jpeg"
    );
    assert!(
        tokio::fs::metadata(app.state.screenshots.legacy_path_for(screenshot.id))
            .await
            .is_err()
    );

    drop(mock);
    Ok(())
}

#[tokio::test]
async fn same_name_mcp_sessions_have_distinct_groups_and_label_cross_page_access()
-> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let session_a_id = initialize_mcp(&app).await?;
    let session_b_id = initialize_mcp(&app).await?;
    let session_a = app
        .state
        .sessions
        .lookup(&SessionId::new(session_a_id.clone()))
        .await
        .ok_or_else(|| anyhow::anyhow!("first session missing"))?;
    let session_b = app
        .state
        .sessions
        .lookup(&SessionId::new(session_b_id.clone()))
        .await
        .ok_or_else(|| anyhow::anyhow!("second session missing"))?;
    assert_ne!(session_a.convo_id(), session_b.convo_id());

    for (id, session_id) in [(10, &session_a_id), (11, &session_b_id)] {
        let (status, _headers, body) = request_json_with_headers(
            &app.router,
            "POST",
            "/mcp",
            Some(tabs_new_request(id)),
            &[("mcp-session-id", session_id)],
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], false, "tabs new: {body:?}");
    }

    let ownership = app.state.sessions.ownership();
    let (group_a, group_b) =
        wait_for_distinct_session_groups(&ownership, session_a.convo_id(), session_b.convo_id())
            .await?;
    assert_ne!(group_a, group_b);
    let pages_a = ownership.owned_pages(session_a.convo_id()).await;
    let pages_b = ownership.owned_pages(session_b.convo_id()).await;
    assert_eq!(pages_a.len(), 1);
    assert_eq!(pages_b.len(), 1);
    assert!(pages_a.is_disjoint(&pages_b));
    let page_a = pages_a
        .first()
        .map(|page| page.0)
        .ok_or_else(|| anyhow::anyhow!("first session page missing"))?;
    let page_b = pages_b
        .first()
        .map(|page| page.0)
        .ok_or_else(|| anyhow::anyhow!("second session page missing"))?;

    for (id, name, arguments) in [
        (12, "snapshot", json!({ "page": page_b })),
        (
            13,
            "navigate",
            json!({ "page": page_b, "url": "https://example.org" }),
        ),
    ] {
        let (status, _headers, body) = request_json_with_headers(
            &app.router,
            "POST",
            "/mcp",
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            })),
            &[("mcp-session-id", &session_a_id)],
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        // Ownership informs, it never blocks. Session A reaches session B's page instead
        // of being turned away at the door. This assertion was the opposite until the
        // guard that enforced it was retired: it made the user's own tabs unusable, and
        // orphaned an agent's own pages whenever a session handle went missing.
        //
        // The call may still fail for its own reasons, and here it does, because the
        // mock CDP only serves snapshots for the page it was set up with. What matters
        // is that it is no longer refused on ownership grounds. The notice an agent sees
        // on a successful cross-page call is covered by the unit tests in
        // `effects::page_ownership_notice`.
        let text = body["result"]["content"]
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        assert!(
            !text.contains("not owned by this agent"),
            "ownership refused a dispatch; it must only ever label: {text}"
        );
    }
    let (_status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "snapshot", "arguments": { "page": page_a } }
        })),
        &[("mcp-session-id", &session_b_id)],
    )
    .await?;
    assert_eq!(body["result"]["isError"], true);
    drop(mock);
    Ok(())
}

/// What the idle sweep does to a task that has been quiet for `session_complete_idle`.
async fn complete_task(app: &TestApp, session: &Session) -> anyhow::Result<()> {
    anyhow::ensure!(
        app.state
            .sessions
            .remove(session.id(), "closed", Some("completed"))
            .await?,
        "the task was not live"
    );
    Ok(())
}

async fn wait_for_group(ownership: &Arc<PageOwnership>, key: &ConvoId) -> anyhow::Result<String> {
    for _ in 0..100 {
        if let Some(group) = ownership.tab_group_ref(key).await {
            return Ok(group);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::bail!("no tab group was recorded for {key}")
}

async fn live_session(app: &TestApp, id: &SessionId) -> anyhow::Result<Arc<Session>> {
    app.state
        .sessions
        .lookup(id)
        .await
        .ok_or_else(|| anyhow::anyhow!("session {id} is not live"))
}

/// The live case: a conversation paused past task completion, came back on the same
/// transport and opened a second group while its own tab moved to "Other agents' tabs".
#[tokio::test]
async fn a_task_continued_on_the_same_transport_keeps_the_conversations_group() -> anyhow::Result<()>
{
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let transport = initialize_mcp(&app).await?;
    let headers = [("mcp-session-id", transport.as_str())];
    for request in [
        name_session_request(9, "bbc headlines"),
        tabs_new_request(10),
    ] {
        let (status, _headers, body) =
            request_json_with_headers(&app.router, "POST", "/mcp", Some(request), &headers).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], false, "{body:?}");
    }
    let first = live_session(&app, &SessionId::new(transport.clone())).await?;
    let name = first.label().await;
    let ownership = app.state.sessions.ownership();
    let group = wait_for_group(&ownership, first.convo_id()).await?;

    complete_task(&app, &first).await?;
    let tabs_list = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "tabs", "arguments": { "action": "list" } }
    });
    let (status, _headers, body) =
        request_json_with_headers(&app.router, "POST", "/mcp", Some(tabs_list), &headers).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("Your tabs:\n[1] https://example.com")),
        "the continuing task does not own its tab: {body:?}"
    );

    let successor_id = app
        .state
        .sessions
        .replacement_of(first.id())
        .await
        .ok_or_else(|| anyhow::anyhow!("no successor was minted"))?;
    let successor = live_session(&app, &successor_id).await?;
    assert_ne!(successor.convo_id(), first.convo_id());
    assert_eq!(
        ownership.tab_group_ref(successor.convo_id()).await,
        Some(group.clone())
    );
    assert_eq!(ownership.group(first.convo_id()).await, None);
    assert_eq!(successor.label().await, name);

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_new_request(12)),
        &headers,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false, "{body:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        ownership.tab_group_ref(successor.convo_id()).await,
        Some(group),
        "the new tab opened another group"
    );
    drop(mock);
    Ok(())
}

/// Agents resend old handles. After two pauses, the first handle must still find the
/// group, which by then belongs to the second task of the line.
#[tokio::test]
async fn an_older_handle_after_two_pauses_still_continues_with_the_group() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let tabs = |action: &str, session: Option<&str>| {
        let mut arguments = json!({ "action": action });
        if action == "new" {
            arguments["url"] = json!("https://example.com");
        }
        if let Some(session) = session {
            arguments["session"] = json!(session);
        }
        json!({ "name": "tabs", "arguments": arguments })
    };
    let handle_of = |reply: &Value| -> anyhow::Result<String> {
        Ok(reply["result"]["_meta"]["com.browseros.neo/session"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("no handle: {reply}"))?
            .to_string())
    };
    let opened = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs("new", None),
        Some("claude-code"),
    )
    .await?;
    let first = handle_of(&opened)?;
    let first_task = live_session(&app, &SessionId::new(first.clone())).await?;
    let ownership = app.state.sessions.ownership();
    let group = wait_for_group(&ownership, first_task.convo_id()).await?;

    complete_task(&app, &first_task).await?;
    let resumed = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs("list", Some(&first)),
        Some("claude-code"),
    )
    .await?;
    let second_task = live_session(&app, &SessionId::new(handle_of(&resumed)?)).await?;
    assert_eq!(
        ownership.tab_group_ref(second_task.convo_id()).await,
        Some(group.clone())
    );

    complete_task(&app, &second_task).await?;
    let again = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs("list", Some(&first)),
        Some("claude-code"),
    )
    .await?;
    let third_task = live_session(&app, &SessionId::new(handle_of(&again)?)).await?;
    assert_ne!(third_task.id(), second_task.id());
    assert_eq!(
        ownership.tab_group_ref(third_task.convo_id()).await,
        Some(group),
        "the oldest handle lost the group after the second pause"
    );
    drop(mock);
    Ok(())
}

#[tokio::test]
async fn delete_collapses_the_tasks_group_at_once() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let transport = initialize_mcp(&app).await?;
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_new_request(10)),
        &[("mcp-session-id", &transport)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], false, "{body:?}");
    let session = live_session(&app, &SessionId::new(transport.clone())).await?;
    let ownership = app.state.sessions.ownership();
    wait_for_group(&ownership, session.convo_id()).await?;

    let (status, _headers, _body) = request_json_with_headers(
        &app.router,
        "DELETE",
        "/mcp",
        None,
        &[("mcp-session-id", &transport)],
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    for _ in 0..100 {
        if ownership.tab_group_collapsed(session.convo_id()).await {
            drop(mock);
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("the task's group was not collapsed after DELETE")
}

/// The stateless path continues only through the handle the agent passes back. A call
/// without one is a new task and inherits nothing, whatever connection it arrives on.
#[tokio::test]
async fn only_the_returned_handle_continues_a_stateless_task() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let tabs_new = |session: Option<&str>| {
        let mut arguments = json!({ "action": "new", "url": "https://example.com" });
        if let Some(session) = session {
            arguments["session"] = json!(session);
        }
        json!({ "name": "tabs", "arguments": arguments })
    };
    let opened = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs_new(None),
        Some("claude-code"),
    )
    .await?;
    let handle = opened["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no handle: {opened}"))?
        .to_string();
    let first = live_session(&app, &SessionId::new(handle.clone())).await?;
    let ownership = app.state.sessions.ownership();
    let group = wait_for_group(&ownership, first.convo_id()).await?;
    complete_task(&app, &first).await?;

    let unrelated = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs_new(None),
        Some("claude-code"),
    )
    .await?;
    let unrelated_handle = unrelated["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no handle: {unrelated}"))?
        .to_string();
    let unrelated = live_session(&app, &SessionId::new(unrelated_handle)).await?;
    let unrelated_group = wait_for_group(&ownership, unrelated.convo_id()).await?;
    assert_ne!(
        unrelated_group, group,
        "a call without a handle took over a finished task's group"
    );
    assert_eq!(
        app.state.sessions.replacement_of(first.id()).await,
        None,
        "a call without a handle continued a finished task"
    );

    let continued = stateless_mcp_request(
        &app.router,
        "tools/call",
        tabs_new(Some(&handle)),
        Some("claude-code"),
    )
    .await?;
    assert_eq!(continued["result"]["isError"], false, "{continued}");
    let successor_id = app
        .state
        .sessions
        .replacement_of(first.id())
        .await
        .ok_or_else(|| anyhow::anyhow!("the returned handle minted no successor"))?;
    let successor = live_session(&app, &successor_id).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        ownership.tab_group_ref(successor.convo_id()).await,
        Some(group)
    );
    drop(mock);
    Ok(())
}

#[tokio::test]
async fn canonical_cancel_endpoint_aborts_in_flight_dispatch() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let session_id = initialize_mcp(&app).await?;
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(tabs_new_request(20)),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("opened page 1")),
        "{body}"
    );

    let wait_call = json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "tools/call",
        "params": {
            "name": "wait",
            "arguments": { "page": 1, "for": "time", "value": 60000 }
        }
    });
    let router = app.router.clone();
    let wait_session_id = session_id.clone();
    let wait_task = tokio::spawn(async move {
        request_json_with_headers(
            &router,
            "POST",
            "/mcp",
            Some(wait_call),
            &[("mcp-session-id", &wait_session_id)],
        )
        .await
    });

    let session = app
        .state
        .sessions
        .lookup(&SessionId::new(&session_id))
        .await
        .ok_or_else(|| anyhow::anyhow!("live MCP session missing"))?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if session.active_dispatch_count().await == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("wait dispatch was not admitted"))?;

    let (status, body) = request_json(
        &app.router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/cancel"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "cancelled");
    assert_eq!(body["cancelledDispatches"], 1);

    let (status, _headers, wait_body) = wait_task.await??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wait_body["result"]["isError"], true);
    assert_eq!(
        wait_body["result"]["content"][0]["text"],
        "Operation cancelled by the User"
    );
    assert!(wait_body["result"].get("structuredContent").is_none());

    let dispatches = app
        .state
        .audit_log
        .list_dispatches(Default::default())
        .await?;
    let cancellation_meta = dispatches
        .rows
        .iter()
        .find(|row| row.tool_name == "wait")
        .and_then(|row| row.result_meta.as_deref())
        .ok_or_else(|| anyhow::anyhow!("missing cancellation audit row"))?;
    let cancellation_meta: Value = serde_json::from_str(cancellation_meta)?;
    assert_eq!(cancellation_meta["isError"], true);
    assert_eq!(cancellation_meta["cancelled"], true);
    assert_eq!(
        cancellation_meta["cancellationKind"],
        "cockpit.operator-cancelled"
    );
    assert_eq!(
        cancellation_meta["structuredKeys"],
        json!(["cancellationKind", "cancellationReason"])
    );
    let dispatch_count = dispatches.rows.len();

    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": { "name": "tabs", "arguments": { "action": "list" } }
        })),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("was stopped and will not resume")),
        "post-stop body: {body:?}"
    );

    // The refusal itself must not have dispatched anything.
    assert_eq!(
        app.state
            .audit_log
            .list_dispatches(Default::default())
            .await?
            .rows
            .len(),
        dispatch_count
    );

    // Said once, not forever. A legacy connection is identified by its transport session,
    // so it has no handle to drop: refusing every call leaves it dead until the client
    // reconnects, which is a state agents report as "the browser is not running" rather
    // than recovering from.
    let (status, _headers, body) = request_json_with_headers(
        &app.router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "tools/call",
            "params": { "name": "tabs", "arguments": { "action": "list" } }
        })),
        &[("mcp-session-id", &session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["error"].is_null(),
        "the retry after the stop must work: {body:?}"
    );
    assert_eq!(
        app.state
            .audit_log
            .list_dispatches(Default::default())
            .await?
            .rows
            .len(),
        dispatch_count + 1,
        "the recovered call should have done real work"
    );

    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["items"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["sessionId"] != session_id))
    );

    let (status, body) = request_json(
        &app.router,
        "GET",
        "/api/v1/sessions?status=cancelled",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["sessionId"] == session_id))
    );
    drop(mock);
    Ok(())
}

/// The generated label only identifies a conversation. A handle-less `name_session` runs in a
/// hidden session of its own, so the task doing the work stays unnamed and its live row must
/// show the stored task title, the name the row keeps once it ends.
#[tokio::test]
async fn an_unnamed_live_session_lists_its_task_title() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "bbc headlines" } }),
        Some("claude-code"),
    )
    .await?;
    let work = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "run", "arguments": { "code": "return 1" } }),
        Some("claude-code"),
    )
    .await?;
    let session_id = work["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing session handle: {work}"))?;
    let session = app
        .state
        .sessions
        .lookup(&SessionId::new(session_id))
        .await
        .ok_or_else(|| anyhow::anyhow!("missing session"))?;
    app.state.audit_worker.flush_session(session_id).await?;
    let title = app
        .state
        .audit_log
        .get_task_summary(session_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing task"))?
        .title;

    let (listed, live) = listed_session_names(&app, session_id).await?;
    assert_ne!(listed, session.generated_label());
    assert_eq!(listed, title);
    assert_eq!(live, title);
    Ok(())
}

#[tokio::test]
async fn a_named_live_session_lists_the_agents_name() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;
    let named = stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "name_session", "arguments": { "name": "bbc headlines" } }),
        Some("claude-code"),
    )
    .await?;
    let session_id = named["result"]["_meta"]["com.browseros.neo/session"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing session handle: {named}"))?;
    stateless_mcp_request(
        &app.router,
        "tools/call",
        json!({ "name": "run", "arguments": { "code": "return 1", "session": session_id } }),
        Some("claude-code"),
    )
    .await?;
    app.state.audit_worker.flush_session(session_id).await?;

    let (listed, live) = listed_session_names(&app, session_id).await?;
    assert_eq!(listed, "bbc-headlines");
    assert_eq!(live, "bbc-headlines");
    Ok(())
}

/// The session's name in the history list and in the live list.
async fn listed_session_names(app: &TestApp, session_id: &str) -> anyhow::Result<(String, String)> {
    let mut names = Vec::with_capacity(2);
    for uri in ["/api/v1/sessions", "/api/v1/sessions?status=live"] {
        let (status, body) = request_json(&app.router, "GET", uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let name = body["items"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["sessionId"] == session_id))
            .and_then(|item| item["name"].as_str())
            .ok_or_else(|| anyhow::anyhow!("{uri} does not list {session_id}: {body}"))?;
        names.push(name.to_string());
    }
    let live = names.pop().unwrap_or_default();
    let listed = names.pop().unwrap_or_default();
    Ok((listed, live))
}

#[tokio::test]
async fn historical_sessions_reconcile_stored_live_status() -> anyhow::Result<()> {
    let app = test_app().await?;
    let disconnected = test_session(
        SessionId::new("disconnected-session"),
        "disconnected-agent",
        "codex",
    );
    let connected = test_session(
        SessionId::new("connected-session"),
        "connected-agent",
        "codex",
    );
    record_session_with_dispatch(&app, &disconnected).await?;
    record_session_with_dispatch(&app, &connected).await?;
    app.state
        .sessions
        .insert_for_testing(connected.clone())
        .await;

    for session in [&disconnected, &connected] {
        assert_eq!(
            app.state
                .audit_log
                .get_task_summary(session.id().as_str())
                .await?
                .map(|summary| summary.status),
            Some(TaskStatus::Live)
        );
    }

    let (status, body) = request_json(&app.router, "GET", "/api/v1/sessions", None).await?;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("sessions not array"))?;
    for (session_id, expected_status) in [
        (disconnected.id().as_str(), "done"),
        (connected.id().as_str(), "live"),
    ] {
        let summary = items
            .iter()
            .find(|item| item["sessionId"] == session_id)
            .ok_or_else(|| anyhow::anyhow!("missing session {session_id}"))?;
        assert_eq!(summary["status"], expected_status);

        let (status, detail) = request_json(
            &app.router,
            "GET",
            &format!("/api/v1/sessions/{session_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["session"]["status"], expected_status);
    }

    let (status, first_done_page) = request_json(
        &app.router,
        "GET",
        "/api/v1/sessions?status=done&limit=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_done_page["items"], json!([]));
    let next_cursor = first_done_page["nextCursor"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("filtered page dropped its cursor"))?;

    let (status, done) = request_json(
        &app.router,
        "GET",
        &format!("/api/v1/sessions?status=done&limit=1&cursor={next_cursor}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        done["items"].as_array().map(|items| {
            items
                .iter()
                .map(|item| item["sessionId"].as_str())
                .collect::<Vec<_>>()
        }),
        Some(vec![Some(disconnected.id().as_str())])
    );
    Ok(())
}

#[tokio::test]
async fn canonical_live_sessions_enrich_through_profile_identity() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    mock.add_tab(101, "target-exact", 1).await;
    mock.add_tab(102, "target-fallback", 1).await;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    let browser = app
        .state
        .browser
        .session()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing browser session"))?;
    assert_eq!(browser.pages.list().await?.len(), 2);
    let agents_dir = app.state.config.browserclaw_dir.join("agents");
    tokio::fs::create_dir_all(&agents_dir).await?;
    tokio::fs::write(
        agents_dir.join("stored-agent.json"),
        json!({
            "id": "stored-agent",
            "name": "Stored Agent",
            "harness": "Codex",
            "loginMode": "profile",
            "selectedSites": [],
            "approvals": {},
            "aclRuleIds": [],
            "customAclRules": [],
            "slug": "mcp",
            "mcpUrl": "http://127.0.0.1:9200/mcp",
            "status": "configured",
            "createdAt": "now",
            "updatedAt": "now"
        })
        .to_string(),
    )
    .await?;

    let stored_session = Session::new(
        SessionId::new("stored-session"),
        ClientIdentity::Profile {
            profile_id: ProfileId::new("stored-agent"),
            slug: "mcp".to_string(),
            label: "Stored Agent".to_string(),
        },
        ConversationIdentity::new("mcp", "agile-alpaca".to_string()),
        "Codex".to_string(),
        tokio::time::Instant::now(),
    );
    let ephemeral_session =
        test_session(SessionId::new("ephemeral-session"), "bright-beaver", "mcp");
    app.state
        .sessions
        .insert_for_testing(stored_session.clone())
        .await;
    app.state
        .sessions
        .insert_for_testing(ephemeral_session.clone())
        .await;
    record_session_with_dispatch(&app, &stored_session).await?;
    record_session_with_dispatch(&app, &ephemeral_session).await?;

    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-exact".to_string()),
            tab_id: 101,
            page_id: 1,
            session_id: stored_session.id().as_str().to_string(),
            agent_id: stored_session.convo_id().as_str().to_string(),
            slug: "mcp".to_string(),
            tool_name: "tabs".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-exact".to_string()),
        stored_session.id().as_str().to_string(),
        stored_session.convo_id().as_str().to_string(),
        1,
    );
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-fallback".to_string()),
            tab_id: 102,
            page_id: 2,
            session_id: ephemeral_session.id().as_str().to_string(),
            agent_id: ephemeral_session.convo_id().as_str().to_string(),
            slug: "mcp".to_string(),
            tool_name: "tabs".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        102,
        Some("target-fallback".to_string()),
        ephemeral_session.id().as_str().to_string(),
        ephemeral_session.convo_id().as_str().to_string(),
        1,
    );

    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    let rows = body["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("sessions not array"))?;
    let exact = rows
        .iter()
        .find(|row| row["sessionId"] == stored_session.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("missing exact session"))?;
    assert_eq!(exact["label"], "Stored Agent");
    assert_eq!(exact["harness"], "Codex");
    assert_eq!(exact["live"]["browserTabs"][0]["browserTabId"], 101);

    let fallback = rows
        .iter()
        .find(|row| row["sessionId"] == ephemeral_session.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("missing fallback session"))?;
    assert_eq!(fallback["label"], "mcp");
    assert!(fallback["harness"].is_null());
    assert_eq!(fallback["live"]["browserTabs"][0]["browserTabId"], 102);
    Ok(())
}

#[tokio::test]
async fn live_projection_filters_external_close() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    mock.add_tab(101, "target-old", 1).await;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    let browser = app
        .state
        .browser
        .session()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing browser session"))?;
    assert_eq!(browser.pages.list().await?.len(), 1);
    let session = test_session(SessionId::new("session-live"), "codex-agent", "codex");
    app.state.sessions.insert_for_testing(session.clone()).await;
    record_session_with_dispatch(&app, &session).await?;
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-old".to_string()),
            tab_id: 101,
            page_id: 1,
            session_id: session.id().as_str().to_string(),
            agent_id: session.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "snapshot".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-old".to_string()),
        session.id().as_str().to_string(),
        session.convo_id().as_str().to_string(),
        1,
    );
    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["live"]["browserTabs"][0]["browserTabId"],
        101
    );

    mock.remove_tab(101).await;
    let recording_request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions/session-live/recording/events")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header("x-recording-tab-id", "101")
        .header("x-recording-page-id", "1")
        .header("x-recording-target-id", "target-old")
        .body(Body::from("{\"ts\":1}\n"))?;
    let recording_response = app.router.clone().oneshot(recording_request).await?;
    assert_eq!(recording_response.status(), StatusCode::METHOD_NOT_ALLOWED);

    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["live"]["browserTabs"], json!([]));

    Ok(())
}

#[tokio::test]
async fn recording_live_stream_rejects_an_unknown_session() -> anyhow::Result<()> {
    let app = test_app().await?;
    assert_eq!(
        request_status(
            &app.router,
            "GET",
            "/api/v1/sessions/does-not-exist/recording/live",
        )
        .await?,
        StatusCode::NOT_FOUND,
    );
    Ok(())
}

#[tokio::test]
async fn live_projection_refreshes_metadata_and_preview_uses_current_target() -> anyhow::Result<()>
{
    let mock = MockCdp::start().await?;
    mock.add_tab(101, "target-old", 1).await;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    let session = test_session(SessionId::new("session-live"), "codex-agent", "codex");
    app.state.sessions.insert_for_testing(session.clone()).await;
    record_session_with_dispatch(&app, &session).await?;
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-old".to_string()),
            tab_id: 101,
            page_id: 1,
            session_id: session.id().as_str().to_string(),
            agent_id: session.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "navigate".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-old".to_string()),
        session.id().as_str().to_string(),
        session.convo_id().as_str().to_string(),
        1,
    );

    mock.update_tab(
        101,
        "target-old",
        "https://example.com/after-navigation",
        "After navigation",
    )
    .await;
    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["live"]["browserTabs"][0]["url"],
        "https://example.com/after-navigation"
    );
    assert_eq!(
        body["items"][0]["live"]["browserTabs"][0]["title"],
        "After navigation"
    );
    mock.update_tab(
        101,
        "target-new",
        "https://example.com/reused",
        "Replacement tab",
    )
    .await;
    let captures_before = mock.captures.lock().await.len();
    let browser = app
        .state
        .browser
        .session()
        .await
        .ok_or_else(|| anyhow::anyhow!("missing browser session"))?;
    assert!(
        browser
            .screenshot_for_target(
                PageId(1),
                &TargetId::from("target-old".to_string()),
                ScreenshotCaptureOptions::default(),
            )
            .await?
            .is_none()
    );
    assert_eq!(mock.captures.lock().await.len(), captures_before);
    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["live"]["browserTabs"][0]["browserTabId"],
        101
    );
    assert_eq!(body["items"][0]["live"]["browserTabs"][0]["toolCount"], 0);
    assert_eq!(
        request_status(&app.router, "GET", "/api/v1/sessions/session-live/preview",).await?,
        StatusCode::OK
    );

    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-new".to_string()),
            tab_id: 101,
            page_id: 1,
            session_id: session.id().as_str().to_string(),
            agent_id: session.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "navigate".to_string(),
        })
        .await;
    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["live"]["browserTabs"][0]["toolCount"], 1);
    assert_eq!(
        request_status(&app.router, "GET", "/api/v1/sessions/session-live/preview",).await?,
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
async fn session_previews_capture_each_sessions_owned_target() -> anyhow::Result<()> {
    let mock = MockCdp::start().await?;
    mock.add_tab(101, "target-1", 1).await;
    mock.add_tab(102, "target-2", 2).await;
    let app = mock_native_app(&mock).await?;
    app.state.browser.connect_once_for_testing().await?;
    wait_for_cdp_connected(&app).await?;

    for (page_id, target_id, agent_id) in [(1, "target-1", "agent-a"), (2, "target-2", "agent-b")] {
        let session = test_session(
            SessionId::new(format!("session-{target_id}")),
            agent_id,
            "codex",
        );
        app.state.sessions.insert_for_testing(session.clone()).await;
        record_session_with_dispatch(&app, &session).await?;
        app.state
            .tab_activity
            .record_tool(RecordToolInput {
                target_id: TargetId::from(target_id.to_string()),
                tab_id: i64::from(page_id) + 100,
                page_id,
                session_id: format!("session-{target_id}"),
                agent_id: agent_id.to_string(),
                slug: "codex".to_string(),
                tool_name: "tabs".to_string(),
            })
            .await;
        app.state.session_tabs.enqueue_claim_tab_for_session(
            i64::from(page_id) + 100,
            Some(target_id.to_string()),
            session.id().as_str().to_string(),
            session.convo_id().as_str().to_string(),
            1,
        );
    }

    assert_eq!(
        request_status(&app.router, "GET", "/api/v1/sessions?status=live").await?,
        StatusCode::OK
    );
    for session_id in ["session-target-1", "session-target-2"] {
        assert_eq!(
            request_status(
                &app.router,
                "GET",
                &format!("/api/v1/sessions/{session_id}/preview"),
            )
            .await?,
            StatusCode::OK
        );
    }

    let captures = mock.captures.lock().await.clone();
    for session_id in ["session-target-1", "session-target-2"] {
        let (_, params) = captures
            .iter()
            .find(|(session, _)| session == session_id)
            .ok_or_else(|| anyhow::anyhow!("missing screenshot capture for {session_id}"))?;
        assert_eq!(
            params,
            &json!({
                "format": "jpeg",
                "fromSurface": true,
                "captureBeyondViewport": false,
                "quality": 50
            })
        );
    }

    drop(mock);
    Ok(())
}

fn test_session(session_id: SessionId, agent_id: &str, slug: &str) -> Arc<Session> {
    let generated_label = agent_id
        .strip_prefix(&format!("{slug}-"))
        .unwrap_or(agent_id)
        .to_string();
    Session::new(
        session_id,
        ClientIdentity::Ephemeral {
            slug: slug.to_string(),
            label: slug.to_string(),
        },
        ConversationIdentity::new(slug, generated_label),
        "Codex".to_string(),
        tokio::time::Instant::now(),
    )
}

/// A request outlives the agent that opened it, so the live list keeps showing it after that
/// session disconnects; otherwise the person has nothing to hand the request back from.
#[tokio::test]
async fn a_help_request_stays_listed_after_its_session_disconnects() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session_id = initialize_mcp(&app).await?;
    let id = SessionId::new(session_id.clone());
    let session = live_session(&app, &id).await?;
    record_session_with_dispatch(&app, &session).await?;
    app.state
        .help
        .open(
            &id,
            claw_server::services::help::HelpOpenParams {
                request_id: "help-orphan".into(),
                reason: "Enter the code".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(7),
                url: Some("https://example.com/login".into()),
                title: Some("Sign in".into()),
            },
        )
        .await;
    assert!(
        app.state
            .sessions
            .remove(&id, "closed", Some("transport closed"))
            .await?
    );

    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    let item = body["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["sessionId"] == session_id))
        .ok_or_else(|| anyhow::anyhow!("the orphaned request is not listed: {body}"))?;
    assert_eq!(item["live"]["helpRequest"]["requestId"], "help-orphan");
    assert_eq!(item["live"]["helpRequest"]["browserTabId"], 7);

    let (status, body) = request_json(
        &app.router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/help/resolve"),
        Some(json!({ "note": "signed in" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["resolved"], true);

    let (_, body) = request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert!(
        body["items"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["sessionId"] != session_id))
    );
    Ok(())
}

#[tokio::test]
async fn a_finished_task_with_a_leftover_request_cannot_be_stopped() -> anyhow::Result<()> {
    assert_leftover_help_stop("completed", StatusCode::CONFLICT).await
}

#[tokio::test]
async fn a_disconnected_task_with_pending_help_can_be_stopped() -> anyhow::Result<()> {
    assert_leftover_help_stop("transport closed", StatusCode::OK).await
}

async fn assert_leftover_help_stop(reason: &str, expected: StatusCode) -> anyhow::Result<()> {
    let app = test_app().await?;
    let session_id = initialize_mcp(&app).await?;
    let id = SessionId::new(session_id.clone());
    let session = live_session(&app, &id).await?;
    record_session_with_dispatch(&app, &session).await?;
    app.state
        .help
        .open(
            &id,
            claw_server::services::help::HelpOpenParams {
                request_id: "help-orphan".into(),
                reason: "Enter the code".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(7),
                url: Some("https://example.com/login".into()),
                title: Some("Sign in".into()),
            },
        )
        .await;
    assert!(
        app.state
            .sessions
            .remove(&id, "closed", Some(reason))
            .await?
    );

    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/sessions?status=live", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["sessionId"] == session_id)),
        expected == StatusCode::OK,
    );
    let (status, _) = request_json(
        &app.router,
        "POST",
        &format!("/api/v1/sessions/{session_id}/cancel"),
        None,
    )
    .await?;
    assert_eq!(status, expected);
    assert_eq!(
        app.state.help.waiting_owners().await.contains(&id),
        expected == StatusCode::CONFLICT,
    );
    Ok(())
}

async fn record_session_with_dispatch(app: &TestApp, session: &Session) -> anyhow::Result<()> {
    app.state
        .audit_log
        .record_session_start(
            session.id().as_str(),
            session.convo_id().as_str(),
            session.agent().slug(),
            session.agent().label(),
            session.agent().label(),
            "1.0",
        )
        .await?;
    app.state
        .audit_log
        .record_tool_dispatch(RecordToolDispatchInput {
            agent_id: session.convo_id().as_str().to_string(),
            slug: session.agent().slug().to_string(),
            agent_label: session.agent().label().to_string(),
            session_id: session.id().as_str().to_string(),
            tool_name: "snapshot".to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: bounded_args_json(&json!({})),
            result_meta: result_meta(false, false, &json!({}), 0),
            duration_ms: 1,
            dispatch_id: DispatchId::new(),
            created_at: None,
            parent_dispatch_id: None,
            tool_input_token_estimate: 1,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        })
        .await?;
    Ok(())
}

async fn initialize_mcp(app: &TestApp) -> anyhow::Result<String> {
    initialize_mcp_with(app, assert_catalog_instructions).await
}

async fn initialize_mcp_with(
    app: &TestApp,
    check_instructions: impl FnOnce(&Value),
) -> anyhow::Result<String> {
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "Codex", "version": "1.0" }
        }
    });
    let (status, headers, body) =
        request_json_with_headers(&app.router, "POST", "/mcp", Some(initialize), &[]).await?;
    assert_eq!(status, StatusCode::OK, "initialize body: {body:?}");
    assert_eq!(body["result"]["serverInfo"]["name"], "browseros-neo");
    assert_eq!(body["result"]["serverInfo"]["title"], "BrowserOS neo");
    check_instructions(&body);
    register_mcp_session(app, &headers).await
}

fn assert_catalog_instructions(body: &Value) {
    assert!(
        body["result"]["instructions"].as_str().is_some_and(
            |instructions| instructions.starts_with("BrowserOS neo — the browser for agents")
        )
    );
}

async fn register_mcp_session(app: &TestApp, headers: &HeaderMap) -> anyhow::Result<String> {
    let session_id = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("missing mcp-session-id"))?;
    send_initialized(&app.router, &session_id).await?;
    wait_for_session_registration(app, &session_id).await?;
    Ok(session_id)
}

fn tabs_new_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": "tabs",
            "arguments": { "action": "new", "url": "https://example.com" }
        }
    })
}

fn name_session_request(id: u64, name: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": "name_session",
            "arguments": { "name": name }
        }
    })
}

/// The initialized notification is acknowledged before the service finishes
/// registering the session, so an immediate tool call can race the registry.
async fn wait_for_session_registration(app: &TestApp, session_id: &str) -> anyhow::Result<()> {
    for _ in 0..50 {
        if app
            .state
            .sessions
            .contains(&SessionId::new(session_id.to_string()))
            .await
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::bail!("initialized notification did not register session {session_id}");
}

async fn send_initialized(router: &Router, session_id: &str) -> anyhow::Result<()> {
    let (status, _headers, _body) = request_json_with_headers(
        router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        })),
        &[("mcp-session-id", session_id)],
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    Ok(())
}

async fn wait_for_cdp_connected(app: &TestApp) -> anyhow::Result<()> {
    for _ in 0..120 {
        if app.state.browser.state().connected {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(anyhow::anyhow!("mock CDP did not connect"))
}

async fn wait_for_distinct_session_groups(
    ownership: &Arc<PageOwnership>,
    key_a: &ConvoId,
    key_b: &ConvoId,
) -> anyhow::Result<(String, String)> {
    for _ in 0..100 {
        let group_a = ownership.tab_group_ref(key_a).await;
        let group_b = ownership.tab_group_ref(key_b).await;
        if let (Some(group_a), Some(group_b)) = (group_a, group_b) {
            return Ok((group_a, group_b));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::bail!("session tab groups were not created")
}

struct MockCdp {
    cdp_port: u16,
    tabs: Arc<tokio::sync::Mutex<Vec<MockTab>>>,
    captures: Arc<tokio::sync::Mutex<Vec<(String, Value)>>>,
    group_updates: Arc<tokio::sync::Mutex<Vec<Value>>>,
    tasks: Vec<JoinHandle<()>>,
}

impl MockCdp {
    async fn start() -> anyhow::Result<Self> {
        let tabs = Arc::new(tokio::sync::Mutex::new(Vec::<MockTab>::new()));
        let captures = Arc::new(tokio::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let group_updates = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let ws_listener = TcpListener::bind("127.0.0.1:0").await?;
        let ws_addr = ws_listener.local_addr()?;
        let ws_tabs = tabs.clone();
        let ws_captures = captures.clone();
        let ws_group_updates = group_updates.clone();
        let ws_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _addr)) = ws_listener.accept().await else {
                    break;
                };
                let tabs = ws_tabs.clone();
                let captures = ws_captures.clone();
                let group_updates = ws_group_updates.clone();
                tokio::spawn(async move {
                    let _ = handle_mock_ws(stream, tabs, captures, group_updates).await;
                });
            }
        });

        let http_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cdp_port = http_listener.local_addr()?.port();
        let http_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _addr)) = http_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _ = handle_mock_http(stream, ws_addr.port()).await;
                });
            }
        });

        Ok(Self {
            cdp_port,
            tabs,
            captures,
            group_updates,
            tasks: vec![ws_task, http_task],
        })
    }

    async fn add_tab(&self, tab_id: i64, target_id: &str, window_id: i64) {
        self.tabs.lock().await.push(MockTab {
            tab_id,
            target_id: target_id.to_string(),
            url: format!("https://example.com/{target_id}"),
            title: format!("Tab {tab_id}"),
            group_id: None,
            window_id,
        });
    }

    async fn remove_tab(&self, tab_id: i64) {
        self.tabs.lock().await.retain(|tab| tab.tab_id != tab_id);
    }

    async fn update_tab(&self, tab_id: i64, target_id: &str, url: &str, title: &str) {
        if let Some(tab) = self
            .tabs
            .lock()
            .await
            .iter_mut()
            .find(|tab| tab.tab_id == tab_id)
        {
            tab.target_id = target_id.to_string();
            tab.url = url.to_string();
            tab.title = title.to_string();
        }
    }
}

impl Drop for MockCdp {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[derive(Clone)]
struct MockTab {
    tab_id: i64,
    target_id: String,
    url: String,
    title: String,
    group_id: Option<String>,
    window_id: i64,
}

async fn handle_mock_http(mut stream: TcpStream, ws_port: u16) -> anyhow::Result<()> {
    let mut buffer = [0_u8; 1024];
    let read = stream.read(&mut buffer).await?;
    let request = std::str::from_utf8(&buffer[..read]).unwrap_or_default();
    let (status, body) = if request.starts_with("GET /json/version ") {
        (
            "200 OK",
            json!({
                "Browser": "BrowserOS Mock",
                "Protocol-Version": "1.3",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{ws_port}/devtools/browser/mock")
            })
            .to_string(),
        )
    } else {
        ("404 Not Found", json!({ "error": "not found" }).to_string())
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

async fn handle_mock_ws(
    stream: TcpStream,
    tabs: Arc<tokio::sync::Mutex<Vec<MockTab>>>,
    captures: Arc<tokio::sync::Mutex<Vec<(String, Value)>>>,
    group_updates: Arc<tokio::sync::Mutex<Vec<Value>>>,
) -> anyhow::Result<()> {
    let mut ws = accept_async(stream).await?;
    while let Some(message) = ws.next().await {
        let message = message?;
        let text = match message {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8(bytes.to_vec()).unwrap_or_default(),
            Message::Close(_) => return Ok(()),
            Message::Ping(bytes) => {
                ws.send(Message::Pong(bytes)).await?;
                continue;
            }
            Message::Pong(_) | Message::Frame(_) => continue,
        };
        let request: Value = serde_json::from_str(&text)?;
        let id = request
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow::anyhow!("missing CDP id"))?;
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing CDP method"))?;
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        let session = request
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let result =
            handle_mock_cdp_method(method, params.clone(), session.as_deref(), tabs.clone()).await;
        if method == "Page.captureScreenshot" {
            captures
                .lock()
                .await
                .push((session.clone().unwrap_or_default(), params));
        } else if method == "Browser.updateTabGroup" {
            group_updates.lock().await.push(params);
        }
        let response = match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(message) => json!({ "id": id, "error": { "code": -32000, "message": message } }),
        };
        ws.send(Message::Text(response.to_string().into())).await?;
    }
    Ok(())
}

async fn handle_mock_cdp_method(
    method: &str,
    params: Value,
    session: Option<&str>,
    tabs: Arc<tokio::sync::Mutex<Vec<MockTab>>>,
) -> Result<Value, String> {
    match method {
        // A new tab opens on about:blank and is then navigated; the navigation commits the
        // requested URL on the tab whose session sent it.
        "Page.navigate" => {
            let target = session.and_then(|session| session.strip_prefix("session-"));
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(tab) = tabs
                .lock()
                .await
                .iter_mut()
                .find(|tab| Some(tab.target_id.as_str()) == target)
            {
                tab.url = url.to_string();
            }
            Ok(json!({ "frameId": "frame", "loaderId": "loader" }))
        }
        "Browser.getVersion" => Ok(json!({ "product": "BrowserOS Mock" })),
        "Browser.getTabs" => {
            let tabs = tabs.lock().await;
            Ok(json!({ "tabs": tabs.iter().map(tab_json).collect::<Vec<_>>() }))
        }
        "Browser.createTab" => {
            let mut tabs = tabs.lock().await;
            let tab_id = i64::try_from(tabs.len()).unwrap_or(0) + 1;
            let tab = MockTab {
                tab_id,
                target_id: format!("target-{tab_id}"),
                url: params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("about:blank")
                    .to_string(),
                title: format!("Tab {tab_id}"),
                group_id: None,
                window_id: 1,
            };
            tabs.push(tab.clone());
            Ok(json!({ "tab": tab_json(&tab) }))
        }
        "Browser.getActiveTab" => {
            let tabs = tabs.lock().await;
            let window_id = params.get("windowId").and_then(Value::as_i64);
            let tab = tabs
                .iter()
                .find(|tab| Some(tab.window_id) == window_id)
                .cloned();
            match tab {
                Some(tab) => Ok(json!({ "tab": tab_json(&tab) })),
                None => Ok(json!({})),
            }
        }
        "Browser.getTabInfo" => {
            let tabs = tabs.lock().await;
            let tab_id = params.get("tabId").and_then(Value::as_i64);
            let target_id = params.get("targetId").and_then(Value::as_str);
            let tab = tabs
                .iter()
                .find(|tab| Some(tab.tab_id) == tab_id || Some(tab.target_id.as_str()) == target_id)
                .cloned()
                .ok_or_else(|| "tab not found".to_string())?;
            Ok(json!({ "tab": tab_json(&tab) }))
        }
        "Target.attachToTarget" => {
            let target_id = params
                .get("targetId")
                .and_then(Value::as_str)
                .unwrap_or("target");
            Ok(json!({ "sessionId": format!("session-{target_id}") }))
        }
        "Page.enable"
        | "DOM.enable"
        | "Runtime.enable"
        | "Accessibility.enable"
        | "Runtime.runIfWaitingForDebugger"
        | "Target.setAutoAttach" => Ok(json!({})),
        "Page.captureScreenshot" => Ok(json!({ "data": "anBlZw==" })),
        "Browser.createTabGroup" => {
            let mut tabs = tabs.lock().await;
            let group_id = format!(
                "group-{}",
                tabs.iter()
                    .filter_map(|tab| tab.group_id.as_deref())
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    + 1
            );
            let tab_ids = params
                .get("tabIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for id in &tab_ids {
                if let Some(tab_id) = id.as_i64()
                    && let Some(tab) = tabs.iter_mut().find(|tab| tab.tab_id == tab_id)
                {
                    tab.group_id = Some(group_id.clone());
                }
            }
            Ok(json!({
                "group": {
                    "groupId": group_id,
                    "windowId": 1,
                    "title": params.get("title").and_then(Value::as_str).unwrap_or("group"),
                    "color": "blue",
                    "collapsed": false,
                    "tabIds": tab_ids
                }
            }))
        }
        "Browser.addTabsToGroup" => {
            let group_id = params
                .get("groupId")
                .and_then(Value::as_str)
                .unwrap_or("group-1")
                .to_string();
            let mut tabs = tabs.lock().await;
            let tab_ids = params
                .get("tabIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for id in &tab_ids {
                if let Some(tab_id) = id.as_i64()
                    && let Some(tab) = tabs.iter_mut().find(|tab| tab.tab_id == tab_id)
                {
                    tab.group_id = Some(group_id.clone());
                }
            }
            let grouped_ids = tabs
                .iter()
                .filter(|tab| tab.group_id.as_deref() == Some(group_id.as_str()))
                .map(|tab| tab.tab_id)
                .collect::<Vec<_>>();
            Ok(json!({
                "group": {
                    "groupId": group_id,
                    "windowId": 1,
                    "title": "group",
                    "color": "blue",
                    "collapsed": false,
                    "tabIds": grouped_ids
                }
            }))
        }
        "Browser.updateTabGroup" => {
            let group_id = params
                .get("groupId")
                .and_then(Value::as_str)
                .unwrap_or("group-1");
            let tabs = tabs.lock().await;
            let grouped_ids = tabs
                .iter()
                .filter(|tab| tab.group_id.as_deref() == Some(group_id))
                .map(|tab| tab.tab_id)
                .collect::<Vec<_>>();
            Ok(json!({
                "group": {
                    "groupId": group_id,
                    "windowId": 1,
                    "title": params.get("title").and_then(Value::as_str).unwrap_or("group"),
                    "color": params.get("color").and_then(Value::as_str).unwrap_or("blue"),
                    "collapsed": params.get("collapsed").and_then(Value::as_bool).unwrap_or(false),
                    "tabIds": grouped_ids
                }
            }))
        }
        _ => Ok(json!({})),
    }
}

fn tab_json(tab: &MockTab) -> Value {
    let mut value = json!({
        "tabId": tab.tab_id,
        "targetId": tab.target_id,
        "url": tab.url,
        "title": tab.title,
        "isActive": true,
        "isLoading": false,
        "loadProgress": 1.0,
        "isPinned": false,
        "isHidden": false,
        "windowId": tab.window_id,
        "index": tab.tab_id - 1
    });
    if let (Value::Object(object), Some(group_id)) = (&mut value, &tab.group_id) {
        object.insert("groupId".to_string(), json!(group_id));
    }
    value
}

/// A hosted server refuses the tools it hides with what to do instead, and starts no
/// session for them.
#[tokio::test]
async fn hosted_mode_refuses_hidden_tools_with_the_alternative() -> anyhow::Result<()> {
    let app = hosted_test_app().await?;
    for (tool, expected) in [
        ("name_session", "taskName"),
        ("save_skill", "Skills are not available"),
        ("mark_skill_run", "Skills are not available"),
        ("request_human_help", "tell the user"),
        ("await_human_help", "tell the user"),
    ] {
        let body = stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": tool, "arguments": { "name": "task", "reason": "sign in" } }),
            Some("Claude Code"),
        )
        .await?;
        assert_eq!(body["result"]["isError"], true, "{body}");
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains(expected), "{tool}: {text}");
        assert!(
            body["result"]["_meta"]["com.browseros.neo/session"].is_null(),
            "{body}"
        );
    }
    Ok(())
}

/// `taskName` on any call names the session before the tool runs, and a value that cannot
/// become a label fails the call without touching the name. Desktop accepts it too, though
/// only hosted advertises it.
#[tokio::test]
async fn task_name_on_any_call_names_the_session() -> anyhow::Result<()> {
    for app in [hosted_test_app().await?, test_app().await?] {
        let mode = app.state.config.mode;
        let first = stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": "tabs", "arguments": {
                "action": "list", "taskName": "Invoice Processing"
            } }),
            Some("Claude Code"),
        )
        .await?;
        let handle = first["result"]["_meta"]["com.browseros.neo/session"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("{mode:?}: missing session handle: {first}"))?;
        let session = app
            .state
            .sessions
            .lookup(&SessionId::new(handle))
            .await
            .ok_or_else(|| anyhow::anyhow!("{mode:?}: missing session"))?;
        assert_eq!(session.label().await, "invoice-processing", "{mode:?}");

        let rejected = stateless_mcp_request(
            &app.router,
            "tools/call",
            json!({ "name": "tabs", "arguments": {
                "action": "list", "session": handle, "taskName": "!!!"
            } }),
            Some("Claude Code"),
        )
        .await?;
        assert_eq!(rejected["result"]["isError"], true, "{rejected}");
        let text = rejected["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("taskName"), "{mode:?}: {text}");
        assert_eq!(session.label().await, "invoice-processing", "{mode:?}");
    }
    Ok(())
}

#[tokio::test]
async fn help_events_announce_each_change_to_the_open_requests() -> anyhow::Result<()> {
    use claw_server::services::help::HelpOpenParams;

    let app = test_app().await?;
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/help/events")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())?;
    let response = app.router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"))
    );
    let mut body = response.into_body().into_data_stream();
    let mut pending = Vec::new();
    let mut next_version = async || -> anyhow::Result<u64> {
        loop {
            if let Some(event) = take_sse_event(&mut pending) {
                let event = std::str::from_utf8(&event)?;
                if !event.lines().any(|line| line == "event: help") {
                    continue;
                }
                return sse_json(event)?["version"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("no version in {event:?}"));
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), body.next())
                .await?
                .ok_or_else(|| anyhow::anyhow!("help stream ended"))??;
            pending.extend_from_slice(&chunk);
        }
    };

    // Sent at once, so a listener that connects mid-request reads straight away.
    let first = next_version().await?;
    let session = SessionId::new("help-events");
    app.state
        .help
        .open(
            &session,
            HelpOpenParams {
                request_id: "r1".to_string(),
                reason: "Sign in".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(3),
                url: None,
                title: None,
            },
        )
        .await;
    assert!(next_version().await? > first);
    Ok(())
}

#[tokio::test]
async fn claude_desktop_extension_reports_what_claude_has_installed() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, body) =
        request_json(&app.router, "GET", "/api/v1/claude-desktop/extension", None).await?;
    assert_eq!(status, StatusCode::OK);
    let extension: claw_api::models::ClaudeDesktopExtension = serde_json::from_value(body)?;
    // The test home has no Claude record, whatever this machine has installed.
    assert!(!extension.installed);
    assert!(!extension.update_available);
    assert_eq!(extension.available_version, "0.5.0");
    Ok(())
}

#[cfg(unix)]
#[path = "playwright/routes.rs"]
mod playwright;

/// Records one failed dispatch whose audit meta carries `mark`, the way the audit observer marks
/// a call the plan turned away.
async fn record_marked_dispatch(
    app: &TestApp,
    session: &Session,
    tool: &str,
    mark: &str,
) -> anyhow::Result<()> {
    record_session_with_dispatch(app, session).await?;
    let mut meta: Value = serde_json::from_str(&result_meta(true, false, &json!({}), 1))?;
    meta["planWithheld"] = json!(mark);
    app.state
        .audit_log
        .record_tool_dispatch(RecordToolDispatchInput {
            agent_id: session.convo_id().as_str().to_string(),
            slug: session.agent().slug().to_string(),
            agent_label: session.agent().label().to_string(),
            session_id: session.id().as_str().to_string(),
            tool_name: tool.to_string(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: None,
            title: None,
            args_json: bounded_args_json(&json!({})),
            result_meta: meta.to_string(),
            duration_ms: 1,
            dispatch_id: DispatchId::new(),
            created_at: None,
            parent_dispatch_id: None,
            tool_input_token_estimate: 1,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
        })
        .await?;
    Ok(())
}

/// Task detail names the profile a task was set to, says when it stopped because ultrafast is
/// off, and says when a Free agent's profile choice was refused.
#[tokio::test]
async fn session_detail_explains_profile_choice_and_plan_stops() -> anyhow::Result<()> {
    let app = test_app().await?;
    let stopped = test_session(SessionId::new("session-profile-stop"), "codex-a", "codex");
    record_marked_dispatch(&app, &stopped, "navigate", "profileStop").await?;
    app.state
        .targets
        .set(
            stopped.id(),
            browseros_core::target::TargetIntent {
                browser_profile_id: browseros_core::BrowserProfileId("native-work".into()),
                directory: "Profile 1".into(),
                name: "Work".into(),
                window: None,
            },
        )
        .await?;
    let (status, detail) = request_json(
        &app.router,
        "GET",
        "/api/v1/sessions/session-profile-stop",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["session"]["browserProfile"]["name"], "Work");
    assert_eq!(detail["session"]["stopReason"], "profileNeedsUltrafast");
    assert!(detail["session"]["profileLocked"].is_null(), "{detail}");

    let refused = test_session(SessionId::new("session-profile-locked"), "codex-b", "codex");
    record_marked_dispatch(&app, &refused, "browser_target", "profileLocked").await?;
    let (status, detail) = request_json(
        &app.router,
        "GET",
        "/api/v1/sessions/session-profile-locked",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["session"]["profileLocked"], true);
    assert!(detail["session"]["stopReason"].is_null(), "{detail}");
    assert!(detail["session"]["browserProfile"].is_null(), "{detail}");
    Ok(())
}
