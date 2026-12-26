//! Contract placeholder tests and origin gating for `/api/v1/connectors*`.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use claw_api::models::{ApiError, ConnectorsOverview};
use claw_server::{AppState, build_router, config::Config};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::TempDir;
use tower::ServiceExt;

const COCKPIT_ORIGIN: &str = "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc";
const NOT_SET_UP_FIXTURE: &str =
    include_str!("../../../contracts/claw-api/fixtures/connectors-not-set-up.json");

struct TestServer {
    router: Router,
    _dir: TempDir,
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

async fn test_server() -> anyhow::Result<TestServer> {
    let dir = tempfile::tempdir()?;
    let state =
        AppState::new_with_home_and_billing(config_for(dir.path()), dir.path().join("home"), None)
            .await?;
    Ok(TestServer {
        router: build_router(state),
        _dir: dir,
    })
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

async fn send(
    router: &Router,
    method: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> anyhow::Result<Reply> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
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

#[tokio::test]
async fn get_connectors_serves_trusted_origins_and_matches_not_set_up_fixture() -> anyhow::Result<()>
{
    let server = test_server().await?;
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
        let error: ApiError = serde_json::from_slice(&reply.bytes)?;
        assert_eq!(error.code, "forbidden", "{label}");
    }
    Ok(())
}

#[tokio::test]
async fn every_state_changing_connector_route_requires_exact_cockpit_origin() -> anyhow::Result<()>
{
    let server = test_server().await?;

    let mutations: &[(&str, &str, Option<Value>)] = &[
        (
            "PUT",
            "/api/v1/connectors/setup",
            Some(json!({ "key": "test-project-key" })),
        ),
        ("DELETE", "/api/v1/connectors/setup", None),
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

    for (method, uri, body) in mutations {
        // Rejected origins: no Origin, no Origin + Sec-Fetch-Site: none, web origin,
        // opaque origin, another extension, and duplicate Origin headers.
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

        for (case, headers) in rejected_cases {
            let reply = send(&server.router, method, uri, headers, body.clone()).await?;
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
            let error: ApiError = serde_json::from_slice(&reply.bytes)?;
            assert_eq!(error.code, "forbidden", "{method} {uri} ({case})");
        }

        // Exact cockpit extension origin is served by the placeholder 503 not_set_up handler.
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
            "{method} {uri} with cockpit origin"
        );
        assert_eq!(
            reply.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&axum::http::HeaderValue::from_static("*")),
            "{method} {uri} with cockpit origin"
        );
        let error: ApiError = serde_json::from_slice(&reply.bytes)?;
        assert_eq!(error.code, "not_set_up", "{method} {uri}");
    }
    Ok(())
}

#[tokio::test]
async fn preflight_options_on_connector_mutations_respects_origin_rule() -> anyhow::Result<()> {
    let server = test_server().await?;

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
