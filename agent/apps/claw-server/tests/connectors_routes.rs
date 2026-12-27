//! Acceptance tests for the nine `/api/v1/connectors*` cockpit HTTP routes (design section 9)
//! and `/api/v1/help/events` request notifications, driven through `build_router(state)` with
//! `oneshot` against the in-memory `Synthetic` provider (no live provider calls, no real keys).

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use browseros_core::TabId;
use claw_api::models::{
    ApiError, ConnectorAccess, ConnectorAccountStatus, ConnectorAddAccountPolicy,
    ConnectorEndedRequestStatus, ConnectorIdentityQuestion, ConnectorRequestPauseReason,
    ConnectorRequestStatus, ConnectorsKeySource, ConnectorsOverview, ConnectorsSetupConflictError,
    ConnectorsSetupState,
};
use claw_server::{
    AppState, build_router,
    config::Config,
    db::{
        Database,
        connectors::{AccountRow, AccountRowState},
    },
    ids::SessionId,
    services::{
        billing::{Billing, Secret},
        connectors::{
            Access, AccountId, ConnectAsk, ConnectorInfo, Connectors, Deps, FakePersonTabs,
            PlanRules, ProviderAccount, ProviderAccountId, ProviderAccountStatus, ProviderError,
            RULES, SYNTHETIC_DEFAULT_KEY, Tier, Waits,
            provider::synthetic::{
                DEFAULT_PROJECT, RecordedRequest, Synthetic, SyntheticLinkOutcome,
            },
        },
    },
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const COCKPIT_ORIGIN: &str = "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc";
const COCKPIT_TAB: TabId = FakePersonTabs::DEFAULT_COCKPIT_TAB;
const NOT_SET_UP_FIXTURE: &str =
    include_str!("../../../contracts/claw-api/fixtures/connectors-not-set-up.json");

struct DefaultServer {
    router: Router,
    _dir: TempDir,
}

struct SyntheticServer {
    router: Router,
    connectors: Arc<Connectors>,
    synthetic: Synthetic,
    tabs: Arc<FakePersonTabs>,
    cancel: CancellationToken,
    _dir: TempDir,
}

impl Drop for SyntheticServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn config_for(dir: &Path) -> Arc<Config> {
    Arc::new(Config {
        server_port: 9200,
        cdp_port: 49337,
        proxy_port: None,
        resources_dir: dir.join("resources"),
        browserclaw_dir: dir.join("browserclaw"),
        session_idle: Duration::from_secs(300),
        session_complete_idle: Duration::from_secs(300),
        mcp_transport_idle: Duration::from_secs(300),
        session_retention: Duration::from_secs(7_200),
        session_sweep_interval: Duration::from_secs(60),
        replay_retention_days: 7,
        dev_mode: false,
        native: Default::default(),
        behavior: claw_server::config::Behavior::default(),
        behavior_ignored: Vec::new(),
    })
}

fn fast_waits() -> Waits {
    Waits {
        authorize_poll_interval: Duration::from_millis(15),
        remove_retry_interval: Duration::from_millis(15),
        ..Waits::default()
    }
}

async fn default_server() -> anyhow::Result<DefaultServer> {
    let dir = tempfile::tempdir()?;
    let state =
        AppState::new_with_home_and_billing(config_for(dir.path()), dir.path().join("home"), None)
            .await?;
    Ok(DefaultServer {
        router: build_router(state),
        _dir: dir,
    })
}

async fn synthetic_server(
    rules: PlanRules,
    waits: Waits,
    env_key: Option<Secret>,
) -> anyhow::Result<SyntheticServer> {
    let dir = tempfile::tempdir()?;
    let mut state =
        AppState::new_with_home_and_billing(config_for(dir.path()), dir.path().join("home"), None)
            .await?;
    let data_dir = dir.path().join("connectors-data");
    tokio::fs::create_dir_all(&data_dir).await?;
    let db = Database::open(data_dir.join("connectors.sqlite")).await?;
    let synthetic = Synthetic::with_default_fixture();
    let tabs = Arc::new(FakePersonTabs::new());
    let cancel = CancellationToken::new();
    let connectors = Arc::new(Connectors::new(Deps {
        db,
        data_dir,
        tabs: tabs.clone(),
        billing: Billing::default(),
        rules,
        waits,
        provider_factory: synthetic.factory(),
        cancel: cancel.clone(),
        env_key,
        read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
    }));
    state.connectors = connectors.clone();
    let router = build_router(state);
    Ok(SyntheticServer {
        router,
        connectors,
        synthetic,
        tabs,
        cancel,
        _dir: dir,
    })
}

impl SyntheticServer {
    async fn new() -> anyhow::Result<Self> {
        synthetic_server(RULES, fast_waits(), None).await
    }

    async fn save_key(&self, key: &str) -> anyhow::Result<ConnectorsOverview> {
        let reply = send(
            &self.router,
            "PUT",
            "/api/v1/connectors/setup",
            &[("origin", COCKPIT_ORIGIN)],
            Some(json!({ "key": key })),
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "save_key failed: {}",
            reply.text()
        );
        assert_no_secrets(&reply.bytes, &[key]);
        Ok(serde_json::from_slice(&reply.bytes)?)
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_account(
        &self,
        connector: &str,
        label: &str,
        address: Option<&str>,
        confirmed: bool,
        provider_status: ProviderAccountStatus,
        access: Access,
        needs_sign_in: bool,
    ) -> anyhow::Result<(AccountId, ProviderAccountId)> {
        let user_id = self.connectors.provider_user_id().await;
        let local_id = AccountId::generate();
        let provider_id = ProviderAccountId::generate();
        self.synthetic.add_account(
            DEFAULT_PROJECT,
            user_id,
            ProviderAccount {
                id: provider_id.clone(),
                connector: connector.to_string(),
                status: provider_status,
                disabled: false,
                display: address.map(str::to_string),
            },
            confirmed.then(|| address.map(str::to_string)).flatten(),
        );
        self.connectors
            .seed_account_for_test(AccountRow {
                id: local_id.as_str().to_string(),
                connector: connector.to_string(),
                label: label.to_string(),
                address: address.map(str::to_string),
                address_confirmed: confirmed,
                provider_account_id: provider_id.as_str().to_string(),
                access: access.into(),
                state: AccountRowState::Active,
                needs_sign_in,
                created_ms: 1_764_772_200_000,
            })
            .await?;
        Ok((local_id, provider_id))
    }

    async fn get_overview(&self, query: Option<&str>) -> anyhow::Result<ConnectorsOverview> {
        let uri = match query {
            Some(q) => format!("/api/v1/connectors?query={q}"),
            None => "/api/v1/connectors".to_string(),
        };
        let reply = send(
            &self.router,
            "GET",
            &uri,
            &[("sec-fetch-site", "none")],
            None,
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "GET {uri} failed: {}",
            reply.text()
        );
        assert_no_secrets(&reply.bytes, &[]);
        Ok(serde_json::from_slice(&reply.bytes)?)
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

async fn send(
    router: &Router,
    method: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> anyhow::Result<Reply> {
    let raw = body.map(|value| value.to_string());
    send_raw(router, method, uri, extra_headers, raw).await
}

async fn send_raw(
    router: &Router,
    method: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
    raw_json: Option<String>,
) -> anyhow::Result<Reply> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let body = match raw_json {
        Some(text) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(text)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?.to_vec();
    Ok(Reply {
        status,
        headers,
        bytes,
    })
}

fn assert_no_secrets(bytes: &[u8], extra_canaries: &[&str]) {
    let text = String::from_utf8_lossy(bytes);
    for forbidden in [
        "connect.composio.dev",
        "https://connect",
        "redirectUrl",
        "redirect_url",
        "link_token",
        "linkToken",
        "ca_",
    ]
    .into_iter()
    .chain(extra_canaries.iter().copied())
    {
        assert!(
            !text.contains(forbidden),
            "HTTP response body must not leak {forbidden:?}: {text}"
        );
    }
}

async fn wait_until<F, Fut>(mut predicate: F) -> anyhow::Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !predicate().await {
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "condition did not become true within 5 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

async fn advance_clock(delta: Duration) {
    tokio::time::pause();
    tokio::time::advance(delta).await;
    tokio::time::resume();
}

async fn next_help_version(body: &mut axum::body::BodyDataStream) -> anyhow::Result<u64> {
    let mut buffer = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let chunk = tokio::time::timeout(remaining, body.next())
            .await
            .map_err(|_| anyhow::anyhow!("timed out waiting for /api/v1/help/events SSE frame"))?
            .ok_or_else(|| anyhow::anyhow!("help events SSE stream ended unexpectedly"))??;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        if let Some(data_line) = buffer.lines().find(|line| line.starts_with("data:")) {
            let payload: Value =
                serde_json::from_str(data_line.trim_start_matches("data:").trim())?;
            if let Some(version) = payload.get("version").and_then(Value::as_u64) {
                return Ok(version);
            }
        }
    }
}

// =========================================================================
// 1. Default AppState (no key saved) + GET trusted-origin rule + 503 on mutations
// =========================================================================

#[tokio::test]
async fn no_key_saved_serves_not_set_up_allows_setup_routes_and_503s_other_mutations()
-> anyhow::Result<()> {
    // Exercise the untouched default AppState.connectors instance constructed by ticket 04.
    let server = default_server().await?;
    let expected: ConnectorsOverview = serde_json::from_str(NOT_SET_UP_FIXTURE)?;

    // Chrome sends no Origin on an extension GET with host permission, only Sec-Fetch-Site: none.
    for (label, uri, headers) in [
        (
            "no origin + sec-fetch-site none",
            "/api/v1/connectors",
            &[("sec-fetch-site", "none")][..],
        ),
        (
            "with query + sec-fetch-site none",
            "/api/v1/connectors?query=gmail",
            &[("sec-fetch-site", "none")][..],
        ),
        (
            "exact cockpit origin",
            "/api/v1/connectors",
            &[("origin", COCKPIT_ORIGIN)][..],
        ),
        (
            "native client without origin",
            "/api/v1/connectors",
            &[][..],
        ),
    ] {
        let reply = send(&server.router, "GET", uri, headers, None).await?;
        assert_eq!(reply.status, StatusCode::OK, "{label}");
        assert_eq!(
            reply.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&axum::http::HeaderValue::from_static("*")),
            "{label}"
        );
        let actual: ConnectorsOverview = serde_json::from_slice(&reply.bytes)?;
        assert_eq!(actual, expected, "{label}");
    }

    for (label, headers) in [
        ("web origin", &[("origin", "https://example.com")][..]),
        ("opaque origin", &[("origin", "null")][..]),
        (
            "cross-site fetch without origin",
            &[("sec-fetch-site", "cross-site")][..],
        ),
    ] {
        let reply = send(&server.router, "GET", "/api/v1/connectors", headers, None).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{label}");
        assert!(
            reply
                .headers
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "rejected GET must not include Access-Control-Allow-Origin ({label})"
        );
        let err: ApiError = serde_json::from_slice(&reply.bytes)?;
        assert_eq!(err.code, "forbidden", "{label}");
    }

    // DELETE /setup works even when no key is saved.
    let del_setup = send(
        &server.router,
        "DELETE",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(del_setup.status, StatusCode::OK);
    let del_ov: ConnectorsOverview = serde_json::from_slice(&del_setup.bytes)?;
    assert_eq!(del_ov.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(del_ov.key_source, ConnectorsKeySource::None);

    // Every other state-changing route answers 503 not_set_up while no key is saved.
    let non_setup_mutations: &[(&str, &str, Option<Value>)] = &[
        (
            "POST",
            "/api/v1/connectors/requests",
            Some(json!({
                "connector": "gmail",
                "label": "work",
                "access": "read_and_change",
                "tabId": 12
            })),
        ),
        (
            "POST",
            "/api/v1/connectors/requests/req_1/confirm",
            Some(json!({ "access": "read_and_change", "tabId": 12 })),
        ),
        ("POST", "/api/v1/connectors/requests/req_1/cancel", None),
        (
            "PATCH",
            "/api/v1/connectors/accounts/acc_1",
            Some(json!({ "label": "office" })),
        ),
        ("POST", "/api/v1/connectors/accounts/acc_1/address", None),
        ("DELETE", "/api/v1/connectors/accounts/acc_1", None),
    ];

    for (method, uri, body) in non_setup_mutations {
        let reply = send(
            &server.router,
            method,
            uri,
            &[("origin", COCKPIT_ORIGIN)],
            body.clone(),
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {uri} without key must answer 503"
        );
        let err: ApiError = serde_json::from_slice(&reply.bytes)?;
        assert_eq!(err.code, "not_set_up", "{method} {uri}");
        assert!(err.request_id.is_some(), "{method} {uri}");
    }

    // With synthetic provider and no key saved: PUT /setup works immediately without restart,
    // and non-setup routes answer 503 beforehand and work immediately after.
    let synth = SyntheticServer::new().await?;
    assert_eq!(
        synth.get_overview(None).await?.setup,
        ConnectorsSetupState::NotSetUp
    );
    let before = send(
        &synth.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "work",
            "access": "read_and_change",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(before.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&before.bytes)?.code,
        "not_set_up"
    );

    let saved = synth.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    assert_eq!(saved.setup, ConnectorsSetupState::Ready);
    assert_eq!(saved.key_source, ConnectorsKeySource::Page);

    let after = send(
        &synth.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "work",
            "access": "read_and_change",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(after.status, StatusCode::OK, "{}", after.text());
    let after_ov: ConnectorsOverview = serde_json::from_slice(&after.bytes)?;
    assert_eq!(
        after_ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    Ok(())
}

// =========================================================================
// 2. Origin gating blocks all 8 mutation routes BEFORE handlers or provider run
// =========================================================================

#[tokio::test]
async fn every_state_changing_connector_route_refuses_bad_origins_before_handler_runs()
-> anyhow::Result<()> {
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    let (acc_id, _) = s
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    // Open an ask so confirm/cancel also target a real request id.
    let _ = s
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "slack".to_string(),
                label: "team".to_string(),
                reason: Some("Post update".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-origin"),
            },
            Duration::ZERO,
        )
        .await?;
    let req_id = s
        .get_overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("expected open request"))?
        .id;

    // Clear all provider requests recorded during setup.
    s.synthetic.clear_requests();

    let confirm_uri = format!("/api/v1/connectors/requests/{req_id}/confirm");
    let cancel_uri = format!("/api/v1/connectors/requests/{req_id}/cancel");
    let account_uri = format!("/api/v1/connectors/accounts/{}", acc_id.as_str());
    let address_uri = format!("/api/v1/connectors/accounts/{}/address", acc_id.as_str());

    let mutations: Vec<(&str, &str, Option<Value>)> = vec![
        (
            "PUT",
            "/api/v1/connectors/setup",
            Some(json!({ "key": SYNTHETIC_DEFAULT_KEY })),
        ),
        ("DELETE", "/api/v1/connectors/setup", None),
        (
            "POST",
            "/api/v1/connectors/requests",
            Some(json!({
                "connector": "googlecalendar",
                "label": "work",
                "access": "read_and_change",
                "tabId": COCKPIT_TAB.0
            })),
        ),
        (
            "POST",
            &confirm_uri,
            Some(json!({ "access": "read_and_change", "tabId": COCKPIT_TAB.0 })),
        ),
        ("POST", &cancel_uri, None),
        ("PATCH", &account_uri, Some(json!({ "label": "office" }))),
        ("POST", &address_uri, None),
        ("DELETE", &account_uri, None),
    ];

    let rejected_cases: &[(&str, &[(&str, &str)])] = &[
        ("no origin", &[]),
        (
            "no origin + sec-fetch-site none",
            &[("sec-fetch-site", "none")],
        ),
        ("web origin", &[("origin", "https://example.com")]),
        ("opaque origin", &[("origin", "null")]),
        (
            "other extension",
            &[(
                "origin",
                "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            )],
        ),
        (
            "duplicate origin",
            &[
                ("origin", COCKPIT_ORIGIN),
                ("origin", "https://example.com"),
            ],
        ),
    ];

    for (method, uri, body) in &mutations {
        for (case, headers) in rejected_cases {
            let reply = send(&s.router, method, uri, headers, body.clone()).await?;
            assert_eq!(
                reply.status,
                StatusCode::FORBIDDEN,
                "{method} {uri} ({case})"
            );
            assert!(
                reply
                    .headers
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .is_none(),
                "{method} {uri} ({case}) must omit Access-Control-Allow-Origin"
            );
            let err: ApiError = serde_json::from_slice(&reply.bytes)?;
            assert_eq!(err.code, "forbidden", "{method} {uri} ({case})");
        }
    }

    // Zero provider requests were recorded across all rejected mutations, and nothing changed.
    assert!(
        s.synthetic.requests().is_empty(),
        "rejected origins must never reach handlers or provider: {:?}",
        s.synthetic.requests()
    );
    let ov = s.get_overview(None).await?;
    assert_eq!(ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        ov.request.as_ref().map(|r| r.id.as_str()),
        Some(req_id.as_str())
    );
    assert_eq!(
        ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Asked)
    );
    let gmail = ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.accounts.len(), 1);
    assert_eq!(gmail.accounts[0].label, "work");
    Ok(())
}

#[tokio::test]
async fn preflight_options_on_connector_mutations_respects_origin_rule() -> anyhow::Result<()> {
    let server = default_server().await?;

    let allowed = send(
        &server.router,
        "OPTIONS",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(allowed.status, StatusCode::NO_CONTENT);
    assert_eq!(
        allowed.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some(&axum::http::HeaderValue::from_static("*"))
    );

    for (case, headers) in [
        ("web origin", &[("origin", "https://example.com")][..]),
        ("no origin", &[][..]),
        ("opaque origin", &[("origin", "null")][..]),
    ] {
        let denied = send(
            &server.router,
            "OPTIONS",
            "/api/v1/connectors/setup",
            headers,
            None,
        )
        .await?;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{case}");
        assert!(
            denied
                .headers
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "denied OPTIONS ({case}) must omit Access-Control-Allow-Origin"
        );
    }
    Ok(())
}

// =========================================================================
// 3. Setup: PUT/DELETE, rejected key, different project + replaceProject,
//    env key override, and planted canary redaction across every response
// =========================================================================

#[tokio::test]
async fn setup_key_lifecycle_errors_env_override_and_canary_redaction() -> anyhow::Result<()> {
    const CANARY_A: &str = "sk_canary_proj_a_9f3c7e11";
    const CANARY_B: &str = "sk_canary_proj_b_4d8a2b66";
    const CANARY_BAD: &str = "sk_canary_rejected_00ffaa22";
    const ALL_CANARIES: &[&str] = &[CANARY_A, CANARY_B, CANARY_BAD];

    let s = SyntheticServer::new().await?;
    s.synthetic.accept_key(CANARY_A, DEFAULT_PROJECT);
    s.synthetic.accept_key(CANARY_B, "proj_other");

    // Malformed JSON carrying a canary key never echoes the key in the 400 body.
    let malformed = send_raw(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(format!(
            r#"{{"key":"{CANARY_BAD}","replaceProject":"not-a-bool"}}"#
        )),
    )
    .await?;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    assert_no_secrets(&malformed.bytes, ALL_CANARIES);

    // Rejected key -> 422 key_rejected and NEVER answers ready.
    let rejected = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": CANARY_BAD })),
    )
    .await?;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_no_secrets(&rejected.bytes, ALL_CANARIES);
    let rej_err: ApiError = serde_json::from_slice(&rejected.bytes)?;
    assert_eq!(rej_err.code, "key_rejected");
    assert_eq!(
        s.get_overview(None).await?.setup,
        ConnectorsSetupState::NotSetUp
    );

    // Blank key -> 422 key_rejected.
    let blank = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": "   " })),
    )
    .await?;
    assert_eq!(blank.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&blank.bytes)?.code,
        "key_rejected"
    );

    // Provider unreachable during PUT /setup -> 503 provider_unreachable; key not saved.
    s.synthetic.set_unreachable(true);
    let unreach = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": CANARY_A })),
    )
    .await?;
    assert_eq!(unreach.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_no_secrets(&unreach.bytes, ALL_CANARIES);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&unreach.bytes)?.code,
        "provider_unreachable"
    );
    assert_eq!(
        s.get_overview(None).await?.setup,
        ConnectorsSetupState::NotSetUp
    );
    s.synthetic.set_unreachable(false);

    // Good key -> 200 setup: ready, keySource: page, no restart, no canary leaked.
    let saved_reply = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": CANARY_A })),
    )
    .await?;
    assert_eq!(saved_reply.status, StatusCode::OK);
    assert_no_secrets(&saved_reply.bytes, ALL_CANARIES);
    let saved_ov: ConnectorsOverview = serde_json::from_slice(&saved_reply.bytes)?;
    assert_eq!(saved_ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(saved_ov.key_source, ConnectorsKeySource::Page);

    // Seed two connected accounts under DEFAULT_PROJECT.
    s.seed_account(
        "gmail",
        "work",
        Some("work@example.test"),
        true,
        ProviderAccountStatus::Active,
        Access::ReadAndChange,
        false,
    )
    .await?;
    s.seed_account(
        "googlecalendar",
        "work",
        Some("work@example.test"),
        true,
        ProviderAccountStatus::Active,
        Access::Read,
        false,
    )
    .await?;

    // Valid key from another project without replaceProject -> 409 different_project with accountCount: 2.
    let diff = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": CANARY_B })),
    )
    .await?;
    assert_eq!(diff.status, StatusCode::CONFLICT);
    assert_no_secrets(&diff.bytes, ALL_CANARIES);
    let diff_err: ConnectorsSetupConflictError = serde_json::from_slice(&diff.bytes)?;
    assert_eq!(diff_err.code, "different_project");
    assert_eq!(diff_err.account_count, Some(2));
    assert!(diff_err.request_id.is_some());

    // Original key still active, accounts still connected.
    let still_a = s.get_overview(None).await?;
    assert_eq!(still_a.setup, ConnectorsSetupState::Ready);
    let gmail_a = still_a
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(
        gmail_a.accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // With replaceProject: true -> 200 ready, key kept, old accounts now read as expired.
    let replaced = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": CANARY_B, "replaceProject": true })),
    )
    .await?;
    assert_eq!(replaced.status, StatusCode::OK);
    assert_no_secrets(&replaced.bytes, ALL_CANARIES);
    let replaced_ov: ConnectorsOverview = serde_json::from_slice(&replaced.bytes)?;
    assert_eq!(replaced_ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(replaced_ov.key_source, ConnectorsKeySource::Page);
    let gmail_b = replaced_ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail_b.accounts[0].status, ConnectorAccountStatus::Expired);

    // DELETE /setup -> 200 setup: not_set_up, keySource: none.
    let removed = send(
        &s.router,
        "DELETE",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(removed.status, StatusCode::OK);
    assert_no_secrets(&removed.bytes, ALL_CANARIES);
    let removed_ov: ConnectorsOverview = serde_json::from_slice(&removed.bytes)?;
    assert_eq!(removed_ov.setup, ConnectorsSetupState::NotSetUp);
    assert_eq!(removed_ov.key_source, ConnectorsKeySource::None);

    // Environment-supplied key: DELETE /setup keeps setup: ready and keySource: environment.
    let env_server = synthetic_server(
        RULES,
        fast_waits(),
        Some(Secret::new(SYNTHETIC_DEFAULT_KEY.to_string())),
    )
    .await?;
    let env_ov = env_server.get_overview(None).await?;
    assert_eq!(env_ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(env_ov.key_source, ConnectorsKeySource::Environment);

    let env_del = send(
        &env_server.router,
        "DELETE",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(env_del.status, StatusCode::OK);
    assert_no_secrets(&env_del.bytes, &[SYNTHETIC_DEFAULT_KEY]);
    let env_del_ov: ConnectorsOverview = serde_json::from_slice(&env_del.bytes)?;
    assert_eq!(env_del_ov.setup, ConnectorsSetupState::Ready);
    assert_eq!(env_del_ov.key_source, ConnectorsKeySource::Environment);

    // GET /api/v1/connectors reports `key_rejected` and `unreachable` setup states cleanly.
    let bad_env = synthetic_server(
        RULES,
        fast_waits(),
        Some(Secret::new(CANARY_BAD.to_string())),
    )
    .await?;
    let bad_env_reply = send(
        &bad_env.router,
        "GET",
        "/api/v1/connectors",
        &[("sec-fetch-site", "none")],
        None,
    )
    .await?;
    assert_eq!(bad_env_reply.status, StatusCode::OK);
    assert_no_secrets(&bad_env_reply.bytes, ALL_CANARIES);
    let bad_env_ov: ConnectorsOverview = serde_json::from_slice(&bad_env_reply.bytes)?;
    assert_eq!(bad_env_ov.setup, ConnectorsSetupState::KeyRejected);
    assert_eq!(bad_env_ov.key_source, ConnectorsKeySource::Environment);

    let unreach_env = synthetic_server(
        RULES,
        fast_waits(),
        Some(Secret::new(SYNTHETIC_DEFAULT_KEY.to_string())),
    )
    .await?;
    unreach_env.synthetic.set_unreachable(true);
    let unreach_env_ov = unreach_env.get_overview(None).await?;
    assert_eq!(unreach_env_ov.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(unreach_env_ov.key_source, ConnectorsKeySource::Environment);
    Ok(())
}

// =========================================================================
// 4. Requests, confirm (ask / paused / authorizing / confirm_identity / 422),
//    cancel (decline + dismiss), and every error row of design section 9
// =========================================================================

#[tokio::test]
async fn connect_confirm_and_cancel_routes_cover_all_flows_and_error_rows() -> anyhow::Result<()> {
    const CANARY_KEY: &str = "sk_canary_flow_key_77aa33cc";
    let s = SyntheticServer::new().await?;
    s.synthetic.accept_key(CANARY_KEY, DEFAULT_PROJECT);
    s.save_key(CANARY_KEY).await?;

    // A) Agent ask -> confirm { access, tabId } -> authorizing -> connected.
    s.synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: Some("work@example.test".to_string()),
    });
    let _ = s
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Find ticket mail".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-1"),
            },
            Duration::ZERO,
        )
        .await?;
    let ask_ov = s.get_overview(None).await?;
    let ask_req = ask_ov
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing agent ask"))?;
    assert_eq!(ask_req.status, ConnectorRequestStatus::Asked);
    assert_eq!(ask_req.asked_by.as_deref(), Some("Claude Code"));

    // Wrong-phase confirm_identity answer while request is `asked` -> 422.
    let wrong_phase = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{}/confirm", ask_req.id),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "sameAccount": true, "access": "read" })),
    )
    .await?;
    assert_eq!(wrong_phase.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_no_secrets(&wrong_phase.bytes, &[CANARY_KEY]);

    // Continue the agent's ask with { access, tabId }.
    let cont_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{}/confirm", ask_req.id),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read_and_change", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(cont_reply.status, StatusCode::OK, "{}", cont_reply.text());
    assert_no_secrets(&cont_reply.bytes, &[CANARY_KEY]);
    let cont_ov: ConnectorsOverview = serde_json::from_slice(&cont_reply.bytes)?;
    assert_eq!(
        cont_ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );

    wait_until(|| async {
        s.get_overview(None)
            .await
            .is_ok_and(|ov| ov.request.is_none())
    })
    .await?;
    let connected_ov = s.get_overview(None).await?;
    let gmail = connected_ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.accounts.len(), 1);
    assert_eq!(gmail.accounts[0].label, "work");
    assert_eq!(
        gmail.accounts[0].address.as_deref(),
        Some("work@example.test")
    );
    assert!(gmail.accounts[0].address_confirmed);
    assert_eq!(gmail.accounts[0].access, ConnectorAccess::ReadAndChange);

    // B) POST /requests error rows: label_taken (409), invalid_label (422), unknown accountId (404), bad body (400).
    let label_taken = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "work",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(label_taken.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&label_taken.bytes)?.code,
        "label_taken"
    );

    let invalid_label = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "Bad Label!",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(invalid_label.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&invalid_label.bytes)?.code,
        "invalid_label"
    );

    let unknown_reconnect = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "accountId": "acc_does_not_exist",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(unknown_reconnect.status, StatusCode::NOT_FOUND);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&unknown_reconnect.bytes)?.code,
        "not_found"
    );

    let mixed_create = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "extra",
            "accountId": "acc_1",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(mixed_create.status, StatusCode::BAD_REQUEST);

    // C) Person starts sign-in -> close sign-in tab -> paused -> confirm reopens ->
    //    confirm again from authorizing opens EXACTLY ONE new link -> cancel declines -> cancel dismisses.
    let start_reply = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "personal",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(start_reply.status, StatusCode::OK, "{}", start_reply.text());
    assert_no_secrets(&start_reply.bytes, &[CANARY_KEY]);
    let start_ov: ConnectorsOverview = serde_json::from_slice(&start_reply.bytes)?;
    let personal_req_id = start_ov
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("expected open request"))?
        .id
        .clone();
    assert_eq!(
        start_ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );

    // Starting a second request while one is open -> 409 request_open.
    let busy_req = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "slack",
            "label": "team",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(busy_req.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&busy_req.bytes)?.code,
        "request_open"
    );

    // Close the sign-in tab -> pauses back to `asked` with `pausedBy: sign_in_closed`.
    let tab_to_close = s.tabs.open_consent_tabs()[0];
    s.tabs.close_tab(tab_to_close);
    wait_until(|| async {
        s.get_overview(None).await.is_ok_and(|ov| {
            ov.request.as_ref().is_some_and(|r| {
                r.status == ConnectorRequestStatus::Asked
                    && r.paused_by == Some(ConnectorRequestPauseReason::SignInClosed)
            })
        })
    })
    .await?;

    // Confirm { access, tabId } reopens the paused sign-in.
    let links_before_reopen = count_links(&s.synthetic);
    let reopen_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{personal_req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read_and_change", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(
        reopen_reply.status,
        StatusCode::OK,
        "{}",
        reopen_reply.text()
    );
    assert_no_secrets(&reopen_reply.bytes, &[CANARY_KEY]);
    let reopen_ov: ConnectorsOverview = serde_json::from_slice(&reopen_reply.bytes)?;
    assert_eq!(
        reopen_ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    assert_eq!(reopen_ov.request.as_ref().and_then(|r| r.paused_by), None);
    assert_eq!(count_links(&s.synthetic), links_before_reopen + 1);
    assert_eq!(s.tabs.open_consent_tabs().len(), 1);

    // Confirm { access, tabId } from `authorizing` closes old tab and opens EXACTLY ONE new link.
    let links_before_restart = count_links(&s.synthetic);
    let old_pending = s
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing old pending id"))?;
    let restart_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{personal_req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read_and_change", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(
        restart_reply.status,
        StatusCode::OK,
        "{}",
        restart_reply.text()
    );
    assert_no_secrets(&restart_reply.bytes, &[CANARY_KEY]);
    let restart_ov: ConnectorsOverview = serde_json::from_slice(&restart_reply.bytes)?;
    assert_eq!(
        restart_ov.request.as_ref().map(|r| r.status),
        Some(ConnectorRequestStatus::Authorizing)
    );
    assert_eq!(count_links(&s.synthetic), links_before_restart + 1);
    assert!(!s.synthetic.has_account(&old_pending));
    assert_eq!(s.tabs.open_consent_tabs().len(), 1);

    // Cancel declines the open request -> moves to `ended: cancelled`.
    let cancel_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{personal_req_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(cancel_reply.status, StatusCode::OK);
    assert_no_secrets(&cancel_reply.bytes, &[CANARY_KEY]);
    let cancel_ov: ConnectorsOverview = serde_json::from_slice(&cancel_reply.bytes)?;
    assert!(cancel_ov.request.is_none());
    assert_eq!(
        cancel_ov.ended.as_ref().map(|e| e.status),
        Some(ConnectorEndedRequestStatus::Cancelled)
    );
    assert!(s.tabs.open_consent_tabs().is_empty());

    // Cancel on the ended request id dismisses the ended card.
    let dismiss_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{personal_req_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(dismiss_reply.status, StatusCode::OK);
    assert_no_secrets(&dismiss_reply.bytes, &[CANARY_KEY]);
    let dismiss_ov: ConnectorsOverview = serde_json::from_slice(&dismiss_reply.bytes)?;
    assert!(dismiss_ov.ended.is_none());

    // Unknown request on confirm and cancel -> 404 not_found.
    let missing_confirm = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests/req_unknown/confirm",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(missing_confirm.status, StatusCode::NOT_FOUND);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&missing_confirm.bytes)?.code,
        "not_found"
    );

    let missing_cancel = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests/req_unknown/cancel",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(missing_cancel.status, StatusCode::NOT_FOUND);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&missing_cancel.bytes)?.code,
        "not_found"
    );

    // D) Reconnect -> confirm_identity -> missing access 422, Sign in again opens 1 new link,
    //    { sameAccount: true, access } keeps local id, { sameAccount: false, access } mints new id.
    let (gcal_id, _) = s
        .seed_account(
            "googlecalendar",
            "work",
            Some("old@example.test"),
            true,
            ProviderAccountStatus::Expired,
            Access::ReadAndChange,
            false,
        )
        .await?;
    s.synthetic
        .push_link_outcome(SyntheticLinkOutcome::DifferentAddress {
            address: "other@example.test".to_string(),
            display: Some("other@example.test".to_string()),
        });
    let recon_reply = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "accountId": gcal_id.as_str(),
            "access": "read_and_change",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(recon_reply.status, StatusCode::OK, "{}", recon_reply.text());
    assert_no_secrets(&recon_reply.bytes, &[CANARY_KEY]);
    let recon_req_id = serde_json::from_slice::<ConnectorsOverview>(&recon_reply.bytes)?
        .request
        .ok_or_else(|| anyhow::anyhow!("missing reconnect request"))?
        .id;

    wait_until(|| async {
        s.get_overview(None).await.is_ok_and(|ov| {
            ov.request
                .as_ref()
                .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
        })
    })
    .await?;
    let ci_ov = s.get_overview(None).await?;
    assert_eq!(
        ci_ov.request.as_ref().and_then(|r| r.question),
        Some(ConnectorIdentityQuestion::DifferentAccount)
    );

    // Confirm without `access` MUST answer 422 (for both sameAccount and tabId).
    for (desc, payload) in [
        (
            "sameAccount true without access",
            json!({ "sameAccount": true }),
        ),
        (
            "sameAccount false without access",
            json!({ "sameAccount": false }),
        ),
        (
            "sameAccount with null access",
            json!({ "sameAccount": true, "access": null }),
        ),
        ("tabId without access", json!({ "tabId": COCKPIT_TAB.0 })),
    ] {
        let reply = send(
            &s.router,
            "POST",
            &format!("/api/v1/connectors/requests/{recon_req_id}/confirm"),
            &[("origin", COCKPIT_ORIGIN)],
            Some(payload),
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{desc}: {}",
            reply.text()
        );
        assert_no_secrets(&reply.bytes, &[CANARY_KEY]);
    }
    // Mixing sameAccount and tabId answers 400.
    let mixed_confirm = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{recon_req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "sameAccount": true, "access": "read", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(mixed_confirm.status, StatusCode::BAD_REQUEST);

    // Confirm { access, tabId } from `confirm_identity` ("Sign in again") deletes prior signed-in
    // provider account and opens EXACTLY ONE new link.
    let links_before_sign_in_again = count_links(&s.synthetic);
    let signed_in_before = s
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing signed_in provider id"))?;
    s.synthetic
        .push_link_outcome(SyntheticLinkOutcome::NoAddress);
    let sign_in_again = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{recon_req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read_and_change", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(
        sign_in_again.status,
        StatusCode::OK,
        "{}",
        sign_in_again.text()
    );
    assert_no_secrets(&sign_in_again.bytes, &[CANARY_KEY]);
    assert_eq!(count_links(&s.synthetic), links_before_sign_in_again + 1);
    assert!(!s.synthetic.has_account(&signed_in_before));

    wait_until(|| async {
        s.get_overview(None).await.is_ok_and(|ov| {
            ov.request.as_ref().is_some_and(|r| {
                r.status == ConnectorRequestStatus::ConfirmIdentity
                    && r.question == Some(ConnectorIdentityQuestion::SameAccount)
            })
        })
    })
    .await?;

    // Answer confirm_identity with { sameAccount: true, access: "read" } -> keeps local AccountId.
    let same_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{recon_req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "sameAccount": true, "access": "read" })),
    )
    .await?;
    assert_eq!(same_reply.status, StatusCode::OK, "{}", same_reply.text());
    assert_no_secrets(&same_reply.bytes, &[CANARY_KEY]);
    let same_ov: ConnectorsOverview = serde_json::from_slice(&same_reply.bytes)?;
    assert!(same_ov.request.is_none());
    let gcal_after_same = same_ov
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .ok_or_else(|| anyhow::anyhow!("gcal missing"))?;
    assert_eq!(gcal_after_same.accounts[0].id, gcal_id.as_str());
    assert_eq!(gcal_after_same.accounts[0].access, ConnectorAccess::Read);
    assert_eq!(
        gcal_after_same.accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // Answer confirm_identity with { sameAccount: false, access: "read_and_change" } -> new local id.
    let current_prov = s
        .synthetic
        .latest_linked_account_id()
        .ok_or_else(|| anyhow::anyhow!("missing current gcal provider id"))?;
    s.synthetic
        .set_account_status(&current_prov, ProviderAccountStatus::Expired);
    s.synthetic
        .push_link_outcome(SyntheticLinkOutcome::NoAddress);
    let recon2 = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "accountId": gcal_id.as_str(),
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(recon2.status, StatusCode::OK);
    let recon2_id = serde_json::from_slice::<ConnectorsOverview>(&recon2.bytes)?
        .request
        .ok_or_else(|| anyhow::anyhow!("missing recon2"))?
        .id;
    wait_until(|| async {
        s.get_overview(None).await.is_ok_and(|ov| {
            ov.request
                .as_ref()
                .is_some_and(|r| r.status == ConnectorRequestStatus::ConfirmIdentity)
        })
    })
    .await?;
    let diff_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{recon2_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "sameAccount": false, "access": "read_and_change" })),
    )
    .await?;
    assert_eq!(diff_reply.status, StatusCode::OK, "{}", diff_reply.text());
    assert_no_secrets(&diff_reply.bytes, &[CANARY_KEY]);
    let diff_ov: ConnectorsOverview = serde_json::from_slice(&diff_reply.bytes)?;
    let gcal_after_diff = diff_ov
        .connectors
        .iter()
        .find(|c| c.id == "googlecalendar")
        .ok_or_else(|| anyhow::anyhow!("gcal missing"))?;
    assert_ne!(gcal_after_diff.accounts[0].id, gcal_id.as_str());
    assert_eq!(
        gcal_after_diff.accounts[0].access,
        ConnectorAccess::ReadAndChange
    );

    // E) 5-account limit -> 422 limit_reached.
    for label in ["acc-two", "acc-three", "acc-four", "acc-five"] {
        s.seed_account(
            "gmail",
            label,
            Some("extra@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;
    }
    let sixth = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "acc-six",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(sixth.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&sixth.bytes)?.code,
        "limit_reached"
    );

    // F) Provider unreachable while creating a link -> 503 provider_unreachable.
    s.synthetic.set_unreachable(true);
    let unreach_req = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "slack",
            "label": "team",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(unreach_req.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&unreach_req.bytes)?.code,
        "provider_unreachable"
    );
    Ok(())
}

// =========================================================================
// 5. Open request blocks PUT/DELETE /setup (409 request_open) and reserves
//    its label against rename (409 label_taken)
// =========================================================================

#[tokio::test]
async fn open_request_blocks_setup_changes_and_reserves_label_against_rename() -> anyhow::Result<()>
{
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    let (personal_id, _) = s
        .seed_account(
            "gmail",
            "personal",
            Some("personal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;

    // Open a request for gmail / "work".
    let open = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "work",
            "access": "read_and_change",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(open.status, StatusCode::OK);
    let req_id = serde_json::from_slice::<ConnectorsOverview>(&open.bytes)?
        .request
        .ok_or_else(|| anyhow::anyhow!("missing open request"))?
        .id;

    // PUT /setup and DELETE /setup both answer 409 request_open.
    let put_setup = send(
        &s.router,
        "PUT",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "key": SYNTHETIC_DEFAULT_KEY })),
    )
    .await?;
    assert_eq!(put_setup.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&put_setup.bytes)?.code,
        "request_open"
    );

    let del_setup = send(
        &s.router,
        "DELETE",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(del_setup.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&del_setup.bytes)?.code,
        "request_open"
    );

    // Renaming `personal` to the open request's label `work` answers 409 label_taken.
    let rename_taken = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", personal_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "work" })),
    )
    .await?;
    assert_eq!(rename_taken.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&rename_taken.bytes)?.code,
        "label_taken"
    );

    // Cancel the request: now rename to "work" and DELETE /setup both succeed.
    let cancel = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{req_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(cancel.status, StatusCode::OK);

    s.synthetic.clear_requests();
    let rename_ok = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", personal_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "work" })),
    )
    .await?;
    assert_eq!(rename_ok.status, StatusCode::OK);
    assert!(
        s.synthetic.requests().is_empty(),
        "rename must be strictly local with zero provider requests"
    );

    let del_ok = send(
        &s.router,
        "DELETE",
        "/api/v1/connectors/setup",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(del_ok.status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<ConnectorsOverview>(&del_ok.bytes)?.setup,
        ConnectorsSetupState::NotSetUp
    );
    Ok(())
}

// =========================================================================
// 6. Account routes: PATCH (rename, access, both), POST /address (1 run),
//    DELETE (immediate + removing retry)
// =========================================================================

#[tokio::test]
async fn account_routes_rename_access_address_and_disconnect() -> anyhow::Result<()> {
    const CANARY_KEY: &str = "sk_canary_accounts_88bb22dd";
    let s = SyntheticServer::new().await?;
    s.synthetic.accept_key(CANARY_KEY, DEFAULT_PROJECT);
    s.save_key(CANARY_KEY).await?;

    let (work_id, work_prov) = s
        .seed_account(
            "gmail",
            "work",
            None,
            false,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;
    let (personal_id, _) = s
        .seed_account(
            "gmail",
            "personal",
            Some("personal@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::Read,
            false,
        )
        .await?;

    // Warm up overview cache before testing local rename silence.
    let _ = s.get_overview(None).await?;
    s.synthetic.clear_requests();

    // PATCH rename only -> 200, local-only (0 provider calls).
    let renamed = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "office" })),
    )
    .await?;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_no_secrets(&renamed.bytes, &[CANARY_KEY]);
    assert!(s.synthetic.requests().is_empty());
    let renamed_ov: ConnectorsOverview = serde_json::from_slice(&renamed.bytes)?;
    let gmail = renamed_ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert!(
        gmail
            .accounts
            .iter()
            .any(|a| a.id == work_id.as_str() && a.label == "office")
    );

    // PATCH errors: invalid_label (422), label_taken (409), empty body (400), unknown id (404).
    let bad_label = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "NOT_VALID" })),
    )
    .await?;
    assert_eq!(bad_label.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&bad_label.bytes)?.code,
        "invalid_label"
    );

    let dup_label = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "personal" })),
    )
    .await?;
    assert_eq!(dup_label.status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&dup_label.bytes)?.code,
        "label_taken"
    );

    let empty_patch = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(empty_patch.status, StatusCode::BAD_REQUEST);

    let missing_patch = send(
        &s.router,
        "PATCH",
        "/api/v1/connectors/accounts/acc_missing",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "valid" })),
    )
    .await?;
    assert_eq!(missing_patch.status, StatusCode::NOT_FOUND);

    // PATCH access only -> 200.
    let access_reply = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read" })),
    )
    .await?;
    assert_eq!(access_reply.status, StatusCode::OK);
    assert_no_secrets(&access_reply.bytes, &[CANARY_KEY]);
    let access_ov: ConnectorsOverview = serde_json::from_slice(&access_reply.bytes)?;
    let work_acc = access_ov
        .connectors
        .iter()
        .flat_map(|c| &c.accounts)
        .find(|a| a.id == work_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("work account missing"))?;
    assert_eq!(work_acc.access, ConnectorAccess::Read);

    // PATCH both label and access -> 200.
    let both_reply = send(
        &s.router,
        "PATCH",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "label": "desk", "access": "read_and_change" })),
    )
    .await?;
    assert_eq!(both_reply.status, StatusCode::OK);
    let both_ov: ConnectorsOverview = serde_json::from_slice(&both_reply.bytes)?;
    let desk_acc = both_ov
        .connectors
        .iter()
        .flat_map(|c| &c.accounts)
        .find(|a| a.id == work_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("desk account missing"))?;
    assert_eq!(desk_acc.label, "desk");
    assert_eq!(desk_acc.access, ConnectorAccess::ReadAndChange);

    // POST /accounts/{id}/address makes EXACTLY ONE `run` at the provider and confirms the address.
    s.synthetic.set_account_identity(
        &work_prov,
        Some("desk@example.test".to_string()),
        Some("desk@example.test".to_string()),
    );
    s.synthetic.clear_requests();
    let addr_reply = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/accounts/{}/address", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(addr_reply.status, StatusCode::OK, "{}", addr_reply.text());
    assert_no_secrets(&addr_reply.bytes, &[CANARY_KEY]);
    assert_eq!(
        s.synthetic.run_count(),
        1,
        "POST /accounts/{{id}}/address must make exactly one provider run"
    );
    let addr_ov: ConnectorsOverview = serde_json::from_slice(&addr_reply.bytes)?;
    let checked = addr_ov
        .connectors
        .iter()
        .flat_map(|c| &c.accounts)
        .find(|a| a.id == work_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("checked account missing"))?;
    assert_eq!(checked.address.as_deref(), Some("desk@example.test"));
    assert!(checked.address_confirmed);

    // POST /accounts/{unknown}/address -> 404; provider unreachable -> 503 provider_unreachable.
    let missing_addr = send(
        &s.router,
        "POST",
        "/api/v1/connectors/accounts/acc_missing/address",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(missing_addr.status, StatusCode::NOT_FOUND);

    s.synthetic.set_unreachable(true);
    let unreach_addr = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/accounts/{}/address", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(unreach_addr.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_slice::<ApiError>(&unreach_addr.bytes)?.code,
        "provider_unreachable"
    );
    s.synthetic.set_unreachable(false);

    // DELETE /accounts/{unknown} -> 404.
    let missing_del = send(
        &s.router,
        "DELETE",
        "/api/v1/connectors/accounts/acc_missing",
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(missing_del.status, StatusCode::NOT_FOUND);

    // DELETE when provider delete fails once -> 200 showing `removing`, then background retry removes it.
    s.synthetic
        .push_delete_outcome(Err(ProviderError::NotSent("offline".to_string())));
    let removing_reply = send(
        &s.router,
        "DELETE",
        &format!("/api/v1/connectors/accounts/{}", personal_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(removing_reply.status, StatusCode::OK);
    assert_no_secrets(&removing_reply.bytes, &[CANARY_KEY]);
    let removing_ov: ConnectorsOverview = serde_json::from_slice(&removing_reply.bytes)?;
    let rem_acc = removing_ov
        .connectors
        .iter()
        .flat_map(|c| &c.accounts)
        .find(|a| a.id == personal_id.as_str())
        .ok_or_else(|| anyhow::anyhow!("removing account missing"))?;
    assert_eq!(rem_acc.status, ConnectorAccountStatus::Removing);

    // Happy-path DELETE removes the account immediately from the overview.
    let del_work = send(
        &s.router,
        "DELETE",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(del_work.status, StatusCode::OK);
    assert_no_secrets(&del_work.bytes, &[CANARY_KEY]);
    let del_ov: ConnectorsOverview = serde_json::from_slice(&del_work.bytes)?;
    assert!(
        !del_ov
            .connectors
            .iter()
            .flat_map(|c| &c.accounts)
            .any(|a| a.id == work_id.as_str())
    );
    Ok(())
}

// =========================================================================
// 7. Plan rule Ultrafast: 403 not_entitled on second account; list, reconnect,
//    and disconnect still answer 200
// =========================================================================

#[tokio::test]
async fn plan_rule_ultrafast_refuses_second_account_with_403_while_list_and_disconnect_stay_200()
-> anyhow::Result<()> {
    let gated = PlanRules {
        use_connectors: Tier::Free,
        extra_accounts: Tier::Ultrafast,
        changes: Tier::Free,
    };
    let s = synthetic_server(gated, fast_waits(), None).await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    let (work_id, _) = s
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;

    // Listing answers 200 and advertises addAccount: plan_required for gmail.
    let ov = s.get_overview(None).await?;
    let gmail = ov
        .connectors
        .iter()
        .find(|c| c.id == "gmail")
        .ok_or_else(|| anyhow::anyhow!("gmail missing"))?;
    assert_eq!(gmail.add_account, ConnectorAddAccountPolicy::PlanRequired);

    // Starting a second gmail account answers 403 not_entitled and hits no provider link.
    s.synthetic.clear_requests();
    let second = send(
        &s.router,
        "POST",
        "/api/v1/connectors/requests",
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({
            "connector": "gmail",
            "label": "personal",
            "access": "read",
            "tabId": COCKPIT_TAB.0
        })),
    )
    .await?;
    assert_eq!(second.status, StatusCode::FORBIDDEN);
    let err: ApiError = serde_json::from_slice(&second.bytes)?;
    assert_eq!(err.code, "not_entitled");
    assert_eq!(count_links(&s.synthetic), 0);

    // Disconnecting still answers 200 (never plan-gated).
    let disc = send(
        &s.router,
        "DELETE",
        &format!("/api/v1/connectors/accounts/{}", work_id.as_str()),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(disc.status, StatusCode::OK);
    let disc_ov: ConnectorsOverview = serde_json::from_slice(&disc.bytes)?;
    assert!(
        !disc_ov
            .connectors
            .iter()
            .flat_map(|c| &c.accounts)
            .any(|a| a.id == work_id.as_str())
    );
    Ok(())
}

// =========================================================================
// 8. Help event stream emits when a request opens, changes, and ends
// =========================================================================

#[tokio::test]
async fn help_events_stream_emits_when_request_opens_changes_and_ends() -> anyhow::Result<()> {
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;

    let sse_response = s
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/help/events")
                .header(header::HOST, "localhost")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(sse_response.status(), StatusCode::OK);
    let mut stream = sse_response.into_body().into_data_stream();

    // Initial snapshot frame arrives immediately.
    let v0 = next_help_version(&mut stream).await?;

    // 1. Request opens (agent ask -> `asked`).
    let _ = s
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "gmail".to_string(),
                label: "work".to_string(),
                reason: Some("Read receipts".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-sse"),
            },
            Duration::ZERO,
        )
        .await?;
    let v1 = next_help_version(&mut stream).await?;
    assert!(
        v1 > v0,
        "expected SSE version bump on open: v0={v0}, v1={v1}"
    );

    let req_id = s
        .get_overview(None)
        .await?
        .request
        .ok_or_else(|| anyhow::anyhow!("missing open request"))?
        .id;

    // 2. Request changes (`asked` -> `authorizing` via HTTP confirm).
    let confirm = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{req_id}/confirm"),
        &[("origin", COCKPIT_ORIGIN)],
        Some(json!({ "access": "read", "tabId": COCKPIT_TAB.0 })),
    )
    .await?;
    assert_eq!(confirm.status, StatusCode::OK);
    let v2 = next_help_version(&mut stream).await?;
    assert!(
        v2 > v1,
        "expected SSE version bump on state change: v1={v1}, v2={v2}"
    );

    // 3. Request ends (`authorizing` -> `cancelled` via HTTP cancel).
    let cancel = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{req_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(cancel.status, StatusCode::OK);
    let v3 = next_help_version(&mut stream).await?;
    assert!(
        v3 > v2,
        "expected SSE version bump on end: v2={v2}, v3={v3}"
    );

    // 4. Dismissing the ended card also emits.
    let dismiss = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{req_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(dismiss.status, StatusCode::OK);
    let v4 = next_help_version(&mut stream).await?;
    assert!(
        v4 > v3,
        "expected SSE version bump on dismiss: v3={v3}, v4={v4}"
    );
    Ok(())
}

// =========================================================================
// 9. BOSM-39 cross-ticket rules: zero provider traffic on idle polling &
//    non-featured requested connector included in overview with display name
// =========================================================================

#[tokio::test]
async fn idle_polling_makes_zero_provider_calls_and_non_featured_requested_connector_is_named()
-> anyhow::Result<()> {
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;

    // Register a non-featured connector BEFORE warm-up (in catalog, yet not featured).
    s.synthetic.register_connector(ConnectorInfo {
        id: "zendesk".to_string(),
        name: "Zendesk".to_string(),
        summary: "Read and manage Zendesk tickets.".to_string(),
        logo_url: None,
        category: Some("Support".to_string()),
    });

    // Warm up the overview caches once.
    let initial = s.get_overview(None).await?;
    assert_eq!(initial.setup, ConnectorsSetupState::Ready);
    assert!(
        !initial.connectors.iter().any(|c| c.id == "zendesk"),
        "non-featured unconnected connector should not appear while idle"
    );

    // Search query returns filtered catalog matches.
    let search = s.get_overview(Some("slack")).await?;
    assert_eq!(search.connectors.len(), 1);
    assert_eq!(search.connectors[0].id, "slack");

    // Simulate periodic 5 s / 30 s cockpit and alert worker polling well past 30 s account_list_ttl.
    s.synthetic.clear_requests();
    for _ in 0..8 {
        advance_clock(Duration::from_secs(35)).await;
        let ov = s.get_overview(None).await?;
        assert_eq!(ov.setup, ConnectorsSetupState::Ready);
    }
    assert!(
        s.synthetic.requests().is_empty(),
        "idle GET /api/v1/connectors polling must trigger zero provider calls, got {:?}",
        s.synthetic.requests()
    );

    // Register another non-featured connector AFTER initial catalog warm-up (not in catalog_by_id yet).
    s.synthetic.register_connector(ConnectorInfo {
        id: "asana".to_string(),
        name: "Asana".to_string(),
        summary: "Read and update Asana tasks.".to_string(),
        logo_url: None,
        category: Some("Tasks".to_string()),
    });

    // Agent asks for non-featured unconnected "asana".
    let _ = s
        .connectors
        .connect(
            ConnectAsk::ByAgent {
                connector: "asana".to_string(),
                label: "workspace".to_string(),
                reason: Some("Read sprint tasks".to_string()),
                asked_by: Some("Claude Code".to_string()),
                session: SessionId::new("sess-asana"),
            },
            Duration::ZERO,
        )
        .await?;

    // GET /api/v1/connectors includes "asana" with its display name "Asana" (not raw slug).
    let with_ask = s.get_overview(None).await?;
    let ask_id = with_ask
        .request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing asana ask"))?
        .id
        .clone();
    let asana = with_ask
        .connectors
        .iter()
        .find(|c| c.id == "asana")
        .ok_or_else(|| anyhow::anyhow!("requested non-featured connector missing from overview"))?;
    assert_eq!(asana.name, "Asana");

    // Subsequent idle polls while the ask is open make ZERO provider calls and keep "Asana" named.
    s.synthetic.clear_requests();
    for _ in 0..3 {
        advance_clock(Duration::from_secs(35)).await;
        let polled = s.get_overview(None).await?;
        let polled_asana = polled
            .connectors
            .iter()
            .find(|c| c.id == "asana")
            .ok_or_else(|| anyhow::anyhow!("asana missing on subsequent poll"))?;
        assert_eq!(polled_asana.name, "Asana");
    }
    assert!(
        s.synthetic.requests().is_empty(),
        "idle polling with open non-featured request must not repeat provider calls: {:?}",
        s.synthetic.requests()
    );

    // Cancel keeps "Asana" named on the ended card; dismissing removes it from overview.
    let declined = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{ask_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(declined.status, StatusCode::OK);
    let declined_ov: ConnectorsOverview = serde_json::from_slice(&declined.bytes)?;
    assert_eq!(
        declined_ov.ended.as_ref().map(|e| e.connector.as_str()),
        Some("asana")
    );
    assert!(
        declined_ov
            .connectors
            .iter()
            .any(|c| c.id == "asana" && c.name == "Asana")
    );

    let dismissed = send(
        &s.router,
        "POST",
        &format!("/api/v1/connectors/requests/{ask_id}/cancel"),
        &[("origin", COCKPIT_ORIGIN)],
        None,
    )
    .await?;
    assert_eq!(dismissed.status, StatusCode::OK);
    let dismissed_ov: ConnectorsOverview = serde_json::from_slice(&dismissed.bytes)?;
    assert!(dismissed_ov.ended.is_none());
    assert!(!dismissed_ov.connectors.iter().any(|c| c.id == "asana"));
    Ok(())
}

fn count_links(synthetic: &Synthetic) -> usize {
    synthetic
        .requests()
        .iter()
        .filter(|req| matches!(req, RecordedRequest::Link { .. }))
        .count()
}

// =========================================================================
// 10. S4 regression: foreground 30 s freshness, manual retry recovery with
//     warm caches, and retryable isolated search while idle polls stay local
// =========================================================================

#[tokio::test]
async fn foreground_refresh_honors_30s_ttl_and_recovers_from_unreachable_while_idle_stays_local()
-> anyhow::Result<()> {
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    let (_acc_id, prov_id) = s
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;

    let get_with_cc = |uri: &str, cc: Option<&str>| {
        let router = s.router.clone();
        let uri = uri.to_string();
        let cc = cc.map(str::to_string);
        async move {
            let mut headers = vec![("sec-fetch-site", "none")];
            if let Some(ref val) = cc {
                headers.push(("cache-control", val.as_str()));
            }
            let reply = send(&router, "GET", &uri, &headers, None).await?;
            assert_eq!(reply.status, StatusCode::OK, "GET {uri}: {}", reply.text());
            Ok::<ConnectorsOverview, anyhow::Error>(serde_json::from_slice(&reply.bytes)?)
        }
    };

    // 1. Warm up caches via foreground read (`Cache-Control: max-age=30`).
    let warm = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(warm.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        warm.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // 2. Within 30 s, another foreground read reuses the warm cache (zero provider traffic).
    s.synthetic.clear_requests();
    advance_clock(Duration::from_secs(10)).await;
    let still_warm = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(still_warm.setup, ConnectorsSetupState::Ready);
    assert!(
        s.synthetic.requests().is_empty(),
        "foreground read within 30 s TTL must reuse cache: {:?}",
        s.synthetic.requests()
    );

    // 3. Deactivate the account on the provider and advance past 30 s.
    //    - Idle poll (no Cache-Control) makes ZERO provider calls.
    //    - Foreground focus read (`max-age=30`) refreshes once and shows Expired.
    s.synthetic
        .set_account_status(&prov_id, ProviderAccountStatus::Inactive);
    advance_clock(Duration::from_secs(35)).await;
    s.synthetic.clear_requests();

    let idle_after_ttl = s.get_overview(None).await?;
    assert_eq!(idle_after_ttl.setup, ConnectorsSetupState::Ready);
    assert!(
        s.synthetic.requests().is_empty(),
        "idle poll after 30 s must still make zero provider calls: {:?}",
        s.synthetic.requests()
    );

    let focused = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(focused.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        focused.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Expired,
        "foreground read past 30 s TTL must surface provider expiry"
    );
    assert_eq!(
        s.synthetic
            .requests()
            .iter()
            .filter(|r| matches!(r, RecordedRequest::Accounts { .. }))
            .count(),
        1
    );

    // 4. Isolated catalog search failure on an already-ready page returns `unreachable` on the
    //    search reply without poisoning the foreground page, and remains retryable once back.
    s.synthetic.set_unreachable(true);
    let failed_search = get_with_cc("/api/v1/connectors?query=gmail", None).await?;
    assert_eq!(failed_search.setup, ConnectorsSetupState::Unreachable);
    let page_after_search_fail = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(
        page_after_search_fail.setup,
        ConnectorsSetupState::Ready,
        "isolated failed search must not lock the foreground page in unreachable"
    );
    s.synthetic.set_unreachable(false);
    let retried_search = get_with_cc("/api/v1/connectors?query=gmail", None).await?;
    assert_eq!(retried_search.setup, ConnectorsSetupState::Ready);
    assert!(retried_search.connectors.iter().any(|c| c.id == "gmail"));

    // 5. Provider goes offline when foreground refresh runs past TTL (both caches warm) ->
    //    `setup` becomes `Unreachable`; manual retry (`Cache-Control: no-cache`) immediately
    //    recovers to `Ready` even before cooldown elapses, and post-cooldown foreground recovers too.
    s.synthetic.set_unreachable(true);
    advance_clock(Duration::from_secs(35)).await;
    let became_unreachable = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(became_unreachable.setup, ConnectorsSetupState::Unreachable);

    s.synthetic.set_unreachable(false);
    s.synthetic
        .set_account_status(&prov_id, ProviderAccountStatus::Active);
    let manual_retry = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    assert_eq!(
        manual_retry.setup,
        ConnectorsSetupState::Ready,
        "manual retry must recheck provider even with warm caches and active cooldown"
    );
    assert_eq!(
        manual_retry.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // Post-cooldown foreground recovery when `setup` is `Unreachable` with warm caches.
    s.synthetic.set_unreachable(true);
    advance_clock(Duration::from_secs(35)).await;
    let unreachable_again = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(unreachable_again.setup, ConnectorsSetupState::Unreachable);

    s.synthetic.set_unreachable(false);
    advance_clock(Duration::from_secs(120)).await;
    let recovered_after_cooldown = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(
        recovered_after_cooldown.setup,
        ConnectorsSetupState::Ready,
        "foreground read after cooldown must re-probe and recover from unreachable"
    );

    Ok(())
}

#[tokio::test]
async fn partial_provider_outage_keeps_account_and_catalog_failures_independent()
-> anyhow::Result<()> {
    let s = SyntheticServer::new().await?;
    s.save_key(SYNTHETIC_DEFAULT_KEY).await?;
    let (_acc_id, prov_id) = s
        .seed_account(
            "gmail",
            "work",
            Some("work@example.test"),
            true,
            ProviderAccountStatus::Active,
            Access::ReadAndChange,
            false,
        )
        .await?;

    let get_with_cc = |uri: &str, cc: Option<&str>| {
        let router = s.router.clone();
        let uri = uri.to_string();
        let cc = cc.map(str::to_string);
        async move {
            let mut headers = vec![("sec-fetch-site", "none")];
            if let Some(ref val) = cc {
                headers.push(("cache-control", val.as_str()));
            }
            let reply = send(&router, "GET", &uri, &headers, None).await?;
            assert_eq!(reply.status, StatusCode::OK, "GET {uri}: {}", reply.text());
            Ok::<ConnectorsOverview, anyhow::Error>(serde_json::from_slice(&reply.bytes)?)
        }
    };

    // 1. Warm both caches (`Connected`, `Ready`).
    let warm = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(warm.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        warm.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // 2. Account endpoint fails persistently while catalog stays healthy, and account is
    //    deactivated upstream. Wait past the 30 s TTL: idle poll remains local (zero calls).
    s.synthetic
        .set_account_status(&prov_id, ProviderAccountStatus::Inactive);
    s.synthetic
        .set_persistent_accounts_error(Some(ProviderError::NotSent("accounts down".into())));
    advance_clock(Duration::from_secs(35)).await;
    s.synthetic.clear_requests();

    let idle_before_focus = s.get_overview(None).await?;
    assert_eq!(idle_before_focus.setup, ConnectorsSetupState::Ready);
    assert!(
        s.synthetic.requests().is_empty(),
        "idle poll before foreground focus must stay local: {:?}",
        s.synthetic.requests()
    );

    // 3. Focus (`max-age=30`) attempts account refresh, fails, and reports Unreachable with cache.
    let focused_fail = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(focused_fail.setup, ConnectorsSetupState::Unreachable);
    assert_eq!(
        focused_fail.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );

    // 4. Try again (`no-cache`) while accounts still fails and catalog succeeds MUST keep BOTH
    //    the reply AND shared state Unreachable (catalog success must not erase account failure).
    s.synthetic.clear_requests();
    let retry_partial = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    assert_eq!(
        retry_partial.setup,
        ConnectorsSetupState::Unreachable,
        "catalog success during Try again must not hide a failed account refresh"
    );
    assert_eq!(
        retry_partial.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );
    assert_eq!(
        s.synthetic
            .requests()
            .iter()
            .filter(|r| matches!(r, RecordedRequest::Accounts { .. }))
            .count(),
        1
    );
    assert_eq!(
        s.synthetic
            .requests()
            .iter()
            .filter(|r| matches!(r, RecordedRequest::Catalog { .. }))
            .count(),
        1
    );

    // 5. Next idle read makes ZERO provider calls and still reports Unreachable.
    s.synthetic.clear_requests();
    let idle_after_partial = s.get_overview(None).await?;
    assert_eq!(
        idle_after_partial.setup,
        ConnectorsSetupState::Unreachable,
        "next idle read must remain Unreachable until accounts refresh succeeds"
    );
    assert!(
        s.synthetic.requests().is_empty(),
        "idle read after failed account refresh must make zero provider calls: {:?}",
        s.synthetic.requests()
    );

    // 6. Successful catalog search while accounts are still failed must not clear Unreachable.
    let search_partial = get_with_cc("/api/v1/connectors?query=gmail", None).await?;
    assert_eq!(search_partial.setup, ConnectorsSetupState::Unreachable);
    s.synthetic.clear_requests();
    let idle_after_search = s.get_overview(None).await?;
    assert_eq!(idle_after_search.setup, ConnectorsSetupState::Unreachable);
    assert!(s.synthetic.requests().is_empty());

    // 7. Account endpoint recovers: Try again returns Ready + Expired, and next idle stays local.
    s.synthetic.set_persistent_accounts_error(None);
    let recovered = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    assert_eq!(recovered.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        recovered.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Expired,
        "successful account refresh must surface upstream deactivation"
    );
    s.synthetic.clear_requests();
    let idle_recovered = s.get_overview(None).await?;
    assert_eq!(idle_recovered.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        idle_recovered.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Expired
    );
    assert!(s.synthetic.requests().is_empty());

    // 8. Symmetric case: catalog fails while accounts succeed keeps Unreachable until catalog recovers.
    s.synthetic
        .set_account_status(&prov_id, ProviderAccountStatus::Active);
    s.synthetic
        .set_persistent_catalog_error(Some(ProviderError::NotSent("catalog down".into())));
    let catalog_retry_fail = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    // Accounts succeeded on Ready page, then catalog wasn't forced because catalog_cache was warm;
    // induce catalog failure via search on cold/unreachable path or direct unreachable cycle:
    assert_eq!(catalog_retry_fail.setup, ConnectorsSetupState::Ready);
    assert_eq!(
        catalog_retry_fail.connectors[0].accounts[0].status,
        ConnectorAccountStatus::Connected
    );
    // Fail both once so `Retry` probes both endpoints, then restore ONLY accounts while catalog stays down.
    s.synthetic
        .set_persistent_accounts_error(Some(ProviderError::NotSent("accounts down".into())));
    advance_clock(Duration::from_secs(35)).await;
    let both_down = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(both_down.setup, ConnectorsSetupState::Unreachable);

    s.synthetic.set_persistent_accounts_error(None);
    let accounts_up_catalog_down = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    assert_eq!(
        accounts_up_catalog_down.setup,
        ConnectorsSetupState::Unreachable,
        "account refresh success must not hide a failed catalog refresh"
    );
    s.synthetic.clear_requests();
    let idle_catalog_down = s.get_overview(None).await?;
    assert_eq!(idle_catalog_down.setup, ConnectorsSetupState::Unreachable);
    assert!(s.synthetic.requests().is_empty());

    // Recover catalog -> Try again returns Ready.
    s.synthetic.set_persistent_catalog_error(None);
    let both_recovered = get_with_cc("/api/v1/connectors", Some("no-cache")).await?;
    assert_eq!(both_recovered.setup, ConnectorsSetupState::Ready);

    // 9. Post-cooldown foreground recovery after a partial accounts-only outage.
    s.synthetic
        .set_persistent_accounts_error(Some(ProviderError::NotSent("accounts down".into())));
    advance_clock(Duration::from_secs(35)).await;
    let partial_focus = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(partial_focus.setup, ConnectorsSetupState::Unreachable);
    s.synthetic.set_persistent_accounts_error(None);
    advance_clock(Duration::from_secs(120)).await;
    let focus_recovered = get_with_cc("/api/v1/connectors", Some("max-age=30")).await?;
    assert_eq!(focus_recovered.setup, ConnectorsSetupState::Ready);

    Ok(())
}
