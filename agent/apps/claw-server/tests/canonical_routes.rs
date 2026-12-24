//! In-process coverage of the canonical contract routes. These tests drive the
//! full router over seeded app state and a scripted browser via tower, without
//! a separate network process.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use browseros_cdp::{CdpError, CdpEvent, SessionId as CdpSessionId, TargetedEvents};
use browseros_core::{BrowserSession, BrowserSessionHooks, CdpConnection, TargetId};
use claw_server::{
    AppState, build_router,
    config::Config,
    db::audit_log::{RecordToolDispatchInput, TaskStatus, bounded_args_json, result_meta},
    identity::{ClientIdentity, ClientInfo, ConversationIdentity},
    ids::{DispatchId, ProfileId, SessionId},
    services::cockpit::RecordToolInput,
    services::sessions::Session,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::{Notify, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const BROWSERCLAW_EXTENSION_ORIGIN: &str = "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc";
const EXPECTED_ALLOW_METHODS: &str = "GET,POST,PUT,PATCH,DELETE,OPTIONS";
const EXPECTED_ALLOW_HEADERS: &str = "accept,content-type,authorization,mcp-session-id,mcp-protocol-version,last-event-id,x-recording-batch-id,x-recording-tab-id,x-recording-document-id,x-recording-has-gap";

#[path = "canonical_routes/watch.rs"]
mod watch;

struct TestApp {
    router: Router,
    state: AppState,
    connection: Arc<FixtureConnection>,
    _dir: TempDir,
}

struct FixtureConnection {
    watch: watch::Browser,
    events: broadcast::Sender<Arc<CdpEvent>>,
    targeted: TargetedEvents,
    tabs: tokio::sync::Mutex<Vec<Value>>,
    get_tabs_calls: AtomicUsize,
    fail_next_get_tabs: AtomicBool,
    next_get_tabs_gate: tokio::sync::Mutex<Option<Arc<GetTabsGate>>>,
    next_capture_gate: tokio::sync::Mutex<Option<Arc<GetTabsGate>>>,
    capture_calls: AtomicUsize,
}

struct GetTabsGate {
    entered: Notify,
    release: Notify,
}

impl GetTabsGate {
    async fn wait_until_entered(&self) {
        self.entered.notified().await;
    }

    fn release(&self) {
        self.release.notify_one();
    }
}

impl FixtureConnection {
    fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(1);
        Arc::new(Self {
            events,
            watch: watch::Browser::default(),
            targeted: TargetedEvents::default(),
            tabs: tokio::sync::Mutex::new((1..=8).map(fixture_tab).collect()),
            get_tabs_calls: AtomicUsize::new(0),
            fail_next_get_tabs: AtomicBool::new(false),
            next_get_tabs_gate: tokio::sync::Mutex::new(None),
            next_capture_gate: tokio::sync::Mutex::new(None),
            capture_calls: AtomicUsize::new(0),
        })
    }

    fn reset_get_tabs_calls(&self) {
        self.get_tabs_calls.store(0, Ordering::SeqCst);
    }

    fn get_tabs_calls(&self) -> usize {
        self.get_tabs_calls.load(Ordering::SeqCst)
    }

    fn capture_calls(&self) -> usize {
        self.capture_calls.load(Ordering::SeqCst)
    }

    fn fail_next_get_tabs(&self) {
        self.fail_next_get_tabs.store(true, Ordering::SeqCst);
    }

    async fn gate_next_get_tabs(&self) -> Arc<GetTabsGate> {
        let gate = Arc::new(GetTabsGate {
            entered: Notify::new(),
            release: Notify::new(),
        });
        *self.next_get_tabs_gate.lock().await = Some(gate.clone());
        gate
    }

    async fn remove_tab(&self, tab_id: i64) {
        self.tabs
            .lock()
            .await
            .retain(|tab| tab["tabId"].as_i64() != Some(tab_id));
    }
}

impl CdpConnection for FixtureConnection {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a browseros_core::SessionId>,
    ) -> futures_util::future::BoxFuture<'a, Result<Value, browseros_cdp::CdpError>> {
        self.send_at_epoch(self.connection_epoch(), method, params, session)
    }

    fn send_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params: Value,
        session: Option<&'a CdpSessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(async move {
            if expected_epoch != self.connection_epoch() {
                return Err(browseros_cdp::CdpError::ConnectionEpochChanged {
                    expected: expected_epoch,
                    actual: self.connection_epoch(),
                });
            }
            if let Some(reply) = self.watch.reply(method, &params, session).await {
                return Ok(reply);
            }
            match method {
                "Browser.getTabs" => {
                    self.get_tabs_calls.fetch_add(1, Ordering::SeqCst);
                    let tabs = self.tabs.lock().await.clone();
                    if let Some(gate) = self.next_get_tabs_gate.lock().await.take() {
                        gate.entered.notify_one();
                        gate.release.notified().await;
                    }
                    if self.fail_next_get_tabs.swap(false, Ordering::SeqCst) {
                        return Err(CdpError::Protocol {
                            code: -32000,
                            message: "get tabs failed".to_string(),
                        });
                    }
                    Ok(json!({ "tabs": tabs }))
                }
                "Browser.getTabInfo" => {
                    let tab_id = params.get("tabId").and_then(Value::as_i64);
                    let tab = self
                        .tabs
                        .lock()
                        .await
                        .iter()
                        .find(|tab| tab["tabId"].as_i64() == tab_id)
                        .cloned()
                        .ok_or_else(|| CdpError::Protocol {
                            code: -32000,
                            message: "tab not found".to_string(),
                        })?;
                    Ok(json!({ "tab": tab }))
                }
                "Target.attachToTarget" => Ok(json!({
                    "sessionId": format!(
                        "session-{}",
                        params["targetId"].as_str().unwrap_or("missing")
                    )
                })),
                "Page.captureScreenshot" => {
                    let call = self.capture_calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(gate) = self.next_capture_gate.lock().await.take() {
                        gate.entered.notify_one();
                        gate.release.notified().await;
                    }
                    let target = session.map(CdpSessionId::as_str).unwrap_or("missing");
                    let marker = if target == "session-target-7" { 7 } else { 8 };
                    Ok(json!({ "data": BASE64_STANDARD.encode([0xff, 0xd8, marker, call as u8]) }))
                }
                _ => Ok(json!({})),
            }
        })
    }

    fn send_raw_json<'a>(
        &'a self,
        _method: &'a str,
        _params_json: &'a str,
        _session: Option<&'a CdpSessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async { Ok("{}".to_string()) })
    }

    fn send_raw_json_at_epoch<'a>(
        &'a self,
        expected_epoch: u64,
        method: &'a str,
        params_json: &'a str,
        session: Option<&'a browseros_core::SessionId>,
    ) -> futures_util::future::BoxFuture<'a, Result<String, browseros_cdp::CdpError>> {
        Box::pin(async move {
            let params = serde_json::from_str(params_json).map_err(|error| {
                browseros_cdp::CdpError::Protocol {
                    code: -1,
                    message: error.to_string(),
                }
            })?;
            Ok(self
                .send_at_epoch(expected_epoch, method, params, session)
                .await?
                .to_string())
        })
    }

    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.events.subscribe()
    }

    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.targeted.subscribe(method)
    }

    fn is_connected(&self) -> bool {
        true
    }

    fn connection_epoch(&self) -> u64 {
        self.watch.epoch.load(Ordering::SeqCst) + 1
    }
}

fn fixture_tab(page_id: i64) -> Value {
    let (tab_id, target_id, url, title) = match page_id {
        7 => (
            101,
            "target-7".to_string(),
            "https://browseros.com".to_string(),
            "BrowserOS".to_string(),
        ),
        8 => (
            102,
            "target-8".to_string(),
            "https://example.com".to_string(),
            "Example".to_string(),
        ),
        _ => (
            page_id,
            format!("fixture-target-{page_id}"),
            format!("https://fixture.example/{page_id}"),
            format!("Fixture {page_id}"),
        ),
    };
    json!({
        "tabId": tab_id,
        "targetId": target_id,
        "url": url,
        "title": title,
        "isActive": page_id == 7,
        "isLoading": false,
        "loadProgress": 1.0,
        "isPinned": false,
        "isHidden": false,
        "windowId": 1,
        "index": page_id - 1
    })
}

async fn test_app() -> anyhow::Result<TestApp> {
    let dir = tempfile::tempdir()?;
    let config = Arc::new(Config {
        server_port: 9200,
        cdp_port: 49337,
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
    let connection = FixtureConnection::new();
    let browser = BrowserSession::new(connection.clone(), BrowserSessionHooks::default());
    assert_eq!(browser.pages.list().await?.len(), 8);
    connection.reset_get_tabs_calls();
    state.browser.set_session_for_testing(browser).await;
    Ok(TestApp {
        router: build_router(state.clone()),
        state,
        connection,
        _dir: dir,
    })
}

async fn request(
    router: &Router,
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: impl Into<Body>,
) -> anyhow::Result<(StatusCode, HeaderMap, Vec<u8>)> {
    request_with_headers(router, method, uri, content_type, &[], body).await
}

async fn request_with_headers(
    router: &Router,
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> anyhow::Result<(StatusCode, HeaderMap, Vec<u8>)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = router.clone().oneshot(builder.body(body.into())?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?.to_vec();
    Ok((status, headers, bytes))
}

fn json_body(bytes: &[u8]) -> anyhow::Result<Value> {
    Ok(serde_json::from_slice(bytes)?)
}

fn assert_permissive_cors(headers: &HeaderMap) {
    assert_eq!(
        headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|value| value.to_str().ok()),
        Some("*")
    );
    assert_eq!(
        headers
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|value| value.to_str().ok()),
        Some(EXPECTED_ALLOW_METHODS)
    );
    assert_eq!(
        headers
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|value| value.to_str().ok()),
        Some(EXPECTED_ALLOW_HEADERS)
    );
    assert!(headers.contains_key("x-request-id"));
}

fn session_item<'a>(body: &'a Value, session_id: &str) -> anyhow::Result<&'a Value> {
    body["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["sessionId"] == session_id))
        .ok_or_else(|| anyhow::anyhow!("session {session_id} missing"))
}

fn live_session(session_id: &str) -> Arc<Session> {
    Session::new(
        SessionId::new(session_id),
        ClientIdentity::Ephemeral {
            slug: "codex".to_string(),
            label: "Codex".to_string(),
        },
        ConversationIdentity::new("codex", "research-browserclaw".to_string()),
        "Codex".to_string(),
        tokio::time::Instant::now(),
    )
}

#[tokio::test]
async fn trusted_recording_preflight_returns_cors_headers() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/api/v1/recordings/events",
        None,
        &[
            ("origin", BROWSERCLAW_EXTENSION_ORIGIN),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "content-type,x-recording-batch-id,x-recording-tab-id,x-recording-document-id,x-recording-has-gap",
            ),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    assert_permissive_cors(&headers);
    Ok(())
}

#[tokio::test]
async fn originless_preflight_to_exact_route_returns_cors_headers() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/api/v1/system",
        None,
        &[
            ("access-control-request-method", "GET"),
            ("access-control-request-headers", "content-type"),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    assert_permissive_cors(&headers);
    Ok(())
}

#[tokio::test]
async fn null_origin_native_recording_preflight_is_trusted() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/api/v1/recordings/events",
        None,
        &[
            ("origin", "null"),
            ("sec-fetch-site", "none"),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "content-type,x-recording-batch-id,x-recording-tab-id,x-recording-document-id,x-recording-has-gap",
            ),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    assert_permissive_cors(&headers);
    Ok(())
}

#[tokio::test]
async fn hostile_recording_preflight_remains_forbidden() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/api/v1/recordings/events",
        None,
        &[
            ("origin", "https://attacker.example"),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "content-type,x-recording-batch-id,x-recording-tab-id,x-recording-document-id,x-recording-has-gap",
            ),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json_body(&bytes)?["code"], "forbidden");
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    Ok(())
}

#[tokio::test]
async fn hostile_recording_post_remains_forbidden() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &[
            ("origin", "https://attacker.example"),
            ("x-recording-tab-id", "101"),
            (
                "x-recording-document-id",
                "33D25F3CF060E81B14070BC356FF1871",
            ),
            ("x-recording-batch-id", "hostile-test-batch"),
        ],
        "{\"ts\":150,\"type\":3,\"data\":{}}\n",
    )
    .await?;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json_body(&bytes)?["code"], "forbidden");
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    Ok(())
}

#[tokio::test]
async fn unsupported_non_options_method_keeps_axum_allow_header() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/system",
        Some("application/json"),
        "{}",
    )
    .await?;

    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(bytes.is_empty());
    let allow = headers
        .get(header::ALLOW)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(allow.split(',').any(|method| method.trim() == "GET"));
    assert!(allow.split(',').any(|method| method.trim() == "HEAD"));
    Ok(())
}

#[tokio::test]
async fn mcp_preflight_remains_no_content() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/mcp",
        None,
        &[
            ("origin", "https://example.com"),
            ("access-control-request-method", "POST"),
            ("access-control-request-headers", "content-type"),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    assert_permissive_cors(&headers);
    Ok(())
}

#[tokio::test]
async fn unknown_path_preflight_remains_no_content() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "OPTIONS",
        "/api/v1/not-a-route",
        None,
        &[
            ("origin", "https://example.com"),
            ("access-control-request-method", "POST"),
            ("access-control-request-headers", "content-type"),
        ],
        Body::empty(),
    )
    .await?;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    assert_permissive_cors(&headers);
    Ok(())
}

async fn seed_dispatch(app: &TestApp, session_id: &str) -> anyhow::Result<i64> {
    seed_dispatch_with_estimates(app, session_id, 1, 0).await
}

async fn seed_dispatch_with_estimates(
    app: &TestApp,
    session_id: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> anyhow::Result<i64> {
    Ok(app
        .state
        .audit_log
        .record_tool_dispatch(RecordToolDispatchInput {
            agent_id: "codex-research-browserclaw".to_string(),
            slug: "codex".to_string(),
            agent_label: "Codex".to_string(),
            session_id: session_id.to_string(),
            tool_name: "snapshot".to_string(),
            page_id: Some(7),
            tab_id: Some(101),
            target_id: Some("target-7".to_string()),
            url: None,
            title: None,
            args_json: bounded_args_json(&json!({})),
            result_meta: result_meta(false, false, &json!({}), 0),
            duration_ms: 5,
            dispatch_id: DispatchId::new(),
            created_at: None,
            parent_dispatch_id: None,
            tool_input_token_estimate: input_tokens,
            tool_output_token_estimate: output_tokens,
            token_estimator_version: 1,
        })
        .await?)
}

fn ultrafast_dispatch(
    tool_name: &str,
    created_at: i64,
    duration_ms: i64,
    structured: &Value,
    dispatch_id: DispatchId,
    parent_dispatch_id: Option<DispatchId>,
    output_tokens: i64,
) -> RecordToolDispatchInput {
    RecordToolDispatchInput {
        agent_id: "claude-ultrafast".to_string(),
        slug: "claude".to_string(),
        agent_label: "claude".to_string(),
        session_id: "ultrafast-session".to_string(),
        tool_name: tool_name.to_string(),
        page_id: None,
        tab_id: None,
        target_id: None,
        url: None,
        title: None,
        args_json: bounded_args_json(&json!({})),
        result_meta: result_meta(false, false, structured, 1),
        duration_ms,
        dispatch_id,
        created_at: Some(created_at),
        parent_dispatch_id,
        tool_input_token_estimate: 5,
        tool_output_token_estimate: output_tokens,
        token_estimator_version: 1,
    }
}

#[tokio::test]
async fn sessions_say_what_an_ultrafast_skill_run_did() -> anyhow::Result<()> {
    let app = test_app().await?;
    let done = json!({ "status": "done", "output": {}, "steps": 3, "durationMs": 15_000 });
    let script = DispatchId::new();
    let rows = [
        ultrafast_dispatch(
            "run_skill",
            1_000,
            15_354,
            &done,
            DispatchId::new(),
            None,
            1_701,
        ),
        ultrafast_dispatch(
            "run",
            1_002,
            15_349,
            &json!({ "ok": true, "value": {}, "logs": [] }),
            script.clone(),
            None,
            1_861,
        ),
        ultrafast_dispatch(
            "read",
            3_000,
            10,
            &json!({}),
            DispatchId::new(),
            Some(script.clone()),
            6_778,
        ),
        ultrafast_dispatch(
            "read",
            5_000,
            10,
            &json!({}),
            DispatchId::new(),
            Some(script),
            7_001,
        ),
    ];
    for row in rows {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }
    app.state
        .audit_log
        .record_session_end("ultrafast-session", "closed", None)
        .await?;
    seed_dispatch(&app, "ordinary-session").await?;

    let expected = json!({ "durationMs": 15_354, "pagesRead": 2, "tokensSaved": 13_779 });
    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/ultrafast-session",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["session"]["ultrafast"], expected);

    let (status, _, bytes) =
        request(&app.router, "GET", "/api/v1/sessions", None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    let items = body["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("items missing"))?;
    let ultrafast = |id: &str| {
        items
            .iter()
            .find(|item| item["sessionId"] == id)
            .map(|item| item.get("ultrafast").cloned())
    };
    assert_eq!(ultrafast("ultrafast-session"), Some(Some(expected)));
    assert_eq!(ultrafast("ordinary-session"), Some(None));
    Ok(())
}

fn in_session(session_id: &str, row: RecordToolDispatchInput) -> RecordToolDispatchInput {
    RecordToolDispatchInput {
        session_id: session_id.to_string(),
        ..row
    }
}

async fn get_json(app: &TestApp, uri: &str) -> anyhow::Result<Value> {
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "GET",
        uri,
        None,
        &[("origin", BROWSERCLAW_EXTENSION_ORIGIN)],
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{uri}");
    json_body(&bytes)
}

#[tokio::test]
async fn a_pursue_run_counts_the_pages_neo_read_and_older_runs_count_nothing() -> anyhow::Result<()>
{
    let app = test_app().await?;
    let pursued = json!({ "outcome": "handed_back", "pagesRead": 5, "pageTokens": 18_204 });
    let before_counts = json!({ "outcome": "completed" });
    let refused = json!({ "outcome": "handed_back", "pagesRead": 0, "pageTokens": 0 });
    for row in [
        in_session(
            "pursue-session",
            ultrafast_dispatch(
                "pursue",
                9_000,
                7_317,
                &pursued,
                DispatchId::new(),
                None,
                120,
            ),
        ),
        in_session(
            "older-pursue",
            ultrafast_dispatch(
                "pursue",
                8_000,
                4_000,
                &before_counts,
                DispatchId::new(),
                None,
                90,
            ),
        ),
        in_session(
            "refused-pursue",
            ultrafast_dispatch("pursue", 7_000, 30, &refused, DispatchId::new(), None, 40),
        ),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }

    let expected = json!({ "durationMs": 7_317, "pagesRead": 5, "tokensSaved": 18_204 });
    let detail = get_json(&app, "/api/v1/sessions/pursue-session").await?;
    assert_eq!(detail["session"]["ultrafast"], expected);
    for session in ["older-pursue", "refused-pursue"] {
        let detail = get_json(&app, &format!("/api/v1/sessions/{session}")).await?;
        assert!(detail["session"].get("ultrafast").is_none(), "{session}");
    }
    let list = get_json(&app, "/api/v1/sessions").await?;
    let listed = list["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("items missing"))?
        .iter()
        .find(|item| item["sessionId"] == "pursue-session")
        .and_then(|item| item.get("ultrafast").cloned());
    assert_eq!(listed, Some(expected));
    Ok(())
}

#[tokio::test]
async fn savings_sum_every_ultrafast_task_and_list_the_newest_first() -> anyhow::Result<()> {
    let app = test_app().await?;
    let done = json!({ "status": "done", "output": {}, "steps": 3, "durationMs": 15_000 });
    let script = DispatchId::new();
    let pursued = json!({ "outcome": "completed", "pagesRead": 4, "pageTokens": 10_000 });
    for row in [
        ultrafast_dispatch(
            "run_skill",
            1_000,
            15_354,
            &done,
            DispatchId::new(),
            None,
            1_701,
        ),
        ultrafast_dispatch(
            "run",
            1_002,
            15_349,
            &json!({ "ok": true, "value": {}, "logs": [] }),
            script.clone(),
            None,
            1_861,
        ),
        ultrafast_dispatch(
            "read",
            3_000,
            10,
            &json!({}),
            DispatchId::new(),
            Some(script),
            6_778,
        ),
        in_session(
            "pursue-session",
            ultrafast_dispatch(
                "pursue",
                40_000,
                6_000,
                &pursued,
                DispatchId::new(),
                None,
                100,
            ),
        ),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }
    seed_dispatch(&app, "ordinary-session").await?;

    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(
        savings["totals"],
        json!({ "durationMs": 21_354, "pagesRead": 5, "tokensSaved": 16_778 })
    );
    assert_eq!(savings["tasks"], 2);
    let latest = savings["latest"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("latest missing"))?;
    let order = latest
        .iter()
        .map(|item| item["sessionId"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(order, ["pursue-session", "ultrafast-session"]);
    assert_eq!(
        latest[0]["ultrafast"],
        json!({ "durationMs": 6_000, "pagesRead": 4, "tokensSaved": 10_000 })
    );
    Ok(())
}

#[tokio::test]
async fn the_meter_counts_from_the_day_ultrafast_was_first_on() -> anyhow::Result<()> {
    let app = test_app().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let day = 24 * 60 * 60 * 1000;
    let done = json!({ "status": "done", "output": {}, "steps": 3, "durationMs": 15_000 });
    let pursued = json!({ "outcome": "handed_back", "pagesRead": 4, "pageTokens": 10_000 });
    let click = |at: i64| RecordToolDispatchInput {
        args_json: bounded_args_json(&json!({ "kind": "click" })),
        ..in_session(
            "pursue-session",
            ultrafast_dispatch("act", at, 200, &json!({}), DispatchId::new(), None, 10),
        )
    };
    let first_run = now - 10 * day;
    for row in [
        ultrafast_dispatch(
            "run_skill",
            first_run,
            15_354,
            &done,
            DispatchId::new(),
            None,
            1_701,
        ),
        in_session(
            "pursue-session",
            ultrafast_dispatch(
                "pursue",
                now - day,
                6_000,
                &pursued,
                DispatchId::new(),
                None,
                100,
            ),
        ),
        click(now - day + 1_000),
        click(now - day + 2_000),
        click(now - day + 20_000),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }

    // Before ultrafast has been on here, there is nothing to count from.
    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert!(savings.get("meter").is_none(), "{savings}");

    app.state.ultrafast.set(true);
    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    let meter = &savings["meter"];
    // The computer used ultrafast before the date was recorded, so it counts from that first run.
    assert_eq!(meter["since"], first_run);
    assert_eq!(meter["tokensSaved"], 10_000);
    // The week counts when neo's run started, not the agent's later click.
    assert_eq!(meter["runTimes"], json!([now - day]));
    // Two of the three clicks fell inside pursue.
    assert_eq!(meter["neoStepShare"], 67);
    assert_eq!(meter["fastestRunMs"], 6_000);

    // The date stays when ultrafast goes off and comes back, as on a lapse or a renewal.
    app.state.ultrafast.set(false);
    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(savings["meter"]["since"], first_run);
    Ok(())
}

#[tokio::test]
async fn a_task_over_several_days_dates_the_meter_by_neos_run() -> anyhow::Result<()> {
    let app = test_app().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let day = 24 * 60 * 60 * 1000;
    let pursued = json!({ "outcome": "completed", "pagesRead": 2, "pageTokens": 4_000 });
    let agent = |at: i64| RecordToolDispatchInput {
        args_json: bounded_args_json(&json!({ "kind": "click" })),
        ..ultrafast_dispatch("act", at, 200, &json!({}), DispatchId::new(), None, 10)
    };
    let run_at = now - 3 * day;
    for row in [
        // The agent works on its own for a day before handing neo the goal...
        agent(now - 4 * day),
        ultrafast_dispatch(
            "pursue",
            run_at,
            5_000,
            &pursued,
            DispatchId::new(),
            None,
            100,
        ),
        // ...and keeps going in the same task two days later.
        agent(now - day),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }

    app.state.ultrafast.set(true);
    let meter = get_json(&app, "/api/v1/plan/savings").await?["meter"].clone();
    assert_eq!(meter["since"], run_at);
    assert_eq!(meter["runTimes"], json!([run_at]));
    Ok(())
}

async fn sweep_history(app: &TestApp) -> anyhow::Result<i64> {
    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/audit/cleanup",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(json_body(&bytes)?["sessionsDeleted"]
        .as_i64()
        .unwrap_or_default())
}

#[tokio::test]
async fn ultrafast_savings_outlast_the_history_retention() -> anyhow::Result<()> {
    let app = test_app().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let day = 24 * 60 * 60 * 1000;
    let pursued = json!({ "outcome": "completed", "pagesRead": 3, "pageTokens": 9_000 });
    for (session, at) in [("aged-out", now - 30 * day), ("recent", now - day)] {
        app.state
            .audit_log
            .record_tool_dispatch(in_session(
                session,
                ultrafast_dispatch("pursue", at, 4_000, &pursued, DispatchId::new(), None, 100),
            ))
            .await?;
    }
    app.state.ultrafast.set(true);
    let before = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(before["tasks"], 2);

    // The default 7-day retention deletes the older task's history.
    assert_eq!(sweep_history(&app).await?, 1);
    let after = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(after["meter"], before["meter"]);
    assert_eq!(after["totals"], before["totals"]);
    // Still a customer with runs, so Home keeps the meter rather than the first-task prompt.
    assert_eq!(after["tasks"], 2);
    let listed = after["latest"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("latest missing"))?
        .iter()
        .map(|item| item["sessionId"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(listed, ["recent"]);
    Ok(())
}

#[tokio::test]
async fn the_sweep_keeps_a_runs_savings_even_if_home_never_read_them() -> anyhow::Result<()> {
    let app = test_app().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let pursued = json!({ "outcome": "completed", "pagesRead": 3, "pageTokens": 9_000 });
    app.state
        .audit_log
        .record_tool_dispatch(ultrafast_dispatch(
            "pursue",
            now - 20 * 24 * 60 * 60 * 1000,
            4_000,
            &pursued,
            DispatchId::new(),
            None,
            100,
        ))
        .await?;
    assert_eq!(sweep_history(&app).await?, 1);

    app.state.ultrafast.set(true);
    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(savings["tasks"], 1);
    assert_eq!(savings["totals"]["tokensSaved"], 9_000);
    assert_eq!(savings["meter"]["tokensSaved"], 9_000);
    assert_eq!(savings["meter"]["fastestRunMs"], 4_000);
    Ok(())
}

#[tokio::test]
async fn the_details_periods_count_sites_and_site_tasks() -> anyhow::Result<()> {
    let app = test_app().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let day = 24 * 60 * 60 * 1000;
    let on_site = |session: &str, url: &str, at: i64, outcome: &str, tokens: i64| {
        let mut row = in_session(
            session,
            ultrafast_dispatch(
                "pursue",
                at,
                4_000,
                &json!({ "outcome": outcome, "pagesRead": 2, "pageTokens": tokens }),
                DispatchId::new(),
                None,
                100,
            ),
        );
        row.url = Some(url.to_string());
        row
    };
    for row in [
        on_site(
            "old",
            "https://www.flipkart.com/",
            now - 20 * day,
            "completed",
            40_000,
        ),
        on_site(
            "recent",
            "https://www.flipkart.com/",
            now - 2 * day,
            "handed_back",
            5_000,
        ),
        on_site(
            "today",
            "https://www.google.com/travel",
            now - 1_000,
            "completed",
            1_000,
        ),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }
    app.state.ultrafast.set(true);
    let meter = get_json(&app, "/api/v1/plan/savings").await?["meter"].clone();
    let periods = &meter["periods"];

    // The since period is the meter's own number.
    assert_eq!(periods["since"]["tokensSaved"], meter["tokensSaved"]);
    assert_eq!(periods["since"]["runs"], 3);
    assert_eq!(periods["since"]["siteTasks"], 3);
    assert_eq!(periods["since"]["siteTasksFinished"], 2);
    let sites = periods["since"]["topSites"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("topSites missing"))?
        .iter()
        .map(|site| {
            (
                site["site"].as_str().unwrap_or_default().to_string(),
                site["runs"].clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(sites[0].1, 2, "{sites:?}");
    assert!(sites[0].0.contains("flipkart"), "{sites:?}");

    // The 20-day-old task is in 30 days but not in 7.
    assert_eq!(periods["last30Days"]["runs"], 3);
    assert_eq!(periods["last7Days"]["runs"], 2);
    assert_eq!(periods["last7Days"]["pagesRead"], 4);
    assert_eq!(periods["last7Days"]["siteTasksFinished"], 1);
    assert_eq!(
        periods["last7Days"]["runTimes"].as_array().map(Vec::len),
        Some(2)
    );
    Ok(())
}

#[tokio::test]
async fn savings_start_at_zero() -> anyhow::Result<()> {
    let app = test_app().await?;
    seed_dispatch(&app, "ordinary-session").await?;

    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(
        savings,
        json!({
            "totals": { "durationMs": 0, "pagesRead": 0, "tokensSaved": 0 },
            "tasks": 0,
            "latest": [],
        })
    );
    Ok(())
}

#[tokio::test]
async fn retired_rest_routes_are_unmounted() -> anyhow::Result<()> {
    let app = test_app().await?;
    let retired_browser_tab_preview =
        ["/api/v1/sessions/session-1", "browser-tabs", "7", "preview"].join("/");
    let retired_dispatch_screenshot = ["/api/v1", "dispatches", "1", "screenshot"].join("/");
    let mut routes = vec![
        ("GET", "/system/version"),
        ("GET", "/system/url"),
        ("GET", "/system/telemetry"),
        ("POST", "/system/telemetry"),
        ("POST", "/agents/agent-1/cancel"),
        ("GET", "/tabs/activity"),
        ("GET", "/api/v1/tabs"),
        ("GET", "/api/v1/tabs/7/preview"),
        ("GET", "/connections"),
        ("POST", "/connections/NotAHarness/connect"),
        ("POST", "/connections/NotAHarness/disconnect"),
        ("GET", "/audit/dispatches"),
        ("GET", "/audit/tasks"),
        ("GET", "/audit/tasks/session-1"),
        ("GET", "/audit/screenshot/1"),
        ("GET", "/recordings/health"),
        ("POST", "/recordings/tabs/1/events"),
        ("GET", "/audit/replays/session-1"),
        ("GET", "/audit/replays/session-1/meta"),
        ("GET", "/v1/sessions"),
        ("GET", "/v1/sessions/session-1"),
        ("GET", "/v1/sessions/session-1/recording"),
        ("GET", "/v1/sessions/session-1/screencast"),
        ("GET", "/v1/sessions/session-1/video"),
    ];
    routes.push(("GET", retired_browser_tab_preview.as_str()));
    routes.push(("GET", retired_dispatch_screenshot.as_str()));
    for (method, path) in routes {
        let (status, _, bytes) = request(&app.router, method, path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert!(bytes.is_empty(), "{method} {path} reached a JSON handler");
    }
    Ok(())
}

#[tokio::test]
async fn canonical_control_settings_and_empty_lists() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, _, bytes) =
        request(&app.router, "GET", "/system/health", None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({
            "status": "ok",
            "browser": { "connected": false, "downForMs": null, "lastError": null }
        })
    );

    for (path, key) in [
        ("/api/v1/system", "product"),
        ("/api/v1/settings/telemetry", "distinctId"),
        ("/api/v1/sessions", "items"),
        ("/api/v1/connections", "items"),
    ] {
        let (status, _, bytes) = request(&app.router, "GET", path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::OK, "GET {path}: {bytes:?}");
        assert!(json_body(&bytes)?.get(key).is_some(), "GET {path}");
    }

    let (_, _, bytes) = request(&app.router, "GET", "/api/v1/system", None, Body::empty()).await?;
    assert_eq!(
        json_body(&bytes)?["schema"],
        json!({ "databaseAhead": false, "unknownMigrations": [] }),
        "a current database reports no skew"
    );

    let (status, _, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/settings/telemetry",
        Some("application/json"),
        json!({ "consent": false }).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["consent"], false);

    let (status, _, bytes) =
        request(&app.router, "POST", "/system/shutdown", None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "status": "ok" }));
    Ok(())
}

#[tokio::test]
async fn canonical_cockpit_stats_maps_no_data_and_measured_windows() -> anyhow::Result<()> {
    let app = test_app().await?;
    let zero_window = json!({
        "browserClawTokenEstimate": 0,
        "screenshotFirstTokenEstimate": 0,
        "rawTokenSavingsEstimate": 0,
        "humanTimeSavedMs": 0,
        "sessionCount": 0,
        "toolCallCount": 0,
    });
    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/cockpit/stats",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({
            "hasMeasuredStats": false,
            "allTime": zero_window,
            "last30Days": zero_window,
            "last7Days": zero_window,
        })
    );

    app.state
        .audit_log
        .record_session_start(
            "stats-session",
            "codex-research-browserclaw",
            "codex",
            "Codex",
            "Codex",
            "1",
        )
        .await?;
    seed_dispatch_with_estimates(&app, "stats-session", 1, 2_000).await?;
    app.state
        .audit_log
        .record_session_end("stats-session", "closed", None)
        .await?;
    let task_duration_ms = app
        .state
        .audit_log
        .get_task_summary("stats-session")
        .await?
        .ok_or_else(|| anyhow::anyhow!("task summary missing"))?
        .duration_ms;
    assert!(
        app.state
            .session_efficiency
            .finalize_session("stats-session")
            .await?
            .is_some()
    );

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/cockpit/stats",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let measured_window = json!({
        "browserClawTokenEstimate": 2_001,
        "screenshotFirstTokenEstimate": 3_001,
        "rawTokenSavingsEstimate": 1_000,
        "humanTimeSavedMs": task_duration_ms,
        "sessionCount": 1,
        "toolCallCount": 1,
    });
    assert_eq!(
        json_body(&bytes)?,
        json!({
            "hasMeasuredStats": true,
            "allTime": measured_window,
            "last30Days": measured_window,
            "last7Days": measured_window,
        })
    );
    Ok(())
}

#[tokio::test]
async fn canonical_sessions_cancel_and_recordings() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session = live_session("session-live");
    app.state.sessions.insert_for_testing(session.clone()).await;
    seed_dispatch(&app, "session-live").await?;

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/session-live",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let detail = json_body(&bytes)?;
    assert_eq!(detail["session"]["name"], "Session on Codex");
    assert_eq!(detail["dispatches"][0]["dispatchId"], 1);
    assert!(detail["dispatches"][0].get("screenshotId").is_none());
    assert!(detail["dispatches"][0].get("agentId").is_none());
    assert!(detail["dispatches"][0].get("url").is_none());

    let dispatch_token = CancellationToken::new();
    let dispatch_id = DispatchId::new();
    assert!(
        session
            .try_register_dispatch(dispatch_id.clone(), dispatch_token.clone())
            .await
    );

    let first_router = app.router.clone();
    let first_cancel = tokio::spawn(async move {
        request(
            &first_router,
            "POST",
            "/api/v1/sessions/session-live/cancel",
            None,
            Body::empty(),
        )
        .await
    });
    dispatch_token.cancelled().await;
    let retry_router = app.router.clone();
    let retry_cancel = tokio::spawn(async move {
        request(
            &retry_router,
            "POST",
            "/api/v1/sessions/session-live/cancel",
            None,
            Body::empty(),
        )
        .await
    });
    tokio::task::yield_now().await;
    assert!(!retry_cancel.is_finished());
    assert!(!session.finish_dispatch(&dispatch_id).await);

    let (status, _, bytes) = first_cancel.await??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "status": "cancelled", "cancelledDispatches": 1 })
    );
    assert!(dispatch_token.is_cancelled());
    assert!(!app.state.sessions.contains(session.id()).await);

    let (status, _, bytes) = retry_cancel.await??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "status": "cancelled", "cancelledDispatches": 0 })
    );

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/session-live",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let detail = json_body(&bytes)?;
    assert_eq!(detail["session"]["status"], "cancelled");
    assert!(detail["session"]["endedAt"].is_number());

    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/sessions/session-live/cancel",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "status": "cancelled", "cancelledDispatches": 0 })
    );

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/session-live/recording",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "hasData": false, "complete": true, "sizeBytes": 0, "tabs": [] })
    );

    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-7".to_string()),
            tab_id: 101,
            page_id: 7,
            session_id: "session-live".to_string(),
            agent_id: session.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "snapshot".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".to_string()),
        "session-live".to_string(),
        session.convo_id().as_str().to_string(),
        0,
    );
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-8".to_string()),
            tab_id: 102,
            page_id: 8,
            session_id: "session-live".to_string(),
            agent_id: session.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "snapshot".to_string(),
        })
        .await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        102,
        Some("target-8".to_string()),
        "session-live".to_string(),
        session.convo_id().as_str().to_string(),
        0,
    );
    app.state.session_tabs.drain_writes().await;

    for document_id in [
        "33D25F3CF060E81B14070BC356FF187",
        "33D25F3CF060E81B14070BC356FF187Z",
        "018f47a7-1c2b-7def-8123-0123456789ab",
    ] {
        let malformed_headers = [
            ("x-recording-tab-id", "101"),
            ("x-recording-document-id", document_id),
            ("x-recording-batch-id", "malformed-document"),
        ];
        let (status, _, bytes) = request_with_headers(
            &app.router,
            "POST",
            "/api/v1/recordings/events",
            Some("application/x-ndjson"),
            &malformed_headers,
            "{\"ts\":50}\n",
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&bytes)?["code"], "invalid_request");
    }

    let events =
        "{\"ts\":100,\"data\":{\"id\":\"seven-a\"}}\n{\"ts\":200,\"data\":{\"id\":\"seven-b\"}}\n";
    let recording_headers = [
        ("x-recording-tab-id", "101"),
        (
            "x-recording-document-id",
            "33D25F3CF060E81B14070BC356FF1871",
        ),
        ("x-recording-batch-id", "batch-7"),
    ];
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &recording_headers,
        events,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 2, "stop": false }));

    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &recording_headers,
        events,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 0, "stop": false }));

    let second_headers = [
        ("x-recording-tab-id", "102"),
        (
            "x-recording-document-id",
            "8395FF2EF4A1D8579F1917B3B54ADECE",
        ),
        ("x-recording-batch-id", "batch-8"),
    ];
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &second_headers,
        "{\"ts\":150,\"data\":{\"id\":\"eight\"}}\n",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 1, "stop": false }));

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/session-live/recording",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let metadata = json_body(&bytes)?;
    assert_eq!(metadata["hasData"], true);
    assert_eq!(metadata["complete"], true);
    assert_eq!(metadata["tabs"].as_array().map(Vec::len), Some(2));

    let legacy_headers = [
        ("x-recording-tab-id", "102"),
        ("x-recording-page-id", "8"),
        ("x-recording-target-id", "target-8"),
    ];
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/sessions/session-live/recording/events",
        Some("application/x-ndjson"),
        &legacy_headers,
        "{\"ts\":175,\"data\":{\"id\":\"legacy-write\"}}\n",
    )
    .await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(bytes.is_empty());

    let (status, headers, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions/session-live/recording/events",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/x-ndjson")
    );
    let events = String::from_utf8(bytes)?;
    assert_eq!(events.matches("session-live").count(), 3);
    assert!(!events.contains("legacy-write"));
    assert!(events.contains("33D25F3CF060E81B14070BC356FF1871"));
    assert!(events.contains("8395FF2EF4A1D8579F1917B3B54ADECE"));
    let seven_a = events
        .find("seven-a")
        .ok_or_else(|| anyhow::anyhow!("missing first target-7 event"))?;
    let eight = events
        .find("eight")
        .ok_or_else(|| anyhow::anyhow!("missing target-8 event"))?;
    let seven_b = events
        .find("seven-b")
        .ok_or_else(|| anyhow::anyhow!("missing second target-7 event"))?;
    assert!(seven_a < eight);
    assert!(eight < seven_b);

    let late_headers = [
        ("x-recording-tab-id", "101"),
        (
            "x-recording-document-id",
            "9E84CDCAB8762569B5B109D125F60147",
        ),
        ("x-recording-batch-id", "batch-late"),
    ];
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &late_headers,
        "{\"ts\":300}\n",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 1, "stop": false }));

    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/sessions/session-live/recording/events",
        Some("application/x-ndjson"),
        "{\"ts\":300}\n",
    )
    .await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(bytes.is_empty());

    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/sessions/session-live/cancel",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "status": "cancelled", "cancelledDispatches": 0 })
    );
    Ok(())
}

async fn mint_session(app: &TestApp, id: &str, persist: bool) -> anyhow::Result<Arc<Session>> {
    Ok(app
        .state
        .sessions
        .mint_with_id(
            SessionId::new(id),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ClientInfo {
                name: "Codex".to_string(),
                version: "1".to_string(),
                title: None,
            },
            None,
            persist,
        )
        .await?)
}

#[tokio::test]
async fn canonical_cancel_stops_an_idle_zero_dispatch_session() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session = mint_session(&app, "session-idle", true).await?;

    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/sessions/session-idle/cancel",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_body(&bytes)?,
        json!({ "status": "cancelled", "cancelledDispatches": 0 })
    );
    assert!(!app.state.sessions.contains(session.id()).await);
    let summary = app
        .state
        .audit_log
        .get_task_summary(session.id().as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("idle cancelled summary missing"))?;
    assert_eq!(summary.status, TaskStatus::Cancelled);
    assert!(summary.ended_at.is_some());
    Ok(())
}

#[tokio::test]
async fn recording_ingest_accepts_bodies_larger_than_ten_mebibytes() -> anyhow::Result<()> {
    let app = test_app().await?;
    let headers = [
        ("x-recording-tab-id", "101"),
        (
            "x-recording-document-id",
            "33D25F3CF060E81B14070BC356FF1871",
        ),
        ("x-recording-batch-id", "large-batch"),
    ];
    let body = format!("{{\"ts\":100}}\n{}", " ".repeat(10 * 1024 * 1024));

    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &headers,
        body,
    )
    .await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 1, "stop": false }));
    Ok(())
}

#[tokio::test]
async fn recording_ingest_signals_stop_after_the_session_released_the_tab() -> anyhow::Result<()> {
    let app = test_app().await?;
    // Claim then release a tab: its ownership has ended, so its recorder should stop.
    app.state.session_tabs.enqueue_claim_tab_for_session(
        202,
        Some("target-x".to_string()),
        "session-x".to_string(),
        "convo-x".to_string(),
        0,
    );
    app.state.session_tabs.drain_writes().await;
    app.state
        .session_tabs
        .enqueue_release_claims_for_session("session-x".to_string());
    app.state.session_tabs.drain_writes().await;

    let headers = [
        ("x-recording-tab-id", "202"),
        (
            "x-recording-document-id",
            "33D25F3CF060E81B14070BC356FF1872",
        ),
        ("x-recording-batch-id", "batch-x"),
    ];
    let (status, _, bytes) = request_with_headers(
        &app.router,
        "POST",
        "/api/v1/recordings/events",
        Some("application/x-ndjson"),
        &headers,
        "{\"ts\":10}\n",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?, json!({ "accepted": 1, "stop": true }));
    Ok(())
}

struct LiveFixture {
    primary: Arc<Session>,
    second: Arc<Session>,
    zero_tab: Arc<Session>,
    screenshot_id: i64,
}

async fn seed_live_fixture(app: &TestApp) -> anyhow::Result<LiveFixture> {
    let agents_dir = app.state.config.browserclaw_dir.join("agents");
    tokio::fs::create_dir_all(&agents_dir).await?;
    tokio::fs::write(
        agents_dir.join("profile-shared.json"),
        json!({
            "id": "profile-shared",
            "name": "Codex",
            "harness": "Codex",
            "loginMode": "profile",
            "selectedSites": [],
            "approvals": {},
            "aclRuleIds": [],
            "customAclRules": [],
            "slug": "codex",
            "mcpUrl": "http://127.0.0.1:9200/mcp",
            "status": "configured",
            "createdAt": "now",
            "updatedAt": "now"
        })
        .to_string(),
    )
    .await?;

    let primary = profiled_session("session-live", "research-browserclaw");
    let second = profiled_session("session-live-shared-profile", "compare-release-notes");
    let zero_tab = Session::new(
        SessionId::new("session-live-empty"),
        ClientIdentity::Ephemeral {
            slug: "claude-code".to_string(),
            label: "Claude Code".to_string(),
        },
        ConversationIdentity::new("claude-code", "waiting-for-first-tool".to_string()),
        "Codex".to_string(),
        tokio::time::Instant::now(),
    );
    for session in [&primary, &second, &zero_tab] {
        app.state.sessions.insert_for_testing(session.clone()).await;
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
    }
    let screenshot_dispatch_id = seed_dispatch(app, primary.id().as_str()).await?;
    seed_dispatch(app, second.id().as_str()).await?;
    app.state
        .audit_log
        .mark_screenshot(screenshot_dispatch_id)
        .await?;
    app.state.tab_activity.set_now_for_testing(100);
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-7".to_string()),
            tab_id: 101,
            page_id: 7,
            session_id: primary.id().as_str().to_string(),
            agent_id: primary.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "snapshot".to_string(),
        })
        .await;
    for (session, tab_id, target_id) in [(&primary, 101, "target-7"), (&primary, 102, "target-8")] {
        app.state.session_tabs.enqueue_claim_tab_for_session(
            tab_id,
            Some(target_id.to_string()),
            session.id().as_str().to_string(),
            session.convo_id().as_str().to_string(),
            0,
        );
    }
    let legacy_screenshot = app
        .state
        .screenshots
        .legacy_path_for(screenshot_dispatch_id);
    if let Some(parent) = legacy_screenshot.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(legacy_screenshot, [0xff, 0xd8]).await?;
    app.connection.reset_get_tabs_calls();
    Ok(LiveFixture {
        primary,
        second,
        zero_tab,
        screenshot_id: screenshot_dispatch_id,
    })
}

fn profiled_session(session_id: &str, name: &str) -> Arc<Session> {
    Session::new(
        SessionId::new(session_id),
        ClientIdentity::Profile {
            profile_id: ProfileId::new("profile-shared"),
            slug: "codex".to_string(),
            label: "Codex".to_string(),
        },
        ConversationIdentity::new("codex", name.to_string()),
        "Codex".to_string(),
        tokio::time::Instant::now(),
    )
}

#[tokio::test]
async fn live_projection_hides_handshakes_and_keeps_dispatch_backed_zero_tab_sessions()
-> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live&limit=1&cursor=999",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(app.connection.get_tabs_calls(), 1);
    let snapshot = json_body(&bytes)?;
    assert!(snapshot.get("nextCursor").is_none());
    let items = snapshot["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("live items missing"))?;
    assert_eq!(items.len(), 2);
    let primary = items
        .iter()
        .find(|item| item["sessionId"] == fixture.primary.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("primary live session missing"))?;
    let second = items
        .iter()
        .find(|item| item["sessionId"] == fixture.second.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("same-profile live session missing"))?;
    assert_eq!(primary["profileId"], "profile-shared");
    assert_eq!(second["profileId"], primary["profileId"]);
    assert_ne!(second["sessionId"], primary["sessionId"]);
    assert_eq!(primary["harness"], "Codex");
    assert_eq!(primary["color"], "#DB2777");
    assert_eq!(primary["live"]["state"], "active");
    assert_eq!(primary["live"]["browserTabs"][0]["browserTabId"], 101);
    assert_eq!(primary["live"]["browserTabs"][0]["toolCount"], 1);
    assert_eq!(primary["live"]["browserTabs"][1]["browserTabId"], 102);
    assert_eq!(primary["live"]["browserTabs"][1]["toolCount"], 0);
    assert_eq!(primary["live"]["browserTabs"][1]["recentTools"], json!([]));
    assert!(
        primary["live"]["browserTabs"][1]
            .get("lastActivityAt")
            .is_none()
    );
    assert_eq!(
        second["live"],
        json!({ "state": "idle", "browserTabs": [] })
    );
    assert!(
        items
            .iter()
            .all(|item| item["sessionId"] != fixture.zero_tab.id().as_str())
    );

    app.state.tab_activity.set_now_for_testing(60_101);
    let (_, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live&profileId=profile-shared",
        None,
        Body::empty(),
    )
    .await?;
    let filtered = json_body(&bytes)?;
    assert_eq!(filtered["items"].as_array().map(Vec::len), Some(2));
    assert!(
        filtered["items"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["live"]["state"] == "idle"))
    );
    Ok(())
}

async fn begin_dispatch(session: &Session) -> DispatchId {
    let id = DispatchId::new();
    assert!(
        session
            .try_register_dispatch(id.clone(), CancellationToken::new())
            .await
    );
    id
}

async fn advance_session_clock(seconds: u64) {
    // Resume before polling so Tokio cannot auto-advance while SQLite is working.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

async fn assert_live_routes(
    app: &TestApp,
    expected: Option<(&str, i64, &str)>,
) -> anyhow::Result<()> {
    for (method, path) in [
        ("POST", "/api/v1/cockpit/live"),
        ("GET", "/api/v1/sessions?status=live"),
    ] {
        let (status, _, bytes) = request_with_headers(
            &app.router,
            method,
            path,
            None,
            &[("origin", BROWSERCLAW_EXTENSION_ORIGIN)],
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{method} {path}");
        let body = json_body(&bytes)?;
        let Some((id, count, state)) = expected else {
            assert_eq!(body["items"], json!([]), "{path}");
            continue;
        };
        assert_eq!(body["items"].as_array().map(Vec::len), Some(1), "{path}");
        let item = session_item(&body, id)?;
        assert_eq!(item["dispatchCount"], count, "{path}");
        assert_eq!(
            item["live"],
            json!({"state": state, "browserTabs": []}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn live_projection_covers_first_call_through_audit_and_excludes_probes() -> anyhow::Result<()>
{
    let app = test_app().await?;
    let session = mint_session(&app, "first-call", true).await?;
    let probe = mint_session(&app, "probe", false).await?;
    let probe_call = begin_dispatch(&probe).await;
    assert_live_routes(&app, None).await?;

    let call = begin_dispatch(&session).await;
    let working = Some(("first-call", 0, "active"));
    assert_live_routes(&app, working).await?;
    assert!(session.finish_dispatch(&call).await);
    // Simulate a poll between dispatch completion and the deferred audit write.
    assert_live_routes(&app, working).await?;
    seed_dispatch(&app, "first-call").await?;
    assert_live_routes(&app, Some(("first-call", 1, "active"))).await?;
    assert!(probe.finish_dispatch(&probe_call).await);

    advance_session_clock(60).await;
    assert_live_routes(&app, Some(("first-call", 1, "idle"))).await?;
    assert!(
        app.state
            .sessions
            .remove(session.id(), "closed", None)
            .await?
    );
    assert_live_routes(&app, None).await?;
    Ok(())
}

#[tokio::test]
async fn live_projection_expires_an_unrecorded_first_call() -> anyhow::Result<()> {
    let app = test_app().await?;
    let session = mint_session(&app, "cancelled", true).await?;
    let call = begin_dispatch(&session).await;
    assert!(session.interrupt_dispatch(&call).await);
    assert!(session.finish_dispatch(&call).await);
    advance_session_clock(45).await;
    assert_live_routes(&app, Some(("cancelled", 0, "active"))).await?;
    advance_session_clock(15).await;
    assert_live_routes(&app, None).await?;
    Ok(())
}

#[tokio::test]
async fn live_projection_keeps_a_long_call_active_with_stale_or_unreadable_tabs()
-> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let call = begin_dispatch(&fixture.primary).await;
    app.state.tab_activity.set_now_for_testing(61_100);
    advance_session_clock(61).await;
    for expected_tabs in [2, 0] {
        if expected_tabs == 0 {
            app.connection.fail_next_get_tabs();
        }
        let (_, _, bytes) = request(
            &app.router,
            "GET",
            "/api/v1/sessions?status=live",
            None,
            Body::empty(),
        )
        .await?;
        let body = json_body(&bytes)?;
        let live = &session_item(&body, fixture.primary.id().as_str())?["live"];
        assert_eq!(live["state"], "active");
        assert_eq!(
            live["browserTabs"].as_array().map(Vec::len),
            Some(expected_tabs)
        );
    }
    assert!(fixture.primary.finish_dispatch(&call).await);
    Ok(())
}

#[tokio::test]
async fn history_search_matches_the_reported_client_name() -> anyhow::Result<()> {
    let app = test_app().await?;
    // Both dispatches carry the same display label. Only the start row knows the client name.
    app.state
        .audit_log
        .record_session_start(
            "first",
            "codex-research-browserclaw",
            "codex",
            "Codex",
            "acme-wire",
            "1",
        )
        .await?;
    seed_dispatch(&app, "first").await?;
    seed_dispatch(&app, "second").await?;

    let list = get_json(&app, "/api/v1/sessions?search=acme-wire").await?;
    assert_eq!(list["items"][0]["sessionId"], "first");
    assert!(list["items"].get(1).is_none());
    Ok(())
}

#[tokio::test]
async fn historical_session_queries_do_not_reconcile_browser_state() -> anyhow::Result<()> {
    let app = test_app().await?;
    seed_live_fixture(&app).await?;
    app.connection.reset_get_tabs_calls();

    for path in ["/api/v1/sessions", "/api/v1/sessions?status=done"] {
        let (status, _, _) = request(&app.router, "GET", path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::OK, "GET {path}");
    }
    assert_eq!(app.connection.get_tabs_calls(), 0);
    Ok(())
}

#[tokio::test]
async fn open_claims_reconcile_closed_and_reassigned_browser_tabs() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;

    let (_, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live",
        None,
        Body::empty(),
    )
    .await?;
    let first = json_body(&bytes)?;
    let primary = first["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["sessionId"] == fixture.primary.id().as_str())
        })
        .ok_or_else(|| anyhow::anyhow!("primary session missing"))?;
    assert_eq!(
        primary["live"]["browserTabs"].as_array().map(Vec::len),
        Some(2)
    );

    app.connection.remove_tab(102).await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".to_string()),
        fixture.second.id().as_str().to_string(),
        fixture.second.convo_id().as_str().to_string(),
        200,
    );
    let (_, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live",
        None,
        Body::empty(),
    )
    .await?;
    let second = json_body(&bytes)?;
    let items = second["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("live items missing"))?;
    let primary = items
        .iter()
        .find(|item| item["sessionId"] == fixture.primary.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("primary session missing"))?;
    let reassigned = items
        .iter()
        .find(|item| item["sessionId"] == fixture.second.id().as_str())
        .ok_or_else(|| anyhow::anyhow!("new owner missing"))?;
    assert_eq!(primary["live"]["browserTabs"], json!([]));
    assert_eq!(reassigned["live"]["browserTabs"][0]["browserTabId"], 101);
    assert_eq!(reassigned["live"]["browserTabs"][0]["toolCount"], 0);
    Ok(())
}

#[tokio::test]
async fn session_preview_is_owned_fresh_and_no_store() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;

    let preview_path = format!("/api/v1/sessions/{}/preview", fixture.primary.id().as_str());
    let (status, headers, bytes) =
        request(&app.router, "GET", &preview_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(bytes, vec![0xff, 0xd8, 7, 1]);

    let (status, _, second) =
        request(&app.router, "GET", &preview_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second, vec![0xff, 0xd8, 7, 2]);
    assert_eq!(app.connection.capture_calls(), 2);

    let failures = [
        format!("/api/v1/sessions/{}/preview", fixture.second.id().as_str()),
        format!(
            "/api/v1/sessions/{}/preview",
            fixture.zero_tab.id().as_str()
        ),
        "/api/v1/sessions/missing/preview".to_string(),
    ];
    for path in failures {
        let (status, _, bytes) = request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {path}");
        let body = json_body(&bytes)?;
        assert_eq!(body["code"], "preview_not_found");
        assert_eq!(body["message"], "session preview not found");
    }

    assert_eq!(app.connection.capture_calls(), 2);
    Ok(())
}

#[tokio::test]
async fn session_preview_releases_capture_slot_after_request_cancellation() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let gate = Arc::new(GetTabsGate {
        entered: Notify::new(),
        release: Notify::new(),
    });
    *app.connection.next_capture_gate.lock().await = Some(gate.clone());
    let path = format!(
        "/api/v1/sessions/{}/preview?browserTabId=101",
        fixture.primary.id().as_str()
    );
    let router = app.router.clone();
    let capture_path = path.clone();
    let request_task =
        tokio::spawn(
            async move { request(&router, "GET", &capture_path, None, Body::empty()).await },
        );
    tokio::time::timeout(Duration::from_secs(2), gate.wait_until_entered()).await?;
    request_task.abort();
    assert!(matches!(request_task.await, Err(error) if error.is_cancelled()));

    // Cancellation must neither free a still-running CDP capture's slot nor
    // strand it after the independent worker finishes.
    let (status, _, _) = request(&app.router, "GET", &path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    gate.release();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (status, _, _) = request(&app.router, "GET", &path, None, Body::empty()).await?;
            if status == StatusCode::OK {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(app.connection.capture_calls(), 2);
    Ok(())
}

#[tokio::test]
async fn session_preview_rejects_malformed_tab_ids_with_canonical_errors() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    for tab_id in ["abc", "", "9223372036854775808"] {
        let path = format!(
            "/api/v1/sessions/{}/preview?browserTabId={tab_id}",
            fixture.primary.id().as_str()
        );
        let (status, headers, bytes) =
            request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(json_body(&bytes)?["code"], "invalid_request");
    }
    assert_eq!(app.connection.capture_calls(), 0);
    Ok(())
}

#[tokio::test]
async fn session_preview_honors_owned_tab_selection_without_falling_back() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let path = format!(
        "/api/v1/sessions/{}/preview?browserTabId=102",
        fixture.primary.id().as_str()
    );
    let (status, _, bytes) = request(&app.router, "GET", &path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, vec![0xff, 0xd8, 8, 1]);

    for tab_id in [103, 999] {
        let path = format!(
            "/api/v1/sessions/{}/preview?browserTabId={tab_id}",
            fixture.primary.id().as_str()
        );
        let (status, _, _) = request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    for tab_id in [0, -1] {
        let path = format!(
            "/api/v1/sessions/{}/preview?browserTabId={tab_id}",
            fixture.primary.id().as_str()
        );
        let (status, _, _) = request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(app.connection.capture_calls(), 1);
    Ok(())
}

#[tokio::test]
async fn session_preview_selects_most_recent_owned_tab_deterministically() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    app.state.tab_activity.set_now_for_testing(100);
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-8".to_string()),
            tab_id: 102,
            page_id: 8,
            session_id: fixture.primary.id().as_str().to_string(),
            agent_id: fixture.primary.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "read".to_string(),
        })
        .await;

    let preview_path = format!("/api/v1/sessions/{}/preview", fixture.primary.id().as_str());
    let (status, _, bytes) =
        request(&app.router, "GET", &preview_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, vec![0xff, 0xd8, 7, 1]);

    app.state.tab_activity.set_now_for_testing(200);
    app.state
        .tab_activity
        .record_tool(RecordToolInput {
            target_id: TargetId::from("target-8".to_string()),
            tab_id: 102,
            page_id: 8,
            session_id: fixture.primary.id().as_str().to_string(),
            agent_id: fixture.primary.convo_id().as_str().to_string(),
            slug: "codex".to_string(),
            tool_name: "snapshot".to_string(),
        })
        .await;
    let (status, _, bytes) =
        request(&app.router, "GET", &preview_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, vec![0xff, 0xd8, 8, 2]);

    app.state.session_tabs.enqueue_claim_tab_for_session(
        102,
        Some("target-8".to_string()),
        fixture.second.id().as_str().to_string(),
        fixture.second.convo_id().as_str().to_string(),
        300,
    );
    app.state.session_tabs.drain_writes().await;
    let (status, _, bytes) =
        request(&app.router, "GET", &preview_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, vec![0xff, 0xd8, 7, 3]);
    Ok(())
}

#[tokio::test]
async fn preview_rejects_disconnected_session_after_browser_reconciliation() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let gate = app.connection.gate_next_get_tabs().await;
    let router = app.router.clone();
    let preview_path = format!("/api/v1/sessions/{}/preview", fixture.primary.id().as_str());
    let preview =
        tokio::spawn(
            async move { request(&router, "GET", &preview_path, None, Body::empty()).await },
        );

    gate.wait_until_entered().await;
    assert!(
        app.state
            .sessions
            .remove(fixture.primary.id(), "closed", Some("test disconnect"))
            .await?
    );
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".to_string()),
        fixture.primary.id().as_str().to_string(),
        fixture.primary.convo_id().as_str().to_string(),
        200,
    );
    app.state.session_tabs.drain_writes().await;
    assert!(!app.state.sessions.contains(fixture.primary.id()).await);
    assert!(
        app.state
            .session_tabs
            .open_session_tab(fixture.primary.id().as_str(), 101)
            .await?
            .is_some()
    );

    gate.release();
    let (status, _, bytes) = preview.await??;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_body(&bytes)?["code"], "preview_not_found");
    assert_ne!(bytes, vec![0xff, 0xd8]);
    Ok(())
}

#[tokio::test]
async fn session_preview_rejects_session_without_open_targets() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    app.connection.remove_tab(101).await;
    app.connection.remove_tab(102).await;

    let path = format!("/api/v1/sessions/{}/preview", fixture.primary.id().as_str());
    let (status, _, bytes) = request(&app.router, "GET", &path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_body(&bytes)?["code"], "preview_not_found");
    assert_eq!(app.connection.capture_calls(), 0);
    Ok(())
}

#[tokio::test]
async fn session_screenshot_history_is_ordered_owned_and_immutable() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let collection = format!(
        "/api/v1/sessions/{}/screenshots",
        fixture.primary.id().as_str()
    );
    let (status, _, bytes) = request(&app.router, "GET", &collection, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["items"][0]["screenshotId"], fixture.screenshot_id);
    assert_eq!(body["items"][0]["toolName"], "snapshot");
    assert!(body["items"][0]["capturedAt"].is_i64());

    let detail_path = format!("/api/v1/sessions/{}", fixture.primary.id().as_str());
    let (status, _, bytes) = request(&app.router, "GET", &detail_path, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    let detail = json_body(&bytes)?;
    assert_eq!(
        detail["session"]["latestScreenshotId"],
        fixture.screenshot_id
    );
    assert_eq!(
        detail["dispatches"][0]["screenshotId"],
        fixture.screenshot_id
    );

    let item = format!("{collection}/{}", fixture.screenshot_id);
    let (status, headers, bytes) = request(&app.router, "GET", &item, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(
        headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(bytes, vec![0xff, 0xd8]);

    for path in [
        format!(
            "/api/v1/sessions/{}/screenshots/{}",
            fixture.second.id().as_str(),
            fixture.screenshot_id
        ),
        format!("{collection}/999"),
    ] {
        let (status, _, bytes) = request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {path}");
        assert_eq!(json_body(&bytes)?["code"], "screenshot_not_found");
    }

    for path in [format!("{collection}/0"), format!("{collection}/invalid")] {
        let (status, _, bytes) = request(&app.router, "GET", &path, None, Body::empty()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "GET {path}");
        assert_eq!(json_body(&bytes)?["code"], "invalid_request");
    }

    let missing_file_id = seed_dispatch(&app, fixture.primary.id().as_str()).await?;
    app.state.audit_log.mark_screenshot(missing_file_id).await?;
    let missing_file = format!("{collection}/{missing_file_id}");
    let (status, _, bytes) =
        request(&app.router, "GET", &missing_file, None, Body::empty()).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_body(&bytes)?["code"], "screenshot_not_found");
    Ok(())
}

#[tokio::test]
async fn browser_failure_hides_tabs_without_erasing_activity() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    app.connection.fail_next_get_tabs();

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let unavailable = json_body(&bytes)?;
    assert_eq!(unavailable["items"].as_array().map(Vec::len), Some(2));
    assert!(unavailable["items"].as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| item["live"]["state"] == "idle" && item["live"]["browserTabs"] == json!([]))
    }));

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/sessions?status=live",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let recovered = json_body(&bytes)?;
    let primary = session_item(&recovered, fixture.primary.id().as_str())?;
    assert_eq!(primary["live"]["state"], "active");
    assert_eq!(primary["live"]["browserTabs"][0]["browserTabId"], 101);
    assert_eq!(primary["live"]["browserTabs"][0]["toolCount"], 1);
    Ok(())
}

#[tokio::test]
async fn live_projection_revalidates_transfer_after_reconciliation() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let gate = app.connection.gate_next_get_tabs().await;
    let router = app.router.clone();
    let list = tokio::spawn(async move {
        request(
            &router,
            "GET",
            "/api/v1/sessions?status=live",
            None,
            Body::empty(),
        )
        .await
    });

    gate.wait_until_entered().await;
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".to_string()),
        fixture.second.id().as_str().to_string(),
        fixture.second.convo_id().as_str().to_string(),
        200,
    );
    app.state.session_tabs.drain_writes().await;
    gate.release();

    let (status, _, bytes) = list.await??;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    for session in [&fixture.primary, &fixture.second] {
        let item = session_item(&body, session.id().as_str())?;
        assert!(
            item["live"]["browserTabs"]
                .as_array()
                .is_some_and(|tabs| tabs.iter().all(|tab| tab["browserTabId"] != 101))
        );
    }
    Ok(())
}

#[tokio::test]
async fn live_projection_drops_disconnect_during_reconciliation() -> anyhow::Result<()> {
    let app = test_app().await?;
    let fixture = seed_live_fixture(&app).await?;
    let gate = app.connection.gate_next_get_tabs().await;
    let router = app.router.clone();
    let list = tokio::spawn(async move {
        request(
            &router,
            "GET",
            "/api/v1/sessions?status=live",
            None,
            Body::empty(),
        )
        .await
    });

    gate.wait_until_entered().await;
    assert!(
        app.state
            .sessions
            .remove(fixture.primary.id(), "closed", Some("test disconnect"))
            .await?
    );
    app.state.session_tabs.enqueue_claim_tab_for_session(
        101,
        Some("target-7".to_string()),
        fixture.primary.id().as_str().to_string(),
        fixture.primary.convo_id().as_str().to_string(),
        200,
    );
    app.state.session_tabs.drain_writes().await;
    gate.release();

    let (status, _, bytes) = list.await??;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    assert!(session_item(&body, fixture.primary.id().as_str()).is_err());
    Ok(())
}

#[tokio::test]
async fn audit_storage_reports_usage_and_default_retention() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/audit/storage",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    assert_eq!(body["usage"]["recordingBytes"], 0);
    assert_eq!(body["usage"]["screenshotBytes"], 0);
    assert_eq!(body["usage"]["totalBytes"], 0);
    assert_eq!(body["retention"]["mode"], "deleteAfterDays");
    assert_eq!(body["retention"]["days"], 7);
    Ok(())
}

#[tokio::test]
async fn audit_agents_list_every_agent_with_a_task() -> anyhow::Result<()> {
    let app = test_app().await?;
    seed_dispatch(&app, "session-1").await?;
    seed_dispatch(&app, "session-2").await?;

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/audit/agents",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    let items = body["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("agents not array"))?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["slug"], "codex");
    assert_eq!(items[0]["label"], "Codex");
    assert_eq!(items[0]["taskCount"], 2);
    assert!(items[0]["lastStartedAt"].as_i64().is_some_and(|at| at > 0));
    Ok(())
}

#[tokio::test]
async fn audit_retention_round_trips_and_validates() -> anyhow::Result<()> {
    let app = test_app().await?;

    let (status, _, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/audit/retention",
        Some("application/json"),
        Body::from(json!({ "mode": "keepForever" }).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["mode"], "keepForever");

    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/audit/storage",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["retention"]["mode"], "keepForever");

    let (status, _, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/audit/retention",
        Some("application/json"),
        Body::from(json!({ "mode": "deleteAfterDays", "days": 30 }).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["days"], 30);

    // Missing days for deleteAfterDays is rejected.
    let (status, _, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/audit/retention",
        Some("application/json"),
        Body::from(json!({ "mode": "deleteAfterDays" }).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json_body(&bytes)?["code"], "invalid_request");

    // Zero days is rejected.
    let (status, _, _) = request(
        &app.router,
        "PUT",
        "/api/v1/audit/retention",
        Some("application/json"),
        Body::from(json!({ "mode": "deleteAfterDays", "days": 0 }).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

async fn get_agent_settings(app: &TestApp) -> anyhow::Result<(StatusCode, Vec<u8>)> {
    let (status, _, bytes) = request(
        &app.router,
        "GET",
        "/api/v1/settings/agent",
        None,
        Body::empty(),
    )
    .await?;
    Ok((status, bytes))
}

fn assert_agent_settings(body: &serde_json::Value, human_help: bool) {
    assert_eq!(body["humanHelpEnabled"], json!(human_help));
    assert!(body["taskCleanupTipEnabled"].is_boolean());
    assert!(body["workingOverlayEnabled"].is_boolean());
    assert_eq!(
        body.as_object().map(serde_json::Map::len),
        Some(3),
        "the reply must carry nothing else"
    );
}

async fn put_agent_settings(
    app: &TestApp,
    body: impl Into<Body>,
) -> anyhow::Result<(StatusCode, Vec<u8>)> {
    let (status, _, bytes) = request(
        &app.router,
        "PUT",
        "/api/v1/settings/agent",
        Some("application/json"),
        body,
    )
    .await?;
    Ok((status, bytes))
}

#[tokio::test]
async fn tests_that_agent_settings_offer_human_help_by_default() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, bytes) = get_agent_settings(&app).await?;
    assert_eq!(status, StatusCode::OK);
    assert_agent_settings(&json_body(&bytes)?, true);
    Ok(())
}

#[tokio::test]
async fn tests_that_cleanup_tip_is_on_by_default_and_saved_independently() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (_, bytes) = get_agent_settings(&app).await?;
    assert_eq!(json_body(&bytes)?["taskCleanupTipEnabled"], true);

    for enabled in [true, false, true] {
        let (status, bytes) = put_agent_settings(
            &app,
            json!({ "humanHelpEnabled": false, "taskCleanupTipEnabled": enabled }).to_string(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_body(&bytes)?["taskCleanupTipEnabled"], enabled);
        let saved: serde_json::Value = serde_json::from_slice(
            &tokio::fs::read(app.state.config.browserclaw_dir.join("agent-settings.json")).await?,
        )?;
        assert_eq!(saved["taskCleanupTipEnabled"], enabled);
        assert_eq!(saved["humanHelpEnabled"], false);
    }

    let (status, bytes) =
        put_agent_settings(&app, json!({ "humanHelpEnabled": true }).to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["taskCleanupTipEnabled"], true);
    Ok(())
}

#[tokio::test]
async fn tests_that_the_working_overlay_is_on_by_default_and_saved_on_its_own() -> anyhow::Result<()>
{
    let app = test_app().await?;
    let (_, bytes) = get_agent_settings(&app).await?;
    assert_eq!(json_body(&bytes)?["workingOverlayEnabled"], true);
    assert!(app.state.agent_settings.working_overlay_enabled());

    let (status, bytes) =
        put_agent_settings(&app, json!({ "taskCleanupTipEnabled": false }).to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&bytes)?["workingOverlayEnabled"], true);

    let (status, bytes) =
        put_agent_settings(&app, json!({ "workingOverlayEnabled": false }).to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    assert_eq!(body["workingOverlayEnabled"], false);
    assert_eq!(body["taskCleanupTipEnabled"], false);
    assert!(!app.state.agent_settings.working_overlay_enabled());
    let saved: serde_json::Value = serde_json::from_slice(
        &tokio::fs::read(app.state.config.browserclaw_dir.join("agent-settings.json")).await?,
    )?;
    assert_eq!(saved["workingOverlayEnabled"], false);

    let (status, bytes) =
        put_agent_settings(&app, json!({ "workingOverlayEnabled": "off" }).to_string()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json_body(&bytes)?["code"], "invalid_request");
    Ok(())
}

#[tokio::test]
async fn tests_that_cleanup_only_updates_preserve_the_saved_human_help_choice() -> anyhow::Result<()>
{
    let app = test_app().await?;
    for (human_help, cleanup_tip) in [(false, true), (true, false)] {
        let (status, _) =
            put_agent_settings(&app, json!({ "humanHelpEnabled": human_help }).to_string()).await?;
        assert_eq!(status, StatusCode::OK);

        let (status, bytes) = put_agent_settings(
            &app,
            json!({ "taskCleanupTipEnabled": cleanup_tip }).to_string(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_agent_settings(&json_body(&bytes)?, human_help);
        assert_eq!(json_body(&bytes)?["taskCleanupTipEnabled"], cleanup_tip);
    }
    Ok(())
}

#[tokio::test]
async fn tests_that_turning_human_help_off_is_saved_and_read_back() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, bytes) =
        put_agent_settings(&app, json!({ "humanHelpEnabled": false }).to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_agent_settings(&json_body(&bytes)?, false);

    let (status, bytes) = get_agent_settings(&app).await?;
    assert_eq!(status, StatusCode::OK);
    assert_agent_settings(&json_body(&bytes)?, false);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_non_boolean_human_help_setting_is_rejected() -> anyhow::Result<()> {
    let app = test_app().await?;
    for body in [
        json!({ "humanHelpEnabled": "no" }).to_string(),
        json!({ "humanHelpEnabled": true, "taskCleanupTipEnabled": "yes" }).to_string(),
        json!({}).to_string(),
        "not json".to_string(),
    ] {
        let (status, bytes) = put_agent_settings(&app, body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let error = json_body(&bytes)?;
        assert_eq!(error["code"], "invalid_request", "{body}");
        assert_eq!(
            error["message"],
            "humanHelpEnabled, taskCleanupTipEnabled and workingOverlayEnabled must be booleans",
            "{body}"
        );
    }

    let (_, bytes) = get_agent_settings(&app).await?;
    assert_agent_settings(&json_body(&bytes)?, true);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_failed_agent_settings_save_is_a_500_and_changes_nothing() -> anyhow::Result<()>
{
    let app = test_app().await?;
    // A directory where the settings file belongs makes the save fail.
    std::fs::create_dir(app.state.config.browserclaw_dir.join("agent-settings.json"))?;

    let (status, bytes) =
        put_agent_settings(&app, json!({ "humanHelpEnabled": false }).to_string()).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json_body(&bytes)?["code"], "internal_error");

    let (_, bytes) = get_agent_settings(&app).await?;
    assert_agent_settings(&json_body(&bytes)?, true);
    Ok(())
}

#[tokio::test]
async fn audit_cleanup_deletes_replay_pictures_with_their_session() -> anyhow::Result<()> {
    use claw_server::services::screenshots::StepPicture;
    use tokio::sync::oneshot;

    let app = test_app().await?;
    let session = "aged-replay";
    let step = ultrafast_dispatch(
        "input.click",
        1_000,
        5,
        &json!({}),
        DispatchId::new(),
        Some(DispatchId::new()),
        0,
    );
    let id = app
        .state
        .audit_log
        .record_tool_dispatch(in_session(session, step))
        .await?;
    let (insert, row) = oneshot::channel();
    let (camera, jpeg) = oneshot::channel();
    app.state.screenshots.attach_steps(
        session.to_owned(),
        vec![StepPicture {
            row,
            jpeg: Box::pin(async move { jpeg.await.ok() }),
        }],
    );
    assert!(insert.send(id).is_ok());
    assert!(camera.send(vec![255, 216, 255]).is_ok());
    tokio::time::timeout(Duration::from_secs(3), async {
        while !app
            .state
            .audit_log
            .session_owns_screenshot(session, id)
            .await?
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::Ok(())
    })
    .await??;

    let path = app.state.screenshots.path_for(session, id);
    assert!(path.exists());
    assert_eq!(sweep_history(&app).await?, 1);
    assert!(!path.exists());
    assert!(app.state.screenshots.read(session, id).await.is_err());
    Ok(())
}

#[tokio::test]
async fn audit_cleanup_runs_and_returns_usage() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, _, bytes) = request(
        &app.router,
        "POST",
        "/api/v1/audit/cleanup",
        None,
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&bytes)?;
    assert_eq!(body["sessionsDeleted"], 0);
    assert!(body["usage"]["totalBytes"].is_number());
    Ok(())
}

#[tokio::test]
async fn extension_update_notification_is_an_origin_restricted_wakeup() -> anyhow::Result<()> {
    let app = test_app().await?;
    for (origin, expected) in [
        (BROWSERCLAW_EXTENSION_ORIGIN, StatusCode::NO_CONTENT),
        ("https://example.com", StatusCode::FORBIDDEN),
        ("null", StatusCode::FORBIDDEN),
    ] {
        let response = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/extension/update-ready")
                    .header(header::ORIGIN, origin)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn plan_routes_answer_in_the_contract_without_a_billing_gateway() -> anyhow::Result<()> {
    let app = test_app().await?;
    let (status, headers, bytes) =
        request(&app.router, "GET", "/api/v1/plan", None, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_permissive_cors(&headers);
    let plan: claw_api::models::Plan = serde_json::from_slice(&bytes)?;
    assert!(!plan.available);
    assert_eq!(plan.status, claw_api::models::PlanStatus::None);

    for (method, uri, body) in [
        ("GET", "/api/v1/plan/pricing", None),
        ("GET", "/api/v1/plan/key", None),
        ("POST", "/api/v1/plan/key/reset", None),
        ("POST", "/api/v1/plan/refresh", None),
        (
            "POST",
            "/api/v1/plan/key/activate",
            Some(json!({ "key": "NEO-7K2QM" })),
        ),
    ] {
        let (content_type, payload) = match body {
            Some(body) => (Some("application/json"), Body::from(body.to_string())),
            None => (None, Body::empty()),
        };
        let (status, headers, bytes) =
            request(&app.router, method, uri, content_type, payload).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        let error: claw_api::models::ApiError = serde_json::from_slice(&bytes)?;
        assert_eq!(error.code, "billing_unavailable", "{uri}");
        assert_eq!(
            error.request_id.as_deref(),
            headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok()),
            "{uri}"
        );
    }

    let (status, headers, bytes) = request_with_headers(
        &app.router,
        "GET",
        "/api/v1/plan",
        None,
        &[("origin", "https://example.com")],
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    let error: claw_api::models::ApiError = serde_json::from_slice(&bytes)?;
    assert_eq!(error.code, "forbidden");
    Ok(())
}

fn neo_step(session_id: &str, created_at: i64, args: Value) -> RecordToolDispatchInput {
    in_session(
        session_id,
        RecordToolDispatchInput {
            args_json: bounded_args_json(&args),
            ..ultrafast_dispatch(
                "act",
                created_at,
                200,
                &json!({ "kind": "x" }),
                DispatchId::new(),
                None,
                10,
            )
        },
    )
}

#[tokio::test]
async fn sessions_say_what_neo_did_with_pursue_even_before_pages_were_counted() -> anyhow::Result<()>
{
    let app = test_app().await?;
    let handed_back = json!({ "outcome": "handed_back" });
    let finished = json!({ "outcome": "completed" });
    for row in [
        in_session(
            "flights",
            ultrafast_dispatch(
                "pursue",
                1_000,
                5_662,
                &handed_back,
                DispatchId::new(),
                None,
                273,
            ),
        ),
        neo_step(
            "flights",
            2_000,
            json!({ "kind": "focus", "page": 9, "ref": "e12" }),
        ),
        neo_step(
            "flights",
            2_200,
            json!({ "kind": "click", "page": 9, "ref": "e12" }),
        ),
        neo_step(
            "flights",
            2_600,
            json!({ "kind": "click", "page": 9, "ref": "e81" }),
        ),
        neo_step(
            "flights",
            4_000,
            json!({ "kind": "fill", "page": 9, "ref": "e17", "value": "Singapore" }),
        ),
        neo_step(
            "flights",
            9_000,
            json!({ "kind": "click", "page": 9, "ref": "e40" }),
        ),
        in_session(
            "colgate",
            ultrafast_dispatch(
                "pursue",
                20_000,
                7_317,
                &finished,
                DispatchId::new(),
                None,
                82,
            ),
        ),
        neo_step(
            "colgate",
            21_000,
            json!({ "kind": "fill", "page": 3, "ref": "e57", "value": "colgate toothpaste" }),
        ),
        neo_step(
            "colgate",
            22_000,
            json!({ "kind": "press", "page": 3, "ref": "e57", "key": "Enter" }),
        ),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }
    seed_dispatch(&app, "ordinary-session").await?;

    let flights = json!({
        "outcome": "handed_back",
        "durationMs": 5_662,
        "steps": [
            { "action": "click" },
            { "action": "click" },
            { "action": "type", "text": "Singapore" },
        ],
    });
    let colgate = json!({
        "outcome": "completed",
        "durationMs": 7_317,
        "steps": [
            { "action": "type", "text": "colgate toothpaste" },
            { "action": "press", "text": "Enter" },
        ],
    });
    let detail = get_json(&app, "/api/v1/sessions/flights").await?;
    assert_eq!(detail["session"]["pursue"], flights);
    assert!(detail["session"].get("ultrafast").is_none());
    let list = get_json(&app, "/api/v1/sessions").await?;
    let items = list["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("items missing"))?;
    let pursue_of = |session: &str| {
        items
            .iter()
            .find(|item| item["sessionId"] == session)
            .and_then(|item| item.get("pursue").cloned())
    };
    assert_eq!(pursue_of("flights"), Some(flights));
    assert_eq!(pursue_of("colgate"), Some(colgate));
    assert_eq!(pursue_of("ordinary-session"), None);
    Ok(())
}

#[tokio::test]
async fn savings_count_every_pursue_run_and_add_pages_only_where_neo_counted_them()
-> anyhow::Result<()> {
    let app = test_app().await?;
    let done = json!({ "status": "done", "output": {}, "steps": 3, "durationMs": 15_000 });
    let script = DispatchId::new();
    let counted = json!({ "outcome": "completed", "pagesRead": 4, "pageTokens": 10_000 });
    let before_counts = json!({ "outcome": "handed_back" });
    for row in [
        ultrafast_dispatch(
            "run_skill",
            1_000,
            15_354,
            &done,
            DispatchId::new(),
            None,
            1_701,
        ),
        ultrafast_dispatch(
            "run",
            1_002,
            15_349,
            &json!({ "ok": true, "value": {}, "logs": [] }),
            script.clone(),
            None,
            1_861,
        ),
        ultrafast_dispatch(
            "read",
            3_000,
            10,
            &json!({}),
            DispatchId::new(),
            Some(script),
            6_778,
        ),
        in_session(
            "counted-pursue",
            ultrafast_dispatch(
                "pursue",
                40_000,
                6_000,
                &counted,
                DispatchId::new(),
                None,
                100,
            ),
        ),
        in_session(
            "older-pursue",
            ultrafast_dispatch(
                "pursue",
                60_000,
                5_662,
                &before_counts,
                DispatchId::new(),
                None,
                273,
            ),
        ),
        neo_step(
            "older-pursue",
            61_000,
            json!({ "kind": "click", "page": 9, "ref": "e12" }),
        ),
        neo_step(
            "older-pursue",
            62_000,
            json!({ "kind": "click", "page": 9, "ref": "e81" }),
        ),
        neo_step(
            "older-pursue",
            63_000,
            json!({ "kind": "fill", "page": 9, "ref": "e17", "value": "Singapore" }),
        ),
    ] {
        app.state.audit_log.record_tool_dispatch(row).await?;
    }
    seed_dispatch(&app, "ordinary-session").await?;

    let savings = get_json(&app, "/api/v1/plan/savings").await?;
    assert_eq!(
        savings["totals"],
        json!({ "durationMs": 27_016, "pagesRead": 5, "tokensSaved": 16_778 })
    );
    assert_eq!(savings["tasks"], 3);
    let latest = savings["latest"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("latest missing"))?;
    let order = latest
        .iter()
        .map(|item| item["sessionId"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        ["older-pursue", "counted-pursue", "ultrafast-session"]
    );
    assert!(latest[0].get("ultrafast").is_none());
    assert_eq!(latest[0]["pursue"]["outcome"], "handed_back");
    assert_eq!(
        latest[0]["pursue"]["steps"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(
        latest[1]["ultrafast"],
        json!({ "durationMs": 6_000, "pagesRead": 4, "tokensSaved": 10_000 })
    );
    assert_eq!(latest[1]["pursue"]["outcome"], "completed");
    assert!(latest[2].get("pursue").is_none());
    Ok(())
}
