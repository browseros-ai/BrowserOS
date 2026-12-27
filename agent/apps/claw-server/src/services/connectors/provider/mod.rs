//! The `Provider` port and the hosted relay factory seam.
//!
//! No provider user id appears in any port signature: the hosted relay adapter reads this
//! computer's signed billing licence fresh per request, and the decisions worker derives the
//! provider user identity from that verified licence.

pub mod composio;
pub mod synthetic;

use super::{
    inert::Inert,
    types::{ActionHints, ProviderAccountId, RejectKind},
};
use crate::services::billing::Billing;
use serde_json::Value;
use std::sync::Arc;
use url::Url;

/// Catalog entry for one connector that supports managed sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorInfo {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub logo_url: Option<String>,
    pub category: Option<String>,
}

/// Action metadata hydrated with full input schema and best-effort provider hints.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionSpec {
    pub action: String,
    pub connector: String,
    pub title: String,
    pub summary: String,
    pub input_schema: Value,
    pub hints: ActionHints,
}

/// Upstream status of one connected account reported by `Provider::accounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderAccountStatus {
    Active,
    Initiated,
    Expired,
    Failed,
    Inactive,
    Other(String),
}

/// Minimal projection of a provider connected account.
///
/// Upstream records also carry OAuth tokens inside `state`; adapters read only the single
/// optional display string and discard everything else before constructing this struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAccount {
    pub id: ProviderAccountId,
    pub connector: String,
    pub status: ProviderAccountStatus,
    /// True if either the account itself or its upstream auth configuration is disabled.
    pub disabled: bool,
    /// Optional provider-reported display hint (never treated as a confirmed address).
    pub display: Option<String>,
}

impl ProviderAccount {
    /// True only when the upstream record is active and neither the account nor its auth
    /// setup is disabled (design 7.5 and 8).
    #[must_use]
    pub fn is_usable(&self) -> bool {
        self.status == ProviderAccountStatus::Active && !self.disabled
    }
}

/// Pending sign-in link created by `Provider::link`. `link_token` never leaves the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub pending_account_id: ProviderAccountId,
    pub redirect_url: Url,
}

/// Transport and upstream outcomes returned by a `Provider` adapter (design 6 and 7.8).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Nothing left this computer (connection refused, DNS error, local pre-send refusal).
    #[error("provider could not be reached: {0}")]
    NotSent(String),
    /// The provider affirmatively refused before running the action.
    #[error("provider refused before running ({kind:?}): {message}")]
    RefusedBeforeRun { kind: RejectKind, message: String },
    /// The hosted relay confirmed `x-neo-delivery: not_sent` and refused before sending anything
    /// upstream.
    #[error("relay refused before sending ({kind:?}): {message}")]
    RelayRefusedBeforeSend { kind: RejectKind, message: String },
    /// HTTP 401 from a relayed upstream response: the module checks the account list to decide
    /// whether the account expired or the outage is retryable.
    #[error("provider returned unauthorized")]
    Unauthorized,
    /// The provider reply exceeded the 1 MB cap.
    #[error("provider reply exceeded size limit ({bytes} bytes)")]
    ReplyTooLarge { bytes: usize },
    /// Anything else: HTTP 200 with a failure, 408, 5xx, timeout, dropped reply, unreadable
    /// body, or unknown result type.
    #[error("provider outcome unclear: {0}")]
    Unclear(String),
}

impl ProviderError {
    #[must_use]
    pub const fn refused_kind(&self) -> Option<RejectKind> {
        match self {
            Self::RefusedBeforeRun { kind, .. } | Self::RelayRefusedBeforeSend { kind, .. } => {
                Some(*kind)
            }
            Self::NotSent(_)
            | Self::Unauthorized
            | Self::ReplyTooLarge { .. }
            | Self::Unclear(_) => None,
        }
    }
}

/// The provider, scoped to this computer's person.
#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    async fn catalog(&self, query: Option<&str>) -> Result<Vec<ConnectorInfo>, ProviderError>;
    async fn search(
        &self,
        query: &str,
        connector: Option<&str>,
        limit: u8,
    ) -> Result<Vec<ActionSpec>, ProviderError>;
    async fn action(&self, name: &str) -> Result<Option<ActionSpec>, ProviderError>;
    async fn accounts(&self) -> Result<Vec<ProviderAccount>, ProviderError>;
    async fn link(&self, connector: &str, alias: &str) -> Result<Link, ProviderError>;
    async fn delete(&self, account: &ProviderAccountId) -> Result<(), ProviderError>;
    /// Prepares the provider (session and account pins) for exactly `usable`. Nothing is
    /// sent to an upstream app. Called before `run`, and before claiming a write row, so any
    /// failure here remains `not_sent`.
    async fn prepare(&self, usable: &[ProviderAccountId]) -> Result<(), ProviderError>;
    /// Sends one action execution request and never retries an uncertain delivery. Prepares
    /// nothing. In hosted relay mode, only a confirmed `401` (`x-neo-delivery: not_sent`) triggers
    /// one licence refresh and at most one retry.
    async fn run(
        &self,
        account: &ProviderAccountId,
        action: &ActionSpec,
        input: &Value,
    ) -> Result<Inert, ProviderError>;
    /// Downloads a file from a provider-hosted link within `limit` bytes, enforcing `https`
    /// and adapter-approved hosts with no off-list redirect.
    async fn fetch_file(&self, link: &Url, limit: u64) -> Result<Vec<u8>, ProviderError>;
}

/// A constructed provider adapter along with adapter metadata needed by the UI and consent flow.
#[derive(Clone)]
pub struct BuiltProvider {
    pub provider: Arc<dyn Provider>,
    pub name: String,
    pub consent_hosts: Vec<String>,
}

/// Factory that builds a hosted relay `Provider` adapter using this computer's signed billing licence.
pub type HostedProviderFactory = Arc<dyn Fn(&Billing) -> Option<BuiltProvider> + Send + Sync>;

/// Builds the default hosted provider factory targeting `<worker_url>/v1/connectors` when this
/// build has a decisions worker URL.
#[must_use]
pub fn default_hosted_provider_factory(worker_url: Option<&Url>) -> Option<HostedProviderFactory> {
    let config = composio::ComposioConfig::for_relay(worker_url?)?;
    Some(composio::composio_hosted_factory(config))
}
