//! Connectors cockpit routes: `/api/v1/connectors*` (design section 9).
//!
//! Wires all ten cockpit HTTP routes directly to the single `Connectors` instance held in
//! `AppState`. Every response DTO comes from the generated `claw_api::models` crate; this
//! module derives no `Serialize` of its own (enforced by `tests/dependency_boundaries.rs`).
//!
//! Origin gating lives in `request_context` (`api/http/mod.rs`): every state-changing method
//! under `/api/v1/connectors` (the setup routes included) requires the exact cockpit extension
//! `Origin`, while `GET` joins the trusted-origin group beside `/api/v1/plan`.
//!
//! Key custody note: JSON parse rejections never forward serde's message text, because serde
//! can quote invalid input values — which on `PUT /api/v1/connectors/setup` could contain the
//! pasted provider project key.

use super::error;
use crate::{
    AppState,
    error::{CanonicalError, RequestId},
    services::{
        billing::Secret,
        connectors::{
            Access, AccountId, Confirm, ConnectAsk, ConnectorError, OverviewFreshness, Refusal,
            RequestId as ConnectorRequestId,
        },
    },
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use browseros_core::TabId;
use claw_api::models::{
    ConnectorAccess, ConnectorsCatalog, ConnectorsOverview, ConnectorsSetupConflictError,
    SaveConnectorsSetupRequest, UpdateConnectorAccountRequest,
};
use serde::Deserialize;
use std::time::Duration;

type ConnectorsResult = Result<Json<ConnectorsOverview>, ConnectorsFailure>;

/// A connector route's error response, boxed so every handler's `Result` stays small.
pub(super) struct ConnectorsFailure(Box<Response>);

impl From<Response> for ConnectorsFailure {
    fn from(response: Response) -> Self {
        Self(Box::new(response))
    }
}

impl From<CanonicalError> for ConnectorsFailure {
    fn from(error: CanonicalError) -> Self {
        Self(Box::new(error.into_response()))
    }
}

impl IntoResponse for ConnectorsFailure {
    fn into_response(self) -> Response {
        *self.0
    }
}

#[derive(Deserialize)]
pub(super) struct OverviewQuery {
    query: Option<String>,
}

/// Request body for `POST /api/v1/connectors/requests`.
///
/// Mirrors the `CreateConnectorRequest` `oneOf` union (`StartConnectorAccountRequest` or
/// `ReconnectConnectorAccountRequest`) while enforcing mutual exclusivity between both
/// branches and rejecting unknown fields.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CreateRequestBody {
    connector: Option<String>,
    label: Option<String>,
    account_id: Option<String>,
    access: ConnectorAccess,
    tab_id: i64,
}

/// Request body for `POST /api/v1/connectors/requests/{id}/confirm`.
///
/// Leaves `access` optional during JSON deserialization so an answer omitting `access`
/// (especially a `confirm_identity` answer `{ sameAccount }`) reaches validation and returns
/// HTTP 422 as design section 9 requires, instead of a generic 400 JSON rejection.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ConfirmRequestBody {
    access: Option<ConnectorAccess>,
    tab_id: Option<i64>,
    same_account: Option<bool>,
}

/// `GET /api/v1/connectors?query=` — setup state, catalog, accounts, and open/ended request.
///
/// Honors `Cache-Control` freshness hints so background attention polling stays local after
/// warm-up while foreground Connectors views refresh accounts every 30 s (`max-age=30`) and
/// manual retries (`no-cache`) force an immediate provider check.
pub(super) async fn overview(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<OverviewQuery>,
) -> ConnectorsResult {
    let freshness = overview_freshness(&headers);
    let overview = state
        .connectors
        .overview_with_freshness(params.query.as_deref(), freshness)
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `GET /api/v1/connectors/catalog` — full provider app list without accounts or key metadata.
///
/// Shares [`overview_freshness`] so idle reads reuse the catalog cache, foreground reads
/// refresh once the cache is older than 6 hours, and manual retries (`no-cache`) force one
/// provider read.
pub(super) async fn catalog(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<ConnectorsCatalog> {
    let freshness = overview_freshness(&headers);
    Json(state.connectors.catalog_with_freshness(freshness).await)
}

fn overview_freshness(headers: &HeaderMap) -> OverviewFreshness {
    let Some(raw) = headers
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
    else {
        return OverviewFreshness::Idle;
    };
    let mut foreground = false;
    for directive in raw.split(',').map(str::trim) {
        if directive.eq_ignore_ascii_case("no-cache") || directive.eq_ignore_ascii_case("no-store")
        {
            return OverviewFreshness::Retry;
        }
        if directive
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("max-age="))
        {
            foreground = true;
        }
    }
    if foreground {
        OverviewFreshness::Foreground
    } else {
        OverviewFreshness::Idle
    }
}

/// `PUT /api/v1/connectors/setup` — verify and save or replace the provider project key.
///
/// Works without an existing saved key, since that is when setup is needed.
pub(super) async fn save_setup(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    payload: Result<Json<SaveConnectorsSetupRequest>, JsonRejection>,
) -> ConnectorsResult {
    let Json(SaveConnectorsSetupRequest {
        key,
        replace_project,
    }) = body(&request_id, payload, "expected a provider key")?;
    let overview = state
        .connectors
        .set_key(Secret::new(key), replace_project.unwrap_or(false))
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `DELETE /api/v1/connectors/setup` — forget the saved provider project key.
///
/// Works without an existing saved key. Refused with 409 `request_open` while a connect
/// request is open.
pub(super) async fn remove_setup(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
) -> ConnectorsResult {
    let overview = state
        .connectors
        .forget_key()
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `POST /api/v1/connectors/requests` — start connecting a new account or reconnecting one.
pub(super) async fn create_request(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    payload: Result<Json<CreateRequestBody>, JsonRejection>,
) -> ConnectorsResult {
    if !state.connectors.configured() {
        return Err(not_set_up(&request_id).into());
    }
    let Json(input) = body(
        &request_id,
        payload,
        "expected { connector, label, access, tabId } or { accountId, access, tabId }",
    )?;
    if input.tab_id < 1 {
        return Err(error(
            &request_id,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "tabId must be a positive browser tab id",
        )
        .into());
    }
    let access = to_domain_access(input.access);
    let from = Some(TabId(input.tab_id));
    let ask = match (input.connector, input.label, input.account_id) {
        (Some(connector), Some(label), None) => ConnectAsk::ByPerson {
            connector,
            label,
            access,
            from,
        },
        (None, None, Some(account_id)) => {
            if account_id.trim().is_empty() {
                return Err(error(
                    &request_id,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "accountId must not be empty",
                )
                .into());
            }
            ConnectAsk::Reconnect {
                account: AccountId::new(account_id),
                access,
                from,
            }
        }
        _ => {
            return Err(error(
                &request_id,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "specify either { connector, label } or { accountId }, not both",
            )
            .into());
        }
    };

    state
        .connectors
        .connect(ask, Duration::ZERO)
        .await
        .map_err(|source| fail(&request_id, source))?;
    let overview = state
        .connectors
        .overview(None)
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `POST /api/v1/connectors/requests/{id}/confirm` — continue an open request or answer
/// `confirm_identity`.
pub(super) async fn confirm_request(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<ConfirmRequestBody>, JsonRejection>,
) -> ConnectorsResult {
    if !state.connectors.configured() {
        return Err(not_set_up(&request_id).into());
    }
    let Json(input) = body(
        &request_id,
        payload,
        "expected { access, tabId } or { sameAccount, access }",
    )?;

    let answer = match (input.tab_id, input.same_account) {
        (Some(tab_id), None) => {
            if tab_id < 1 {
                return Err(error(
                    &request_id,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "tabId must be a positive browser tab id",
                )
                .into());
            }
            let Some(access) = input.access else {
                return Err(error(
                    &request_id,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_input",
                    "access is required when confirming a connect request",
                )
                .into());
            };
            Confirm::Continue {
                access: to_domain_access(access),
                from: Some(TabId(tab_id)),
            }
        }
        (None, Some(same)) => Confirm::Account {
            same,
            access: input.access.map(to_domain_access),
        },
        _ => {
            return Err(error(
                &request_id,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "specify either { access, tabId } or { sameAccount, access }",
            )
            .into());
        }
    };

    let overview = state
        .connectors
        .confirm(&ConnectorRequestId::new(id), answer)
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `POST /api/v1/connectors/requests/{id}/cancel` — decline an open request or dismiss an
/// ended request card.
pub(super) async fn cancel_request(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ConnectorsResult {
    let overview = state
        .connectors
        .cancel(&ConnectorRequestId::new(id))
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `PATCH /api/v1/connectors/accounts/{id}` — rename an account, change its access, or both.
pub(super) async fn update_account(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<UpdateConnectorAccountRequest>, JsonRejection>,
) -> ConnectorsResult {
    if !state.connectors.configured() {
        return Err(not_set_up(&request_id).into());
    }
    let Json(UpdateConnectorAccountRequest { label, access }) =
        body(&request_id, payload, "expected label or access")?;
    if label.is_none() && access.is_none() {
        return Err(error(
            &request_id,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected label or access",
        )
        .into());
    }

    let account_id = AccountId::new(id);
    let mut overview = None;
    if let Some(new_label) = label {
        overview = Some(
            state
                .connectors
                .rename(&account_id, &new_label)
                .await
                .map_err(|source| fail(&request_id, source))?,
        );
    }
    if let Some(new_access) = access {
        overview = Some(
            state
                .connectors
                .set_access(&account_id, to_domain_access(new_access))
                .await
                .map_err(|source| fail(&request_id, source))?,
        );
    }
    let Some(overview) = overview else {
        return Err(error(
            &request_id,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected label or access",
        )
        .into());
    };
    Ok(Json(overview))
}

/// `POST /api/v1/connectors/accounts/{id}/address` — perform one identity read against the
/// app to confirm an account's address.
pub(super) async fn check_account_address(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ConnectorsResult {
    let overview = state
        .connectors
        .check_address(&AccountId::new(id))
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// `DELETE /api/v1/connectors/accounts/{id}` — disconnect an account through `removing`.
pub(super) async fn disconnect_account(
    Extension(request_id): Extension<RequestId>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ConnectorsResult {
    let overview = state
        .connectors
        .disconnect(&AccountId::new(id))
        .await
        .map_err(|source| fail(&request_id, source))?;
    Ok(Json(overview))
}

/// The rejection's own text is never returned: serde can quote the value it choked on, which
/// on `PUT /api/v1/connectors/setup` could be the pasted provider key.
fn body<T>(
    request_id: &RequestId,
    payload: Result<Json<T>, JsonRejection>,
    message: &str,
) -> Result<Json<T>, CanonicalError> {
    payload.map_err(|_| {
        error(
            request_id,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            message,
        )
    })
}

fn not_set_up(request_id: &RequestId) -> CanonicalError {
    error(
        request_id,
        StatusCode::SERVICE_UNAVAILABLE,
        "not_set_up",
        "Connectors are not set up yet.",
    )
}

fn to_domain_access(access: ConnectorAccess) -> Access {
    match access {
        ConnectorAccess::Read => Access::Read,
        ConnectorAccess::ReadAndChange => Access::ReadAndChange,
    }
}

/// Maps `Connectors` service errors to the documented HTTP status codes and contract error
/// codes of design section 9.
fn fail(request_id: &RequestId, source: ConnectorError) -> ConnectorsFailure {
    let response = match source {
        ConnectorError::Refused { kind, message } => match kind {
            Refusal::LabelTaken => {
                error(request_id, StatusCode::CONFLICT, "label_taken", &message).into_response()
            }
            Refusal::RequestOpen => {
                error(request_id, StatusCode::CONFLICT, "request_open", &message).into_response()
            }
            Refusal::DifferentProject { account_count } => {
                let mut conflict =
                    ConnectorsSetupConflictError::new("different_project".to_string(), message);
                conflict.request_id = Some(request_id.0.clone());
                conflict.account_count = Some(i32::try_from(account_count).unwrap_or(i32::MAX));
                (StatusCode::CONFLICT, Json(conflict)).into_response()
            }
            Refusal::LimitReached => error(
                request_id,
                StatusCode::UNPROCESSABLE_ENTITY,
                "limit_reached",
                &message,
            )
            .into_response(),
            Refusal::InvalidLabel => error(
                request_id,
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_label",
                &message,
            )
            .into_response(),
            Refusal::KeyRejected => error(
                request_id,
                StatusCode::UNPROCESSABLE_ENTITY,
                "key_rejected",
                &message,
            )
            .into_response(),
            Refusal::InvalidInput => error(
                request_id,
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                &message,
            )
            .into_response(),
            Refusal::PlanRequired(_) => {
                error(request_id, StatusCode::FORBIDDEN, "not_entitled", &message).into_response()
            }
            Refusal::NotConfigured => not_set_up(request_id).into_response(),
            Refusal::ProviderUnreachable => error(
                request_id,
                StatusCode::SERVICE_UNAVAILABLE,
                "provider_unreachable",
                &message,
            )
            .into_response(),
            Refusal::AccountNotFound | Refusal::RequestNotFound => {
                error(request_id, StatusCode::NOT_FOUND, "not_found", &message).into_response()
            }
            Refusal::PrepareFailed if message.starts_with("failed to load provider accounts:") => {
                error(
                    request_id,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "provider_unreachable",
                    "Could not reach the provider.",
                )
                .into_response()
            }
            Refusal::PrepareFailed
            | Refusal::UnsupportedAction
            | Refusal::InFlight
            | Refusal::SendRefused
            | Refusal::NotLeftComputer { .. }
            | Refusal::ProviderRefused { .. }
            | Refusal::ProviderUnclear
            | Refusal::ReplyTooLarge => {
                tracing::error!(
                    request_id = %request_id.0,
                    refusal = ?kind,
                    error = %message,
                    "connectors route failed"
                );
                error(
                    request_id,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal server error",
                )
                .into_response()
            }
        },
        ConnectorError::Unanswered { message } => {
            tracing::error!(
                request_id = %request_id.0,
                error = %message,
                "connectors route received unanswered error"
            );
            error(
                request_id,
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
            )
            .into_response()
        }
    };
    ConnectorsFailure::from(response)
}
