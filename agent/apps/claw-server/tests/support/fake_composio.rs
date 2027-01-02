//! Stateful local fake of the Composio REST v3.1 API on `127.0.0.1:0`, modeled after
//! `tests/support/fake_gateway.rs`.
//!
//! Tracks every request by route, enforces `x-api-key`, maintains execution & link Tool Router
//! sessions with `connected_accounts` pins and `config_version`, serves paginated user-scoped
//! connected accounts (including disabled flags and planted token canaries), hydrates tool
//! schemas & hints, supports scripted HTTP/execute/redirect/chunked/timeout/drop faults, and
//! can be shut down deterministically to test connection-refused (`NotSent`) paths.
#![allow(dead_code)]

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use claw_server::services::connectors::provider::composio::{
    COMPOSIO_CONSENT_HOST, COMPOSIO_FILE_HOST, ComposioConfig,
};
use futures_util::stream;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle};
use ulid::Ulid;
use url::Url;

pub const DEFAULT_KEY: &str = "cmp_test_project_key_default";
pub const DEFAULT_PROJECT: &str = "proj_fake_default";

#[derive(Clone, Debug)]
pub struct LoggedRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub api_key: Option<String>,
    pub authorization: Option<String>,
    pub body: String,
}

impl LoggedRequest {
    #[must_use]
    pub fn json_body(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }
}

#[derive(Clone, Debug)]
pub struct FakeToolkit {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub logo: Option<String>,
    pub category: Option<String>,
    pub managed_auth_schemes: Vec<String>,
    pub is_no_auth: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct FakeTool {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub toolkit_slug: String,
    pub input_parameters: Value,
    pub tags: Vec<String>,
    /// When false, `POST /tool_router/session/{id}/search` omits `input_schema` and sets
    /// `hasFullSchema: false` so tests verify batch hydration via `GET /tools?tool_slugs=...`.
    pub search_has_full_schema: bool,
}

#[derive(Clone, Debug)]
pub struct FakeAccount {
    pub project_id: String,
    pub user_id: String,
    pub id: String,
    pub toolkit_slug: String,
    pub alias: Option<String>,
    pub status: String,
    pub is_disabled: bool,
    pub auth_config_disabled: bool,
    pub display_name: Option<String>,
    /// Planted OAuth tokens inside `state.val` and deprecated `data` to prove the adapter
    /// drops them and never leaks them.
    pub planted_tokens: HashMap<String, String>,
    /// Optional confirmed identity email returned by `GMAIL_GET_PROFILE` /
    /// `GOOGLECALENDAR_GET_CURRENT_USER`.
    pub profile_email: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FakeSession {
    pub session_id: String,
    pub project_id: String,
    pub user_id: String,
    pub config_version: u64,
    pub pinned_accounts: Option<HashMap<String, Vec<String>>>,
    pub create_body: Value,
}

#[derive(Clone, Debug)]
pub enum ScriptedReply {
    Json {
        status: StatusCode,
        body: Value,
    },
    Raw {
        status: StatusCode,
        content_type: &'static str,
        body: Vec<u8>,
    },
    Delay {
        duration: Duration,
        then: Box<ScriptedReply>,
    },
    /// Sends HTTP 200 headers and a partial JSON chunk, then aborts the stream with an I/O error.
    DropMidBody,
}

#[derive(Clone, Debug)]
pub enum FakeFile {
    Bytes {
        content_type: &'static str,
        bytes: Vec<u8>,
    },
    /// Streams chunks with no `Content-Length` header so tests verify streaming byte limits.
    Chunked {
        content_type: &'static str,
        chunks: Vec<Vec<u8>>,
    },
    Redirect {
        status: StatusCode,
        location: String,
    },
}

#[derive(Debug)]
pub struct FakeComposioState {
    pub accepted_keys: HashMap<String, String>,
    pub toolkits: Vec<FakeToolkit>,
    pub tools: HashMap<String, FakeTool>,
    pub accounts: Vec<FakeAccount>,
    pub sessions: HashMap<String, FakeSession>,
    pub accounts_page_size: usize,
    pub requests: Vec<LoggedRequest>,
    /// One-shot scripted replies keyed by `"METHOD /relative/path"` (without `/api/v3.1`),
    /// e.g. `"POST /tool_router/session"` or `"PATCH /tool_router/session/*"`.
    pub scripted_routes: HashMap<String, VecDeque<ScriptedReply>>,
    /// One-shot scripted replies specifically for `POST /tool_router/session/{id}/execute`.
    pub execute_replies: VecDeque<ScriptedReply>,
    /// Optional one-shot override for the `redirect_url` returned by `/link`.
    pub link_redirect_urls: VecDeque<String>,
    /// Registered file download responses keyed by request path (e.g. `"/files/ticket.pdf"`).
    pub files: HashMap<String, FakeFile>,
}

#[derive(Clone)]
pub struct FakeComposio {
    pub base_url: Url,
    pub server_origin: Url,
    state: Arc<Mutex<FakeComposioState>>,
    shutdown: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl FakeComposio {
    pub async fn start() -> anyhow::Result<Self> {
        let mut accepted_keys = HashMap::new();
        accepted_keys.insert(DEFAULT_KEY.to_string(), DEFAULT_PROJECT.to_string());

        let state = Arc::new(Mutex::new(FakeComposioState {
            accepted_keys,
            toolkits: default_toolkits(),
            tools: default_tools(),
            accounts: Vec::new(),
            sessions: HashMap::new(),
            accounts_page_size: 50,
            requests: Vec::new(),
            scripted_routes: HashMap::new(),
            execute_replies: VecDeque::new(),
            link_redirect_urls: VecDeque::new(),
            files: HashMap::new(),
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

        let server_origin = Url::parse(&format!("http://{address}"))?;
        let base_url = Url::parse(&format!("http://{address}/api/v3.1"))?;

        Ok(Self {
            base_url,
            server_origin,
            state,
            shutdown: Arc::new(Mutex::new(Some(tx))),
            task: Arc::new(Mutex::new(Some(task))),
        })
    }

    /// Stops the local fake server and waits for its TCP socket to close so subsequent
    /// requests fail with connection refused (`ProviderError::NotSent`).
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

    /// Returns a [`ComposioConfig`] wired to this fake's `/api/v3.1` base URL and local file
    /// transport override while preserving the production `connect.composio.dev` and
    /// `storage.composio.dev` host allow-lists.
    #[must_use]
    pub fn config(&self) -> ComposioConfig {
        let mut cfg = ComposioConfig::with_base_url(self.base_url.clone());
        cfg.file_transport_override = Some(self.server_origin.clone());
        cfg
    }

    pub fn state(&self) -> MutexGuard<'_, FakeComposioState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn accept_key(&self, key: impl Into<String>, project_id: impl Into<String>) {
        self.state()
            .accepted_keys
            .insert(key.into(), project_id.into());
    }

    pub fn add_account(&self, account: FakeAccount) {
        let mut state = self.state();
        state.accounts.retain(|a| a.id != account.id);
        state.accounts.push(account);
    }

    pub fn set_account_status(&self, id: &str, status: impl Into<String>) {
        let mut state = self.state();
        if let Some(acc) = state.accounts.iter_mut().find(|a| a.id == id) {
            acc.status = status.into();
        }
    }

    pub fn add_tool(&self, tool: FakeTool) {
        self.state().tools.insert(tool.slug.clone(), tool);
    }

    pub fn set_accounts_page_size(&self, page_size: usize) {
        self.state().accounts_page_size = page_size.max(1);
    }

    pub fn register_file(&self, path: impl Into<String>, file: FakeFile) {
        self.state().files.insert(path.into(), file);
    }

    pub fn script_route(&self, route_key: impl Into<String>, reply: ScriptedReply) {
        self.state()
            .scripted_routes
            .entry(route_key.into())
            .or_default()
            .push_back(reply);
    }

    pub fn script_execute(&self, reply: ScriptedReply) {
        self.state().execute_replies.push_back(reply);
    }

    pub fn push_link_redirect_url(&self, url: impl Into<String>) {
        self.state().link_redirect_urls.push_back(url.into());
    }

    /// Removes every active session on the fake so the next session-scoped request gets 404
    /// `ToolRouterV2_SessionNotFound`.
    pub fn drop_all_sessions(&self) {
        self.state().sessions.clear();
    }

    pub fn sessions(&self) -> Vec<FakeSession> {
        self.state().sessions.values().cloned().collect()
    }

    pub fn requests(&self) -> Vec<LoggedRequest> {
        self.state().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.state().requests.clear();
    }

    pub fn session_create_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/api/v3.1/tool_router/session")
            .count()
    }

    pub fn session_patch_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.starts_with("/api/v3.1/tool_router/session/"))
            .count()
    }

    pub fn execute_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| {
                r.method == "POST"
                    && r.path.starts_with("/api/v3.1/tool_router/session/")
                    && r.path.ends_with("/execute")
            })
            .count()
    }

    pub fn direct_execute_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| r.path.contains("/tools/execute"))
            .count()
    }

    pub fn session_search_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| {
                r.method == "POST"
                    && r.path.starts_with("/api/v3.1/tool_router/session/")
                    && r.path.ends_with("/search")
            })
            .count()
    }

    pub fn tools_list_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/api/v3.1/tools")
            .count()
    }

    pub fn accounts_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/api/v3.1/connected_accounts")
            .count()
    }

    pub fn link_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| {
                r.method == "POST"
                    && r.path.starts_with("/api/v3.1/tool_router/session/")
                    && r.path.ends_with("/link")
            })
            .count()
    }

    pub fn file_request_count(&self) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|r| !r.path.starts_with("/api/v3.1/"))
            .count()
    }

    /// Helper returning an allow-listed `https://storage.composio.dev/...` URL for `path`.
    pub fn allowed_file_url(&self, path: &str) -> anyhow::Result<Url> {
        Ok(Url::parse(&format!("https://{COMPOSIO_FILE_HOST}{path}"))?)
    }
}

type Shared = Arc<Mutex<FakeComposioState>>;

async fn handle(State(shared): State<Shared>, request: Request) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let query = uri.query().map(str::to_string);
    let api_key = request
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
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
        state.requests.push(LoggedRequest {
            method: method.as_str().to_string(),
            path: path.clone(),
            query: query.clone(),
            api_key: api_key.clone(),
            authorization,
            body: body_text.clone(),
        });
    }

    // Non-API paths serve file downloads (`fetch_file`).
    if !path.starts_with("/api/v3.1/") {
        return handle_file_download(&shared, &path);
    }

    let rel = path.trim_start_matches("/api/v3.1");

    // Check route-level scripted overrides before default handlers (still supports testing
    // 401/500/400 on specific routes).
    let scripted_route = {
        let mut state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let exact_key = format!("{} {rel}", method.as_str());
        let wildcard_key = wildcard_route_key(&method, rel);
        state
            .scripted_routes
            .get_mut(&exact_key)
            .and_then(VecDeque::pop_front)
            .or_else(|| {
                wildcard_key.and_then(|key| {
                    state
                        .scripted_routes
                        .get_mut(&key)
                        .and_then(VecDeque::pop_front)
                })
            })
    };
    if let Some(reply) = scripted_route {
        return render_scripted(reply).await;
    }

    // Authenticate `x-api-key` on every REST v3.1 route.
    let project_id = {
        let state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        api_key
            .as_deref()
            .and_then(|k| state.accepted_keys.get(k).cloned())
    };
    let Some(project_id) = project_id else {
        return error_json(
            StatusCode::UNAUTHORIZED,
            "Invalid API key",
            401,
            "Unauthorized",
        );
    };

    let query_map = parse_query(query.as_deref());

    match (method, rel) {
        (Method::GET, "/toolkits") => handle_toolkits(&shared, &query_map),
        (Method::GET, "/tools") => handle_tools_list(&shared, &query_map),
        (Method::GET, p) if p.starts_with("/tools/") => {
            let slug = p.trim_start_matches("/tools/");
            handle_tool_get(&shared, slug)
        }
        (Method::GET, "/connected_accounts") => {
            handle_accounts_list(&shared, &project_id, &query_map)
        }
        (Method::DELETE, p) if p.starts_with("/connected_accounts/") => {
            let id = p.trim_start_matches("/connected_accounts/");
            handle_account_delete(&shared, &project_id, id)
        }
        (Method::POST, "/tool_router/session") => {
            handle_session_create(&shared, &project_id, &body_text)
        }
        (Method::PATCH, p) if p.starts_with("/tool_router/session/") => {
            let session_id = p.trim_start_matches("/tool_router/session/");
            handle_session_patch(&shared, &project_id, session_id, &body_text)
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/search") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/search");
            handle_session_search(&shared, &project_id, session_id, &body_text)
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/link") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/link");
            handle_session_link(&shared, &project_id, session_id, &body_text)
        }
        (Method::POST, p) if p.starts_with("/tool_router/session/") && p.ends_with("/execute") => {
            let session_id = p
                .trim_start_matches("/tool_router/session/")
                .trim_end_matches("/execute");
            handle_session_execute(&shared, &project_id, session_id, &body_text).await
        }
        _ => error_json(
            StatusCode::NOT_FOUND,
            "Route not found on fake Composio server",
            404,
            "NotFound",
        ),
    }
}

fn handle_file_download(shared: &Shared, path: &str) -> Response {
    let entry = {
        let state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.files.get(path).cloned()
    };
    let Some(entry) = entry else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match entry {
        FakeFile::Bytes {
            content_type,
            bytes,
        } => {
            let mut headers = HeaderMap::new();
            if let Ok(ct) = HeaderValue::from_str(content_type) {
                headers.insert(header::CONTENT_TYPE, ct);
            }
            (StatusCode::OK, headers, bytes).into_response()
        }
        FakeFile::Chunked {
            content_type,
            chunks,
        } => {
            let body_stream = stream::iter(chunks.into_iter().map(Ok::<Vec<u8>, std::io::Error>));
            let mut headers = HeaderMap::new();
            if let Ok(ct) = HeaderValue::from_str(content_type) {
                headers.insert(header::CONTENT_TYPE, ct);
            }
            (StatusCode::OK, headers, Body::from_stream(body_stream)).into_response()
        }
        FakeFile::Redirect { status, location } => {
            let mut headers = HeaderMap::new();
            if let Ok(loc) = HeaderValue::from_str(&location) {
                headers.insert(header::LOCATION, loc);
            }
            (status, headers).into_response()
        }
    }
}

fn handle_toolkits(shared: &Shared, query: &HashMap<String, String>) -> Response {
    let state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let needle = query
        .get("search")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let items: Vec<Value> = state
        .toolkits
        .iter()
        .filter(|tk| match &needle {
            None => true,
            Some(q) => {
                tk.slug.to_ascii_lowercase().contains(q)
                    || tk.name.to_ascii_lowercase().contains(q)
                    || tk.description.to_ascii_lowercase().contains(q)
            }
        })
        .map(|tk| {
            let categories: Vec<Value> = tk
                .category
                .iter()
                .map(|c| json!({ "name": c, "slug": c.to_ascii_lowercase() }))
                .collect();
            json!({
                "slug": tk.slug,
                "name": tk.name,
                "type": "native",
                "enabled": tk.enabled,
                "is_no_auth": tk.is_no_auth,
                "composio_managed_auth_schemes": tk.managed_auth_schemes,
                "meta": {
                    "description": tk.description,
                    "logo": tk.logo,
                    "categories": categories,
                }
            })
        })
        .collect();
    json_response(
        StatusCode::OK,
        json!({
            "items": items,
            "next_cursor": Value::Null,
            "total_pages": 1,
            "current_page": 1,
            "total_items": items.len(),
        }),
    )
}

fn handle_tools_list(shared: &Shared, query: &HashMap<String, String>) -> Response {
    let state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let limit = query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100);

    let items: Vec<Value> = if let Some(slugs_param) = query.get("tool_slugs") {
        slugs_param
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|slug| {
                state
                    .tools
                    .values()
                    .find(|t| t.slug.eq_ignore_ascii_case(slug))
            })
            .map(tool_to_wire)
            .collect()
    } else {
        let toolkit_filter = query
            .get("toolkit_slug")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let text_filter = query
            .get("query")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut matched: Vec<&FakeTool> = state
            .tools
            .values()
            .filter(|tool| {
                if let Some(ref tk) = toolkit_filter
                    && !tool.toolkit_slug.eq_ignore_ascii_case(tk)
                {
                    return false;
                }
                if let Some(ref q) = text_filter {
                    let hay = format!(
                        "{} {} {} {}",
                        tool.slug, tool.toolkit_slug, tool.name, tool.description
                    )
                    .to_ascii_lowercase();
                    return q.split_whitespace().any(|term| hay.contains(term));
                }
                true
            })
            .collect();
        matched.sort_by(|a, b| a.slug.cmp(&b.slug));
        matched.truncate(limit);
        matched.into_iter().map(tool_to_wire).collect()
    };

    json_response(
        StatusCode::OK,
        json!({
            "items": items,
            "next_cursor": Value::Null,
        }),
    )
}

fn handle_tool_get(shared: &Shared, slug: &str) -> Response {
    let state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let found = state
        .tools
        .values()
        .find(|t| t.slug.eq_ignore_ascii_case(slug));
    match found {
        Some(tool) => json_response(StatusCode::OK, tool_to_wire(tool)),
        None => error_json(
            StatusCode::NOT_FOUND,
            &format!("Tool '{slug}' not found"),
            404,
            "ToolNotFound",
        ),
    }
}

fn handle_accounts_list(
    shared: &Shared,
    project_id: &str,
    query: &HashMap<String, String>,
) -> Response {
    let state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let user_filter = query.get("user_ids").map(String::as_str);
    let offset = query
        .get("cursor")
        .and_then(|c| c.strip_prefix("page_"))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0);
    let page_size = query
        .get("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .map_or(state.accounts_page_size, |req_lim| {
            req_lim.min(state.accounts_page_size)
        });

    let matching: Vec<&FakeAccount> = state
        .accounts
        .iter()
        .filter(|acc| {
            acc.project_id == project_id && user_filter.is_none_or(|uid| acc.user_id == uid)
        })
        .collect();

    let total = matching.len();
    let end = (offset + page_size).min(total);
    let slice = if offset < total {
        &matching[offset..end]
    } else {
        &[]
    };
    let next_cursor = if end < total {
        Value::String(format!("page_{end}"))
    } else {
        Value::Null
    };

    let items: Vec<Value> = slice
        .iter()
        .map(|acc| {
            let mut val_map = serde_json::Map::new();
            val_map.insert("status".to_string(), json!(acc.status));
            if let Some(ref display) = acc.display_name {
                val_map.insert("displayName".to_string(), json!(display));
            }
            for (k, v) in &acc.planted_tokens {
                val_map.insert(k.clone(), json!(v));
            }
            let mut legacy_data = serde_json::Map::new();
            for (k, v) in &acc.planted_tokens {
                legacy_data.insert(k.clone(), json!(v));
            }
            json!({
                "id": acc.id,
                "toolkit": { "slug": acc.toolkit_slug },
                "alias": acc.alias,
                "word_id": Value::Null,
                "status": acc.status,
                "is_disabled": acc.is_disabled,
                "auth_config": {
                    "id": format!("ac_{}", acc.toolkit_slug),
                    "auth_scheme": "OAUTH2",
                    "is_composio_managed": true,
                    "is_disabled": acc.auth_config_disabled,
                },
                "state": {
                    "authScheme": "OAUTH2",
                    "val": Value::Object(val_map),
                },
                "data": Value::Object(legacy_data),
                "status_reason": Value::Null,
            })
        })
        .collect();

    json_response(
        StatusCode::OK,
        json!({
            "items": items,
            "next_cursor": next_cursor,
            "total_items": total,
            "current_page": (offset / page_size.max(1)) + 1,
            "total_pages": total.div_ceil(page_size.max(1)).max(1),
        }),
    )
}

fn handle_account_delete(shared: &Shared, project_id: &str, id: &str) -> Response {
    let mut state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = state.accounts.len();
    state
        .accounts
        .retain(|acc| !(acc.project_id == project_id && acc.id == id));
    if state.accounts.len() == before {
        return error_json(
            StatusCode::NOT_FOUND,
            "Connected account not found",
            404,
            "ConnectedAccountNotFound",
        );
    }
    json_response(StatusCode::OK, json!({ "success": true }))
}

fn handle_session_create(shared: &Shared, project_id: &str, body_text: &str) -> Response {
    let Ok(body) = serde_json::from_str::<Value>(body_text) else {
        return error_json(StatusCode::BAD_REQUEST, "Invalid JSON", 400, "BadRequest");
    };
    let Some(user_id) = body.get("user_id").and_then(Value::as_str) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "user_id is required",
            400,
            "BadRequest",
        );
    };

    let mut state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pinned_accounts = match parse_connected_accounts_pins(&body) {
        Ok(pins) => pins,
        Err(msg) => return error_json(StatusCode::BAD_REQUEST, &msg, 400, "BadRequest"),
    };

    if let Some(ref pins) = pinned_accounts
        && let Err(msg) = validate_pin_ownership(&state.accounts, project_id, user_id, pins)
    {
        return error_json(
            StatusCode::BAD_REQUEST,
            &msg,
            4306,
            "ToolRouterV2_InvalidConnectedAccountIds",
        );
    }

    let session_id = format!("trs_{}", Ulid::new());
    let session = FakeSession {
        session_id: session_id.clone(),
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        config_version: 1,
        pinned_accounts,
        create_body: body,
    };
    state.sessions.insert(session_id.clone(), session);

    json_response(
        StatusCode::OK,
        json!({
            "session_id": session_id,
            "config_version": 1,
            "config": {},
            "warnings": [],
        }),
    )
}

fn handle_session_patch(
    shared: &Shared,
    project_id: &str,
    session_id: &str,
    body_text: &str,
) -> Response {
    let Ok(body) = serde_json::from_str::<Value>(body_text) else {
        return error_json(StatusCode::BAD_REQUEST, "Invalid JSON", 400, "BadRequest");
    };

    let mut state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(existing) = state.sessions.get(session_id).cloned() else {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    };
    if existing.project_id != project_id {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    }

    if let Some(expected) = body.get("expected_config_version").and_then(Value::as_u64)
        && expected != existing.config_version
    {
        return error_json(
            StatusCode::CONFLICT,
            "Session config version conflict",
            409,
            "SessionConfigConflict",
        );
    }

    let pinned_accounts = match parse_connected_accounts_pins(&body) {
        Ok(pins) => pins,
        Err(msg) => return error_json(StatusCode::BAD_REQUEST, &msg, 400, "BadRequest"),
    };
    if let Some(ref pins) = pinned_accounts
        && let Err(msg) =
            validate_pin_ownership(&state.accounts, project_id, &existing.user_id, pins)
    {
        return error_json(
            StatusCode::BAD_REQUEST,
            &msg,
            4306,
            "ToolRouterV2_InvalidConnectedAccountIds",
        );
    }

    let Some(session_mut) = state.sessions.get_mut(session_id) else {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    };
    if pinned_accounts.is_some() {
        session_mut.pinned_accounts = pinned_accounts;
    }
    session_mut.config_version += 1;
    let new_version = session_mut.config_version;

    json_response(
        StatusCode::OK,
        json!({
            "session_id": session_id,
            "config_version": new_version,
            "config": {},
        }),
    )
}

fn handle_session_search(
    shared: &Shared,
    project_id: &str,
    session_id: &str,
    body_text: &str,
) -> Response {
    let Ok(body) = serde_json::from_str::<Value>(body_text) else {
        return error_json(StatusCode::BAD_REQUEST, "Invalid JSON", 400, "BadRequest");
    };
    let state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(session) = state.sessions.get(session_id) else {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    };
    if session.project_id != project_id {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    }

    let query_text = body
        .get("queries")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|q| q.get("use_case"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut matched: Vec<&FakeTool> = state
        .tools
        .values()
        .filter(|tool| {
            if query_text.trim().is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {}",
                tool.slug, tool.toolkit_slug, tool.name, tool.description
            )
            .to_ascii_lowercase();
            query_text.split_whitespace().any(|term| hay.contains(term))
        })
        .collect();
    matched.sort_by(|a, b| a.slug.cmp(&b.slug));

    let primary_slugs: Vec<String> = matched.iter().map(|t| t.slug.clone()).collect();
    let mut tool_schemas = serde_json::Map::new();
    for tool in matched {
        // Real Composio session search omits `tags`, and when `hasFullSchema` is false it
        // omits `input_schema` and provides a `schemaRef`.
        let schema_entry = if tool.search_has_full_schema {
            json!({
                "toolkit": tool.toolkit_slug,
                "tool_slug": tool.slug,
                "description": tool.description,
                "hasFullSchema": true,
                "input_schema": tool.input_parameters,
            })
        } else {
            json!({
                "toolkit": tool.toolkit_slug,
                "tool_slug": tool.slug,
                "description": tool.description,
                "hasFullSchema": false,
                "schemaRef": {
                    "tool": "COMPOSIO_GET_TOOL_SCHEMAS",
                    "args": { "tool_slugs": [tool.slug] }
                }
            })
        };
        tool_schemas.insert(tool.slug.clone(), schema_entry);
    }

    json_response(
        StatusCode::OK,
        json!({
            "success": true,
            "error": Value::Null,
            "results": [{
                "index": 1,
                "primary_tool_slugs": primary_slugs,
                "related_tool_slugs": [],
            }],
            "tool_schemas": Value::Object(tool_schemas),
        }),
    )
}

fn handle_session_link(
    shared: &Shared,
    project_id: &str,
    session_id: &str,
    body_text: &str,
) -> Response {
    let Ok(body) = serde_json::from_str::<Value>(body_text) else {
        return error_json(StatusCode::BAD_REQUEST, "Invalid JSON", 400, "BadRequest");
    };
    let Some(toolkit) = body.get("toolkit").and_then(Value::as_str) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "toolkit is required",
            400,
            "BadRequest",
        );
    };
    let alias = body
        .get("alias")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut state = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(session) = state.sessions.get(session_id).cloned() else {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    };
    if session.project_id != project_id {
        return error_json(
            StatusCode::NOT_FOUND,
            "Session not found",
            4301,
            "ToolRouterV2_SessionNotFound",
        );
    }

    // Verify toolkit exists and has managed sign-in.
    let has_managed = state.toolkits.iter().any(|tk| {
        tk.slug.eq_ignore_ascii_case(toolkit)
            && tk.enabled
            && !tk.is_no_auth
            && !tk.managed_auth_schemes.is_empty()
    });
    if !has_managed {
        return error_json(
            StatusCode::BAD_REQUEST,
            &format!("Toolkit '{toolkit}' has no managed authentication configured"),
            4320,
            "ToolRouterV2_NoManagedAuth",
        );
    }

    let pending_id = format!("ca_{}", Ulid::new());
    let redirect_url = state
        .link_redirect_urls
        .pop_front()
        .unwrap_or_else(|| format!("https://{COMPOSIO_CONSENT_HOST}/link/{}", Ulid::new()));

    state.accounts.push(FakeAccount {
        project_id: project_id.to_string(),
        user_id: session.user_id,
        id: pending_id.clone(),
        toolkit_slug: toolkit.to_ascii_lowercase(),
        alias,
        status: "INITIATED".to_string(),
        is_disabled: false,
        auth_config_disabled: false,
        display_name: None,
        planted_tokens: HashMap::new(),
        profile_email: None,
    });

    json_response(
        StatusCode::CREATED,
        json!({
            "link_token": format!("lt_private_{}", Ulid::new()),
            "redirect_url": redirect_url,
            "connected_account_id": pending_id,
        }),
    )
}

async fn handle_session_execute(
    shared: &Shared,
    project_id: &str,
    session_id: &str,
    body_text: &str,
) -> Response {
    let Ok(body) = serde_json::from_str::<Value>(body_text) else {
        return error_json(StatusCode::BAD_REQUEST, "Invalid JSON", 400, "BadRequest");
    };
    let tool_slug = body
        .get("tool_slug")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let account_id = body
        .get("account")
        .and_then(Value::as_str)
        .map(str::to_string);
    let arguments = body.get("arguments").cloned().unwrap_or(json!({}));

    let precheck = {
        let mut state = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = state.sessions.get(session_id).cloned() else {
            return error_json(
                StatusCode::NOT_FOUND,
                "Session not found",
                4301,
                "ToolRouterV2_SessionNotFound",
            );
        };
        if session.project_id != project_id {
            return error_json(
                StatusCode::NOT_FOUND,
                "Session not found",
                4301,
                "ToolRouterV2_SessionNotFound",
            );
        }

        // Scripted execute replies take precedence once the session is verified alive.
        if let Some(scripted) = state.execute_replies.pop_front() {
            Ok(Either::Scripted(scripted))
        } else {
            let Some(ref account_id) = account_id else {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    "Explicit account selection is required",
                    4305,
                    "ToolRouterV2_AccountRequired",
                );
            };
            let Some(tool) = state
                .tools
                .values()
                .find(|t| t.slug.eq_ignore_ascii_case(&tool_slug))
                .cloned()
            else {
                return error_json(
                    StatusCode::NOT_FOUND,
                    &format!("Tool '{tool_slug}' not found"),
                    404,
                    "ToolNotFound",
                );
            };

            // Enforce session pins: account must be pinned for this toolkit.
            let pinned = session
                .pinned_accounts
                .as_ref()
                .and_then(|pins| pins.get(&tool.toolkit_slug))
                .is_some_and(|ids| ids.iter().any(|id| id == account_id));
            if !pinned {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "Connected account '{account_id}' is not pinned in this session for '{}'",
                        tool.toolkit_slug
                    ),
                    4306,
                    "ToolRouterV2_InvalidConnectedAccountIds",
                );
            }

            let account = state
                .accounts
                .iter()
                .find(|a| {
                    a.project_id == project_id
                        && a.user_id == session.user_id
                        && a.id == *account_id
                })
                .cloned();
            let Some(account) = account else {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    "Account does not belong to session user",
                    4306,
                    "ToolRouterV2_InvalidConnectedAccountIds",
                );
            };
            if account.status != "ACTIVE" || account.is_disabled || account.auth_config_disabled {
                return error_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Connected account is not active",
                    422,
                    "ConnectedAccountInactive",
                );
            }
            Ok(Either::Default {
                tool: Box::new(tool),
                account: Box::new(account),
            })
        }
    };

    match precheck {
        Ok(Either::Scripted(reply)) => render_scripted(reply).await,
        Ok(Either::Default { tool, account }) => {
            let data = match tool.slug.as_str() {
                "GMAIL_GET_PROFILE" => {
                    let email = account
                        .profile_email
                        .or(account.display_name)
                        .unwrap_or_else(|| "unknown@example.test".to_string());
                    json!({
                        "emailAddress": email,
                        "messagesTotal": 42,
                        "threadsTotal": 12,
                        "historyId": "9001"
                    })
                }
                "GOOGLECALENDAR_GET_CURRENT_USER" => {
                    let email = account
                        .profile_email
                        .or(account.display_name)
                        .unwrap_or_else(|| "unknown@example.test".to_string());
                    json!({
                        "email": email,
                        "id": email,
                        "timeZone": "America/Los_Angeles"
                    })
                }
                _ => json!({
                    "ok": true,
                    "tool": tool.slug,
                    "account": account.id,
                    "echo": arguments,
                }),
            };
            json_response(
                StatusCode::OK,
                json!({
                    "result_type": "completed",
                    "data": data,
                    "error": Value::Null,
                    "log_id": format!("log_{}", Ulid::new()),
                }),
            )
        }
        Err(resp) => resp,
    }
}

enum Either {
    Scripted(ScriptedReply),
    Default {
        tool: Box<FakeTool>,
        account: Box<FakeAccount>,
    },
}

fn render_scripted(
    reply: ScriptedReply,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>> {
    Box::pin(async move {
        match reply {
            ScriptedReply::Json { status, body } => json_response(status, body),
            ScriptedReply::Raw {
                status,
                content_type,
                body,
            } => {
                let mut headers = HeaderMap::new();
                if let Ok(ct) = HeaderValue::from_str(content_type) {
                    headers.insert(header::CONTENT_TYPE, ct);
                }
                (status, headers, body).into_response()
            }
            ScriptedReply::Delay { duration, then } => {
                tokio::time::sleep(duration).await;
                render_scripted(*then).await
            }
            ScriptedReply::DropMidBody => {
                let failing_stream = stream::iter(vec![
                    Ok::<Vec<u8>, std::io::Error>(b"{\"result_type\":\"comp".to_vec()),
                    Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "simulated mid-body drop",
                    )),
                ]);
                let mut headers = HeaderMap::new();
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                (StatusCode::OK, headers, Body::from_stream(failing_stream)).into_response()
            }
        }
    })
}

fn parse_connected_accounts_pins(
    body: &Value,
) -> Result<Option<HashMap<String, Vec<String>>>, String> {
    let Some(raw) = body.get("connected_accounts") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(obj) = raw.as_object() else {
        return Err("connected_accounts must be an object".to_string());
    };
    let mut pins = HashMap::new();
    for (toolkit, val) in obj {
        let Some(arr) = val.as_array() else {
            return Err(format!("connected_accounts.{toolkit} must be an array"));
        };
        let ids: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        pins.insert(toolkit.to_ascii_lowercase(), ids);
    }
    Ok(Some(pins))
}

fn validate_pin_ownership(
    accounts: &[FakeAccount],
    project_id: &str,
    user_id: &str,
    pins: &HashMap<String, Vec<String>>,
) -> Result<(), String> {
    for (toolkit, ids) in pins {
        for id in ids {
            let owned = accounts.iter().any(|acc| {
                acc.project_id == project_id
                    && acc.user_id == user_id
                    && acc.id == *id
                    && acc.toolkit_slug.eq_ignore_ascii_case(toolkit)
            });
            if !owned {
                return Err(format!(
                    "Account '{id}' is not owned by user '{user_id}' for toolkit '{toolkit}'"
                ));
            }
        }
    }
    Ok(())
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

fn tool_to_wire(tool: &FakeTool) -> Value {
    json!({
        "slug": tool.slug,
        "name": tool.name,
        "description": tool.description,
        "toolkit": { "slug": tool.toolkit_slug },
        "input_parameters": tool.input_parameters,
        "tags": tool.tags,
    })
}

fn json_response(status: StatusCode, body: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (status, headers, body.to_string()).into_response()
}

fn error_json(status: StatusCode, message: &str, code: u32, slug: &str) -> Response {
    json_response(
        status,
        json!({
            "error": {
                "message": message,
                "code": code,
                "slug": slug,
                "status": status.as_u16(),
            }
        }),
    )
}

fn parse_query(raw: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(raw) = raw else {
        return map;
    };
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        map.insert(k.into_owned(), v.into_owned());
    }
    map
}

fn default_toolkits() -> Vec<FakeToolkit> {
    vec![
        FakeToolkit {
            slug: "gmail".to_string(),
            name: "Gmail".to_string(),
            description: "Read and send email with Gmail.".to_string(),
            logo: Some("https://cdn.composio.dev/logos/gmail.svg".to_string()),
            category: Some("Email".to_string()),
            managed_auth_schemes: vec!["OAUTH2".to_string()],
            is_no_auth: false,
            enabled: true,
        },
        FakeToolkit {
            slug: "googlecalendar".to_string(),
            name: "Google Calendar".to_string(),
            description: "Read and manage Google Calendar events.".to_string(),
            logo: Some("https://cdn.composio.dev/logos/googlecalendar.svg".to_string()),
            category: Some("Calendar".to_string()),
            managed_auth_schemes: vec!["OAUTH2".to_string()],
            is_no_auth: false,
            enabled: true,
        },
        FakeToolkit {
            slug: "slack".to_string(),
            name: "Slack".to_string(),
            description: "Read and post Slack messages.".to_string(),
            logo: None,
            category: Some("Messaging".to_string()),
            managed_auth_schemes: vec!["OAUTH2".to_string()],
            is_no_auth: false,
            enabled: true,
        },
        // Toolkit with NO managed sign-in to verify `catalog` filtering and `link` refusal.
        FakeToolkit {
            slug: "custom_unmanaged".to_string(),
            name: "Unmanaged App".to_string(),
            description: "Requires custom OAuth credentials.".to_string(),
            logo: None,
            category: Some("Other".to_string()),
            managed_auth_schemes: Vec::new(),
            is_no_auth: false,
            enabled: true,
        },
    ]
}

fn default_tools() -> HashMap<String, FakeTool> {
    let tools = vec![
        FakeTool {
            slug: "GMAIL_FETCH_EMAILS".to_string(),
            name: "Fetch emails".to_string(),
            description: "Search and fetch Gmail messages.".to_string(),
            toolkit_slug: "gmail".to_string(),
            input_parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_results": { "type": "integer" }
                }
            }),
            tags: vec!["readOnlyHint".to_string()],
            search_has_full_schema: false,
        },
        FakeTool {
            slug: "GMAIL_GET_PROFILE".to_string(),
            name: "Get profile".to_string(),
            description: "Read the authenticated Gmail mailbox profile.".to_string(),
            toolkit_slug: "gmail".to_string(),
            input_parameters: json!({
                "type": "object",
                "properties": {
                    "user_id": { "type": "string" }
                }
            }),
            tags: vec!["readOnlyHint".to_string()],
            search_has_full_schema: true,
        },
        FakeTool {
            slug: "GOOGLECALENDAR_GET_CURRENT_USER".to_string(),
            name: "Get current calendar user".to_string(),
            description: "Identify the connected Google Calendar user.".to_string(),
            toolkit_slug: "googlecalendar".to_string(),
            input_parameters: json!({
                "type": "object",
                "properties": {}
            }),
            tags: vec!["readOnlyHint".to_string()],
            search_has_full_schema: true,
        },
        FakeTool {
            slug: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
            name: "Create event".to_string(),
            description: "Create a Google Calendar event.".to_string(),
            toolkit_slug: "googlecalendar".to_string(),
            input_parameters: json!({
                "type": "object",
                "required": ["summary", "start_datetime"],
                "properties": {
                    "summary": { "type": "string" },
                    "start_datetime": { "type": "string" },
                    "timezone": { "type": "string" },
                    "create_meeting_room": { "type": "boolean" },
                    "send_updates": { "type": "string" }
                }
            }),
            tags: vec!["createHint".to_string()],
            search_has_full_schema: false,
        },
    ];
    tools.into_iter().map(|t| (t.slug.clone(), t)).collect()
}
