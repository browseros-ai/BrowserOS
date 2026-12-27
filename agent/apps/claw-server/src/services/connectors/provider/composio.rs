//! Hosted relay Composio REST v3.1 adapter for the [`Provider`] port.
//!
//! Every request routes through the BrowserOS hosted decisions-worker relay authenticating with
//! this computer's signed billing licence (`Authorization: Bearer`, read fresh per request, never
//! `x-api-key`). All execution runs through a hardened Tool Router session
//! (`POST /tool_router/session`, `PATCH /tool_router/session/{id}`, and
//! `POST /tool_router/session/{id}/execute`), never the direct-execution route. Every billed or
//! risky session extra (`instant`, `manage_connections`, `workbench` including tool & proxy
//! execution, `proxy_execute`, `execute.enable_multi_execute`) is switched off by name, and
//! explicit account selection is required.
//!
//! `prepare` creates and pins the execution session to the exact account IDs passed by the
//! module; `run` sends one execution request and never retries an uncertain delivery. Only a
//! confirmed relay `401` carrying `x-neo-delivery: not_sent` refreshes the licence once and
//! sends at most one retry. Consent links run on a second, unpinned session used exclusively
//! for links.
//!
//! Neither bearer licences nor OAuth tokens inside connected-account `state` objects are ever
//! logged, returned in errors, or retained in memory beyond the single projected display hint.

use super::{
    ActionSpec, BuiltProvider, ConnectorInfo, HostedProviderFactory, Link, Provider,
    ProviderAccount, ProviderAccountStatus, ProviderError,
};
use crate::services::{
    billing::{Billing, Secret},
    connectors::{
        inert::Inert,
        types::{ActionHints, ProviderAccountId, RejectKind},
    },
};
use reqwest::{Method, StatusCode, header, redirect::Policy};
use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::sync::Mutex;
use url::Url;

/// Provider display name shown on the Connectors page (design section 9).
pub const COMPOSIO_PROVIDER_NAME: &str = "Composio";
/// Allow-listed Composio Cloud consent host (design section 8).
pub const COMPOSIO_CONSENT_HOST: &str = "connect.composio.dev";
/// Allow-listed Composio object-storage host for presigned `s3url` downloads.
pub const COMPOSIO_FILE_HOST: &str = "storage.composio.dev";
/// Provider-side per-toolkit cap (maximum allowed by Composio is 10, leaving headroom above
/// Neo's product limit of 5 for reconnect overlap).
pub const COMPOSIO_MAX_ACCOUNTS_PER_TOOLKIT: u8 = 10;

/// Default deadline for non-`run` provider requests (design section 8 / ticket 07: 15 s).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Default deadline for `Provider::run` (design section 7.3 / ticket 07: 60 s).
pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// Default deadline for `Provider::fetch_file` (design section 7.9: 60 s).
pub const DEFAULT_FILE_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum JSON response body size accepted from `Provider::run` (design section 7.8: 1 MB).
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// Maximum JSON response body size accepted for metadata/list endpoints (4 MB).
const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes read from a non-2xx error body before truncating.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Bound on error messages forwarded upward.
const MAX_ERROR_MESSAGE_CHARS: usize = 500;
/// Safety bound on pagination loops so a broken cursor cannot loop forever.
const MAX_ACCOUNT_PAGES: usize = 100;
const MAX_CATALOG_PAGES: usize = 20;
/// Maximum HTTP redirects followed inside `fetch_file`, all validated against the allow-list.
const MAX_FILE_REDIRECTS: usize = 5;

const DELIVERY_HEADER: &str = "x-neo-delivery";
const RESERVED_INSTANT_ACCOUNT: &str = "instant_account";

/// Configuration for the [`Composio`] adapter.
#[derive(Clone, Debug)]
pub struct ComposioConfig {
    /// REST v3.1 API base URL (injected in tests to target a local fake server).
    pub base_url: Url,
    /// Deadline for catalog, search, action, accounts, link, delete, and prepare requests.
    pub request_timeout: Duration,
    /// Deadline for the single `run` execution request.
    pub run_timeout: Duration,
    /// Deadline for `fetch_file` downloads.
    pub file_timeout: Duration,
    /// Allow-listed `https` hosts permitted for consent `redirect_url` values.
    pub consent_hosts: Vec<String>,
    /// Allow-listed `https` hosts permitted for `fetch_file` and its redirects.
    pub file_hosts: Vec<String>,
    /// Optional local transport base URL for `fetch_file` in offline tests. Validation of
    /// `https`, host allow-list, and every redirect hop still runs on the logical URL first;
    /// always `None` in production.
    pub file_transport_override: Option<Url>,
}

impl ComposioConfig {
    /// Builds a configuration targeting an injected base URL (such as a local fake relay)
    /// while keeping production deadlines and host allow-lists.
    #[must_use]
    pub fn with_base_url(base_url: Url) -> Self {
        Self {
            base_url,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            run_timeout: DEFAULT_RUN_TIMEOUT,
            file_timeout: DEFAULT_FILE_TIMEOUT,
            consent_hosts: vec![COMPOSIO_CONSENT_HOST.to_string()],
            file_hosts: vec![COMPOSIO_FILE_HOST.to_string()],
            file_transport_override: None,
        }
    }

    /// Builds a configuration targeting the decisions worker's hosted connector relay at
    /// `<worker_url>/v1/connectors` while preserving production deadlines and host allow-lists.
    #[must_use]
    pub fn for_relay(worker_url: &Url) -> Option<Self> {
        let mut base_url = worker_url.clone();
        {
            let mut segments = base_url.path_segments_mut().ok()?;
            segments.pop_if_empty();
            segments.push("v1");
            segments.push("connectors");
        }
        Some(Self::with_base_url(base_url))
    }
}

/// Builds a [`HostedProviderFactory`] that constructs relay-mode [`Composio`] adapters
/// authenticating each request with the computer's signed billing licence.
#[must_use]
pub fn composio_hosted_factory(config: ComposioConfig) -> HostedProviderFactory {
    Arc::new(move |billing: &Billing| {
        let adapter = match Composio::new_hosted(config.clone(), billing.clone()) {
            Ok(adapter) => adapter,
            Err(err) => {
                tracing::warn!(error = %err, "failed to construct hosted Composio adapter");
                return None;
            }
        };
        Some(BuiltProvider {
            provider: Arc::new(adapter),
            name: COMPOSIO_PROVIDER_NAME.to_string(),
            consent_hosts: config.consent_hosts.clone(),
        })
    })
}

/// Cached Tool Router execution session with its optimistic-lock version and last pin set.
#[derive(Debug, Clone)]
struct ExecSession {
    session_id: String,
    config_version: Option<u64>,
    /// Exact account IDs pinned on the server (`None` if session was created by `search`
    /// before any `prepare` call pinned accounts).
    pinned_ids: Option<BTreeSet<ProviderAccountId>>,
}

#[derive(Debug, Default)]
struct SessionState {
    exec: Option<ExecSession>,
    /// Second, unpinned session used exclusively for `POST /tool_router/session/{id}/link`.
    link_session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayDelivery {
    Relayed,
    NotSent,
    Unknown,
}

struct ApiRequest<'a> {
    method: Method,
    segments: &'a [&'a str],
    query: &'a [(&'a str, String)],
    body: Option<&'a Value>,
    timeout: Duration,
    stage: &'a str,
}

struct ApiResponse {
    response: reqwest::Response,
    /// Bearer sent on this relay attempt, kept strictly to redact from error strings.
    active_bearer: Option<Secret>,
}

/// Hosted relay Composio REST v3.1 implementation of the [`Provider`] port.
pub struct Composio {
    http: reqwest::Client,
    file_http: reqwest::Client,
    config: ComposioConfig,
    billing: Billing,
    sessions: Mutex<SessionState>,
    /// Cache mapping `ProviderAccountId -> connector slug`, learned from `accounts()` and
    /// `link()`, so `prepare(&[ProviderAccountId])` can build Composio's per-toolkit
    /// `connected_accounts` pin map without extra requests.
    account_connectors: StdMutex<HashMap<ProviderAccountId, String>>,
}

impl fmt::Debug for Composio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Composio")
            .field("base_url", &self.config.base_url.as_str())
            .field("mode", &"relay")
            .field("consent_hosts", &self.config.consent_hosts)
            .field("file_hosts", &self.config.file_hosts)
            .finish_non_exhaustive()
    }
}

impl Composio {
    /// Creates a new Composio adapter targeting the hosted decisions-worker relay, sending
    /// this computer's signed billing licence as `Authorization: Bearer` with no `x-api-key`.
    /// Performs no network requests at construction time.
    pub fn new_hosted(config: ComposioConfig, billing: Billing) -> Result<Self, ProviderError> {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|err| ProviderError::NotSent(format!("failed to build HTTP client: {err}")))?;
        let file_http = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|err| {
                ProviderError::NotSent(format!("failed to build file download client: {err}"))
            })?;

        Ok(Self {
            http,
            file_http,
            config,
            billing,
            sessions: Mutex::new(SessionState::default()),
            account_connectors: StdMutex::new(HashMap::new()),
        })
    }

    fn endpoint_url(&self, segments: &[&str]) -> Result<Url, ProviderError> {
        let mut url = self.config.base_url.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|()| ProviderError::NotSent("invalid provider base URL".to_string()))?;
            path.pop_if_empty();
            for segment in segments {
                if segment.is_empty() || *segment == "." || *segment == ".." {
                    return Err(ProviderError::RefusedBeforeRun {
                        kind: RejectKind::BadInput,
                        message: "invalid provider request path segment".to_string(),
                    });
                }
                path.push(segment);
            }
        }
        Ok(url)
    }

    async fn send_once_with_url(
        &self,
        req: &ApiRequest<'_>,
        url: Url,
        bearer: &str,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut builder = self
            .http
            .request(req.method.clone(), url)
            .timeout(req.timeout)
            .bearer_auth(bearer);
        if !req.query.is_empty() {
            builder = builder.query(req.query);
        }
        if let Some(body) = req.body {
            builder = builder.json(body);
        }
        builder
            .send()
            .await
            .map_err(|err| self.map_transport_error(err, req.stage, Some(bearer)))
    }

    async fn finish_relay_response(
        &self,
        response: reqwest::Response,
        req: &ApiRequest<'_>,
        bearer: Secret,
    ) -> Result<ApiResponse, ProviderError> {
        match parse_relay_delivery(response.headers()) {
            RelayDelivery::Relayed => Ok(ApiResponse {
                response,
                active_bearer: Some(bearer),
            }),
            RelayDelivery::Unknown => Err(self
                .map_relay_unknown(response, req.stage, bearer.expose())
                .await),
            RelayDelivery::NotSent => Err(self.map_relay_not_sent(response, bearer.expose()).await),
        }
    }

    async fn send_api(&self, req: &ApiRequest<'_>) -> Result<ApiResponse, ProviderError> {
        let url = self.endpoint_url(req.segments)?;
        let Some(bearer) = self
            .billing
            .signed_licence()
            .await
            .map(|signed| Secret::new(signed.bearer()))
        else {
            return Err(ProviderError::NotSent(
                "this computer has no active licence".to_string(),
            ));
        };
        let response = self
            .send_once_with_url(req, url.clone(), bearer.expose())
            .await?;
        // Every relay reply carries `x-neo-delivery` (`relayed`, `not_sent`, or `unknown`).
        // Only a confirmed `not_sent` 401 proves the relay rejected our licence before forwarding
        // upstream, so only that case may refresh the licence once and send a single retry (even
        // for mutating execute calls). Uncertain (`unknown` or missing header) replies never retry.
        if parse_relay_delivery(response.headers()) == RelayDelivery::NotSent
            && response.status() == StatusCode::UNAUTHORIZED
            && let Some(fresh) = self
                .billing
                .refreshed_bearer_for_relay_401(bearer.expose())
                .await
        {
            drop(response);
            let fresh = Secret::new(fresh);
            let retried = self.send_once_with_url(req, url, fresh.expose()).await?;
            return self.finish_relay_response(retried, req, fresh).await;
        }
        self.finish_relay_response(response, req, bearer).await
    }

    async fn map_relay_not_sent(&self, response: reqwest::Response, bearer: &str) -> ProviderError {
        let status = response.status();
        let body = read_body_capped(response, MAX_ERROR_BODY_BYTES, true)
            .await
            .unwrap_or_default();
        let parsed = parse_relay_refusal(&body);
        let code = parsed.code.as_deref().unwrap_or("");
        let raw_message = parsed
            .message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| status.canonical_reason().unwrap_or("relay refused request"));

        if code == "session_gone" {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::SessionGone,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }
        if status == StatusCode::TOO_MANY_REQUESTS || code == "limit_reached" {
            let message = match parsed
                .resets_at
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(resets_at) => {
                    let clean_reset = self.sanitize_message(resets_at, Some(bearer));
                    let clean_raw = self.sanitize_message(raw_message, Some(bearer));
                    if clean_raw.contains(&clean_reset) {
                        clean_raw
                    } else {
                        let suffix = format!(" (resets at {clean_reset})");
                        let suffix_len = suffix.chars().count();
                        let budget = MAX_ERROR_MESSAGE_CHARS.saturating_sub(suffix_len + 3);
                        let mut chars = clean_raw.chars();
                        let head: String = chars.by_ref().take(budget).collect();
                        if chars.next().is_some() {
                            format!("{head}...{suffix}")
                        } else {
                            format!("{head}{suffix}")
                        }
                    }
                }
                None => self.sanitize_message(raw_message, Some(bearer)),
            };
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::RateLimit,
                message,
            };
        }
        if status == StatusCode::UNAUTHORIZED
            || status == StatusCode::FORBIDDEN
            || matches!(code, "unauthorized" | "licence_expired" | "not_entitled")
        {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::Permission,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }
        if status == StatusCode::BAD_REQUEST || code == "bad_request" {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::BadInput,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }
        if status == StatusCode::NOT_FOUND || code == "not_found" {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::NotFound,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }
        if status == StatusCode::PAYLOAD_TOO_LARGE {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::TooLarge,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }
        if status == StatusCode::SERVICE_UNAVAILABLE
            || matches!(code, "connectors_paused" | "connectors_unavailable")
        {
            return ProviderError::RelayRefusedBeforeSend {
                kind: RejectKind::ServiceUnavailable,
                message: self.sanitize_message(raw_message, Some(bearer)),
            };
        }

        ProviderError::RelayRefusedBeforeSend {
            kind: RejectKind::RelayRefused,
            message: self.sanitize_message(
                &format!(
                    "relay did not send request (HTTP {}): {raw_message}",
                    status.as_u16()
                ),
                Some(bearer),
            ),
        }
    }

    async fn map_relay_unknown(
        &self,
        response: reqwest::Response,
        stage: &str,
        bearer: &str,
    ) -> ProviderError {
        let status = response.status();
        let has_delivery_header = response.headers().contains_key(DELIVERY_HEADER);
        let body = read_body_capped(response, MAX_ERROR_BODY_BYTES, true)
            .await
            .unwrap_or_default();
        let parsed = parse_relay_refusal(&body);
        let detail = parsed
            .message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .map(|msg| self.sanitize_message(msg, Some(bearer)));
        if has_delivery_header {
            match detail {
                Some(msg) => ProviderError::Unclear(format!(
                    "relay delivery unknown during {stage} (HTTP {}): {msg}",
                    status.as_u16()
                )),
                None => ProviderError::Unclear(format!(
                    "relay delivery unknown during {stage} (HTTP {})",
                    status.as_u16()
                )),
            }
        } else {
            ProviderError::Unclear(format!(
                "relay reply missing {DELIVERY_HEADER} header during {stage} (HTTP {})",
                status.as_u16()
            ))
        }
    }

    /// Removes any accidental echo of the bearer licence and bounds message length.
    fn sanitize_message(&self, message: &str, active_bearer: Option<&str>) -> String {
        let mut cleaned = message.to_string();
        if let Some(bearer) = active_bearer
            && !bearer.is_empty()
        {
            if cleaned.contains(bearer) {
                cleaned = cleaned.replace(bearer, "<redacted>");
            }
            for part in bearer.split('.') {
                if part.len() >= 12 && cleaned.contains(part) {
                    cleaned = cleaned.replace(part, "<redacted>");
                }
            }
        }
        let mut chars = cleaned.chars();
        let truncated: String = chars.by_ref().take(MAX_ERROR_MESSAGE_CHARS).collect();
        if chars.next().is_some() {
            format!("{truncated}...")
        } else {
            truncated
        }
    }

    /// Maps a `reqwest::Error` from sending a request into `NotSent` (when no connection was
    /// opened) vs `Unclear` (timeouts and post-connect failures where the request may have
    /// reached the provider).
    fn map_transport_error(
        &self,
        err: reqwest::Error,
        stage: &str,
        active_bearer: Option<&str>,
    ) -> ProviderError {
        // Never include the URL (which may carry query params) or headers in logs or errors.
        let is_timeout = err.is_timeout();
        let is_connect = err.is_connect();
        let is_builder = err.is_builder();
        let summary = self.sanitize_message(&err.without_url().to_string(), active_bearer);
        tracing::warn!(stage, is_timeout, is_connect, "composio transport error");
        if is_timeout {
            return ProviderError::Unclear(format!("provider {stage} timed out"));
        }
        if is_connect || is_builder {
            return ProviderError::NotSent(format!(
                "could not connect to provider during {stage}: {summary}"
            ));
        }
        ProviderError::Unclear(format!("provider {stage} failed after connect: {summary}"))
    }

    /// Sends a standard metadata/control JSON request (15 s deadline) and returns the raw
    /// `(status, bytes, active_bearer)` tuple, or a mapped transport/relay/size error.
    async fn send_metadata(
        &self,
        req: &ApiRequest<'_>,
    ) -> Result<(StatusCode, Vec<u8>, Option<Secret>), ProviderError> {
        let ApiResponse {
            response,
            active_bearer,
        } = self.send_api(req).await?;
        let status = response.status();
        let cap = if status.is_success() {
            MAX_METADATA_BYTES
        } else {
            MAX_ERROR_BODY_BYTES
        };
        let body = read_body_capped(response, cap, !status.is_success())
            .await
            .map_err(|err| match err {
                ReadBodyError::TooLarge(bytes) => ProviderError::ReplyTooLarge { bytes },
                ReadBodyError::Dropped => {
                    tracing::warn!(
                        stage = req.stage,
                        %status,
                        "composio connection dropped while reading reply"
                    );
                    ProviderError::Unclear(format!(
                        "provider connection dropped during {}",
                        req.stage
                    ))
                }
            })?;
        Ok((status, body, active_bearer))
    }

    /// Maps a non-2xx API response into `ProviderError` according to design section 7.8.
    fn map_http_error(
        &self,
        status: StatusCode,
        body: &[u8],
        session_scoped: bool,
        active_bearer: Option<&str>,
    ) -> ProviderError {
        if status == StatusCode::UNAUTHORIZED {
            return ProviderError::Unauthorized;
        }
        if status == StatusCode::REQUEST_TIMEOUT || status.is_server_error() {
            return ProviderError::Unclear(format!("provider returned HTTP {}", status.as_u16()));
        }

        let parsed = parse_wire_error(body);
        let slug = parsed.slug.as_deref().unwrap_or("");
        let raw_message = parsed
            .message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| {
                status
                    .canonical_reason()
                    .unwrap_or("provider refused request")
            });
        let message = self.sanitize_message(raw_message, active_bearer);

        if is_no_managed_auth_error(slug, &message) {
            return ProviderError::RefusedBeforeRun {
                kind: RejectKind::NoManagedAuth,
                message,
            };
        }

        if session_scoped && is_session_gone_error(status, slug, &message) {
            return ProviderError::RefusedBeforeRun {
                kind: RejectKind::SessionGone,
                message,
            };
        }

        match status {
            StatusCode::BAD_REQUEST => {
                let kind = if is_unpinned_account_error(slug, &message) {
                    RejectKind::NotPrepared
                } else {
                    RejectKind::BadInput
                };
                ProviderError::RefusedBeforeRun { kind, message }
            }
            StatusCode::PAYMENT_REQUIRED => ProviderError::RefusedBeforeRun {
                kind: RejectKind::UsageLimit,
                message,
            },
            StatusCode::FORBIDDEN => ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message,
            },
            StatusCode::NOT_FOUND => ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotFound,
                message,
            },
            StatusCode::GONE => ProviderError::RefusedBeforeRun {
                kind: RejectKind::Retired,
                message,
            },
            StatusCode::PAYLOAD_TOO_LARGE => ProviderError::RefusedBeforeRun {
                kind: RejectKind::TooLarge,
                message,
            },
            StatusCode::UNPROCESSABLE_ENTITY => ProviderError::RefusedBeforeRun {
                kind: RejectKind::AccountState,
                message,
            },
            StatusCode::TOO_MANY_REQUESTS => ProviderError::RefusedBeforeRun {
                kind: RejectKind::RateLimit,
                message,
            },
            _ => ProviderError::Unclear(format!(
                "provider returned unexpected HTTP {}: {message}",
                status.as_u16()
            )),
        }
    }

    /// Builds the hardened `POST /tool_router/session` payload with every extra switched off
    /// by name (`instant: false`, `manage_connections`, `workbench` with tool and proxy
    /// execution off, `proxy_execute`, `execute.enable_multi_execute`) and multi-account
    /// explicit selection required with cap 10.
    fn build_session_create_body(
        &self,
        connected_accounts: Option<&BTreeMap<String, Vec<String>>>,
    ) -> Value {
        let mut body = json!({
            "instant": false,
            "manage_connections": {
                "enable": false
            },
            "workbench": {
                "enable": false,
                "enable_tool_execution": false,
                "enable_proxy_execution": false
            },
            "proxy_execute": {
                "enable": false
            },
            "execute": {
                "enable_multi_execute": false
            },
            "multi_account": {
                "enable": true,
                "require_explicit_selection": true,
                "max_accounts_per_toolkit": COMPOSIO_MAX_ACCOUNTS_PER_TOOLKIT
            }
        });
        if let Some(obj) = body.as_object_mut()
            && let Some(pins) = connected_accounts
        {
            obj.insert("connected_accounts".to_string(), json!(pins));
        }
        body
    }

    async fn create_session(
        &self,
        connected_accounts: Option<&BTreeMap<String, Vec<String>>>,
    ) -> Result<WireSessionResponse, ProviderError> {
        let body = self.build_session_create_body(connected_accounts);
        let req = ApiRequest {
            method: Method::POST,
            segments: &["tool_router", "session"],
            query: &[],
            body: Some(&body),
            timeout: self.config.request_timeout,
            stage: "session create",
        };
        let (status, bytes, bearer) = self.send_metadata(&req).await?;
        if !status.is_success() {
            return Err(self.map_http_error(
                status,
                &bytes,
                false,
                bearer.as_ref().map(Secret::expose),
            ));
        }
        let parsed: WireSessionResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::Unclear("provider returned an unreadable session reply".to_string())
        })?;
        if parsed.session_id.trim().is_empty() {
            return Err(ProviderError::Unclear(
                "provider returned an empty session_id".to_string(),
            ));
        }
        Ok(parsed)
    }

    async fn patch_session_pins(
        &self,
        session_id: &str,
        connected_accounts: &BTreeMap<String, Vec<String>>,
        expected_config_version: Option<u64>,
    ) -> Result<Option<u64>, ProviderError> {
        let mut body = serde_json::Map::new();
        body.insert("connected_accounts".to_string(), json!(connected_accounts));
        if let Some(version) = expected_config_version {
            body.insert("expected_config_version".to_string(), json!(version));
        }
        let body_value = Value::Object(body);
        let req = ApiRequest {
            method: Method::PATCH,
            segments: &["tool_router", "session", session_id],
            query: &[],
            body: Some(&body_value),
            timeout: self.config.request_timeout,
            stage: "session patch",
        };
        let (status, bytes, bearer) = self.send_metadata(&req).await?;
        if !status.is_success() {
            let active_bearer = bearer.as_ref().map(Secret::expose);
            // On PATCH /tool_router/session/{id}, 404, 410, or 409 (config version conflict)
            // all mean the cached session state cannot be reused.
            if status == StatusCode::NOT_FOUND
                || status == StatusCode::GONE
                || status == StatusCode::CONFLICT
            {
                let parsed = parse_wire_error(&bytes);
                let msg = parsed
                    .message
                    .as_deref()
                    .unwrap_or("provider session is no longer valid");
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::SessionGone,
                    message: self.sanitize_message(msg, active_bearer),
                });
            }
            return Err(self.map_http_error(status, &bytes, true, active_bearer));
        }
        let parsed: WireSessionPatchResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::Unclear(
                "provider returned an unreadable session patch reply".to_string(),
            )
        })?;
        Ok(parsed
            .config_version
            .or_else(|| expected_config_version.map(|v| v.saturating_add(1))))
    }

    fn record_account_connector(&self, id: ProviderAccountId, connector: String) {
        let mut map = self
            .account_connectors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(id, connector);
    }

    fn remove_account_connector(&self, id: &ProviderAccountId) {
        let mut map = self
            .account_connectors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(id);
    }

    /// Groups `desired` account IDs into Composio's `{ [toolkit]: [account_ids...] }` map.
    /// If any ID is not yet in the local connector cache, refreshes `accounts()` once to learn
    /// its toolkit and confirm ownership.
    async fn build_connected_accounts_map(
        &self,
        desired: &BTreeSet<ProviderAccountId>,
    ) -> Result<BTreeMap<String, Vec<String>>, ProviderError> {
        if desired.is_empty() {
            return Ok(BTreeMap::new());
        }

        let missing_any = {
            let map = self
                .account_connectors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            desired.iter().any(|id| !map.contains_key(id))
        };

        if missing_any {
            // Refresh this user's accounts once so every valid id has its toolkit slug cached.
            let _ = self.accounts().await?;
        }

        let map = self
            .account_connectors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in desired {
            let Some(connector) = map.get(id) else {
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::Permission,
                    message: "cannot prepare an account outside this user".to_string(),
                });
            };
            grouped
                .entry(connector.clone())
                .or_default()
                .push(id.as_str().to_string());
        }
        Ok(grouped)
    }

    fn validate_host_against_list(
        &self,
        url: &Url,
        allow_list: &[String],
        kind_label: &str,
    ) -> Result<(), ProviderError> {
        if !url.scheme().eq_ignore_ascii_case("https") {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message: format!("{kind_label} URL must use https"),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message: format!("{kind_label} URL must not contain credentials"),
            });
        }
        let Some(host) = url.host_str() else {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message: format!("{kind_label} URL is missing a host"),
            });
        };
        let allowed = allow_list
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(host));
        if !allowed {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message: format!("{kind_label} host is not on the allow-list"),
            });
        }
        Ok(())
    }

    fn rewrite_file_wire_url(&self, validated_url: &Url) -> Result<Url, ProviderError> {
        let Some(ref override_base) = self.config.file_transport_override else {
            return Ok(validated_url.clone());
        };
        let mut rewritten = override_base.clone();
        rewritten.set_path(validated_url.path());
        rewritten.set_query(validated_url.query());
        Ok(rewritten)
    }

    async fn ensure_exec_session_for_search(&self) -> Result<String, ProviderError> {
        let mut sessions = self.sessions.lock().await;
        if let Some(ref exec) = sessions.exec {
            return Ok(exec.session_id.clone());
        }
        // Leave `pinned_ids` as `None` so the first `prepare` still pins explicitly.
        let created = self.create_session(None).await?;
        let session_id = created.session_id.clone();
        sessions.exec = Some(ExecSession {
            session_id: created.session_id,
            config_version: created.config_version,
            pinned_ids: None,
        });
        Ok(session_id)
    }

    async fn forget_exec_session_if_matches(&self, session_id: &str) {
        let mut sessions = self.sessions.lock().await;
        if sessions
            .exec
            .as_ref()
            .is_some_and(|exec| exec.session_id == session_id)
        {
            sessions.exec = None;
        }
    }

    async fn ensure_link_session(&self) -> Result<String, ProviderError> {
        let mut sessions = self.sessions.lock().await;
        if let Some(ref id) = sessions.link_session_id {
            return Ok(id.clone());
        }
        // Unpinned session used exclusively for `link` (design section 8).
        let created = self.create_session(None).await?;
        let session_id = created.session_id.clone();
        sessions.link_session_id = Some(created.session_id);
        Ok(session_id)
    }

    async fn forget_link_session_if_matches(&self, session_id: &str) {
        let mut sessions = self.sessions.lock().await;
        if sessions.link_session_id.as_deref() == Some(session_id) {
            sessions.link_session_id = None;
        }
    }

    /// Hydrates a list of tool slugs in a single `GET /tools?tool_slugs=...` request.
    async fn hydrate_tools_batch(
        &self,
        slugs: &[String],
    ) -> Result<Vec<ActionSpec>, ProviderError> {
        if slugs.is_empty() {
            return Ok(Vec::new());
        }
        let joined = slugs.join(",");
        let params = [
            ("tool_slugs", joined),
            ("toolkit_versions", "latest".to_string()),
            ("include_deprecated", "false".to_string()),
        ];
        let req = ApiRequest {
            method: Method::GET,
            segments: &["tools"],
            query: &params,
            body: None,
            timeout: self.config.request_timeout,
            stage: "tools hydrate",
        };
        let (status, bytes, bearer) = self.send_metadata(&req).await?;
        if !status.is_success() {
            return Err(self.map_http_error(
                status,
                &bytes,
                false,
                bearer.as_ref().map(Secret::expose),
            ));
        }
        let page: WireToolsList = serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::Unclear("provider returned an unreadable tools list".to_string())
        })?;
        let mut by_slug: HashMap<String, ActionSpec> = page
            .items
            .into_iter()
            .map(|item| {
                let spec = item.into_action_spec();
                (spec.action.to_ascii_uppercase(), spec)
            })
            .collect();

        // Preserve the search relevance order.
        let mut ordered = Vec::with_capacity(slugs.len());
        for slug in slugs {
            if let Some(spec) = by_slug.remove(&slug.to_ascii_uppercase()) {
                ordered.push(spec);
            }
        }
        Ok(ordered)
    }
}

#[async_trait::async_trait]
impl Provider for Composio {
    async fn catalog(&self, query: Option<&str>) -> Result<Vec<ConnectorInfo>, ProviderError> {
        let trimmed_query = query.map(str::trim).filter(|q| !q.is_empty());
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: HashSet<String> = HashSet::new();

        for _ in 0..MAX_CATALOG_PAGES {
            let mut params: Vec<(&str, String)> = vec![
                ("type", "native".to_string()),
                ("sort_by", "usage".to_string()),
                ("include_deprecated", "false".to_string()),
                ("limit", "100".to_string()),
            ];
            if let Some(q) = trimmed_query {
                params.push(("search", q.to_string()));
            }
            if let Some(ref c) = cursor {
                params.push(("cursor", c.clone()));
            }
            let req = ApiRequest {
                method: Method::GET,
                segments: &["toolkits"],
                query: &params,
                body: None,
                timeout: self.config.request_timeout,
                stage: "catalog",
            };
            let (status, bytes, bearer) = self.send_metadata(&req).await?;
            if !status.is_success() {
                return Err(self.map_http_error(
                    status,
                    &bytes,
                    false,
                    bearer.as_ref().map(Secret::expose),
                ));
            }
            let page: WireToolkitsPage = serde_json::from_slice(&bytes).map_err(|_| {
                ProviderError::Unclear("provider returned an unreadable catalog reply".to_string())
            })?;
            for toolkit in page.items {
                if !toolkit.has_managed_sign_in() {
                    continue;
                }
                items.push(toolkit.into_connector_info());
            }
            match page
                .next_cursor
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
            {
                Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
                _ => break,
            }
        }

        Ok(items)
    }

    async fn search(
        &self,
        query: &str,
        connector: Option<&str>,
        limit: u8,
    ) -> Result<Vec<ActionSpec>, ProviderError> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let connector_filter = connector.map(str::trim).filter(|c| !c.is_empty());
        if let Some(toolkit) = connector_filter {
            let toolkit_lower = toolkit.to_ascii_lowercase();
            let mut params: Vec<(&str, String)> = vec![
                ("toolkit_slug", toolkit_lower),
                ("limit", limit.to_string()),
                ("toolkit_versions", "latest".to_string()),
                ("include_deprecated", "false".to_string()),
            ];
            let trimmed_query = query.trim();
            if !trimmed_query.is_empty() {
                params.push(("query", trimmed_query.to_string()));
            }
            let req = ApiRequest {
                method: Method::GET,
                segments: &["tools"],
                query: &params,
                body: None,
                timeout: self.config.request_timeout,
                stage: "tools search",
            };
            let (status, bytes, bearer) = self.send_metadata(&req).await?;
            if !status.is_success() {
                return Err(self.map_http_error(
                    status,
                    &bytes,
                    false,
                    bearer.as_ref().map(Secret::expose),
                ));
            }
            let page: WireToolsList = serde_json::from_slice(&bytes).map_err(|_| {
                ProviderError::Unclear("provider returned an unreadable tools listing".to_string())
            })?;
            let mut specs: Vec<ActionSpec> = page
                .items
                .into_iter()
                .map(WireTool::into_action_spec)
                .collect();
            specs.truncate(usize::from(limit));
            return Ok(specs);
        }

        // Cross-app search: POST /tool_router/session/{id}/search then hydrate all candidate
        // slugs in one `GET /tools?tool_slugs=...` request for full input schemas and hint tags.
        let search_body = json!({
            "queries": [{ "use_case": query.trim() }]
        });

        let mut session_id = self.ensure_exec_session_for_search().await?;
        let mut attempt = 0;
        let (search_bytes, search_bearer) = loop {
            let req = ApiRequest {
                method: Method::POST,
                segments: &["tool_router", "session", &session_id, "search"],
                query: &[],
                body: Some(&search_body),
                timeout: self.config.request_timeout,
                stage: "session search",
            };
            let mapped = match self.send_metadata(&req).await {
                Ok((status, bytes, bearer)) if status.is_success() => break (bytes, bearer),
                Ok((status, bytes, bearer)) => {
                    self.map_http_error(status, &bytes, true, bearer.as_ref().map(Secret::expose))
                }
                Err(err) => err,
            };
            if mapped.refused_kind() == Some(RejectKind::SessionGone) {
                self.forget_exec_session_if_matches(&session_id).await;
                if attempt == 0 {
                    attempt += 1;
                    session_id = self.ensure_exec_session_for_search().await?;
                    continue;
                }
            }
            return Err(mapped);
        };

        let reply: WireSessionSearchResponse =
            serde_json::from_slice(&search_bytes).map_err(|_| {
                ProviderError::Unclear("provider returned an unreadable search reply".to_string())
            })?;
        if reply.success == Some(false) {
            let msg = reply
                .error
                .as_deref()
                .unwrap_or("provider search reported failure");
            return Err(ProviderError::Unclear(
                self.sanitize_message(msg, search_bearer.as_ref().map(Secret::expose)),
            ));
        }

        let slugs = collect_search_slugs(&reply, usize::from(limit));
        if slugs.is_empty() {
            return Ok(Vec::new());
        }

        self.hydrate_tools_batch(&slugs).await
    }

    async fn action(&self, name: &str) -> Result<Option<ActionSpec>, ProviderError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let req = ApiRequest {
            method: Method::GET,
            segments: &["tools", trimmed],
            query: &[],
            body: None,
            timeout: self.config.request_timeout,
            stage: "action lookup",
        };
        let (status, bytes, bearer) = self.send_metadata(&req).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(self.map_http_error(
                status,
                &bytes,
                false,
                bearer.as_ref().map(Secret::expose),
            ));
        }
        let tool: WireTool = serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::Unclear("provider returned an unreadable tool specification".to_string())
        })?;
        Ok(Some(tool.into_action_spec()))
    }

    async fn accounts(&self) -> Result<Vec<ProviderAccount>, ProviderError> {
        let mut accounts = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: HashSet<String> = HashSet::new();

        for _ in 0..MAX_ACCOUNT_PAGES {
            // The hosted relay supplies its licence-derived provider user id and page limit.
            let mut params: Vec<(&str, String)> = Vec::new();
            if let Some(ref c) = cursor {
                params.push(("cursor", c.clone()));
            }
            let req = ApiRequest {
                method: Method::GET,
                segments: &["connected_accounts"],
                query: &params,
                body: None,
                timeout: self.config.request_timeout,
                stage: "accounts list",
            };
            let (status, bytes, bearer) = self.send_metadata(&req).await?;
            if !status.is_success() {
                return Err(self.map_http_error(
                    status,
                    &bytes,
                    false,
                    bearer.as_ref().map(Secret::expose),
                ));
            }
            let page: WireAccountsPage = serde_json::from_slice(&bytes).map_err(|_| {
                ProviderError::Unclear(
                    "provider returned an unreadable connected accounts page".to_string(),
                )
            })?;
            for item in page.items {
                let account = item.into_provider_account();
                self.record_account_connector(account.id.clone(), account.connector.clone());
                accounts.push(account);
            }
            match page
                .next_cursor
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
            {
                Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
                _ => break,
            }
        }

        Ok(accounts)
    }

    async fn link(&self, connector: &str, alias: &str) -> Result<Link, ProviderError> {
        let connector_slug = connector.trim().to_ascii_lowercase();
        if connector_slug.is_empty() {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::BadInput,
                message: "connector is required for link".to_string(),
            });
        }
        let session_id = self.ensure_link_session().await?;

        let mut body = serde_json::Map::new();
        body.insert("toolkit".to_string(), json!(connector_slug));
        let trimmed_alias = alias.trim();
        let effective_alias = if trimmed_alias.is_empty() {
            format!("neo_{}", ulid::Ulid::new())
        } else {
            trimmed_alias.to_string()
        };
        body.insert("alias".to_string(), json!(effective_alias));

        let body_value = Value::Object(body);
        let req = ApiRequest {
            method: Method::POST,
            segments: &["tool_router", "session", &session_id, "link"],
            query: &[],
            body: Some(&body_value),
            timeout: self.config.request_timeout,
            stage: "session link",
        };
        let bytes = match self.send_metadata(&req).await {
            Ok((status, bytes, _bearer)) if status.is_success() => bytes,
            Ok((status, bytes, bearer)) => {
                let mapped =
                    self.map_http_error(status, &bytes, true, bearer.as_ref().map(Secret::expose));
                if mapped.refused_kind() == Some(RejectKind::SessionGone) {
                    self.forget_link_session_if_matches(&session_id).await;
                }
                return Err(mapped);
            }
            Err(err) => {
                if err.refused_kind() == Some(RejectKind::SessionGone) {
                    self.forget_link_session_if_matches(&session_id).await;
                }
                return Err(err);
            }
        };

        let wire: WireLinkResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::Unclear("provider returned an unreadable link response".to_string())
        })?;
        if wire.connected_account_id.trim().is_empty() {
            return Err(ProviderError::Unclear(
                "provider link response was missing connected_account_id".to_string(),
            ));
        }

        let redirect_url =
            Url::parse(wire.redirect_url.trim()).map_err(|_| ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                message: "provider returned an invalid consent URL".to_string(),
            })?;
        self.validate_host_against_list(&redirect_url, &self.config.consent_hosts, "consent")?;

        let pending_account_id = ProviderAccountId::new(wire.connected_account_id);
        self.record_account_connector(pending_account_id.clone(), connector_slug);

        Ok(Link {
            pending_account_id,
            redirect_url,
        })
    }

    async fn delete(&self, account: &ProviderAccountId) -> Result<(), ProviderError> {
        let known_ours = self
            .account_connectors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(account);
        if !known_ours {
            let _ = self.accounts().await?;
            let owned = self
                .account_connectors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(account);
            if !owned {
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::NotFound,
                    message: "account not found for this user".to_string(),
                });
            }
        }
        let req = ApiRequest {
            method: Method::DELETE,
            segments: &["connected_accounts", account.as_str()],
            query: &[],
            body: None,
            timeout: self.config.request_timeout,
            stage: "account delete",
        };
        let (status, bytes, bearer) = self.send_metadata(&req).await?;
        if !status.is_success() {
            return Err(self.map_http_error(
                status,
                &bytes,
                false,
                bearer.as_ref().map(Secret::expose),
            ));
        }
        self.remove_account_connector(account);
        Ok(())
    }

    async fn prepare(&self, usable: &[ProviderAccountId]) -> Result<(), ProviderError> {
        let desired: BTreeSet<ProviderAccountId> = usable.iter().cloned().collect();

        // Fast path: when the execution session already holds the exact requested pin set,
        // send no request.
        {
            let sessions = self.sessions.lock().await;
            if let Some(ref exec) = sessions.exec
                && exec.pinned_ids.as_ref() == Some(&desired)
            {
                return Ok(());
            }
        }

        // Resolve toolkit slugs for every account id before acquiring the session mutex across
        // the network call (avoids re-entering or holding `sessions` during an `accounts()` call).
        let connected_accounts = self.build_connected_accounts_map(&desired).await?;

        let mut sessions = self.sessions.lock().await;
        if let Some(ref exec) = sessions.exec
            && exec.pinned_ids.as_ref() == Some(&desired)
        {
            return Ok(());
        }

        if let Some(ref mut exec) = sessions.exec {
            match self
                .patch_session_pins(&exec.session_id, &connected_accounts, exec.config_version)
                .await
            {
                Ok(new_version) => {
                    exec.config_version = new_version;
                    exec.pinned_ids = Some(desired);
                    Ok(())
                }
                Err(err) => {
                    if err.refused_kind() == Some(RejectKind::SessionGone) {
                        sessions.exec = None;
                    }
                    Err(err)
                }
            }
        } else {
            let created = self.create_session(Some(&connected_accounts)).await?;
            sessions.exec = Some(ExecSession {
                session_id: created.session_id,
                config_version: created.config_version,
                pinned_ids: Some(desired),
            });
            Ok(())
        }
    }

    async fn run(
        &self,
        account: &ProviderAccountId,
        action: &ActionSpec,
        input: &Value,
    ) -> Result<Inert, ProviderError> {
        // Refuse reserved `instant_account` locally before any request leaves this computer.
        if account
            .as_str()
            .trim()
            .eq_ignore_ascii_case(RESERVED_INSTANT_ACCOUNT)
        {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::BadInput,
                message: "instant_account is not permitted".to_string(),
            });
        }

        // `run` never creates or pins a session; it requires a prior `prepare`.
        let session_id = {
            let sessions = self.sessions.lock().await;
            sessions.exec.as_ref().map(|exec| exec.session_id.clone())
        };
        let Some(session_id) = session_id else {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotPrepared,
                message: "provider session is not prepared".to_string(),
            });
        };

        let body = json!({
            "tool_slug": action.action,
            "arguments": input,
            "account": account.as_str(),
        });

        let req = ApiRequest {
            method: Method::POST,
            segments: &["tool_router", "session", &session_id, "execute"],
            query: &[],
            body: Some(&body),
            timeout: self.config.run_timeout,
            stage: "execute",
        };

        // Execution delegates delivery classification to `send_api`: uncertain replies never retry,
        // while a confirmed `x-neo-delivery: not_sent` 401 refreshes the licence once and retries
        // once because nothing left the relay.
        let ApiResponse {
            response,
            active_bearer,
        } = match self.send_api(&req).await {
            Ok(resp) => resp,
            Err(err) => {
                if err.refused_kind() == Some(RejectKind::SessionGone) {
                    self.forget_exec_session_if_matches(&session_id).await;
                }
                return Err(err);
            }
        };
        let status = response.status();
        let bearer_ref = active_bearer.as_ref().map(Secret::expose);

        if status == StatusCode::UNAUTHORIZED {
            return Err(ProviderError::Unauthorized);
        }
        if status == StatusCode::REQUEST_TIMEOUT || status.is_server_error() {
            return Err(ProviderError::Unclear(format!(
                "provider returned HTTP {} during execute",
                status.as_u16()
            )));
        }

        if !status.is_success() {
            let err_bytes = read_body_capped(response, MAX_ERROR_BODY_BYTES, true)
                .await
                .unwrap_or_default();
            let mapped = self.map_http_error(status, &err_bytes, true, bearer_ref);
            if mapped.refused_kind() == Some(RejectKind::SessionGone) {
                self.forget_exec_session_if_matches(&session_id).await;
            }
            return Err(mapped);
        }

        // Check `Content-Length` upfront when present, then enforce the 1 MB cap while reading
        // chunks so chunked replies over 1 MB are also caught without unbounded buffering.
        if let Some(len) = response.content_length()
            && usize::try_from(len).unwrap_or(usize::MAX) > MAX_REPLY_BYTES
        {
            return Err(ProviderError::ReplyTooLarge {
                bytes: usize::try_from(len).unwrap_or(usize::MAX),
            });
        }

        let bytes = read_body_capped(response, MAX_REPLY_BYTES, false)
            .await
            .map_err(|err| match err {
                ReadBodyError::TooLarge(bytes) => ProviderError::ReplyTooLarge { bytes },
                ReadBodyError::Dropped => {
                    tracing::warn!("composio connection dropped while reading execute reply");
                    ProviderError::Unclear(
                        "provider connection dropped while reading execute reply".to_string(),
                    )
                }
            })?;

        self.parse_execute_reply(&bytes, bearer_ref)
    }

    async fn fetch_file(&self, link: &Url, limit: u64) -> Result<Vec<u8>, ProviderError> {
        let mut current = link.clone();

        for hop in 0..=MAX_FILE_REDIRECTS {
            self.validate_host_against_list(&current, &self.config.file_hosts, "file download")?;

            let wire_url = self.rewrite_file_wire_url(&current)?;
            let response = self
                .file_http
                .get(wire_url)
                .timeout(self.config.file_timeout)
                .send()
                .await
                .map_err(|err| self.map_transport_error(err, "file download", None))?;

            let status = response.status();
            if is_redirect_status(status) {
                if hop == MAX_FILE_REDIRECTS {
                    return Err(ProviderError::RefusedBeforeRun {
                        kind: RejectKind::Permission,
                        message: "file download exceeded maximum redirects".to_string(),
                    });
                }
                let Some(location) = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|val| val.to_str().ok())
                else {
                    return Err(ProviderError::Unclear(
                        "file download redirect was missing a Location header".to_string(),
                    ));
                };
                let next = current
                    .join(location)
                    .map_err(|_| ProviderError::RefusedBeforeRun {
                        kind: RejectKind::Permission,
                        message: "file download redirect URL is invalid".to_string(),
                    })?;
                // Validate the redirect target BEFORE issuing the next hop.
                self.validate_host_against_list(&next, &self.config.file_hosts, "file download")?;
                current = next;
                continue;
            }

            if !status.is_success() {
                let err_bytes = read_body_capped(response, MAX_ERROR_BODY_BYTES, true)
                    .await
                    .unwrap_or_default();
                return Err(self.map_http_error(status, &err_bytes, false, None));
            }

            if let Some(content_len) = response.content_length()
                && content_len > limit
            {
                return Err(ProviderError::ReplyTooLarge {
                    bytes: usize::try_from(content_len).unwrap_or(usize::MAX),
                });
            }

            let max_bytes = usize::try_from(limit).unwrap_or(usize::MAX);
            return read_body_capped(response, max_bytes, false)
                .await
                .map_err(|err| match err {
                    ReadBodyError::TooLarge(bytes) => ProviderError::ReplyTooLarge { bytes },
                    ReadBodyError::Dropped => {
                        tracing::warn!("file download connection dropped while streaming body");
                        ProviderError::Unclear("file download connection dropped".to_string())
                    }
                });
        }

        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            message: "file download exceeded maximum redirects".to_string(),
        })
    }
}

impl Composio {
    /// Parses the HTTP 200 session-execute discriminated union (`result_type`).
    ///
    /// Only `"completed"` with no top-level error and no in-band `data.successful == false` /
    /// `data.successfull == false` succeeds. `"failed"`, `"blocked"` (with or without `log_id`),
    /// `"input_required"`, unreadable JSON, and unknown result types all map to `Unclear`
    /// (design sections 7.8 and 8).
    fn parse_execute_reply(
        &self,
        bytes: &[u8],
        active_bearer: Option<&str>,
    ) -> Result<Inert, ProviderError> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| {
            ProviderError::Unclear("provider returned an unreadable execute body".to_string())
        })?;
        let Some(obj) = value.as_object() else {
            return Err(ProviderError::Unclear(
                "provider execute reply was not a JSON object".to_string(),
            ));
        };

        let result_type = obj.get("result_type").and_then(Value::as_str);
        match result_type {
            Some("completed") => {
                if let Some(err_str) = obj
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Err(ProviderError::Unclear(
                        self.sanitize_message(err_str, active_bearer),
                    ));
                }
                let data = obj.get("data").cloned().unwrap_or(Value::Null);
                if has_in_band_failure(&data) {
                    let msg = extract_in_band_error(&data)
                        .unwrap_or("provider tool reported an unsuccessful result");
                    return Err(ProviderError::Unclear(
                        self.sanitize_message(msg, active_bearer),
                    ));
                }
                Ok(Inert::new(data))
            }
            Some("failed") => {
                let msg = obj
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("provider reported a failed tool execution");
                Err(ProviderError::Unclear(
                    self.sanitize_message(msg, active_bearer),
                ))
            }
            Some("blocked") => {
                // Both `blocked` with a `log_id` and `blocked` without one map to `Unclear`:
                // absence of `log_id` is not affirmative proof that nothing ran (design 7.8).
                let msg = obj
                    .get("message")
                    .or_else(|| obj.get("error"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("provider blocked execution; outcome is not certain");
                Err(ProviderError::Unclear(
                    self.sanitize_message(msg, active_bearer),
                ))
            }
            Some("input_required") => Err(ProviderError::Unclear(
                "provider requested interactive approval input; outcome is not certain".to_string(),
            )),
            Some(_) | None => Err(ProviderError::Unclear(
                "provider returned an unknown execute result_type".to_string(),
            )),
        }
    }
}

fn parse_relay_delivery(headers: &header::HeaderMap) -> RelayDelivery {
    let mut values = headers.get_all(DELIVERY_HEADER).iter();
    let Some(first) = values.next() else {
        return RelayDelivery::Unknown;
    };
    if values.next().is_some() {
        return RelayDelivery::Unknown;
    }
    let Ok(raw) = first.to_str() else {
        return RelayDelivery::Unknown;
    };
    match raw.trim() {
        value if value.eq_ignore_ascii_case("relayed") => RelayDelivery::Relayed,
        value if value.eq_ignore_ascii_case("not_sent") => RelayDelivery::NotSent,
        _ => RelayDelivery::Unknown,
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayRefusal {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    resets_at: Option<String>,
}

fn parse_relay_refusal(body: &[u8]) -> RelayRefusal {
    serde_json::from_slice::<RelayRefusal>(body).unwrap_or_default()
}

fn has_in_band_failure(data: &Value) -> bool {
    let Some(map) = data.as_object() else {
        return false;
    };
    // Composio tools use both spellings (`successful` and `successfull`) across actions.
    map.get("successful") == Some(&Value::Bool(false))
        || map.get("successfull") == Some(&Value::Bool(false))
}

fn extract_in_band_error(data: &Value) -> Option<&str> {
    let map = data.as_object()?;
    map.get("error")
        .or_else(|| map.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

enum ReadBodyError {
    TooLarge(usize),
    Dropped,
}

/// Reads an HTTP response body incrementally, enforcing `max_bytes`. When `truncate_on_limit`
/// is true (used for non-2xx error bodies), stops reading cleanly at `max_bytes` instead of
/// failing with `TooLarge`.
async fn read_body_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
    truncate_on_limit: bool,
) -> Result<Vec<u8>, ReadBodyError> {
    let mut buf = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let next_len = buf.len().saturating_add(chunk.len());
                if next_len > max_bytes {
                    if truncate_on_limit {
                        let remaining = max_bytes.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..remaining]);
                        return Ok(buf);
                    }
                    return Err(ReadBodyError::TooLarge(next_len));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(buf),
            Err(_) => return Err(ReadBodyError::Dropped),
        }
    }
}

fn collect_search_slugs(reply: &WireSessionSearchResponse, limit: usize) -> Vec<String> {
    let mut slugs = Vec::new();
    let mut seen = HashSet::new();

    for result in &reply.results {
        for slug in result
            .primary_tool_slugs
            .iter()
            .chain(result.related_tool_slugs.iter())
        {
            let trimmed = slug.trim();
            // Exclude provider meta actions (`COMPOSIO_*`) before batch hydration: the hosted
            // relay refuses any `tool_slugs` batch containing a `COMPOSIO_` slug with 400.
            if !trimmed.is_empty()
                && !crate::services::connectors::reviewed::is_meta_action(trimmed)
                && seen.insert(trimmed.to_ascii_uppercase())
            {
                slugs.push(trimmed.to_string());
                if slugs.len() >= limit {
                    return slugs;
                }
            }
        }
    }

    // Fallback when a search reply populates `tool_schemas` without `results[].*_tool_slugs`.
    if slugs.is_empty() {
        let mut fallback: Vec<String> = reply.tool_schemas.keys().cloned().collect();
        fallback.sort();
        for slug in fallback {
            let trimmed = slug.trim();
            if !trimmed.is_empty()
                && !crate::services::connectors::reviewed::is_meta_action(trimmed)
                && seen.insert(trimmed.to_ascii_uppercase())
            {
                slugs.push(trimmed.to_string());
                if slugs.len() >= limit {
                    break;
                }
            }
        }
    }

    slugs
}

#[derive(Default)]
struct ParsedWireError {
    slug: Option<String>,
    message: Option<String>,
}

fn parse_wire_error(body: &[u8]) -> ParsedWireError {
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(default)]
        error: Option<Inner>,
        #[serde(default)]
        slug: Option<String>,
        #[serde(default)]
        message: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Inner {
        Structured {
            #[serde(default)]
            slug: Option<String>,
            #[serde(default)]
            message: Option<String>,
        },
        Plain(String),
    }

    let Ok(env) = serde_json::from_slice::<Envelope>(body) else {
        return ParsedWireError::default();
    };
    match env.error {
        Some(Inner::Structured { slug, message }) => ParsedWireError {
            slug: slug.or(env.slug),
            message: message.or(env.message),
        },
        Some(Inner::Plain(msg)) => ParsedWireError {
            slug: env.slug,
            message: Some(msg),
        },
        None => ParsedWireError {
            slug: env.slug,
            message: env.message,
        },
    }
}

fn is_no_managed_auth_error(slug: &str, message: &str) -> bool {
    let s = slug.to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    s.contains("nomanagedauth")
        || s.contains("no_managed_auth")
        || m.contains("no managed auth")
        || m.contains("does not support managed")
}

fn is_session_gone_error(status: StatusCode, slug: &str, message: &str) -> bool {
    if status != StatusCode::NOT_FOUND && status != StatusCode::GONE {
        return false;
    }
    let s = slug.to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    let slug_is_session = s.contains("session")
        && (s.contains("notfound")
            || s.contains("not_found")
            || s.contains("expired")
            || s.contains("gone")
            || s.contains("deleted"));
    let msg_is_session = m.contains("session")
        && (m.contains("not found")
            || m.contains("expired")
            || m.contains("gone")
            || m.contains("deleted")
            || m.contains("does not exist"));
    slug_is_session || msg_is_session
}

fn is_unpinned_account_error(slug: &str, message: &str) -> bool {
    let s = slug.to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    s.contains("invalidconnectedaccount")
        || s.contains("notpinned")
        || s.contains("not_pinned")
        || (m.contains("account") && (m.contains("not pinned") || m.contains("outside")))
}

// =========================================================================
// Wire DTOs (strictly scoped to the fields Neo needs; tokens are never read)
// =========================================================================

#[derive(Deserialize)]
struct WireSessionResponse {
    session_id: String,
    #[serde(default)]
    config_version: Option<u64>,
}

#[derive(Deserialize)]
struct WireSessionPatchResponse {
    #[serde(default)]
    config_version: Option<u64>,
}

#[derive(Deserialize)]
struct WireLinkResponse {
    redirect_url: String,
    connected_account_id: String,
    // `link_token` is deliberately omitted so it is never allocated or stored.
}

#[derive(Deserialize)]
struct WireToolkitsPage {
    #[serde(default)]
    items: Vec<WireToolkit>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct WireToolkit {
    slug: String,
    name: String,
    #[serde(default)]
    composio_managed_auth_schemes: Vec<String>,
    #[serde(default)]
    no_auth: bool,
    #[serde(default)]
    is_no_auth: bool,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    meta: WireToolkitMeta,
}

#[derive(Default, Deserialize)]
struct WireToolkitMeta {
    #[serde(default)]
    description: String,
    #[serde(default)]
    logo: Option<String>,
    #[serde(default)]
    categories: Vec<WireCategory>,
}

#[derive(Deserialize)]
struct WireCategory {
    name: String,
}

impl WireToolkit {
    fn has_managed_sign_in(&self) -> bool {
        self.enabled.unwrap_or(true)
            && !self.no_auth
            && !self.is_no_auth
            && !self.composio_managed_auth_schemes.is_empty()
    }

    fn into_connector_info(self) -> ConnectorInfo {
        let category = self
            .meta
            .categories
            .into_iter()
            .map(|c| c.name.trim().to_string())
            .find(|name| !name.is_empty());
        let logo_url = self
            .meta
            .logo
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty());
        ConnectorInfo {
            id: self.slug.to_ascii_lowercase(),
            name: self.name,
            summary: self.meta.description,
            logo_url,
            category,
        }
    }
}

#[derive(Deserialize)]
struct WireToolsList {
    #[serde(default)]
    items: Vec<WireTool>,
}

#[derive(Deserialize)]
struct WireTool {
    slug: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    toolkit: WireToolkitRef,
    #[serde(default)]
    input_parameters: Value,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct WireToolkitRef {
    slug: String,
}

impl WireTool {
    fn into_action_spec(self) -> ActionSpec {
        let title = if self.name.trim().is_empty() {
            self.slug.clone()
        } else {
            self.name
        };
        let input_schema = if self.input_parameters.is_object() {
            self.input_parameters
        } else {
            json!({ "type": "object", "properties": {} })
        };
        ActionSpec {
            action: self.slug,
            connector: self.toolkit.slug.to_ascii_lowercase(),
            title,
            summary: self.description,
            input_schema,
            hints: ActionHints::from_tags(&self.tags),
        }
    }
}

#[derive(Deserialize)]
struct WireSessionSearchResponse {
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    results: Vec<WireSessionSearchResult>,
    #[serde(default)]
    tool_schemas: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct WireSessionSearchResult {
    #[serde(default)]
    primary_tool_slugs: Vec<String>,
    #[serde(default)]
    related_tool_slugs: Vec<String>,
}

#[derive(Deserialize)]
struct WireAccountsPage {
    #[serde(default)]
    items: Vec<WireConnectedAccount>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct WireConnectedAccount {
    id: String,
    toolkit: WireToolkitRef,
    status: String,
    #[serde(default)]
    is_disabled: bool,
    #[serde(default)]
    auth_config: Option<WireAuthConfig>,
    /// Extracts ONLY `state.val.displayName` and skips every other field in `state` via
    /// `IgnoredAny` so OAuth tokens are never deserialized into memory.
    #[serde(default, deserialize_with = "deserialize_state_display_name")]
    state: Option<String>,
    // `data` (deprecated, also holds credentials) is deliberately omitted.
}

#[derive(Deserialize)]
struct WireAuthConfig {
    #[serde(default)]
    is_disabled: bool,
}

impl WireConnectedAccount {
    fn into_provider_account(self) -> ProviderAccount {
        let status = match self.status.trim().to_ascii_uppercase().as_str() {
            "ACTIVE" => ProviderAccountStatus::Active,
            "INITIATED" | "INITIALIZING" => ProviderAccountStatus::Initiated,
            "EXPIRED" => ProviderAccountStatus::Expired,
            "FAILED" => ProviderAccountStatus::Failed,
            "INACTIVE" => ProviderAccountStatus::Inactive,
            _ => ProviderAccountStatus::Other(self.status),
        };
        let disabled =
            self.is_disabled || self.auth_config.as_ref().is_some_and(|ac| ac.is_disabled);
        ProviderAccount {
            id: ProviderAccountId::new(self.id),
            connector: self.toolkit.slug.to_ascii_lowercase(),
            status,
            disabled,
            display: self.state,
        }
    }
}

/// Deserializes `connected_account.state` reading ONLY `state.val.displayName` as a non-empty
/// string while discarding every other property (including OAuth tokens) via `IgnoredAny`.
fn deserialize_state_display_name<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StateValVisitor;

    impl<'de> Visitor<'de> for StateValVisitor {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a connected account state.val object or null")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut display_name = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "displayName" {
                    let val: Option<String> = map.next_value().ok().flatten();
                    display_name = val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                } else {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(display_name)
        }

        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: de::SeqAccess<'de>,
        {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }

    struct StateVal(Option<String>);

    impl<'de> Deserialize<'de> for StateVal {
        fn deserialize<D2>(deserializer: D2) -> Result<Self, D2::Error>
        where
            D2: Deserializer<'de>,
        {
            deserializer.deserialize_any(StateValVisitor).map(Self)
        }
    }

    struct StateVisitor;

    impl<'de> Visitor<'de> for StateVisitor {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a connected account state object or null")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut display_name = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "val" {
                    let val: StateVal = map.next_value()?;
                    display_name = val.0;
                } else {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(display_name)
        }
    }

    deserializer.deserialize_any(StateVisitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_config_and_redaction_cover_delivery_headers_and_canary_licence() {
        let Ok(worker) = Url::parse("https://neo-decisions.example.test/") else {
            panic!("worker url should parse");
        };
        let Some(cfg) = ComposioConfig::for_relay(&worker) else {
            panic!("relay config should build");
        };
        assert_eq!(
            cfg.base_url.as_str(),
            "https://neo-decisions.example.test/v1/connectors"
        );
        assert_eq!(cfg.consent_hosts, vec![COMPOSIO_CONSENT_HOST]);
        assert_eq!(cfg.file_hosts, vec![COMPOSIO_FILE_HOST]);

        let Ok(adapter) = Composio::new_hosted(cfg, Billing::default()) else {
            panic!("hosted adapter should construct");
        };
        let canary_payload = "eyJjYW5hcnkiOiJsaWNlbmNlX3NlY3JldF85ODc2NTQzMjEifQ";
        let canary_sig = "sig_canary_9876543210abcdef";
        let canary_bearer = format!("{canary_payload}.{canary_sig}.test-1");
        let sanitized = adapter.sanitize_message(
            &format!("echo {canary_bearer} and {canary_payload} and {canary_sig}"),
            Some(&canary_bearer),
        );
        assert!(!sanitized.contains(&canary_bearer));
        assert!(!sanitized.contains(canary_payload));
        assert!(!sanitized.contains(canary_sig));
        assert!(sanitized.contains("<redacted>"));

        let mut headers = header::HeaderMap::new();
        assert_eq!(parse_relay_delivery(&headers), RelayDelivery::Unknown);
        headers.insert(DELIVERY_HEADER, header::HeaderValue::from_static("relayed"));
        assert_eq!(parse_relay_delivery(&headers), RelayDelivery::Relayed);
        headers.insert(
            DELIVERY_HEADER,
            header::HeaderValue::from_static("not_sent"),
        );
        assert_eq!(parse_relay_delivery(&headers), RelayDelivery::NotSent);
        headers.insert(DELIVERY_HEADER, header::HeaderValue::from_static("unknown"));
        assert_eq!(parse_relay_delivery(&headers), RelayDelivery::Unknown);
        headers.insert(
            DELIVERY_HEADER,
            header::HeaderValue::from_static("something_else"),
        );
        assert_eq!(parse_relay_delivery(&headers), RelayDelivery::Unknown);

        // Duplicate delivery headers are treated as ambiguous (`Unknown`).
        let mut dup = header::HeaderMap::new();
        dup.append(
            DELIVERY_HEADER,
            header::HeaderValue::from_static("not_sent"),
        );
        dup.append(DELIVERY_HEADER, header::HeaderValue::from_static("relayed"));
        assert_eq!(parse_relay_delivery(&dup), RelayDelivery::Unknown);
    }

    #[test]
    fn connected_account_deserializer_keeps_only_display_name_and_drops_tokens() {
        let raw = json!({
            "items": [{
                "id": "ca_1",
                "toolkit": { "slug": "gmail" },
                "status": "ACTIVE",
                "is_disabled": false,
                "auth_config": { "id": "ac_1", "is_disabled": false },
                "state": {
                    "authScheme": "OAUTH2",
                    "val": {
                        "displayName": "work@example.test",
                        "access_token": "ya29.planted-token-canary",
                        "oauth_token": "oauth-planted-canary",
                        "refresh_token": "1//refresh-planted-canary"
                    }
                },
                "data": {
                    "access_token": "legacy-planted-canary"
                }
            }],
            "next_cursor": null
        });
        let Ok(page) = serde_json::from_value::<WireAccountsPage>(raw) else {
            panic!("account page should deserialize");
        };
        assert_eq!(page.items.len(), 1);
        let account = page
            .items
            .into_iter()
            .next()
            .map(WireConnectedAccount::into_provider_account);
        let Some(account) = account else {
            panic!("expected one account");
        };
        assert_eq!(account.display.as_deref(), Some("work@example.test"));
        assert!(account.is_usable());
        let debug = format!("{account:?}");
        assert!(!debug.contains("planted-token-canary"));
        assert!(!debug.contains("oauth-planted-canary"));
        assert!(!debug.contains("refresh-planted-canary"));
        assert!(!debug.contains("legacy-planted-canary"));
    }

    #[test]
    fn collect_search_slugs_filters_composio_meta_actions_before_batching() {
        let raw = json!({
            "success": true,
            "results": [{
                "primary_tool_slugs": ["COMPOSIO_SEARCH_TOOLS", "GMAIL_FETCH_EMAILS"],
                "related_tool_slugs": ["composio_multi_execute_tool", "GMAIL_GET_PROFILE"]
            }]
        });
        let Ok(reply) = serde_json::from_value::<WireSessionSearchResponse>(raw) else {
            panic!("search reply should deserialize");
        };
        let slugs = collect_search_slugs(&reply, 2);
        assert_eq!(slugs, vec!["GMAIL_FETCH_EMAILS", "GMAIL_GET_PROFILE"]);
    }
}
