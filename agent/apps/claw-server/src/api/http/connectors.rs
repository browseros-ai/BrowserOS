//! Connectors cockpit routes: `/api/v1/connectors*`.
//!
//! Placeholder handlers for the contract stage (ticket 01) so the contract tests and the
//! Connectors page have live endpoints to hit while the `connectors` module is built.
//! Ticket 05 replaces these with the real `Connectors` service, where `PUT` and `DELETE
//! /api/v1/connectors/setup` work without an existing key.
//!
//! Origin gating lives in `request_context`: every state-changing method under
//! `/api/v1/connectors` requires the exact cockpit extension `Origin`, while `GET` joins the
//! trusted-origin group beside `/api/v1/plan`.

use super::error;
use crate::error::{CanonicalError, RequestId};
use axum::{Extension, Json, http::StatusCode};
use claw_api::models::{ConnectorsKeySource, ConnectorsOverview, ConnectorsSetupState};

/// Default per-connector active account limit advertised in the overview contract.
const DEFAULT_ACCOUNT_LIMIT: i32 = 5;

/// Default provider name shown by the page until the connectors module supplies it.
const DEFAULT_PROVIDER_NAME: &str = "Composio";

/// `GET /api/v1/connectors` — placeholder returning the `not_set_up` overview.
pub(super) async fn overview() -> Json<ConnectorsOverview> {
    Json(ConnectorsOverview::new(
        ConnectorsSetupState::NotSetUp,
        ConnectorsKeySource::None,
        DEFAULT_PROVIDER_NAME.to_string(),
        DEFAULT_ACCOUNT_LIMIT,
        Vec::new(),
        None,
        None,
    ))
}

/// Placeholder for every state-changing connectors route until ticket 05 wires the service.
pub(super) async fn not_set_up(Extension(request_id): Extension<RequestId>) -> CanonicalError {
    error(
        &request_id,
        StatusCode::SERVICE_UNAVAILABLE,
        "not_set_up",
        "Connectors are not set up yet.",
    )
}
