//! In-process stand-in for the decisions worker's `/v1/connectors/*` relay (`interfaces.md` Part 3).
//!
//! Sits in front of [`FakeComposio`], verifies the signed billing licence offline, rejects any
//! client `x-api-key` header, derives the provider user from `installId`, enforces the closed
//! ten-route table and per-install session ownership, projects connected accounts, injects the
//! worker's upstream key, sets `x-neo-delivery` (`not_sent`, `relayed`, `unknown`), and lets
//! tests script 401/429/503/session_gone/unknown/no-header/dark-worker conditions cleanly.
#![allow(dead_code)]

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use claw_server::services::connectors::provider::composio::{
    COMPOSIO_MAX_ACCOUNTS_PER_TOOLKIT, ComposioConfig,
};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{sync::oneshot, task::JoinHandle};
use url::Url;

const DELIVERY_HEADER: &str = "x-neo-delivery";

#[derive(Clone, Debug)]
pub struct RelayLoggedRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub authorization: Option<String>,
    pub api_key: Option<String>,
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DarkRelayMode {
    /// `503 connectors_unavailable` with `x-neo-delivery: not_sent`.
    Unavailable,
    /// `503 connectors_paused` with `x-neo-delivery: not_sent`.
    Paused,
    /// `404` with no `x-neo-delivery` header (older worker without `/v1/connectors`).
    NoRoute,
}

#[derive(Clone, Debug)]
pub enum RelayScript {
    /// Forwards this call normally without intercepting it.
    PassThrough,
    NotSent {
        status: StatusCode,
        body: Value,
    },
    Relayed {
        status: StatusCode,
        body: Value,
    },
    Unknown {
        status: StatusCode,
        body: Value,
    },
    /// Forwards the request upstream once (so a mutating call actually commits), then hides the
    /// reply behind `x-neo-delivery: unknown`.
    ForwardThenUnknown {
        status: StatusCode,
        body: Value,
    },
    MissingHeader {
        status: StatusCode,
        body: Value,
    },
}

pub struct FakeRelayState {
    pub upstream_base_url: Url,
    pub upstream_api_key: String,
    pub verifying_key: VerifyingKey,
    pub http: reqwest::Client,
    pub dark_mode: Option<DarkRelayMode>,
    pub rejected_bearers: HashSet<String>,
    pub reject_all_bearers: bool,
    /// Keyed by `"METHOD /relative"` under `/v1/connectors`, or wildcard `"POST /tool_router/session/*/execute"`.
    pub scripted: HashMap<String, VecDeque<RelayScript>>,
    /// Per-install owned session ids (models the `ConnectorOwner` Durable Object).
    pub owned_sessions: HashMap<String, HashSet<String>>,
    pub requests: Vec<RelayLoggedRequest>,
}

#[derive(Clone)]
pub struct FakeRelay {
    pub worker_url: Url,
    state: Arc<Mutex<FakeRelayState>>,
    shutdown: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl FakeRelay {
    pub async fn start(
        upstream_base_url: Url,
        upstream_api_key: impl Into<String>,
        verifying_key: VerifyingKey,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(FakeRelayState {
            upstream_base_url,
            upstream_api_key: upstream_api_key.into(),
            verifying_key,
            http: reqwest::Client::new(),
            dark_mode: None,
            rejected_bearers: HashSet::new(),
            reject_all_bearers: false,
            scripted: HashMap::new(),
            owned_sessions: HashMap::new(),
            requests: Vec::new(),
        }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let (tx, rx) = oneshot::channel::<()>();
        let router = Router::new().fallback(handle).with_state(state.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router.into_make_service())
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });

        let worker_url = Url::parse(&format!("http://{address}"))?;
        Ok(Self {
            worker_url,
            state,
            shutdown: Arc::new(Mutex::new(Some(tx))),
            task: Arc::new(Mutex::new(Some(task))),
        })
    }

    pub async fn shutdown(&self) {
        let tx = self
            .shutdown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        let handle = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    /// Derives the provider user id from `install_id` using the `interfaces.md` 3.2 formula.
    #[must_use]
    pub fn provider_user_for_install(install_id: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(format!("neo-connectors:{install_id}"));
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!("neo-test-{}", &hex[..40])
    }

    /// Extracts the `installId` embedded inside a `licence.signature.kid` bearer token.
    pub fn install_id_from_bearer(bearer: &str) -> Option<String> {
        let payload_b64 = bearer.split('.').next()?;
        let bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
        let payload: Value = serde_json::from_slice(&bytes).ok()?;
        payload.get("installId")?.as_str().map(str::to_string)
    }

    /// Builds a [`ComposioConfig`] targeting `<worker_url>/v1/connectors` and keeping file
    /// downloads pointed directly at `file_origin` (never through the relay).
    pub fn config(&self, file_origin: Url) -> anyhow::Result<ComposioConfig> {
        let mut cfg = ComposioConfig::for_relay(&self.worker_url)
            .ok_or_else(|| anyhow::anyhow!("failed to build relay config"))?;
        cfg.file_transport_override = Some(file_origin);
        Ok(cfg)
    }

    pub fn state(&self) -> MutexGuard<'_, FakeRelayState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_dark_mode(&self, mode: Option<DarkRelayMode>) {
        self.state().dark_mode = mode;
    }

    pub fn reject_bearer(&self, bearer: impl Into<String>) {
        self.state().rejected_bearers.insert(bearer.into());
    }

    pub fn set_reject_all_bearers(&self, reject: bool) {
        self.state().reject_all_bearers = reject;
    }

    pub fn script(&self, route_key: impl Into<String>, reply: RelayScript) {
        self.state()
            .scripted
            .entry(route_key.into())
            .or_default()
            .push_back(reply);
    }

    pub fn forget_sessions(&self) {
        self.state().owned_sessions.clear();
    }

    pub fn requests(&self) -> Vec<RelayLoggedRequest> {
        self.state().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.state().requests.clear();
    }
}

type Shared = Arc<Mutex<FakeRelayState>>;

async fn handle(State(shared): State<Shared>, request: Request) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let query = uri.query().map(str::to_string);
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let api_key = request
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body_bytes = to_bytes(request.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let body_text = String::from_utf8_lossy(&body_bytes).to_string();

    {
        let mut state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.requests.push(RelayLoggedRequest {
            method: method.as_str().to_string(),
            path: path.clone(),
            query: query.clone(),
            authorization: authorization.clone(),
            api_key: api_key.clone(),
            body: body_text.clone(),
        });
    }

    let Some(rel) = path.strip_prefix("/v1/connectors") else {
        return json_reply(
            StatusCode::NOT_FOUND,
            None,
            json!({ "code": "not_found", "message": "route not found" }),
        );
    };

    // Always refuse any request that carries a client `x-api-key` header.
    if api_key.is_some() {
        return json_reply(
            StatusCode::BAD_REQUEST,
            Some("not_sent"),
            json!({ "code": "bad_request", "message": "x-api-key is forbidden on the relay" }),
        );
    }

    // Check dark relay modes before auth / routing.
    let dark_mode = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .dark_mode;
    match dark_mode {
        Some(DarkRelayMode::Unavailable) => {
            return json_reply(
                StatusCode::SERVICE_UNAVAILABLE,
                Some("not_sent"),
                json!({ "code": "connectors_unavailable", "message": "Hosted connectors are unavailable." }),
            );
        }
        Some(DarkRelayMode::Paused) => {
            return json_reply(
                StatusCode::SERVICE_UNAVAILABLE,
                Some("not_sent"),
                json!({ "code": "connectors_paused", "message": "Hosted connectors are paused." }),
            );
        }
        Some(DarkRelayMode::NoRoute) => {
            return json_reply(
                StatusCode::NOT_FOUND,
                None,
                json!({ "code": "not_found", "message": "route not found" }),
            );
        }
        None => {}
    }

    // Scripted per-route replies take precedence over forwarding.
    let scripted = {
        let mut state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let exact = format!("{} {rel}", method.as_str());
        let wildcard = wildcard_route_key(&method, rel);
        state
            .scripted
            .get_mut(&exact)
            .and_then(VecDeque::pop_front)
            .or_else(|| {
                wildcard.and_then(|key| state.scripted.get_mut(&key).and_then(VecDeque::pop_front))
            })
    };
    let mut post_forward_unknown: Option<(StatusCode, Value)> = None;
    if let Some(script) = scripted {
        match script {
            RelayScript::PassThrough => {}
            RelayScript::NotSent { status, body } => {
                return json_reply(status, Some("not_sent"), body);
            }
            RelayScript::Relayed { status, body } => {
                return json_reply(status, Some("relayed"), body);
            }
            RelayScript::Unknown { status, body } => {
                return json_reply(status, Some("unknown"), body);
            }
            RelayScript::ForwardThenUnknown { status, body } => {
                post_forward_unknown = Some((status, body));
            }
            RelayScript::MissingHeader { status, body } => {
                return json_reply(status, None, body);
            }
        }
    }

    // Verify Bearer licence offline.
    let Some(token) = authorization
        .as_deref()
        .and_then(|val| val.strip_prefix("Bearer "))
    else {
        return json_reply(
            StatusCode::UNAUTHORIZED,
            Some("not_sent"),
            json!({ "code": "unauthorized", "message": "Missing bearer licence" }),
        );
    };

    let (verifying_key, reject_all, rejected_this, upstream_base, upstream_key, http) = {
        let state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state.verifying_key,
            state.reject_all_bearers,
            state.rejected_bearers.contains(token),
            state.upstream_base_url.clone(),
            state.upstream_api_key.clone(),
            state.http.clone(),
        )
    };
    if reject_all || rejected_this {
        return json_reply(
            StatusCode::UNAUTHORIZED,
            Some("not_sent"),
            json!({ "code": "licence_expired", "message": "Licence expired or rejected" }),
        );
    }

    let install_id = match verify_bearer(token, &verifying_key) {
        Ok(id) => id,
        Err((status, code, msg)) => {
            return json_reply(
                status,
                Some("not_sent"),
                json!({ "code": code, "message": msg }),
            );
        }
    };
    let provider_user = FakeRelay::provider_user_for_install(&install_id);
    let query_map = parse_query(query.as_deref());

    // Enforce the closed ten-route table (interfaces.md 3.1).
    let (
        upstream_method,
        upstream_rel,
        upstream_query,
        upstream_body,
        session_to_check,
        record_session,
        project_accounts,
    ) = match (method.clone(), rel) {
        (Method::GET, "/toolkits") => {
            let mut params = vec![
                ("type".to_string(), "native".to_string()),
                ("sort_by".to_string(), "usage".to_string()),
                ("include_deprecated".to_string(), "false".to_string()),
                ("limit".to_string(), "100".to_string()),
            ];
            if let Some(search) = query_map.get("search") {
                params.push(("search".to_string(), search.clone()));
            }
            if let Some(cursor) = query_map.get("cursor") {
                params.push(("cursor".to_string(), cursor.clone()));
            }
            (
                Method::GET,
                "/toolkits".to_string(),
                params,
                None,
                None,
                false,
                false,
            )
        }
        (Method::GET, "/tools") => {
            if let Some(slugs) = query_map.get("tool_slugs")
                && slugs
                    .split(',')
                    .any(|slug| slug.trim().to_ascii_uppercase().starts_with("COMPOSIO_"))
            {
                return json_reply(
                    StatusCode::BAD_REQUEST,
                    Some("not_sent"),
                    json!({ "code": "bad_request", "message": "COMPOSIO_ meta tools are not accepted" }),
                );
            }
            let mut params = vec![
                ("toolkit_versions".to_string(), "latest".to_string()),
                ("include_deprecated".to_string(), "false".to_string()),
            ];
            for key in ["tool_slugs", "toolkit_slug", "query", "limit"] {
                if let Some(val) = query_map.get(key) {
                    params.push((key.to_string(), val.clone()));
                }
            }
            (
                Method::GET,
                "/tools".to_string(),
                params,
                None,
                None,
                false,
                false,
            )
        }
        (Method::GET, p) if p.starts_with("/tools/") && !p["/tools/".len()..].contains('/') => (
            Method::GET,
            p.to_string(),
            Vec::new(),
            None,
            None,
            false,
            false,
        ),
        (Method::GET, "/connected_accounts") => {
            let mut params = vec![
                ("user_ids".to_string(), provider_user.clone()),
                ("limit".to_string(), "50".to_string()),
            ];
            if let Some(cursor) = query_map.get("cursor") {
                params.push(("cursor".to_string(), cursor.clone()));
            }
            (
                Method::GET,
                "/connected_accounts".to_string(),
                params,
                None,
                None,
                false,
                true,
            )
        }
        (Method::POST, "/tool_router/session") => {
            let incoming: Value = serde_json::from_str(&body_text).unwrap_or(json!({}));
            let mut hardened = json!({
                "user_id": provider_user,
                "instant": false,
                "manage_connections": { "enable": false },
                "workbench": {
                    "enable": false,
                    "enable_tool_execution": false,
                    "enable_proxy_execution": false
                },
                "proxy_execute": { "enable": false },
                "execute": { "enable_multi_execute": false },
                "multi_account": {
                    "enable": true,
                    "require_explicit_selection": true,
                    "max_accounts_per_toolkit": COMPOSIO_MAX_ACCOUNTS_PER_TOOLKIT
                }
            });
            if let Some(pins) = incoming.get("connected_accounts")
                && !pins.is_null()
                && let Some(obj) = hardened.as_object_mut()
            {
                obj.insert("connected_accounts".to_string(), pins.clone());
            }
            (
                Method::POST,
                "/tool_router/session".to_string(),
                Vec::new(),
                Some(hardened),
                None,
                true,
                false,
            )
        }
        (Method::PATCH, p)
            if p.starts_with("/tool_router/session/")
                && !p["/tool_router/session/".len()..].contains('/') =>
        {
            let session_id = p.trim_start_matches("/tool_router/session/").to_string();
            let incoming: Value = serde_json::from_str(&body_text).unwrap_or(json!({}));
            let mut rebuilt = serde_json::Map::new();
            if let Some(pins) = incoming.get("connected_accounts") {
                rebuilt.insert("connected_accounts".to_string(), pins.clone());
            }
            if let Some(ver) = incoming.get("expected_config_version") {
                rebuilt.insert("expected_config_version".to_string(), ver.clone());
            }
            (
                Method::PATCH,
                p.to_string(),
                Vec::new(),
                Some(Value::Object(rebuilt)),
                Some(session_id),
                false,
                false,
            )
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/search") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/search")
                .to_string();
            let incoming: Value = serde_json::from_str(&body_text).unwrap_or(json!({}));
            let rebuilt =
                json!({ "queries": incoming.get("queries").cloned().unwrap_or(json!([])) });
            (
                Method::POST,
                p.to_string(),
                Vec::new(),
                Some(rebuilt),
                Some(session_id),
                false,
                false,
            )
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/link") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/link")
                .to_string();
            let incoming: Value = serde_json::from_str(&body_text).unwrap_or(json!({}));
            let rebuilt = json!({
                "toolkit": incoming.get("toolkit").cloned().unwrap_or(Value::Null),
                "alias": incoming.get("alias").cloned().unwrap_or(Value::Null),
            });
            (
                Method::POST,
                p.to_string(),
                Vec::new(),
                Some(rebuilt),
                Some(session_id),
                false,
                false,
            )
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/execute") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/execute")
                .to_string();
            let incoming: Value = serde_json::from_str(&body_text).unwrap_or(json!({}));
            let tool_slug = incoming
                .get("tool_slug")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let account = incoming
                .get("account")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if tool_slug.to_ascii_uppercase().starts_with("COMPOSIO_")
                || account.eq_ignore_ascii_case("instant_account")
            {
                return json_reply(
                    StatusCode::BAD_REQUEST,
                    Some("not_sent"),
                    json!({ "code": "bad_request", "message": "tool or account is not allowed" }),
                );
            }
            let rebuilt = json!({
                "tool_slug": tool_slug,
                "arguments": incoming.get("arguments").cloned().unwrap_or(json!({})),
                "account": account,
            });
            (
                Method::POST,
                p.to_string(),
                Vec::new(),
                Some(rebuilt),
                Some(session_id),
                false,
                false,
            )
        }
        (Method::DELETE, p)
            if p.starts_with("/connected_accounts/")
                && !p["/connected_accounts/".len()..].contains('/') =>
        {
            (
                Method::DELETE,
                p.to_string(),
                Vec::new(),
                None,
                None,
                false,
                false,
            )
        }
        _ => {
            return json_reply(
                StatusCode::NOT_FOUND,
                Some("not_sent"),
                json!({ "code": "not_found", "message": "route outside connector relay table" }),
            );
        }
    };

    // Enforce per-install session ownership (ConnectorOwner fail-closed behavior).
    if let Some(ref sid) = session_to_check {
        let owns = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .owned_sessions
            .get(&install_id)
            .is_some_and(|set| set.contains(sid));
        if !owns {
            return json_reply(
                StatusCode::NOT_FOUND,
                Some("not_sent"),
                json!({ "code": "session_gone", "message": "session is not owned by this computer" }),
            );
        }
    }

    // Forward once upstream with the worker's own API key.
    let mut url = upstream_base;
    {
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.pop_if_empty();
            for seg in upstream_rel.trim_start_matches('/').split('/') {
                if !seg.is_empty() {
                    segs.push(seg);
                }
            }
        }
    }
    let mut req = http
        .request(upstream_method, url)
        .header("x-api-key", &upstream_key);
    if !upstream_query.is_empty() {
        req = req.query(&upstream_query);
    }
    if let Some(body) = upstream_body {
        req = req.json(&body);
    }
    let upstream_resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return json_reply(
                StatusCode::BAD_GATEWAY,
                Some("unknown"),
                json!({ "code": "upstream_error", "message": format!("upstream failed: {err}") }),
            );
        }
    };

    let status = upstream_resp.status();
    let bytes = match upstream_resp.bytes().await {
        Ok(bytes) => bytes,
        Err(_) => {
            return json_reply(
                StatusCode::BAD_GATEWAY,
                Some("unknown"),
                json!({ "code": "upstream_error", "message": "upstream dropped mid-body" }),
            );
        }
    };

    // Upstream 401 means the worker's provider key was rejected -> 503 connectors_unavailable + not_sent.
    if status == StatusCode::UNAUTHORIZED {
        return json_reply(
            StatusCode::SERVICE_UNAVAILABLE,
            Some("not_sent"),
            json!({ "code": "connectors_unavailable", "message": "connector provider key rejected" }),
        );
    }

    if record_session
        && status.is_success()
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
        && let Some(sid) = val.get("session_id").and_then(Value::as_str)
    {
        shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .owned_sessions
            .entry(install_id)
            .or_default()
            .insert(sid.to_string());
    }

    if let Some((override_status, override_body)) = post_forward_unknown {
        return json_reply(override_status, Some("unknown"), override_body);
    }

    let final_body = if project_accounts && status.is_success() {
        project_accounts_reply(&bytes).unwrap_or_else(|| bytes.to_vec())
    } else {
        bytes.to_vec()
    };

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(DELIVERY_HEADER, HeaderValue::from_static("relayed"));
    (status, headers, final_body).into_response()
}

fn verify_bearer(
    token: &str,
    verifying_key: &VerifyingKey,
) -> Result<String, (StatusCode, &'static str, &'static str)> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized", "Malformed bearer"));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[0])
        .map_err(|_| (StatusCode::UNAUTHORIZED, "unauthorized", "Bad payload"))?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| (StatusCode::UNAUTHORIZED, "unauthorized", "Bad signature"))?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Bad signature length",
        )
    })?;
    let signature = Signature::from_bytes(&sig_arr);
    verifying_key
        .verify(&payload_bytes, &signature)
        .map_err(|_| {
            (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Invalid signature",
            )
        })?;

    let payload: Value = serde_json::from_slice(&payload_bytes).map_err(|_| {
        (
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Invalid payload JSON",
        )
    })?;
    if payload.get("app").and_then(Value::as_str) != Some("claw") {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized", "Wrong app"));
    }
    let now_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default(),
    )
    .unwrap_or_default();
    let expires_at = payload
        .get("expiresAt")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if now_ms >= expires_at {
        return Err((
            StatusCode::UNAUTHORIZED,
            "licence_expired",
            "Licence expired",
        ));
    }
    let has_ultrafast = payload
        .get("features")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("claw.ultrafast")));
    if !has_ultrafast {
        return Err((
            StatusCode::FORBIDDEN,
            "not_entitled",
            "Plan does not include ultrafast",
        ));
    }
    let install_id = payload
        .get("installId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or((
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Missing installId",
        ))?;
    Ok(install_id.to_string())
}

/// Projects `GET connected_accounts` per `interfaces.md` 3.5 so no OAuth token leaves the worker.
fn project_accounts_reply(bytes: &[u8]) -> Option<Vec<u8>> {
    let raw: Value = serde_json::from_slice(bytes).ok()?;
    let items = raw.get("items")?.as_array()?;
    let projected: Vec<Value> = items
        .iter()
        .map(|item| {
            let mut out = json!({
                "id": item.get("id").cloned().unwrap_or(Value::Null),
                "toolkit": {
                    "slug": item.pointer("/toolkit/slug").cloned().unwrap_or(Value::Null)
                },
                "status": item.get("status").cloned().unwrap_or(Value::Null),
                "is_disabled": item.get("is_disabled").cloned().unwrap_or(json!(false)),
            });
            if let Some(is_disabled) = item.pointer("/auth_config/is_disabled") {
                out["auth_config"] = json!({ "is_disabled": is_disabled });
            }
            if let Some(display) = item.pointer("/state/val/displayName") {
                out["state"] = json!({ "val": { "displayName": display } });
            }
            out
        })
        .collect();
    let result = json!({
        "items": projected,
        "next_cursor": raw.get("next_cursor").cloned().unwrap_or(Value::Null),
    });
    serde_json::to_vec(&result).ok()
}

fn parse_query(raw: Option<&str>) -> HashMap<String, String> {
    let Some(raw) = raw else {
        return HashMap::new();
    };
    url::form_urlencoded::parse(raw.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn wildcard_route_key(method: &Method, rel: &str) -> Option<String> {
    if rel.starts_with("/tool_router/session/") {
        let rest = rel.trim_start_matches("/tool_router/session/");
        if let Some((_, suffix)) = rest.split_once('/') {
            return Some(format!(
                "{} /tool_router/session/*/{suffix}",
                method.as_str()
            ));
        }
        return Some(format!("{} /tool_router/session/*", method.as_str()));
    }
    None
}

fn json_reply(status: StatusCode, delivery: Option<&str>, body: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(val) = delivery
        && let Ok(hv) = HeaderValue::from_str(val)
    {
        headers.insert(DELIVERY_HEADER, hv);
    }
    (status, headers, body.to_string()).into_response()
}
