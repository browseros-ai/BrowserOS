//! The `Provider` port (design section 6) and the single factory function that selects
//! an adapter for a saved key.
//!
//! No provider user id appears in any port signature: each adapter binds its own key and
//! user identity at construction time, so replacing the own-key adapter with a hosted
//! broker later changes nothing above this seam.

pub mod composio;
pub mod synthetic;

use super::{
    inert::Inert,
    types::{ActionHints, ProviderAccountId, RejectKind},
};
use crate::services::billing::Secret;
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
    /// HTTP 401: either the project key or the account failed auth; the module decides.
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
    /// Sends exactly one action execution request. Prepares nothing and never retries.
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

/// The single seam function that builds a `Provider` adapter for a saved key and user id.
pub type ProviderFactory = Arc<dyn Fn(&Secret, &str) -> Option<BuiltProvider> + Send + Sync>;

/// Environment variable that enables the in-memory `Synthetic` adapter in debug builds.
pub const SYNTHETIC_ENV: &str = "CLAW_CONNECTORS_SYNTHETIC";

/// The key accepted by the default `Synthetic` adapter when `CLAW_CONNECTORS_SYNTHETIC=1`.
pub const SYNTHETIC_DEFAULT_KEY: &str = "synthetic";

/// Builds the default provider factory: returns the in-memory `Synthetic` adapter (accepting
/// the key `"synthetic"`) when `synthetic_enabled` is true in a debug build, and the real
/// [`composio::Composio`] adapter targeting Composio REST v3.1 otherwise.
#[must_use]
pub fn default_provider_factory(synthetic_enabled: bool) -> ProviderFactory {
    if cfg!(debug_assertions) && synthetic_enabled {
        let world = synthetic::Synthetic::with_interactive_fixture();
        return world.factory();
    }
    match composio::ComposioConfig::production() {
        Some(config) => composio::composio_factory(config),
        None => Arc::new(|_key, _user_id| None),
    }
}

/// Builds the default provider factory by reading `CLAW_CONNECTORS_SYNTHETIC=1` in debug builds.
#[must_use]
pub fn default_provider_factory_from_env() -> ProviderFactory {
    let synthetic_enabled =
        cfg!(debug_assertions) && std::env::var(SYNTHETIC_ENV).as_deref() == Ok("1");
    default_provider_factory(synthetic_enabled)
}
