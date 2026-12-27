//! Deep `connectors` service module: search, call, account selection, three-class action
//! classification, 24-hour duplicate change guard, plan gating, and private key custody.
//!
//! All provider details, wire shapes, session pins, and storage tables sit behind the
//! [`Connectors`] struct. Callers (the `run` host and cockpit HTTP routes) see only local
//! labels, local [`AccountId`]s, sanitized [`Inert`] replies, and structured outcomes.

pub mod files;
pub mod inert;
mod key_store;
pub mod plan;
pub mod provider;
mod requests;
pub mod reviewed;
pub mod tabs;
pub mod types;
pub mod validate;

pub use files::MAX_FILE_BYTES;
pub use inert::Inert;
pub use plan::{PlanAsk, PlanRefusal, PlanRules, RULES, Tier};
pub use provider::{
    ActionSpec, BuiltProvider, ConnectorInfo, Link, Provider, ProviderAccount,
    ProviderAccountStatus, ProviderError, ProviderFactory, SYNTHETIC_DEFAULT_KEY, SYNTHETIC_ENV,
    composio::{
        COMPOSIO_API_BASE, COMPOSIO_CONSENT_HOST, COMPOSIO_FILE_HOST,
        COMPOSIO_MAX_ACCOUNTS_PER_TOOLKIT, COMPOSIO_PROVIDER_NAME, Composio, ComposioConfig,
        composio_factory,
    },
    default_provider_factory, default_provider_factory_from_env,
};
pub use tabs::{
    CONNECTORS_PAGE_URL, EngineTabs, FakePersonTabs, FakeTabOp, PersonTabs, Place, TabError,
};
pub use types::{
    Access, AccountId, AccountStatus, AccountSummary, AccountView, ActionClass, ActionEffect,
    ActionHints, ActionSummary, Call, CallAuditSnapshot, CallAuditTracker, Called, Catalog,
    Confirm, ConnectAsk, ConnectState, ConnectorError, Found, KeySource, NeedsAccountReason,
    Overview, ProviderAccountId, Refusal, RejectKind, RequestId, RequestView, Search, SendRefused,
    SetupStatus,
};

use crate::{
    clock::now_epoch_ms,
    db::{
        Database,
        connectors::{
            AccountDbError, AccountRow, AccountRowState, ClaimOutcome, ClaimWrite, ConnectorsDb,
            WriteRow,
        },
    },
    services::billing::{Billing, Secret, ULTRAFAST_FEATURE},
};
use chrono::{DateTime, SecondsFormat, Utc};
use claw_api::models::{
    Connector as WireConnector, ConnectorAccount as WireConnectorAccount,
    ConnectorAccountStatus as WireConnectorAccountStatus,
    ConnectorAddAccountPolicy as WireAddAccountPolicy, ConnectorApp as WireConnectorApp,
    ConnectorConnectPolicy as WireConnectPolicy, ConnectorsCatalog,
    ConnectorsKeySource as WireKeySource, ConnectorsOverview,
    ConnectorsSetupState as WireSetupState,
};
use key_store::KeyStore;
use requests::{OpenRequest, RequestRegistry};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, RwLock, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Environment variable that overrides the saved key in `connectors.json`.
pub const KEY_ENV: &str = "CLAW_CONNECTORS_KEY";

/// Maximum active accounts allowed per connector on this computer (design 8 & 9).
pub const ACCOUNT_LIMIT: usize = 5;

/// One-word switch for the automatic post-sign-in address read (design 7.5).
/// Setting this to `false` skips the automatic `IDENTITY_READS` call after sign-in; explicit
/// `check_address` still performs one read when the person asks, and reconnects then always
/// ask `confirm_identity`.
pub const AUTO_ADDRESS_READ_ON_SIGN_IN: bool = true;

/// Maximum reply size accepted from `Provider::run` (design 7.8: 1 MB).
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// Maximum change reply size persisted in `connector_writes.result` (design 7.3: 64 KB).
pub const MAX_STORED_RESULT_BYTES: usize = 64 * 1024;
/// Bound on provider error messages forwarded to callers (design 7.8).
const MAX_ERROR_MESSAGE_CHARS: usize = 500;
/// Default and maximum search limits (design 4).
const DEFAULT_SEARCH_LIMIT: u8 = 5;
const MAX_SEARCH_LIMIT: u8 = 10;

/// Timing knobs for `Connectors` (passed as plain data, no clock trait needed).
#[derive(Debug, Clone)]
pub struct Waits {
    /// How long the provider's `accounts()` list is cached for `search` and `call` (design 7.5: 30 s).
    pub account_list_ttl: Duration,
    /// How long the provider's full catalog stays fresh for foreground catalog reads (6 hours).
    pub catalog_ttl: Duration,
    /// How long hydrated `ActionSpec` entries stay cached.
    pub action_cache_ttl: Duration,
    /// Deadline for a single `Provider::run` call (design 7.3: 60 s).
    pub run_timeout: Duration,
    /// Deadline for one `Provider::fetch_file` download (design 7.9: 60 s).
    pub file_download_timeout: Duration,
    /// Age past which a `sending` ledger row reads as `unknown` (design 7.3: 90 s).
    pub sending_stale: Duration,
    /// How long change ledger rows are retained (design 7.3: 24 hours).
    pub ledger_retention: Duration,
    /// How often the background purge timer sweeps expired ledger rows.
    pub ledger_purge_interval: Duration,
    /// Clock for `asked` state, started on entering `asked` (design 7.4: 20 minutes).
    pub asked_timeout: Duration,
    /// Clock for `authorizing` state, started on entering `authorizing` (design 7.4: 10 minutes).
    pub authorizing_timeout: Duration,
    /// Clock for `confirm_identity` state, started on entering `confirm_identity` (design 7.4: 10 minutes).
    pub confirm_identity_timeout: Duration,
    /// How long an ended-without-connecting request is remembered (design 7.4: 10 minutes).
    pub ended_retention: Duration,
    /// Deadline for one post-sign-in / `check_address` identity read (design 7.5: 15 seconds).
    pub address_read_timeout: Duration,
    /// Poll interval while a connect request is `authorizing`.
    pub authorize_poll_interval: Duration,
    /// Retry interval while any account row is in `removing`.
    pub remove_retry_interval: Duration,
    /// Cooldown before idle `overview(None)` re-probes an unreachable provider.
    pub overview_unreachable_cooldown: Duration,
    /// Per-call wait chunk for `neo.connectAccount` before returning `waiting` (design 4: 75 s).
    pub connect_wait_chunk: Duration,
    /// Whether to run the automatic post-sign-in `IDENTITY_READS` read (defaults to [`AUTO_ADDRESS_READ_ON_SIGN_IN`]).
    pub auto_address_read: bool,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            account_list_ttl: Duration::from_secs(30),
            catalog_ttl: Duration::from_secs(6 * 60 * 60),
            action_cache_ttl: Duration::from_secs(10 * 60),
            run_timeout: Duration::from_secs(60),
            file_download_timeout: Duration::from_secs(60),
            sending_stale: Duration::from_secs(90),
            ledger_retention: Duration::from_secs(24 * 60 * 60),
            ledger_purge_interval: Duration::from_secs(5 * 60),
            asked_timeout: Duration::from_secs(20 * 60),
            authorizing_timeout: Duration::from_secs(10 * 60),
            confirm_identity_timeout: Duration::from_secs(10 * 60),
            ended_retention: Duration::from_secs(10 * 60),
            address_read_timeout: Duration::from_secs(15),
            authorize_poll_interval: Duration::from_secs(1),
            remove_retry_interval: Duration::from_secs(5),
            overview_unreachable_cooldown: Duration::from_secs(60),
            connect_wait_chunk: Duration::from_secs(75),
            auto_address_read: AUTO_ADDRESS_READ_ON_SIGN_IN,
        }
    }
}

/// Live supplier of the host's `files.readDirs` (first entry is Downloads for `FILE_READS`,
/// design section 7.9).
pub type ReadDirsFn = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// Dependencies required to construct [`Connectors`].
pub struct Deps {
    pub db: Database,
    pub data_dir: PathBuf,
    pub tabs: Arc<dyn PersonTabs>,
    pub billing: Billing,
    pub rules: PlanRules,
    pub waits: Waits,
    pub provider_factory: ProviderFactory,
    pub cancel: CancellationToken,
    /// Optional environment-variable key override (`CLAW_CONNECTORS_KEY`).
    pub env_key: Option<Secret>,
    /// Live host `files.readDirs` supplier (first entry is the Downloads folder for `FILE_READS`).
    pub read_dirs: ReadDirsFn,
}

impl Deps {
    /// Reads `CLAW_CONNECTORS_KEY` from the process environment (trimmed, non-empty).
    #[must_use]
    pub fn env_key_from_process() -> Option<Secret> {
        std::env::var(KEY_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(Secret::new)
    }

    /// Builds a [`ReadDirsFn`] pinned to a fixed list of directories.
    #[must_use]
    pub fn static_read_dirs(dirs: Vec<PathBuf>) -> ReadDirsFn {
        Arc::new(move || dirs.clone())
    }
}

impl fmt::Debug for Deps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deps")
            .field("data_dir", &self.data_dir)
            .field("rules", &self.rules)
            .field("waits", &self.waits)
            .field("env_key", &self.env_key)
            .finish_non_exhaustive()
    }
}

/// Controls how [`Connectors::overview_with_freshness`] and
/// [`Connectors::catalog_with_freshness`] refresh cached provider state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewFreshness {
    /// Background / idle poll: warms cold caches once, then reuses cached
    /// provider accounts and catalog without triggering periodic provider traffic.
    Idle,
    /// Foreground Connectors page view (mount / focus): honors the 30-second
    /// `account_list_ttl` on overview, the 6-hour `catalog_ttl` on catalog, and
    /// re-probes `Unreachable` once cooldown has elapsed.
    Foreground,
    /// Explicit manual retry ("Try again"): forces a fresh provider check even when
    /// caches are warm or cooldown is active.
    Retry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverviewFetch {
    LocalOnly,
    Provider(OverviewFreshness),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogRefreshMode {
    Overview {
        freshness: OverviewFreshness,
        initial_setup: SetupStatus,
    },
    Catalog(OverviewFreshness),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogHealth {
    Healthy,
    /// A warm `/catalog` refresh failed while `catalog_cache` was already populated.
    /// Overview stays usable from the warm cache while `/catalog` reports `unreachable`
    /// and honors cooldown until a full catalog fetch succeeds.
    WarmRefreshFailed {
        since: Instant,
    },
    /// The catalog is unavailable for both overview and `/catalog` (cold failure or
    /// overview-triggered failure).
    Unavailable {
        since: Instant,
    },
}

impl CatalogHealth {
    fn is_failed(self) -> bool {
        !matches!(self, Self::Healthy)
    }

    fn blocks_overview(self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }

    fn failed_since(self) -> Option<Instant> {
        match self {
            Self::Healthy => None,
            Self::WarmRefreshFailed { since } | Self::Unavailable { since } => Some(since),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogFailureScope {
    Overview,
    CatalogRoute,
}

enum FullCatalogFetch {
    Fetched(Vec<ConnectorInfo>),
    KeyRejected,
    Unreachable,
}

struct RuntimeState {
    provider_user_id: String,
    provider: Option<BuiltProvider>,
    setup: SetupStatus,
    key_source: KeySource,
    account_list_cache: Option<(Vec<ProviderAccount>, Instant)>,
    accounts_unreachable_at: Option<Instant>,
    catalog_cache: Option<(Vec<ConnectorInfo>, Instant)>,
    /// Last complete catalog snapshot observed while `setup == SetupStatus::Ready`.
    /// Served by `/api/v1/connectors/catalog` whenever `catalog_setup() != SetupStatus::Ready`
    /// so partial outages neither fabricate a ready list nor overwrite the prior one.
    last_ready_catalog: Option<Vec<ConnectorInfo>>,
    catalog_by_id: HashMap<String, ConnectorInfo>,
    catalog_health: CatalogHealth,
    action_cache: HashMap<String, (ActionSpec, Instant)>,
}

impl RuntimeState {
    fn is_active_provider(&self, provider: &Arc<dyn Provider>) -> bool {
        self.provider
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.provider, provider))
    }

    fn accounts_failed(&self) -> bool {
        self.accounts_unreachable_at.is_some()
    }

    fn catalog_setup(&self) -> SetupStatus {
        match self.setup {
            SetupStatus::NotSetUp | SetupStatus::KeyRejected | SetupStatus::Unreachable => {
                self.setup
            }
            SetupStatus::Ready if self.catalog_health.is_failed() => SetupStatus::Unreachable,
            SetupStatus::Ready => SetupStatus::Ready,
        }
    }

    fn sync_overview_reachability(&mut self) {
        if self.setup == SetupStatus::KeyRejected || self.setup == SetupStatus::NotSetUp {
            return;
        }
        if self.accounts_failed() || self.catalog_health.blocks_overview() {
            self.setup = SetupStatus::Unreachable;
        } else {
            self.setup = SetupStatus::Ready;
            if !self.catalog_health.is_failed()
                && let Some((ref list, _)) = self.catalog_cache
            {
                self.last_ready_catalog = Some(list.clone());
            }
        }
    }
}

type PendingDropSettles = Arc<StdMutex<HashMap<String, Vec<watch::Receiver<bool>>>>>;

struct Inner {
    db: ConnectorsDb,
    key_store: KeyStore,
    tabs: Arc<dyn PersonTabs>,
    billing: Billing,
    rules: PlanRules,
    waits: Waits,
    provider_factory: ProviderFactory,
    env_key: Option<Secret>,
    read_dirs: ReadDirsFn,
    state: Mutex<RuntimeState>,
    requests: Mutex<RequestRegistry>,
    /// Serializes authorizing poll / timeout-rescue passes without blocking `cancel()`.
    authorize_poll_lock: Mutex<()>,
    /// Serializes full-catalog fetches so concurrent cold overview and catalog reads share one walk.
    catalog_fetch_lock: Mutex<()>,
    /// Shared lock around provider pin preparation: normal calls take a read lock, while
    /// post-sign-in / `check_address` reads hold the write lock across `prepare` and `run`
    /// so no concurrent call can drop an unrecorded account from pins mid-read.
    pub(crate) prepare_lock: RwLock<()>,
    configured_tx: watch::Sender<bool>,
    /// Monotonically bumped whenever a connect request opens, changes, or ends, ticking
    /// `/api/v1/help/events` without requiring polling.
    request_changes_tx: watch::Sender<u64>,
    /// True while a connect request is open so key mutations refuse cleanly.
    request_open: AtomicBool,
    /// True while the background `removing`-row retry task is running.
    remove_retry_running: AtomicBool,
    /// Tracks synchronous drop-guard settles so a subsequent `call` awaits settlement of a
    /// just-dropped future before reading SQLite, avoiding any race against `InFlight`.
    pending_drop_settles: PendingDropSettles,
    /// Child cancellation token aborted when the last `Connectors` clone drops.
    purge_cancel: CancellationToken,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.purge_cancel.cancel();
    }
}

/// Deep connectors service. Cheap to clone (`Arc` internally).
#[derive(Clone)]
pub struct Connectors {
    inner: Arc<Inner>,
}

impl fmt::Debug for Connectors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connectors")
            .field("configured", &self.configured())
            .field("rules", &self.inner.rules)
            .field("waits", &self.inner.waits)
            .finish()
    }
}

impl Connectors {
    /// Creates the service, loading any saved credentials from `<data_dir>/connectors.json`,
    /// applying any `CLAW_CONNECTORS_KEY` override, and starting the 24-hour ledger purge timer.
    #[must_use]
    pub fn new(deps: Deps) -> Self {
        let db = ConnectorsDb::new(deps.db);
        let key_store = KeyStore::new(deps.data_dir);
        let stored = key_store.load_sync();
        let env_key = deps
            .env_key
            .filter(|secret| !secret.expose().trim().is_empty());

        let (provider_user_id, saved_key) = match stored {
            Some(creds) => (creds.provider_user_id, creds.api_key),
            None => (format!("usr_{}", Uuid::new_v4().simple()), None),
        };

        let (active_key, key_source) = if let Some(ref key) = env_key {
            (Some(key), KeySource::Environment)
        } else if let Some(ref key) = saved_key {
            (Some(key), KeySource::Page)
        } else {
            (None, KeySource::None)
        };

        let (provider, setup, configured) = match active_key {
            Some(key) => match (deps.provider_factory)(key, &provider_user_id) {
                Some(built) => (Some(built), SetupStatus::Ready, true),
                None => (None, SetupStatus::NotSetUp, false),
            },
            None => (None, SetupStatus::NotSetUp, false),
        };

        let (configured_tx, _) = watch::channel(configured);
        let (request_changes_tx, _) = watch::channel(0u64);
        let purge_cancel = deps.cancel.child_token();

        let inner = Arc::new(Inner {
            db: db.clone(),
            key_store,
            tabs: deps.tabs,
            billing: deps.billing,
            rules: deps.rules,
            waits: deps.waits.clone(),
            provider_factory: deps.provider_factory,
            env_key,
            read_dirs: deps.read_dirs,
            state: Mutex::new(RuntimeState {
                provider_user_id,
                provider,
                setup,
                key_source,
                account_list_cache: None,
                accounts_unreachable_at: None,
                catalog_cache: None,
                last_ready_catalog: None,
                catalog_by_id: HashMap::new(),
                catalog_health: CatalogHealth::Healthy,
                action_cache: HashMap::new(),
            }),
            requests: Mutex::new(RequestRegistry::default()),
            authorize_poll_lock: Mutex::new(()),
            catalog_fetch_lock: Mutex::new(()),
            prepare_lock: RwLock::new(()),
            configured_tx,
            request_changes_tx,
            request_open: AtomicBool::new(false),
            remove_retry_running: AtomicBool::new(false),
            pending_drop_settles: Arc::new(StdMutex::new(HashMap::new())),
            purge_cancel: purge_cancel.clone(),
        });

        // Start the background 24-hour ledger purge timer when running inside Tokio.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let retention_ms = duration_to_ms(deps.waits.ledger_retention);
            let stale_ms = duration_to_ms(deps.waits.sending_stale);
            let interval = deps.waits.ledger_purge_interval;
            handle.spawn(async move {
                loop {
                    tokio::select! {
                        () = purge_cancel.cancelled() => break,
                        () = tokio::time::sleep(interval) => {
                            let now = now_epoch_ms();
                            let cutoff = now.saturating_sub(retention_ms);
                            let stale_cutoff = now.saturating_sub(stale_ms);
                            if let Err(err) = db.purge_expired_writes(cutoff, stale_cutoff).await {
                                tracing::warn!(error = %err, "failed to purge expired connector writes");
                            }
                        }
                    }
                }
            });
        }

        Self { inner }
    }

    /// True while a provider key is active and an adapter was constructed for it.
    #[must_use]
    pub fn configured(&self) -> bool {
        *self.inner.configured_tx.borrow()
    }

    /// Watch channel that flips whenever a key is saved or removed, driving `Gate::Connectors`
    /// tool-list re-emission in the MCP server.
    #[must_use]
    pub fn watch_configured(&self) -> watch::Receiver<bool> {
        self.inner.configured_tx.subscribe()
    }

    /// Per-call wait chunk used by `neo.connectAccount` before returning `waiting` (75 s by default).
    #[must_use]
    pub fn connect_wait_chunk(&self) -> Duration {
        self.inner.waits.connect_wait_chunk
    }

    /// Resolves a connector's canonical slug and display name from local catalog metadata or
    /// the featured connector list without issuing any provider request. Returns `None` for
    /// unknown strings so untrusted script input is never echoed into audit rows.
    pub async fn connector_display_name(&self, connector: &str) -> Option<(String, String)> {
        let key = connector.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        {
            let state = self.inner.state.lock().await;
            if let Some(info) = state.catalog_by_id.get(&key) {
                return Some((info.id.clone(), info.name.clone()));
            }
        }
        reviewed::featured_connector_name(&key).map(|name| (key, name.to_string()))
    }

    /// Watch channel whose counter increments whenever a connect request opens, changes, or ends.
    /// Consumed by `/api/v1/help/events` so cockpit alerts wake up immediately without waiting
    /// for periodic polling.
    #[must_use]
    pub fn subscribe_requests(&self) -> watch::Receiver<u64> {
        self.inner.request_changes_tx.subscribe()
    }

    pub(super) fn announce_request_change(&self) {
        self.inner
            .request_changes_tx
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Current setup status (`Ready`, `NotSetUp`, `KeyRejected`, or `Unreachable`).
    pub async fn setup_status(&self) -> SetupStatus {
        self.inner.state.lock().await.setup
    }

    /// Where the active key came from (`Page`, `Environment`, or `None`).
    pub async fn key_source(&self) -> KeySource {
        self.inner.state.lock().await.key_source
    }

    /// Returns this computer's persistent provider user id (never exposed to scripts).
    pub async fn provider_user_id(&self) -> String {
        self.inner.state.lock().await.provider_user_id.clone()
    }

    /// Evaluates a plan ask against [`PlanRules`] via `Billing::has_feature(ULTRAFAST_FEATURE)`,
    /// without reading or changing any account row (design 7.7).
    pub async fn check_plan(&self, ask: PlanAsk) -> Result<(), ConnectorError> {
        let has_ultrafast = self.inner.billing.has_feature(ULTRAFAST_FEATURE).await;
        plan::allows(&self.inner.rules, has_ultrafast, ask).map_err(|refusal| {
            ConnectorError::refused(Refusal::PlanRequired(refusal), refusal.message())
        })
    }

    /// Verifies `key` with one project-level `accounts()` request and persists it to
    /// `connectors.json` (mode 0600) beside the random provider user id (design 7.6).
    ///
    /// A rejected key or unreachable provider keeps nothing. If local active accounts exist
    /// and the new key's account list contains none of them, reports
    /// [`Refusal::DifferentProject`] with the account count and keeps nothing unless
    /// `replace_project` is true.
    pub async fn set_key(
        &self,
        key: Secret,
        replace_project: bool,
    ) -> Result<Overview, ConnectorError> {
        self.reap_expired_request_if_due().await;
        if self.inner.request_open.load(Ordering::Acquire) {
            return Err(ConnectorError::refused(
                Refusal::RequestOpen,
                "Finish or cancel the open connect request before changing the key.",
            ));
        }
        if key.expose().trim().is_empty() {
            return Err(ConnectorError::refused(
                Refusal::KeyRejected,
                "Paste a valid provider key.",
            ));
        }

        let provider_user_id = self.inner.state.lock().await.provider_user_id.clone();
        let Some(candidate) = (self.inner.provider_factory)(&key, &provider_user_id) else {
            return Err(ConnectorError::refused(
                Refusal::ProviderUnreachable,
                "No connector provider is available for this build.",
            ));
        };

        let fresh_accounts = match candidate.provider.accounts().await {
            Ok(list) => list,
            Err(ProviderError::Unauthorized) => {
                return Err(ConnectorError::refused(
                    Refusal::KeyRejected,
                    "The provider rejected this key.",
                ));
            }
            Err(_) => {
                return Err(ConnectorError::refused(
                    Refusal::ProviderUnreachable,
                    "Could not reach the provider to check this key.",
                ));
            }
        };

        // Check whether this working key belongs to a different project while accounts exist.
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        if !active_rows.is_empty() && !replace_project {
            let matches_any = active_rows.iter().any(|row| {
                fresh_accounts
                    .iter()
                    .any(|acc| acc.id.as_str() == row.provider_account_id)
            });
            if !matches_any {
                return Err(ConnectorError::refused(
                    Refusal::DifferentProject {
                        account_count: active_rows.len(),
                    },
                    format!(
                        "This key belongs to a different project; {} connected account(s) would become expired.",
                        active_rows.len()
                    ),
                ));
            }
        }

        // Persist privately (mode 0600) and switch the active adapter.
        self.inner
            .key_store
            .save(&provider_user_id, Some(&key))
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;

        {
            let mut state = self.inner.state.lock().await;
            state.catalog_cache = None;
            state.last_ready_catalog = None;
            state.catalog_by_id.clear();
            state.accounts_unreachable_at = None;
            state.catalog_health = CatalogHealth::Healthy;
            state.action_cache.clear();
            if let Some(ref env_key) = self.inner.env_key {
                // `CLAW_CONNECTORS_KEY` overrides the saved file while still persisting the file key.
                let rebuilt = (self.inner.provider_factory)(env_key, &state.provider_user_id);
                let is_configured = rebuilt.is_some();
                state.provider = rebuilt;
                state.key_source = KeySource::Environment;
                state.setup = if is_configured {
                    SetupStatus::Ready
                } else {
                    SetupStatus::NotSetUp
                };
                state.account_list_cache = None;
                let _ = self.inner.configured_tx.send_replace(is_configured);
            } else {
                state.provider = Some(candidate);
                state.setup = SetupStatus::Ready;
                state.key_source = KeySource::Page;
                state.account_list_cache = Some((fresh_accounts, Instant::now()));
                let _ = self.inner.configured_tx.send_replace(true);
            }
        }

        self.overview(None).await
    }

    /// Removes the saved key from `connectors.json` while keeping the random provider user id.
    /// Reverts `configured()` to false unless `CLAW_CONNECTORS_KEY` overrides the file.
    pub async fn forget_key(&self) -> Result<Overview, ConnectorError> {
        self.reap_expired_request_if_due().await;
        if self.inner.request_open.load(Ordering::Acquire) {
            return Err(ConnectorError::refused(
                Refusal::RequestOpen,
                "Finish or cancel the open connect request before removing the key.",
            ));
        }

        let provider_user_id = self.inner.state.lock().await.provider_user_id.clone();
        if self.inner.key_store.file_path().exists() {
            self.inner
                .key_store
                .save(&provider_user_id, None)
                .await
                .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        }

        {
            let mut state = self.inner.state.lock().await;
            state.account_list_cache = None;
            state.catalog_cache = None;
            state.last_ready_catalog = None;
            state.catalog_by_id.clear();
            state.accounts_unreachable_at = None;
            state.catalog_health = CatalogHealth::Healthy;
            state.action_cache.clear();

            if let Some(ref env_key) = self.inner.env_key {
                let rebuilt = (self.inner.provider_factory)(env_key, &state.provider_user_id);
                let is_configured = rebuilt.is_some();
                state.provider = rebuilt;
                state.key_source = KeySource::Environment;
                state.setup = if is_configured {
                    SetupStatus::Ready
                } else {
                    SetupStatus::NotSetUp
                };
                let _ = self.inner.configured_tx.send_replace(is_configured);
            } else {
                state.provider = None;
                state.key_source = KeySource::None;
                state.setup = SetupStatus::NotSetUp;
                let _ = self.inner.configured_tx.send_replace(false);
            }
        }

        self.overview(None).await
    }

    /// Searches actions (when `ask.query` is non-empty) and always returns this person's full
    /// active account list (design 4).
    ///
    /// Listing accounts (`query` omitted/empty) is never plan-gated (design 7.7).
    pub async fn search(&self, ask: Search) -> Result<Found, ConnectorError> {
        // Refuse without touching the database when no key is saved.
        let provider = self.active_provider().await?;

        let query = ask
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());

        // Plan check runs first for action search, touching no account row.
        if query.is_some() {
            self.check_plan(PlanAsk::UseConnectors).await?;
        }

        let provider_accounts = self.fetch_provider_accounts(&provider, false).await?;
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        let accounts = build_account_summaries(&active_rows, &provider_accounts, None);

        let actions = if let Some(q) = query {
            let limit = if ask.limit == 0 {
                DEFAULT_SEARCH_LIMIT
            } else {
                ask.limit.min(MAX_SEARCH_LIMIT)
            };
            let specs = match provider.search(q, ask.connector.as_deref(), limit).await {
                Ok(specs) => specs,
                Err(ProviderError::Unauthorized) => {
                    return Err(self.decide_non_run_401(&provider, "search").await);
                }
                Err(err) => {
                    return Err(ConnectorError::refused(
                        Refusal::PrepareFailed,
                        bounded_error_message(&format!("connector search failed: {err}")),
                    ));
                }
            };

            let now = Instant::now();
            let mut summaries = Vec::with_capacity(specs.len());
            {
                let mut state = self.inner.state.lock().await;
                for spec in specs {
                    if reviewed::is_meta_action(&spec.action) {
                        continue;
                    }
                    let class = reviewed::classify_action(&spec.action, &spec.hints);
                    let sanitized_schema = Inert::new(spec.input_schema.clone()).into_value();
                    let summary = ActionSummary {
                        action: spec.action.clone(),
                        connector: spec.connector.clone(),
                        title: spec.title.clone(),
                        summary: spec.summary.clone(),
                        effect: class.effect(),
                        input: sanitized_schema,
                    };
                    state
                        .action_cache
                        .insert(spec.action.to_ascii_uppercase(), (spec, now));
                    summaries.push(summary);
                    if summaries.len() >= usize::from(limit) {
                        break;
                    }
                }
            }
            summaries
        } else {
            Vec::new()
        };

        Ok(Found { actions, accounts })
    }

    /// Updates a local account's standing access (`read` or `read_and_change`).
    ///
    /// Enforces isolation invariant 1: only honours a local row whose provider account is
    /// present in this person's fresh provider account list.
    pub async fn set_access(
        &self,
        account: &AccountId,
        access: Access,
    ) -> Result<Overview, ConnectorError> {
        let provider = self.active_provider().await?;
        let Some(row) = self
            .inner
            .db
            .find_account_by_id(account.as_str())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account not found.",
            ));
        };
        if row.state != AccountRowState::Active {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account is being removed.",
            ));
        }

        // Verify ownership against this person's fresh provider account list so a foreign
        // provider account id planted in a local row can never be mutated.
        let provider_accounts = self.fetch_provider_accounts(&provider, true).await?;
        let owned = provider_accounts
            .iter()
            .any(|acc| acc.id.as_str() == row.provider_account_id);
        if !owned {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account does not belong to this user.",
            ));
        }

        let updated = self
            .inner
            .db
            .set_access(account.as_str(), access.into())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        if !updated {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account not found.",
            ));
        }
        self.overview_cached().await
    }

    /// Renames a local account row without making any provider request (design 6 & 7.5).
    ///
    /// Enforces the label rule, uniqueness among active rows of the same connector, and
    /// refuses any label currently reserved by an open connect request.
    pub async fn rename(
        &self,
        account: &AccountId,
        label: &str,
    ) -> Result<Overview, ConnectorError> {
        let _built = self.active_built_provider().await?;
        self.reap_expired_request_if_due().await;

        let new_label = label.trim();
        if let Err(msg) = validate::validate_label(new_label) {
            return Err(ConnectorError::refused(Refusal::InvalidLabel, msg));
        }

        let Some(row) = self
            .inner
            .db
            .find_account_by_id(account.as_str())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account not found.",
            ));
        };
        if row.state != AccountRowState::Active {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account is being removed.",
            ));
        }

        // Nothing shifts under an open request: its connector and label count as taken.
        {
            let reg = self.inner.requests.lock().await;
            if let Some(ref open) = reg.open {
                if open.connector.eq_ignore_ascii_case(&row.connector)
                    && open.label == new_label
                    && open.reconnect_account_id.as_ref() != Some(account)
                {
                    return Err(ConnectorError::refused(
                        Refusal::LabelTaken,
                        format!(
                            "A connect request is already opening '{new_label}' for {}.",
                            row.connector
                        ),
                    ));
                }
                if open.reconnect_account_id.as_ref() == Some(account) && row.label != new_label {
                    return Err(ConnectorError::refused(
                        Refusal::RequestOpen,
                        "Finish or cancel the open reconnect before renaming this account.",
                    ));
                }
            }
        }

        if row.label != new_label {
            match self
                .inner
                .db
                .rename_account(account.as_str(), new_label)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    return Err(ConnectorError::refused(
                        Refusal::AccountNotFound,
                        "Account not found.",
                    ));
                }
                Err(AccountDbError::DuplicateLabel) => {
                    return Err(ConnectorError::refused(
                        Refusal::LabelTaken,
                        format!(
                            "An account labelled '{new_label}' already exists for {}.",
                            row.connector
                        ),
                    ));
                }
                Err(err) => {
                    return Err(ConnectorError::refused(
                        Refusal::PrepareFailed,
                        err.to_string(),
                    ));
                }
            }
        }

        self.overview_cached().await
    }

    /// Performs one explicit identity read (`IDENTITY_READS`) to confirm an account's real
    /// address from the app itself (design 7.5).
    pub async fn check_address(&self, account: &AccountId) -> Result<Overview, ConnectorError> {
        let provider = self.active_provider().await?;
        self.reap_expired_request_if_due().await;

        let Some(row) = self
            .inner
            .db
            .find_account_by_id(account.as_str())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account not found.",
            ));
        };
        if row.state != AccountRowState::Active {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account is being removed.",
            ));
        }

        let provider_accounts = self.fetch_provider_accounts(&provider, true).await?;
        let Some(provider_account) = provider_accounts
            .iter()
            .find(|acc| acc.id.as_str() == row.provider_account_id)
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account does not belong to this user.",
            ));
        };

        if effective_row_status(&row, &provider_accounts) == AccountStatus::Connected {
            let target_provider_id = ProviderAccountId::new(row.provider_account_id.clone());
            if let Some(confirmed) = self
                .read_confirmed_address(
                    &provider,
                    &row.connector,
                    &target_provider_id,
                    &provider_accounts,
                )
                .await
            {
                let _ = self
                    .inner
                    .db
                    .update_account_address(account.as_str(), Some(&confirmed), true)
                    .await;
            } else if !row.address_confirmed
                && let Some(display_addr) = provider_account
                    .display
                    .as_deref()
                    .and_then(requests::parse_address_shaped)
            {
                let _ = self
                    .inner
                    .db
                    .update_account_address(account.as_str(), Some(&display_addr), false)
                    .await;
            }
        }

        self.overview_cached().await
    }

    /// Disconnects a local account through the `removing` state (design 7.5).
    ///
    /// Never plan-gated. Marks the row `removing` (and therefore unusable, freeing its label)
    /// BEFORE asking the provider to delete it. The row and its change-ledger rows are dropped
    /// only once the provider's list no longer contains it; failed deletes keep the row in
    /// `removing` and retry in the background without ever restoring it as active.
    pub async fn disconnect(&self, account: &AccountId) -> Result<Overview, ConnectorError> {
        let provider = self.active_provider().await?;
        self.reap_expired_request_if_due().await;

        let Some(row) = self
            .inner
            .db
            .find_account_by_id(account.as_str())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account not found.",
            ));
        };

        // Mark `removing` first so calls refuse it and its label is free BEFORE any provider I/O.
        if row.state != AccountRowState::Removing {
            self.inner
                .db
                .set_account_state(&row.id, AccountRowState::Removing)
                .await
                .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        }

        // If an open reconnect request targeted this account, cancel it cleanly.
        let matching_req_id = {
            let reg = self.inner.requests.lock().await;
            reg.open
                .as_ref()
                .filter(|open| open.reconnect_account_id.as_ref() == Some(account))
                .map(|open| open.id.clone())
        };
        if let Some(req_id) = matching_req_id {
            let _ = self.cancel(&req_id).await;
        }

        if !self.try_finish_removing_row(&provider, &row).await {
            self.ensure_remove_retry_running();
        }

        self.overview_cached().await
    }

    /// Builds the canonical [`Overview`] rendered by the Connectors page (design section 9).
    ///
    /// Idle cockpit/alert polling (`query == None`) reuses cached catalog and provider accounts
    /// without re-querying the provider each time the 30 s `account_list_ttl` elapses.
    pub async fn overview(&self, query: Option<&str>) -> Result<Overview, ConnectorError> {
        self.overview_with_freshness(query, OverviewFreshness::Idle)
            .await
    }

    /// Builds the canonical [`Overview`] with an explicit [`OverviewFreshness`] policy so
    /// foreground views honor the 30-second account cache TTL and manual retries recheck
    /// the provider while background attention polls stay local.
    pub async fn overview_with_freshness(
        &self,
        query: Option<&str>,
        freshness: OverviewFreshness,
    ) -> Result<Overview, ConnectorError> {
        self.build_overview(query, OverviewFetch::Provider(freshness))
            .await
    }

    /// Builds [`Overview`] strictly from local SQLite and already-cached provider metadata,
    /// recording zero provider requests (used by local-only operations like `rename`).
    pub(super) async fn overview_cached(&self) -> Result<Overview, ConnectorError> {
        self.build_overview(None, OverviewFetch::LocalOnly).await
    }

    /// Builds the full [`Catalog`] of provider apps with managed sign-in from cached state,
    /// fetching once when cold.
    pub async fn catalog(&self) -> Catalog {
        self.catalog_with_freshness(OverviewFreshness::Idle).await
    }

    /// Builds the full [`Catalog`] honoring [`OverviewFreshness`] cache rules:
    /// idle reads fetch once when cold, foreground reads refresh after `catalog_ttl` (6 hours)
    /// or after an earlier catalog failure once cooldown elapses, and manual retries force one
    /// provider read.
    pub async fn catalog_with_freshness(&self, freshness: OverviewFreshness) -> Catalog {
        let has_ultrafast = self.inner.billing.has_feature(ULTRAFAST_FEATURE).await;
        let connect = compute_catalog_connect_policy(&self.inner.rules, has_ultrafast);

        let built_opt = self.inner.state.lock().await.provider.clone();
        let Some(built) = built_opt else {
            return ConnectorsCatalog::new(WireSetupState::NotSetUp, connect, Vec::new());
        };

        let _ = self
            .ensure_full_catalog(&built.provider, CatalogRefreshMode::Catalog(freshness))
            .await;

        let (effective_setup, cached_items) = {
            let state = self.inner.state.lock().await;
            if state.provider.is_none() {
                (SetupStatus::NotSetUp, Vec::new())
            } else {
                let effective = state.catalog_setup();
                let items = if effective == SetupStatus::Ready {
                    state
                        .catalog_cache
                        .as_ref()
                        .map(|(list, _)| list.clone())
                        .unwrap_or_default()
                } else {
                    state.last_ready_catalog.clone().unwrap_or_default()
                };
                (effective, items)
            }
        };

        let apps = order_catalog_apps(&cached_items);
        ConnectorsCatalog::new(to_wire_setup(effective_setup), connect, apps)
    }

    fn is_accounts_in_cooldown(&self, state: &RuntimeState) -> bool {
        state
            .accounts_unreachable_at
            .is_some_and(|at| at.elapsed() < self.inner.waits.overview_unreachable_cooldown)
    }

    fn is_catalog_in_cooldown(&self, state: &RuntimeState) -> bool {
        state
            .catalog_health
            .failed_since()
            .is_some_and(|at| at.elapsed() < self.inner.waits.overview_unreachable_cooldown)
    }

    /// Coalesces concurrent full-catalog fetches behind `catalog_fetch_lock`, re-checking
    /// live cache state after acquiring the lock so simultaneous cold `overview` and
    /// `catalog` reads share a single provider walk.
    async fn ensure_full_catalog(
        &self,
        provider: &Arc<dyn Provider>,
        mode: CatalogRefreshMode,
    ) -> Option<FullCatalogFetch> {
        let _fetch_guard = self.inner.catalog_fetch_lock.lock().await;
        let should_fetch = {
            let state = self.inner.state.lock().await;
            if !state.is_active_provider(provider) || state.setup == SetupStatus::KeyRejected {
                false
            } else {
                let has_cache = state.catalog_cache.is_some();
                let catalog_fresh = state
                    .catalog_cache
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() < self.inner.waits.catalog_ttl);
                let catalog_in_cooldown = self.is_catalog_in_cooldown(&state);
                match mode {
                    CatalogRefreshMode::Overview {
                        freshness,
                        initial_setup,
                    } => match freshness {
                        OverviewFreshness::Idle => !has_cache && !catalog_in_cooldown,
                        OverviewFreshness::Foreground => {
                            (!has_cache || state.catalog_health.blocks_overview())
                                && !catalog_in_cooldown
                        }
                        OverviewFreshness::Retry => {
                            !has_cache
                                || state.catalog_health.blocks_overview()
                                || initial_setup == SetupStatus::Unreachable
                        }
                    },
                    CatalogRefreshMode::Catalog(freshness) => match freshness {
                        OverviewFreshness::Idle => !has_cache && !catalog_in_cooldown,
                        OverviewFreshness::Foreground => {
                            (!catalog_fresh || state.catalog_health.is_failed())
                                && !catalog_in_cooldown
                        }
                        OverviewFreshness::Retry => true,
                    },
                }
            }
        };
        if !should_fetch {
            return None;
        }
        let failure_scope = match mode {
            CatalogRefreshMode::Overview { .. } => CatalogFailureScope::Overview,
            CatalogRefreshMode::Catalog(_) => CatalogFailureScope::CatalogRoute,
        };
        Some(self.fetch_full_catalog(provider, failure_scope).await)
    }

    /// Fetches the provider's complete catalog, updating `catalog_cache` on success and routing
    /// `401` through [`Self::decide_non_run_401`] so overview and catalog share one policy.
    async fn fetch_full_catalog(
        &self,
        provider: &Arc<dyn Provider>,
        failure_scope: CatalogFailureScope,
    ) -> FullCatalogFetch {
        match provider.catalog(None).await {
            Ok(items) => {
                self.merge_catalog_items(provider, &items, true).await;
                FullCatalogFetch::Fetched(items)
            }
            Err(ProviderError::Unauthorized) => {
                let decided = self.decide_non_run_401(provider, "catalog").await;
                if matches!(
                    decided,
                    ConnectorError::Refused {
                        kind: Refusal::KeyRejected,
                        ..
                    }
                ) {
                    FullCatalogFetch::KeyRejected
                } else {
                    self.mark_catalog_unreachable(provider, failure_scope).await;
                    FullCatalogFetch::Unreachable
                }
            }
            Err(_) => {
                self.mark_catalog_unreachable(provider, failure_scope).await;
                FullCatalogFetch::Unreachable
            }
        }
    }

    async fn build_overview(
        &self,
        query: Option<&str>,
        fetch: OverviewFetch,
    ) -> Result<Overview, ConnectorError> {
        self.reap_expired_request_if_due().await;

        let (
            built_opt,
            initial_setup,
            key_source,
            cached_accounts,
            mut accounts_failed,
            has_catalog_cache,
            overview_catalog_failed,
            mut catalog_by_id,
            accounts_in_cooldown,
        ) = {
            let state = self.inner.state.lock().await;
            let accounts_cooldown = self.is_accounts_in_cooldown(&state);
            (
                state.provider.clone(),
                state.setup,
                state.key_source,
                state.account_list_cache.clone(),
                state.accounts_failed(),
                state.catalog_cache.is_some(),
                state.catalog_health.blocks_overview(),
                state.catalog_by_id.clone(),
                accounts_cooldown,
            )
        };

        let Some(built) = built_opt else {
            return Ok(ConnectorsOverview::new(
                WireSetupState::NotSetUp,
                to_wire_key_source(key_source),
                COMPOSIO_PROVIDER_NAME.to_string(),
                i32::try_from(ACCOUNT_LIMIT).unwrap_or(5),
                Vec::new(),
                None,
                None,
            ));
        };

        let all_rows = self
            .inner
            .db
            .list_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;

        if all_rows
            .iter()
            .any(|r| r.state == AccountRowState::Removing)
        {
            self.ensure_remove_retry_running();
        }

        let (request_view, ended_view) = {
            let mut reg = self.inner.requests.lock().await;
            if reg.prune_ended(self.inner.waits.ended_retention) {
                self.announce_request_change();
            }
            (
                reg.open.as_ref().map(OpenRequest::to_view),
                reg.ended.as_ref().map(requests::RememberedEnded::to_wire),
            )
        };

        let trimmed_query = query.map(str::trim).filter(|q| !q.is_empty());
        let mut effective_setup = initial_setup;
        let allow_provider_fetch = !matches!(fetch, OverviewFetch::LocalOnly);

        let accounts_fresh = cached_accounts
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() < self.inner.waits.account_list_ttl);
        let cached_account_list = cached_accounts.map(|(list, _)| list);

        let should_fetch_accounts = match fetch {
            OverviewFetch::LocalOnly => false,
            OverviewFetch::Provider(_) if effective_setup == SetupStatus::KeyRejected => false,
            OverviewFetch::Provider(OverviewFreshness::Idle) => {
                cached_account_list.is_none() && (!accounts_in_cooldown || trimmed_query.is_some())
            }
            OverviewFetch::Provider(OverviewFreshness::Foreground) => {
                if accounts_failed {
                    !accounts_in_cooldown || trimmed_query.is_some()
                } else {
                    !accounts_fresh
                }
            }
            OverviewFetch::Provider(OverviewFreshness::Retry) => true,
        };

        // 1. Account list: idle polls stay local after warm-up; foreground reads honor the
        //    30-second `account_list_ttl` and re-probe after cooldown; manual retries always recheck.
        let (provider_accounts, provider_accounts_known) =
            if effective_setup == SetupStatus::KeyRejected {
                (Vec::new(), false)
            } else if should_fetch_accounts {
                match self.fetch_provider_accounts(&built.provider, true).await {
                    Ok(list) => {
                        accounts_failed = false;
                        if !overview_catalog_failed {
                            effective_setup = SetupStatus::Ready;
                        }
                        (list, true)
                    }
                    Err(ConnectorError::Refused {
                        kind: Refusal::KeyRejected,
                        ..
                    }) => {
                        accounts_failed = false;
                        effective_setup = SetupStatus::KeyRejected;
                        (Vec::new(), false)
                    }
                    Err(_) => {
                        accounts_failed = true;
                        self.mark_accounts_unreachable(&built.provider).await;
                        effective_setup = SetupStatus::Unreachable;
                        match cached_account_list {
                            Some(cached) => (cached, true),
                            None => (Vec::new(), false),
                        }
                    }
                }
            } else if let Some(cached) = cached_account_list {
                (cached, true)
            } else {
                (Vec::new(), false)
            };

        // 2. Catalog: cache full catalog once for idle reads; search provider on query; recheck
        //    the catalog on foreground/manual retry whenever it is cold or previously failed.
        let mut query_matches: Option<Vec<ConnectorInfo>> = None;
        if let Some(q) = trimmed_query {
            if allow_provider_fetch && effective_setup != SetupStatus::KeyRejected {
                match built.provider.catalog(Some(q)).await {
                    Ok(items) => {
                        self.merge_catalog_items(&built.provider, &items, false)
                            .await;
                        for item in &items {
                            catalog_by_id.insert(item.id.to_ascii_lowercase(), item.clone());
                        }
                        if effective_setup == SetupStatus::Unreachable && !accounts_failed {
                            effective_setup = SetupStatus::Ready;
                        }
                        query_matches = Some(items);
                    }
                    Err(ProviderError::Unauthorized) => {
                        let decided = self.decide_non_run_401(&built.provider, "catalog").await;
                        if matches!(
                            decided,
                            ConnectorError::Refused {
                                kind: Refusal::KeyRejected,
                                ..
                            }
                        ) {
                            effective_setup = SetupStatus::KeyRejected;
                        } else {
                            self.mark_catalog_unreachable(
                                &built.provider,
                                CatalogFailureScope::Overview,
                            )
                            .await;
                            effective_setup = SetupStatus::Unreachable;
                        }
                        query_matches = Some(Vec::new());
                    }
                    Err(_) => {
                        // An isolated search failure on an already-ready page must not poison the
                        // foreground overview into a permanent `unreachable` state that hides the
                        // search box; report `unreachable` on this search reply alone so the search
                        // remains retryable.
                        if !(initial_setup == SetupStatus::Ready
                            && !accounts_failed
                            && has_catalog_cache
                            && provider_accounts_known)
                        {
                            self.mark_catalog_unreachable(
                                &built.provider,
                                CatalogFailureScope::Overview,
                            )
                            .await;
                        }
                        effective_setup = SetupStatus::Unreachable;
                        let needle = q.to_ascii_lowercase();
                        let fallback: Vec<ConnectorInfo> = catalog_by_id
                            .values()
                            .filter(|item| {
                                item.id.to_ascii_lowercase().contains(&needle)
                                    || item.name.to_ascii_lowercase().contains(&needle)
                                    || item.summary.to_ascii_lowercase().contains(&needle)
                            })
                            .cloned()
                            .collect();
                        query_matches = Some(fallback);
                    }
                }
            } else {
                let needle = q.to_ascii_lowercase();
                let fallback: Vec<ConnectorInfo> = catalog_by_id
                    .values()
                    .filter(|item| {
                        item.id.to_ascii_lowercase().contains(&needle)
                            || item.name.to_ascii_lowercase().contains(&needle)
                            || item.summary.to_ascii_lowercase().contains(&needle)
                    })
                    .cloned()
                    .collect();
                query_matches = Some(fallback);
            }
        } else if let OverviewFetch::Provider(freshness) = fetch
            && effective_setup != SetupStatus::KeyRejected
        {
            match self
                .ensure_full_catalog(
                    &built.provider,
                    CatalogRefreshMode::Overview {
                        freshness,
                        initial_setup,
                    },
                )
                .await
            {
                Some(FullCatalogFetch::Fetched(items)) => {
                    for item in &items {
                        catalog_by_id.insert(item.id.to_ascii_lowercase(), item.clone());
                    }
                    if effective_setup == SetupStatus::Unreachable && !accounts_failed {
                        effective_setup = SetupStatus::Ready;
                    }
                }
                Some(FullCatalogFetch::KeyRejected) => {
                    effective_setup = SetupStatus::KeyRejected;
                }
                Some(FullCatalogFetch::Unreachable) => {
                    effective_setup = SetupStatus::Unreachable;
                }
                None => {
                    let state = self.inner.state.lock().await;
                    if state.is_active_provider(&built.provider) {
                        catalog_by_id.clone_from(&state.catalog_by_id);
                        if state.setup == SetupStatus::KeyRejected {
                            effective_setup = SetupStatus::KeyRejected;
                        } else if accounts_failed
                            || state.accounts_failed()
                            || state.catalog_health.blocks_overview()
                        {
                            effective_setup = SetupStatus::Unreachable;
                        } else if state.setup == SetupStatus::Ready {
                            effective_setup = SetupStatus::Ready;
                        }
                    }
                }
            }
        }

        // If an open or ended request targets a non-featured connector not yet in `catalog_by_id`,
        // fetch its catalog metadata once so alerts and dialogs display its proper name.
        if trimmed_query.is_none() && allow_provider_fetch && effective_setup == SetupStatus::Ready
        {
            let referenced: Vec<String> = request_view
                .iter()
                .map(|r| r.connector.to_ascii_lowercase())
                .chain(ended_view.iter().map(|e| e.connector.to_ascii_lowercase()))
                .filter(|slug| !catalog_by_id.contains_key(slug))
                .collect();
            for slug in referenced {
                if let Ok(items) = built.provider.catalog(Some(&slug)).await {
                    self.merge_catalog_items(&built.provider, &items, false)
                        .await;
                    for item in items {
                        catalog_by_id.insert(item.id.to_ascii_lowercase(), item);
                    }
                }
            }
        }

        // Group local rows (active + removing) by lowercase connector id.
        let mut rows_by_connector: HashMap<String, Vec<&AccountRow>> = HashMap::new();
        for row in &all_rows {
            rows_by_connector
                .entry(row.connector.to_ascii_lowercase())
                .or_default()
                .push(row);
        }

        let has_ultrafast = self.inner.billing.has_feature(ULTRAFAST_FEATURE).await;

        let build_wire_connector = |slug: &str, info_override: Option<&ConnectorInfo>| {
            let key = slug.to_ascii_lowercase();
            let info = info_override.or_else(|| catalog_by_id.get(&key));
            let rows = rows_by_connector
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let active_count = rows
                .iter()
                .filter(|r| r.state == AccountRowState::Active)
                .count();
            let add_account =
                compute_add_account_policy(&self.inner.rules, has_ultrafast, active_count);

            let accounts: Vec<WireConnectorAccount> = rows
                .iter()
                .map(|row| {
                    let status = if row.state == AccountRowState::Removing {
                        WireConnectorAccountStatus::Removing
                    } else if effective_setup == SetupStatus::KeyRejected {
                        WireConnectorAccountStatus::Expired
                    } else if provider_accounts_known {
                        to_wire_account_status(effective_row_status(row, &provider_accounts))
                    } else if row.needs_sign_in {
                        WireConnectorAccountStatus::Expired
                    } else {
                        WireConnectorAccountStatus::Connected
                    };
                    let mut acc = WireConnectorAccount::new(
                        row.id.clone(),
                        row.label.clone(),
                        row.address_confirmed,
                        status,
                        requests::to_wire_access(Access::from(row.access)),
                        format_epoch_ms_iso8601(row.created_ms),
                    );
                    acc.address = row.address.clone();
                    acc
                })
                .collect();

            let (id, name, summary, logo_url, category) = match info {
                Some(meta) => (
                    meta.id.clone(),
                    meta.name.clone(),
                    meta.summary.clone(),
                    meta.logo_url.clone(),
                    meta.category.clone(),
                ),
                None => (key.clone(), key, String::new(), None, None),
            };
            let mut connector = WireConnector::new(id, name, summary, add_account, accounts);
            connector.logo_url = logo_url;
            connector.category = category;
            connector
        };

        let connectors: Vec<WireConnector> = if let Some(matches) = query_matches {
            matches
                .iter()
                .map(|info| build_wire_connector(&info.id, Some(info)))
                .collect()
        } else {
            let mut ordered: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();

            // 1. Connectors with local accounts first (featured rank first, then slug order).
            let mut with_accounts: Vec<String> = rows_by_connector.keys().cloned().collect();
            with_accounts.sort_by(|a, b| {
                let ra = reviewed::featured_rank(a).unwrap_or(usize::MAX);
                let rb = reviewed::featured_rank(b).unwrap_or(usize::MAX);
                ra.cmp(&rb).then_with(|| a.cmp(b))
            });
            for slug in with_accounts {
                if seen.insert(slug.clone()) {
                    ordered.push(slug);
                }
            }

            // 2. Featured connectors from the catalog next (in FEATURED_CONNECTORS order).
            if effective_setup == SetupStatus::Ready {
                for &featured in reviewed::FEATURED_CONNECTORS {
                    let key = featured.to_ascii_lowercase();
                    if catalog_by_id.contains_key(&key) && seen.insert(key.clone()) {
                        ordered.push(key);
                    }
                }
            }

            // 3. Any connector referenced by the open or ended request (even when neither
            //    connected nor featured, so cockpit alerts always show its display name).
            if let Some(ref req) = request_view {
                let key = req.connector.to_ascii_lowercase();
                if seen.insert(key.clone()) {
                    ordered.push(key);
                }
            }
            if let Some(ref ended) = ended_view {
                let key = ended.connector.to_ascii_lowercase();
                if seen.insert(key.clone()) {
                    ordered.push(key);
                }
            }

            ordered
                .iter()
                .map(|slug| build_wire_connector(slug, None))
                .collect()
        };

        Ok(ConnectorsOverview::new(
            to_wire_setup(effective_setup),
            to_wire_key_source(key_source),
            built.name,
            i32::try_from(ACCOUNT_LIMIT).unwrap_or(5),
            connectors,
            request_view,
            ended_view,
        ))
    }

    async fn try_finish_removing_row(
        &self,
        provider: &Arc<dyn Provider>,
        row: &AccountRow,
    ) -> bool {
        let provider_id = ProviderAccountId::new(row.provider_account_id.clone());
        let owned = match self.fetch_provider_accounts(provider, true).await {
            Ok(fresh) => fresh.iter().any(|acc| acc.id == provider_id),
            Err(_) => return false,
        };
        if !owned {
            let _ = self.inner.db.delete_account(&row.id).await;
            return true;
        }
        match provider.delete(&provider_id).await {
            Ok(())
            | Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotFound,
                ..
            }) => {
                // Drop the local row (and its change ledger rows) ONLY once the provider's list
                // confirms the account is gone (design 7.5).
                if let Ok(fresh) = self.fetch_provider_accounts(provider, true).await
                    && !fresh.iter().any(|acc| acc.id == provider_id)
                {
                    let _ = self.inner.db.delete_account(&row.id).await;
                    return true;
                }
                false
            }
            Err(ProviderError::Unauthorized) => {
                let _ = self.fetch_provider_accounts(provider, true).await;
                false
            }
            Err(_) => false,
        }
    }

    fn ensure_remove_retry_running(&self) {
        if self
            .inner
            .remove_retry_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.inner
                .remove_retry_running
                .store(false, Ordering::Release);
            return;
        };
        let this = self.clone();
        let cancel = self.inner.purge_cancel.child_token();
        let interval = self.inner.waits.remove_retry_interval;
        handle.spawn(async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(interval) => {}
                }
                let Ok(removing_rows) = this.inner.db.list_removing_accounts().await else {
                    continue;
                };
                if removing_rows.is_empty() {
                    break;
                }
                let Ok(provider) = this.active_provider().await else {
                    break;
                };
                for row in &removing_rows {
                    let _ = this.try_finish_removing_row(&provider, row).await;
                }
                if this
                    .inner
                    .db
                    .list_removing_accounts()
                    .await
                    .is_ok_and(|rows| rows.is_empty())
                {
                    break;
                }
            }
            this.inner
                .remove_retry_running
                .store(false, Ordering::Release);
        });
    }

    async fn merge_catalog_items(
        &self,
        provider: &Arc<dyn Provider>,
        items: &[ConnectorInfo],
        set_full_cache: bool,
    ) {
        let mut state = self.inner.state.lock().await;
        if !state.is_active_provider(provider) {
            return;
        }
        for item in items {
            state
                .catalog_by_id
                .insert(item.id.to_ascii_lowercase(), item.clone());
        }
        if set_full_cache {
            state.catalog_cache = Some((items.to_vec(), Instant::now()));
            state.catalog_health = CatalogHealth::Healthy;
        }
        state.sync_overview_reachability();
    }

    async fn mark_accounts_unreachable(&self, provider: &Arc<dyn Provider>) {
        let mut state = self.inner.state.lock().await;
        if !state.is_active_provider(provider) {
            return;
        }
        state.accounts_unreachable_at = Some(Instant::now());
        state.sync_overview_reachability();
    }

    async fn mark_catalog_unreachable(
        &self,
        provider: &Arc<dyn Provider>,
        scope: CatalogFailureScope,
    ) {
        let mut state = self.inner.state.lock().await;
        if !state.is_active_provider(provider) {
            return;
        }
        let now = Instant::now();
        state.catalog_health = match scope {
            CatalogFailureScope::CatalogRoute
                if state.catalog_cache.is_some() && !state.catalog_health.blocks_overview() =>
            {
                CatalogHealth::WarmRefreshFailed { since: now }
            }
            _ => CatalogHealth::Unavailable { since: now },
        };
        state.sync_overview_reachability();
    }

    /// Executes one connector action as the named local account label (design 5, 7.1, 7.2, 7.3, 7.8).
    ///
    /// Enforces fixed invariant order:
    /// configured check -> plan (`UseConnectors`) -> meta/held refusal -> required account check ->
    /// resolve action -> classify -> plan (`Change`) -> resolve account & access -> shallow input
    /// check -> `Provider::prepare` -> duplicate guard (changes only) -> `before_send`
    /// (non-reviewed) -> single `Provider::run` -> settle.
    pub async fn call<F>(&self, call: Call, before_send: F) -> Result<Called, ConnectorError>
    where
        F: FnOnce() -> Result<(), SendRefused> + Send,
    {
        self.call_inner(call, None, before_send).await
    }

    /// Executes one connector action while updating `audit` as action metadata, class, validated
    /// label, and send state become known (used by the `run` host for design section 11 rows).
    pub async fn call_with_audit<F>(
        &self,
        call: Call,
        audit: &CallAuditTracker,
        before_send: F,
    ) -> Result<Called, ConnectorError>
    where
        F: FnOnce() -> Result<(), SendRefused> + Send,
    {
        self.call_inner(call, Some(audit), before_send).await
    }

    async fn call_inner<F>(
        &self,
        call: Call,
        audit: Option<&CallAuditTracker>,
        before_send: F,
    ) -> Result<Called, ConnectorError>
    where
        F: FnOnce() -> Result<(), SendRefused> + Send,
    {
        // 1. Refuse without touching the database when no key is saved.
        let provider = self.active_provider().await?;

        // 2. Plan check (UseConnectors) before reading any account row or calling provider.
        self.check_plan(PlanAsk::UseConnectors).await?;

        let action_name = call.action.trim();
        if action_name.is_empty() {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "action is required",
            ));
        }

        // 3. Refuse provider meta actions and held actions by name before touching the provider.
        if reviewed::is_meta_action(action_name) {
            return Err(ConnectorError::refused(
                Refusal::UnsupportedAction,
                format!("Action '{action_name}' is a provider meta action and is not supported."),
            ));
        }
        if let Some(held) = reviewed::find_held_action(action_name) {
            return Err(ConnectorError::refused(
                Refusal::UnsupportedAction,
                format!(
                    "Action '{}' is held and cannot run yet ({}).",
                    held.action, held.reason
                ),
            ));
        }

        // 4. Validate optional explicit idempotency key and required `account` label locally
        //    before any provider request so a call omitting `account` records zero provider traffic.
        if let Some(ref key) = call.key
            && key.trim().is_empty()
        {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "key must not be empty when provided",
            ));
        }

        let label = call.account.trim();
        if label.is_empty() {
            let active_rows =
                self.inner.db.list_active_accounts().await.map_err(|err| {
                    ConnectorError::refused(Refusal::PrepareFailed, err.to_string())
                })?;
            let inferred_connector = self
                .infer_connector_locally(action_name, &active_rows)
                .await;
            let labels = format_active_label_list(&active_rows, inferred_connector.as_deref());
            let target = inferred_connector.as_deref().unwrap_or(action_name);
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                format!("account is required for {target}; available labels: {labels}"),
            ));
        }

        // 5. Resolve action metadata (cached or single provider.action lookup).
        let spec = self.resolve_action(&provider, action_name).await?;

        // Re-check canonical name returned by provider.
        if reviewed::is_meta_action(&spec.action) {
            return Err(ConnectorError::refused(
                Refusal::UnsupportedAction,
                format!(
                    "Action '{}' is a provider meta action and is not supported.",
                    spec.action
                ),
            ));
        }
        if let Some(held) = reviewed::find_held_action(&spec.action) {
            return Err(ConnectorError::refused(
                Refusal::UnsupportedAction,
                format!(
                    "Action '{}' is held and cannot run yet ({}).",
                    held.action, held.reason
                ),
            ));
        }

        // 6. Classify action into ReviewedRead, UnreviewedRead, or Change.
        let file_read = reviewed::find_file_read(&spec.action);
        let class = reviewed::classify_action(&spec.action, &spec.hints);
        if file_read.is_some() && class != ActionClass::ReviewedRead {
            return Err(ConnectorError::refused(
                Refusal::UnsupportedAction,
                format!(
                    "Action '{}' is listed in FILE_READS but carried an unexpected change hint and is held.",
                    spec.action
                ),
            ));
        }
        if let Some(tracker) = audit {
            let connector_name = self
                .connector_display_name(&spec.connector)
                .await
                .map(|(_, name)| name)
                .unwrap_or_else(|| spec.connector.clone());
            let action_title = (!spec.title.trim().is_empty()).then(|| spec.title.clone());
            tracker.set_action(
                spec.connector.clone(),
                connector_name,
                spec.action.clone(),
                action_title,
                class,
            );
        }

        // 7. Plan check for Change effect BEFORE touching any account row.
        if class != ActionClass::ReviewedRead {
            self.check_plan(PlanAsk::Change).await?;
        }

        // 8. Resolve account strictly by connector and label (design 7.1).
        let provider_accounts = self.fetch_provider_accounts(&provider, false).await?;
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        let connector_summaries =
            build_account_summaries(&active_rows, &provider_accounts, Some(&spec.connector));

        let target_row = active_rows
            .iter()
            .find(|row| row.connector.eq_ignore_ascii_case(&spec.connector) && row.label == label);

        if let Some(tracker) = audit
            && (target_row.is_some() || validate::validate_label(label).is_ok())
        {
            tracker.set_label(label.to_string());
        }

        let Some(target_row) = target_row else {
            return Ok(Called::NeedsAccount {
                reason: NeedsAccountReason::NotConnected,
                connector: spec.connector,
                accounts: connector_summaries,
            });
        };

        let target_status = effective_row_status(target_row, &provider_accounts);
        if target_status != AccountStatus::Connected {
            return Ok(Called::NeedsAccount {
                reason: NeedsAccountReason::Expired,
                connector: spec.connector,
                accounts: connector_summaries,
            });
        }

        // 9. Per-account access check (design 7.1 & 7.2).
        if class != ActionClass::ReviewedRead
            && Access::from(target_row.access) != Access::ReadAndChange
        {
            return Ok(Called::NeedsAccount {
                reason: NeedsAccountReason::ChangesOff,
                connector: spec.connector,
                accounts: connector_summaries,
            });
        }

        // 10. Shallow input check against action's JSON Schema (design 4 & 15).
        if let Err(paths) = validate::validate_input(&call.input, &spec.input_schema) {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                format!("Invalid input for {}: {}", spec.action, paths.join("; ")),
            ));
        }

        // 11. Prepare the provider with exactly this person's connected accounts across all
        //     connectors — never expired, disabled, `needs_sign_in`, removing, or untracked
        //     accounts — BEFORE claiming any change row or calling `before_send`.
        let mut usable: Vec<ProviderAccountId> = active_rows
            .iter()
            .filter(|row| effective_row_status(row, &provider_accounts) == AccountStatus::Connected)
            .map(|row| ProviderAccountId::new(row.provider_account_id.clone()))
            .collect();
        usable.sort();
        usable.dedup();

        {
            let _prepare_guard = self.inner.prepare_lock.read().await;
            if let Err(err) = provider.prepare(&usable).await {
                return Err(match err {
                    ProviderError::Unauthorized => {
                        self.decide_non_run_401(&provider, "prepare").await
                    }
                    other => ConnectorError::refused(
                        Refusal::PrepareFailed,
                        bounded_error_message(&format!(
                            "failed to prepare connector call: {other}"
                        )),
                    ),
                });
            }
        }

        let target_account_id = AccountId::new(target_row.id.clone());
        let target_provider_id = ProviderAccountId::new(target_row.provider_account_id.clone());

        // 12. Dispatch by class: ReviewedRead (plain or FILE_READS), UnreviewedRead, or Change.
        match class {
            ActionClass::ReviewedRead => {
                // Never marks sent and never uses the duplicate guard.
                if let Some(file_entry) = file_read {
                    self.dispatch_file_read(
                        &provider,
                        &spec,
                        file_entry,
                        &target_account_id,
                        &target_provider_id,
                        &call.input,
                    )
                    .await
                } else {
                    self.dispatch_read_or_unreviewed(
                        &provider,
                        &spec,
                        &target_account_id,
                        &target_provider_id,
                        &call.input,
                        false,
                    )
                    .await
                }
            }
            ActionClass::UnreviewedRead => {
                // Marks sent, never answered from the record.
                if let Err(refused) = before_send() {
                    return Err(ConnectorError::refused(Refusal::SendRefused, refused.0));
                }
                if let Some(tracker) = audit {
                    tracker.mark_sent();
                }
                self.dispatch_read_or_unreviewed(
                    &provider,
                    &spec,
                    &target_account_id,
                    &target_provider_id,
                    &call.input,
                    true,
                )
                .await
            }
            ActionClass::Change => {
                self.dispatch_change(
                    &provider,
                    &spec,
                    &target_account_id,
                    &target_provider_id,
                    &call,
                    audit,
                    before_send,
                )
                .await
            }
        }
    }

    /// Infers a connector slug strictly from local state (action cache, reviewed list, featured
    /// slug prefixes, or active local rows) without issuing any provider request.
    async fn infer_connector_locally(
        &self,
        action_name: &str,
        active_rows: &[AccountRow],
    ) -> Option<String> {
        let upper = action_name.to_ascii_uppercase();
        {
            let state = self.inner.state.lock().await;
            if let Some((spec, _)) = state.action_cache.get(&upper) {
                return Some(spec.connector.clone());
            }
        }
        if let Some(entry) = reviewed::find_reviewed_read(action_name) {
            return Some(entry.connector.to_string());
        }
        if let Some(entry) = reviewed::find_file_read(action_name) {
            return Some(entry.connector.to_string());
        }
        let lower = action_name.to_ascii_lowercase();
        for &featured in reviewed::FEATURED_CONNECTORS {
            if lower
                .strip_prefix(featured)
                .is_some_and(|rest| rest.starts_with('_'))
            {
                return Some(featured.to_string());
            }
        }
        for row in active_rows {
            let slug = row.connector.to_ascii_lowercase();
            if lower
                .strip_prefix(slug.as_str())
                .is_some_and(|rest| rest.starts_with('_'))
            {
                return Some(row.connector.clone());
            }
        }
        None
    }

    /// Runs a `FILE_READS` reviewed read, fetches the provider-hosted download link through
    /// `Provider::fetch_file` (<= 25 MB, 60 s), saves the bytes into the first `files.readDirs`
    /// folder under a cleaned non-colliding filename, and replaces the reply with
    /// `{ file: { name, type, bytes, path } }` (design section 7.9).
    ///
    /// The signed link and raw provider reply are dropped before leaving this function and are
    /// never returned, stored, or logged. Any wrong reply shape, disallowed host/redirect, size
    /// limit breach, download failure, or disk failure returns `Called::Done { data: None, note }`
    /// without writing a file.
    async fn dispatch_file_read(
        &self,
        provider: &Arc<dyn Provider>,
        spec: &ActionSpec,
        entry: &reviewed::FileReadEntry,
        account_id: &AccountId,
        provider_account_id: &ProviderAccountId,
        input: &Value,
    ) -> Result<Called, ConnectorError> {
        let run_result = tokio::time::timeout(
            self.inner.waits.run_timeout,
            provider.run(provider_account_id, spec, input),
        )
        .await;

        let inert = match run_result {
            Ok(Ok(inert)) => inert,
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                return Err(ConnectorError::refused(
                    Refusal::ReplyTooLarge,
                    "Provider reply exceeded 1 MB; narrow the input.",
                ));
            }
            Ok(Err(ProviderError::NotSent(msg))) => {
                return Err(ConnectorError::refused(
                    Refusal::NotLeftComputer { marked_sent: false },
                    bounded_error_message(&msg),
                ));
            }
            Ok(Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::AccountState,
                ..
            })) => {
                return self
                    .mark_account_needs_sign_in(account_id, &spec.connector)
                    .await;
            }
            Ok(Err(ProviderError::RefusedBeforeRun { kind, message })) => {
                if kind == RejectKind::BadInput {
                    self.invalidate_action(&spec.action).await;
                }
                return Err(ConnectorError::refused(
                    Refusal::ProviderRefused {
                        kind,
                        marked_sent: false,
                    },
                    bounded_error_message(&message),
                ));
            }
            Ok(Err(ProviderError::Unauthorized)) => {
                return self
                    .handle_run_401(provider, account_id, &spec.connector, false)
                    .await;
            }
            Ok(Err(ProviderError::Unclear(msg))) => {
                return Err(ConnectorError::refused(
                    Refusal::ProviderUnclear,
                    bounded_error_message(&msg),
                ));
            }
            Err(_elapsed) => {
                return Err(ConnectorError::refused(
                    Refusal::ProviderUnclear,
                    "Connector read timed out.",
                ));
            }
        };

        if serialized_byte_len(inert.as_value()) > MAX_REPLY_BYTES {
            drop(inert);
            return Err(ConnectorError::refused(
                Refusal::ReplyTooLarge,
                "Provider reply exceeded 1 MB; narrow the input.",
            ));
        }

        // Extract only the documented link, name, and MIME type, then drop the raw reply
        // immediately so no signed link or extraneous provider fields can leave the module.
        let extracted = files::extract_file_descriptor(inert.as_value(), input, entry);
        drop(inert);

        let extracted = match extracted {
            Ok(file) => file,
            Err(files::FileExtractError::WrongShape) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some(
                        "Could not save file: the app reply did not have the expected file shape."
                            .to_owned(),
                    ),
                });
            }
        };

        let Some(downloads_dir) = (self.inner.read_dirs)().into_iter().next() else {
            return Ok(Called::Done {
                data: None,
                note: Some(
                    "Could not save file: no downloads folder is configured in files.readDirs."
                        .to_owned(),
                ),
            });
        };
        if !downloads_dir.is_absolute() {
            return Ok(Called::Done {
                data: None,
                note: Some(
                    "Could not save file: the configured downloads folder is not an absolute path."
                        .to_owned(),
                ),
            });
        }

        // Fetch through the adapter's allow-listed HTTPS client; map every failure to a fixed
        // link-free note so neither the URL nor its host can leak to scripts or logs.
        let fetched = tokio::time::timeout(
            self.inner.waits.file_download_timeout,
            provider.fetch_file(&extracted.link, MAX_FILE_BYTES),
        )
        .await;
        // Drop the signed URL before touching the filesystem or building the receipt.
        let files::ExtractedFile {
            link: _,
            requested_name,
            mime_type,
        } = extracted;

        let bytes = match fetched {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                ..
            })) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some(
                        "Could not save file: the download link or redirect is not on an allowed https host."
                            .to_owned(),
                    ),
                });
            }
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some("Could not save file: the file exceeds the 25 MB limit.".to_owned()),
                });
            }
            Ok(Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotFound,
                ..
            })) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some(
                        "Could not save file: the download link was not found or expired."
                            .to_owned(),
                    ),
                });
            }
            Ok(Err(_)) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some(
                        "Could not save file: the file download did not complete.".to_owned(),
                    ),
                });
            }
            Err(_elapsed) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some(
                        "Could not save file: the file download timed out after 60 seconds."
                            .to_owned(),
                    ),
                });
            }
        };

        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
            return Ok(Called::Done {
                data: None,
                note: Some("Could not save file: the file exceeds the 25 MB limit.".to_owned()),
            });
        }

        let cleaned_name = files::sanitize_filename(requested_name.as_deref(), &mime_type);
        let saved = match files::save_non_colliding(&downloads_dir, &cleaned_name, &bytes).await {
            Ok(saved) => saved,
            Err(_) => {
                return Ok(Called::Done {
                    data: None,
                    note: Some("Could not save file to the downloads folder.".to_owned()),
                });
            }
        };

        let receipt = serde_json::json!({
            "file": {
                "name": saved.name,
                "type": mime_type,
                "bytes": saved.bytes,
                "path": saved.path,
            }
        });
        Ok(Called::Done {
            data: Some(Inert::new(receipt)),
            note: None,
        })
    }

    async fn dispatch_read_or_unreviewed(
        &self,
        provider: &Arc<dyn Provider>,
        spec: &ActionSpec,
        account_id: &AccountId,
        provider_account_id: &ProviderAccountId,
        input: &Value,
        marked_sent: bool,
    ) -> Result<Called, ConnectorError> {
        let run_result = tokio::time::timeout(
            self.inner.waits.run_timeout,
            provider.run(provider_account_id, spec, input),
        )
        .await;

        match run_result {
            Ok(Ok(inert)) => {
                let bytes = serialized_byte_len(inert.as_value());
                if bytes > MAX_REPLY_BYTES {
                    if marked_sent {
                        Ok(Called::Done {
                            data: None,
                            note: None,
                        })
                    } else {
                        Err(ConnectorError::refused(
                            Refusal::ReplyTooLarge,
                            "Provider reply exceeded 1 MB; narrow the input.",
                        ))
                    }
                } else {
                    Ok(Called::Done {
                        data: Some(inert),
                        note: None,
                    })
                }
            }
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                if marked_sent {
                    Ok(Called::Done {
                        data: None,
                        note: None,
                    })
                } else {
                    Err(ConnectorError::refused(
                        Refusal::ReplyTooLarge,
                        "Provider reply exceeded 1 MB; narrow the input.",
                    ))
                }
            }
            Ok(Err(ProviderError::NotSent(msg))) => Err(ConnectorError::refused(
                Refusal::NotLeftComputer { marked_sent },
                bounded_error_message(&msg),
            )),
            Ok(Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::AccountState,
                ..
            })) => {
                self.mark_account_needs_sign_in(account_id, &spec.connector)
                    .await
            }
            Ok(Err(ProviderError::RefusedBeforeRun { kind, message })) => {
                if kind == RejectKind::BadInput {
                    self.invalidate_action(&spec.action).await;
                }
                Err(ConnectorError::refused(
                    Refusal::ProviderRefused { kind, marked_sent },
                    bounded_error_message(&message),
                ))
            }
            Ok(Err(ProviderError::Unauthorized)) => {
                self.handle_run_401(provider, account_id, &spec.connector, marked_sent)
                    .await
            }
            Ok(Err(ProviderError::Unclear(msg))) => {
                if marked_sent {
                    Err(ConnectorError::unanswered(bounded_error_message(&msg)))
                } else {
                    Err(ConnectorError::refused(
                        Refusal::ProviderUnclear,
                        bounded_error_message(&msg),
                    ))
                }
            }
            Err(_elapsed) => {
                if marked_sent {
                    Err(ConnectorError::unanswered(
                        "Connector request timed out; outcome is not certain.",
                    ))
                } else {
                    Err(ConnectorError::refused(
                        Refusal::ProviderUnclear,
                        "Connector read timed out.",
                    ))
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_change<F>(
        &self,
        provider: &Arc<dyn Provider>,
        spec: &ActionSpec,
        account_id: &AccountId,
        provider_account_id: &ProviderAccountId,
        call: &Call,
        audit: Option<&CallAuditTracker>,
        before_send: F,
    ) -> Result<Called, ConnectorError>
    where
        F: FnOnce() -> Result<(), SendRefused> + Send,
    {
        let input_hash = validate::input_fingerprint(&call.input);
        let intent =
            validate::intent_hash(account_id, &spec.action, call.key.as_deref(), &input_hash);

        // Wait for any synchronous drop-guard settlement for this intent before reading SQLite.
        self.flush_pending_drop_settles(&intent).await;

        let now = now_epoch_ms();
        let stale_ms = duration_to_ms(self.inner.waits.sending_stale);
        let claim = self
            .inner
            .db
            .claim_write(ClaimWrite {
                intent: &intent,
                account_id: account_id.as_str(),
                connector: &spec.connector,
                action: &spec.action,
                input_hash: &input_hash,
                after_check: call.after_check,
                now_ms: now,
                sending_stale_ms: stale_ms,
            })
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;

        let (attempt, previous_unknown) = match claim {
            ClaimOutcome::AlreadyDone { result, at_ms } => {
                let data = result
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .map(Inert::new);
                return Ok(Called::AlreadyDone { data, at_ms });
            }
            ClaimOutcome::KeyReusedWithDifferentInput => {
                return Err(ConnectorError::refused(
                    Refusal::InvalidInput,
                    "This key was already used for a finished change with different input.",
                ));
            }
            ClaimOutcome::WriteUnresolved { sent_at_ms } => {
                return Ok(Called::WriteUnresolved { sent_at_ms });
            }
            ClaimOutcome::InFlight => {
                return Err(ConnectorError::refused(
                    Refusal::InFlight,
                    "The same connector change is already being sent.",
                ));
            }
            ClaimOutcome::Claimed {
                attempt,
                previous_unknown_input_hash,
                previous_unknown_updated_ms,
                ..
            } => (
                attempt,
                previous_unknown_input_hash.zip(previous_unknown_updated_ms),
            ),
        };
        let restore_unknown = previous_unknown
            .as_ref()
            .map(|(hash, updated_ms)| (hash.as_str(), *updated_ms));

        // Arm the drop guard immediately after the SQLite `sending` row commits.
        let mut drop_guard = ChangeDropGuard {
            db: self.inner.db.clone(),
            pending: self.inner.pending_drop_settles.clone(),
            handle: tokio::runtime::Handle::try_current().ok(),
            intent: intent.clone(),
            attempt: attempt.clone(),
            previous_unknown: previous_unknown.clone(),
            sent: false,
            disarmed: false,
        };

        // Call `before_send` once, after the durable `sending` row is committed.
        if let Err(refused) = before_send() {
            drop_guard.disarm();
            let _ = self
                .inner
                .db
                .release_attempt(&intent, &attempt, restore_unknown)
                .await;
            return Err(ConnectorError::refused(Refusal::SendRefused, refused.0));
        }

        // Point of no return: the send mark is set; if this future is dropped while
        // `provider.run` is awaited, `ChangeDropGuard` settles the row `unknown` at once.
        drop_guard.sent = true;
        if let Some(tracker) = audit {
            tracker.mark_sent();
        }

        let run_result = tokio::time::timeout(
            self.inner.waits.run_timeout,
            provider.run(provider_account_id, spec, &call.input),
        )
        .await;

        let settle_now = now_epoch_ms();
        match run_result {
            Ok(Ok(inert)) => {
                let encoded = serde_json::to_vec(inert.as_value()).unwrap_or_default();
                let (stored_json, returned_data) = if encoded.len() > MAX_REPLY_BYTES {
                    (None, None)
                } else if encoded.len() > MAX_STORED_RESULT_BYTES {
                    (None, Some(inert))
                } else {
                    let text = String::from_utf8(encoded).ok();
                    (text, Some(inert))
                };
                let _ = self
                    .inner
                    .db
                    .settle_done(&intent, &attempt, stored_json.as_deref(), settle_now)
                    .await;
                drop_guard.disarm();
                Ok(Called::Done {
                    data: returned_data,
                    note: None,
                })
            }
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                let _ = self
                    .inner
                    .db
                    .settle_done(&intent, &attempt, None, settle_now)
                    .await;
                drop_guard.disarm();
                Ok(Called::Done {
                    data: None,
                    note: None,
                })
            }
            Ok(Err(ProviderError::NotSent(msg))) => {
                let _ = self
                    .inner
                    .db
                    .release_attempt(&intent, &attempt, restore_unknown)
                    .await;
                drop_guard.disarm();
                Err(ConnectorError::refused(
                    Refusal::NotLeftComputer { marked_sent: true },
                    bounded_error_message(&msg),
                ))
            }
            Ok(Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::AccountState,
                ..
            })) => {
                let _ = self
                    .inner
                    .db
                    .release_attempt(&intent, &attempt, restore_unknown)
                    .await;
                drop_guard.disarm();
                self.mark_account_needs_sign_in(account_id, &spec.connector)
                    .await
            }
            Ok(Err(ProviderError::RefusedBeforeRun { kind, message })) => {
                if kind == RejectKind::BadInput {
                    self.invalidate_action(&spec.action).await;
                }
                let _ = self
                    .inner
                    .db
                    .release_attempt(&intent, &attempt, restore_unknown)
                    .await;
                drop_guard.disarm();
                Err(ConnectorError::refused(
                    Refusal::ProviderRefused {
                        kind,
                        marked_sent: true,
                    },
                    bounded_error_message(&message),
                ))
            }
            Ok(Err(ProviderError::Unauthorized)) => {
                let _ = self
                    .inner
                    .db
                    .release_attempt(&intent, &attempt, restore_unknown)
                    .await;
                drop_guard.disarm();
                self.handle_run_401(provider, account_id, &spec.connector, true)
                    .await
            }
            Ok(Err(ProviderError::Unclear(msg))) => {
                let _ = self
                    .inner
                    .db
                    .settle_unknown(&intent, &attempt, settle_now)
                    .await;
                drop_guard.disarm();
                Err(ConnectorError::unanswered(bounded_error_message(&msg)))
            }
            Err(_elapsed) => {
                let _ = self
                    .inner
                    .db
                    .settle_unknown(&intent, &attempt, settle_now)
                    .await;
                drop_guard.disarm();
                Err(ConnectorError::unanswered(
                    "Connector change timed out; outcome is not certain.",
                ))
            }
        }
    }

    async fn active_provider(&self) -> Result<Arc<dyn Provider>, ConnectorError> {
        self.active_built_provider()
            .await
            .map(|built| built.provider)
    }

    pub(super) async fn active_built_provider(&self) -> Result<BuiltProvider, ConnectorError> {
        let (built, persist_user_id) = {
            let state = self.inner.state.lock().await;
            let built = state.provider.clone().ok_or_else(|| {
                ConnectorError::refused(
                    Refusal::NotConfigured,
                    "Connectors are not set up yet; save a provider key first.",
                )
            })?;
            let persist = if state.key_source == KeySource::Environment
                && !self.inner.key_store.file_path().exists()
            {
                Some(state.provider_user_id.clone())
            } else {
                None
            };
            (built, persist)
        };
        if let Some(user_id) = persist_user_id {
            let _ = self.inner.key_store.save(&user_id, None).await;
        }
        Ok(built)
    }

    pub(super) async fn fetch_provider_accounts(
        &self,
        provider: &Arc<dyn Provider>,
        force_refresh: bool,
    ) -> Result<Vec<ProviderAccount>, ConnectorError> {
        if !force_refresh {
            let state = self.inner.state.lock().await;
            if state.setup != SetupStatus::KeyRejected
                && let Some((ref cached, at)) = state.account_list_cache
                && at.elapsed() < self.inner.waits.account_list_ttl
            {
                return Ok(cached.clone());
            }
        }

        match provider.accounts().await {
            Ok(list) => {
                let mut state = self.inner.state.lock().await;
                if state.is_active_provider(provider) {
                    state.account_list_cache = Some((list.clone(), Instant::now()));
                    state.accounts_unreachable_at = None;
                    if state.setup == SetupStatus::KeyRejected {
                        state.setup = SetupStatus::Ready;
                    }
                    state.sync_overview_reachability();
                }
                Ok(list)
            }
            Err(ProviderError::Unauthorized) => {
                let mut state = self.inner.state.lock().await;
                if state.is_active_provider(provider) {
                    state.account_list_cache = None;
                    state.accounts_unreachable_at = None;
                    state.catalog_health = CatalogHealth::Healthy;
                    state.setup = SetupStatus::KeyRejected;
                }
                Err(ConnectorError::refused(
                    Refusal::KeyRejected,
                    "The configured provider key was rejected.",
                ))
            }
            Err(err) => Err(ConnectorError::refused(
                Refusal::PrepareFailed,
                bounded_error_message(&format!("failed to load provider accounts: {err}")),
            )),
        }
    }

    pub(super) async fn decide_non_run_401(
        &self,
        provider: &Arc<dyn Provider>,
        stage: &str,
    ) -> ConnectorError {
        match self.fetch_provider_accounts(provider, true).await {
            Ok(_) => ConnectorError::refused(
                Refusal::PrepareFailed,
                format!("provider returned 401 during {stage} while the key is still valid"),
            ),
            Err(ConnectorError::Refused {
                kind: Refusal::KeyRejected,
                message,
            }) => ConnectorError::refused(Refusal::KeyRejected, message),
            Err(err) => err,
        }
    }

    async fn handle_run_401(
        &self,
        provider: &Arc<dyn Provider>,
        account_id: &AccountId,
        connector: &str,
        marked_sent: bool,
    ) -> Result<Called, ConnectorError> {
        match self.fetch_provider_accounts(provider, true).await {
            Ok(fresh_accounts) => {
                // Key still works: the 401 belongs to this account, so mark `needs_sign_in`
                // and leave setup `Ready`.
                let _ = self
                    .inner
                    .db
                    .set_needs_sign_in(account_id.as_str(), true)
                    .await;
                let active_rows = self
                    .inner
                    .db
                    .list_active_accounts()
                    .await
                    .unwrap_or_default();
                let accounts =
                    build_account_summaries(&active_rows, &fresh_accounts, Some(connector));
                Ok(Called::NeedsAccount {
                    reason: NeedsAccountReason::Expired,
                    connector: connector.to_string(),
                    accounts,
                })
            }
            Err(ConnectorError::Refused {
                kind: Refusal::KeyRejected,
                message,
            }) => Err(ConnectorError::refused(Refusal::KeyRejected, message)),
            Err(err) => Err(ConnectorError::refused(
                Refusal::ProviderRefused {
                    kind: RejectKind::Permission,
                    marked_sent,
                },
                bounded_error_message(&format!(
                    "provider returned 401 and account list check failed: {err}"
                )),
            )),
        }
    }

    async fn mark_account_needs_sign_in(
        &self,
        account_id: &AccountId,
        connector: &str,
    ) -> Result<Called, ConnectorError> {
        let _ = self
            .inner
            .db
            .set_needs_sign_in(account_id.as_str(), true)
            .await;
        let cached_provider_accounts = {
            let mut state = self.inner.state.lock().await;
            state
                .account_list_cache
                .take()
                .map(|(list, _)| list)
                .unwrap_or_default()
        };
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .unwrap_or_default();
        let accounts =
            build_account_summaries(&active_rows, &cached_provider_accounts, Some(connector));
        Ok(Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            connector: connector.to_string(),
            accounts,
        })
    }

    pub(super) async fn resolve_action(
        &self,
        provider: &Arc<dyn Provider>,
        action_name: &str,
    ) -> Result<ActionSpec, ConnectorError> {
        let cache_key = action_name.to_ascii_uppercase();
        {
            let state = self.inner.state.lock().await;
            if let Some((spec, cached_at)) = state.action_cache.get(&cache_key)
                && cached_at.elapsed() < self.inner.waits.action_cache_ttl
            {
                return Ok(spec.clone());
            }
        }

        match provider.action(action_name).await {
            Ok(Some(spec)) => {
                let mut state = self.inner.state.lock().await;
                state.action_cache.insert(
                    spec.action.to_ascii_uppercase(),
                    (spec.clone(), Instant::now()),
                );
                Ok(spec)
            }
            Ok(None) => {
                let candidates: Vec<String> = {
                    let state = self.inner.state.lock().await;
                    let mut names: Vec<String> = state
                        .action_cache
                        .values()
                        .map(|(s, _)| s.action.clone())
                        .collect();
                    for read in reviewed::READS {
                        names.push(read.action.to_string());
                    }
                    for file_read in reviewed::FILE_READS {
                        names.push(file_read.action.to_string());
                    }
                    names
                };
                let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
                let nearest = validate::nearest_action_names(action_name, &refs, 3);
                let hint = if nearest.is_empty() {
                    String::new()
                } else {
                    format!(" Nearest actions: {}.", nearest.join(", "))
                };
                Err(ConnectorError::refused(
                    Refusal::InvalidInput,
                    format!("Unknown connector action '{action_name}'.{hint}"),
                ))
            }
            Err(ProviderError::Unauthorized) => {
                Err(self.decide_non_run_401(provider, "action lookup").await)
            }
            Err(err) => Err(ConnectorError::refused(
                Refusal::PrepareFailed,
                bounded_error_message(&format!("failed to look up action '{action_name}': {err}")),
            )),
        }
    }

    async fn invalidate_action(&self, action: &str) {
        self.inner
            .state
            .lock()
            .await
            .action_cache
            .remove(&action.to_ascii_uppercase());
    }

    async fn flush_pending_drop_settles(&self, intent: &str) {
        let receivers = {
            let mut map = self
                .inner
                .pending_drop_settles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(intent).unwrap_or_default()
        };
        for mut rx in receivers {
            let _ = rx.wait_for(|done| *done).await;
        }
    }

    /// Test-only helper (debug/test builds) that seeds a local `connector_accounts` row until
    /// ticket 04 adds the live connect-request flow.
    #[cfg(any(test, debug_assertions))]
    pub async fn seed_account_for_test(&self, row: AccountRow) -> Result<(), AccountDbError> {
        self.inner.db.insert_account(&row).await?;
        self.inner.state.lock().await.account_list_cache = None;
        Ok(())
    }

    /// Test-only helper exposing `ConnectorsDb` for inspecting ledger rows and simulating
    /// aged rows or table constraints without exposing `sea_orm`.
    #[cfg(any(test, debug_assertions))]
    #[must_use]
    pub fn db_for_test(&self) -> ConnectorsDb {
        self.inner.db.clone()
    }

    /// Test-only helper awaiting any in-flight drop-guard settlements before reading ledger rows.
    #[cfg(any(test, debug_assertions))]
    pub async fn list_writes_for_test(&self) -> crate::error::AppResult<Vec<WriteRow>> {
        let receivers: Vec<watch::Receiver<bool>> = {
            let mut map = self
                .inner
                .pending_drop_settles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain().flat_map(|(_, v)| v).collect()
        };
        for mut rx in receivers {
            let _ = rx.wait_for(|done| *done).await;
        }
        self.inner.db.list_writes().await
    }
}

/// Drop guard ensuring an in-flight change whose future is dropped (such as on an SDK run
/// timeout) settles `unknown` immediately instead of waiting out the 90-second stale rule.
struct ChangeDropGuard {
    db: ConnectorsDb,
    pending: PendingDropSettles,
    handle: Option<tokio::runtime::Handle>,
    intent: String,
    attempt: String,
    previous_unknown: Option<(String, i64)>,
    sent: bool,
    disarmed: bool,
}

impl ChangeDropGuard {
    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for ChangeDropGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let (tx, rx) = watch::channel(false);
        {
            let mut map = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(self.intent.clone()).or_default().push(rx);
        }
        let db = self.db.clone();
        let intent = self.intent.clone();
        let attempt = self.attempt.clone();
        let previous = self.previous_unknown.clone();
        let sent = self.sent;
        handle.spawn(async move {
            let now = now_epoch_ms();
            if sent {
                let _ = db.settle_unknown(&intent, &attempt, now).await;
            } else {
                let restore = previous
                    .as_ref()
                    .map(|(hash, updated_ms)| (hash.as_str(), *updated_ms));
                let _ = db.release_attempt(&intent, &attempt, restore).await;
            }
            let _ = tx.send(true);
        });
    }
}

pub(super) fn effective_row_status(
    row: &AccountRow,
    provider_accounts: &[ProviderAccount],
) -> AccountStatus {
    if row.state == AccountRowState::Removing {
        return AccountStatus::Removing;
    }
    if row.needs_sign_in {
        return AccountStatus::Expired;
    }
    let usable = provider_accounts
        .iter()
        .find(|acc| acc.id.as_str() == row.provider_account_id)
        .is_some_and(ProviderAccount::is_usable);
    if usable {
        AccountStatus::Connected
    } else {
        AccountStatus::Expired
    }
}

pub(super) fn account_view_from_row(row: &AccountRow, status: AccountStatus) -> AccountView {
    AccountView {
        id: AccountId::new(row.id.clone()),
        connector: row.connector.clone(),
        label: row.label.clone(),
        address: row.address.clone(),
        address_confirmed: row.address_confirmed,
        status,
        access: Access::from(row.access),
        connected_at: format_epoch_ms_iso8601(row.created_ms),
    }
}

pub fn format_epoch_ms_iso8601(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn compute_add_account_policy(
    rules: &PlanRules,
    has_ultrafast: bool,
    active_count: usize,
) -> WireAddAccountPolicy {
    if active_count >= ACCOUNT_LIMIT {
        return WireAddAccountPolicy::LimitReached;
    }
    if plan::allows(rules, has_ultrafast, PlanAsk::UseConnectors).is_err() {
        return WireAddAccountPolicy::PlanRequired;
    }
    if active_count >= 1 && plan::allows(rules, has_ultrafast, PlanAsk::ExtraAccount).is_err() {
        return WireAddAccountPolicy::PlanRequired;
    }
    WireAddAccountPolicy::Allowed
}

fn compute_catalog_connect_policy(rules: &PlanRules, has_ultrafast: bool) -> WireConnectPolicy {
    if plan::allows(rules, has_ultrafast, PlanAsk::UseConnectors).is_err() {
        WireConnectPolicy::PlanRequired
    } else {
        WireConnectPolicy::Allowed
    }
}

fn order_catalog_apps(items: &[ConnectorInfo]) -> Vec<WireConnectorApp> {
    let mut by_slug: HashMap<String, &ConnectorInfo> = HashMap::with_capacity(items.len());
    for item in items {
        by_slug.entry(item.id.to_ascii_lowercase()).or_insert(item);
    }

    let mut ordered = Vec::with_capacity(by_slug.len());
    let mut seen: HashSet<String> = HashSet::with_capacity(by_slug.len());

    for &featured in reviewed::FEATURED_CONNECTORS {
        let key = featured.to_ascii_lowercase();
        if let Some(info) = by_slug.get(&key)
            && seen.insert(key)
        {
            ordered.push(to_wire_connector_app(info));
        }
    }

    for item in items {
        let key = item.id.to_ascii_lowercase();
        if seen.insert(key) {
            ordered.push(to_wire_connector_app(item));
        }
    }

    ordered
}

fn to_wire_connector_app(info: &ConnectorInfo) -> WireConnectorApp {
    let mut app = WireConnectorApp::new(info.id.clone(), info.name.clone(), info.summary.clone());
    app.logo_url = info.logo_url.clone();
    app.category = info.category.clone();
    app
}

fn to_wire_setup(setup: SetupStatus) -> WireSetupState {
    match setup {
        SetupStatus::Ready => WireSetupState::Ready,
        SetupStatus::NotSetUp => WireSetupState::NotSetUp,
        SetupStatus::KeyRejected => WireSetupState::KeyRejected,
        SetupStatus::Unreachable => WireSetupState::Unreachable,
    }
}

fn to_wire_key_source(source: KeySource) -> WireKeySource {
    match source {
        KeySource::Page => WireKeySource::Page,
        KeySource::Environment => WireKeySource::Environment,
        KeySource::None => WireKeySource::None,
    }
}

fn to_wire_account_status(status: AccountStatus) -> WireConnectorAccountStatus {
    match status {
        AccountStatus::Connected => WireConnectorAccountStatus::Connected,
        AccountStatus::Expired => WireConnectorAccountStatus::Expired,
        AccountStatus::Removing => WireConnectorAccountStatus::Removing,
    }
}

fn build_account_summaries(
    active_rows: &[AccountRow],
    provider_accounts: &[ProviderAccount],
    connector_filter: Option<&str>,
) -> Vec<AccountSummary> {
    active_rows
        .iter()
        .filter(|row| row.state == AccountRowState::Active)
        .filter(|row| {
            connector_filter.is_none_or(|wanted| row.connector.eq_ignore_ascii_case(wanted))
        })
        .map(|row| AccountSummary {
            connector: row.connector.clone(),
            label: row.label.clone(),
            address: row.address.clone(),
            status: effective_row_status(row, provider_accounts),
            access: Access::from(row.access),
        })
        .collect()
}

fn format_active_label_list(active_rows: &[AccountRow], connector_filter: Option<&str>) -> String {
    let labels: Vec<&str> = active_rows
        .iter()
        .filter(|row| row.state == AccountRowState::Active)
        .filter(|row| {
            connector_filter.is_none_or(|wanted| row.connector.eq_ignore_ascii_case(wanted))
        })
        .map(|row| row.label.as_str())
        .collect();
    if labels.is_empty() {
        return "(none)".to_string();
    }
    labels.join(", ")
}

fn serialized_byte_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

pub(super) fn duration_to_ms(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn bounded_error_message(message: &str) -> String {
    let mut chars = message.chars();
    let truncated: String = chars.by_ref().take(MAX_ERROR_MESSAGE_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}
