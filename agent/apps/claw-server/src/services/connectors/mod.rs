//! Deep `connectors` service module: search, call, account selection, three-class action
//! classification, 24-hour duplicate change guard, plan gating, and private key custody.
//!
//! All provider details, wire shapes, session pins, and storage tables sit behind the
//! [`Connectors`] struct. Callers (the `run` host and cockpit HTTP routes) see only local
//! labels, local [`AccountId`]s, sanitized [`Inert`] replies, and structured outcomes.

pub mod inert;
mod key_store;
pub mod plan;
pub mod provider;
pub mod reviewed;
pub mod types;
pub mod validate;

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
pub use types::{
    Access, AccountId, AccountStatus, AccountSummary, ActionClass, ActionEffect, ActionHints,
    ActionSummary, Call, Called, ConnectorError, Found, KeySource, NeedsAccountReason,
    ProviderAccountId, Refusal, RejectKind, RequestId, Search, SendRefused, SetupStatus,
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
use key_store::KeyStore;
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, RwLock, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Environment variable that overrides the saved key in `connectors.json`.
pub const KEY_ENV: &str = "CLAW_CONNECTORS_KEY";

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
    /// How long the provider's `accounts()` list is cached (design 7.5: 30 s).
    pub account_list_ttl: Duration,
    /// How long hydrated `ActionSpec` entries stay cached.
    pub action_cache_ttl: Duration,
    /// Deadline for a single `Provider::run` call (design 7.3: 60 s).
    pub run_timeout: Duration,
    /// Age past which a `sending` ledger row reads as `unknown` (design 7.3: 90 s).
    pub sending_stale: Duration,
    /// How long change ledger rows are retained (design 7.3: 24 hours).
    pub ledger_retention: Duration,
    /// How often the background purge timer sweeps expired ledger rows.
    pub ledger_purge_interval: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            account_list_ttl: Duration::from_secs(30),
            action_cache_ttl: Duration::from_secs(10 * 60),
            run_timeout: Duration::from_secs(60),
            sending_stale: Duration::from_secs(90),
            ledger_retention: Duration::from_secs(24 * 60 * 60),
            ledger_purge_interval: Duration::from_secs(5 * 60),
        }
    }
}

/// Dependencies required to construct [`Connectors`].
pub struct Deps {
    pub db: Database,
    pub data_dir: PathBuf,
    pub billing: Billing,
    pub rules: PlanRules,
    pub waits: Waits,
    pub provider_factory: ProviderFactory,
    pub cancel: CancellationToken,
    /// Optional environment-variable key override (`CLAW_CONNECTORS_KEY`).
    pub env_key: Option<Secret>,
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

struct RuntimeState {
    provider_user_id: String,
    provider: Option<BuiltProvider>,
    setup: SetupStatus,
    key_source: KeySource,
    account_list_cache: Option<(Vec<ProviderAccount>, Instant)>,
    action_cache: HashMap<String, (ActionSpec, Instant)>,
}

type PendingDropSettles = Arc<StdMutex<HashMap<String, Vec<watch::Receiver<bool>>>>>;

struct Inner {
    db: ConnectorsDb,
    key_store: KeyStore,
    billing: Billing,
    rules: PlanRules,
    waits: Waits,
    provider_factory: ProviderFactory,
    env_key: Option<Secret>,
    state: Mutex<RuntimeState>,
    /// Shared lock around provider pin preparation: normal calls take a read lock, while
    /// ticket 04's post-sign-in address read holds the write lock across `prepare` and `run`
    /// so no concurrent call can drop the freshly signed-in account from pins mid-read.
    pub(crate) prepare_lock: RwLock<()>,
    configured_tx: watch::Sender<bool>,
    /// Set by ticket 04 while a connect request is open so key mutations refuse cleanly.
    request_open: AtomicBool,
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
        let purge_cancel = deps.cancel.child_token();

        let inner = Arc::new(Inner {
            db: db.clone(),
            key_store,
            billing: deps.billing,
            rules: deps.rules,
            waits: deps.waits.clone(),
            provider_factory: deps.provider_factory,
            env_key,
            state: Mutex::new(RuntimeState {
                provider_user_id,
                provider,
                setup,
                key_source,
                account_list_cache: None,
                action_cache: HashMap::new(),
            }),
            prepare_lock: RwLock::new(()),
            configured_tx,
            request_open: AtomicBool::new(false),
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
    ) -> Result<SetupStatus, ConnectorError> {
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

        let mut state = self.inner.state.lock().await;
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
            state.action_cache.clear();
            let _ = self.inner.configured_tx.send_replace(is_configured);
            return Ok(state.setup);
        }

        state.provider = Some(candidate);
        state.setup = SetupStatus::Ready;
        state.key_source = KeySource::Page;
        state.account_list_cache = Some((fresh_accounts, Instant::now()));
        state.action_cache.clear();
        let _ = self.inner.configured_tx.send_replace(true);
        Ok(SetupStatus::Ready)
    }

    /// Removes the saved key from `connectors.json` while keeping the random provider user id.
    /// Reverts `configured()` to false unless `CLAW_CONNECTORS_KEY` overrides the file.
    pub async fn forget_key(&self) -> Result<SetupStatus, ConnectorError> {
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

        let mut state = self.inner.state.lock().await;
        state.account_list_cache = None;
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
            return Ok(state.setup);
        }

        state.provider = None;
        state.key_source = KeySource::None;
        state.setup = SetupStatus::NotSetUp;
        let _ = self.inner.configured_tx.send_replace(false);
        Ok(SetupStatus::NotSetUp)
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
    ) -> Result<(), ConnectorError> {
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
        Ok(())
    }

    /// Executes one connector action as the named local account label (design 5, 7.1, 7.2, 7.3, 7.8).
    ///
    /// Enforces fixed invariant order:
    /// configured check -> plan (`UseConnectors`) -> meta/held refusal -> resolve action ->
    /// classify -> plan (`Change`) -> resolve account & access -> shallow input check ->
    /// `Provider::prepare` -> duplicate guard (changes only) -> `before_send` (non-reviewed) ->
    /// single `Provider::run` -> settle.
    pub async fn call<F>(&self, call: Call, before_send: F) -> Result<Called, ConnectorError>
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

        // 4. Validate optional explicit idempotency key early if blank.
        if let Some(ref key) = call.key
            && key.trim().is_empty()
        {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "key must not be empty when provided",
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
        let class = reviewed::classify_action(&spec.action, &spec.hints);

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

        let label = call.account.trim();
        if label.is_empty() {
            let labels = format_label_list(&connector_summaries);
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                format!(
                    "account is required for {}; available labels: {labels}",
                    spec.connector
                ),
            ));
        }

        let target_row = active_rows
            .iter()
            .find(|row| row.connector.eq_ignore_ascii_case(&spec.connector) && row.label == label);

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

        // 12. Dispatch by class: ReviewedRead, UnreviewedRead, or Change.
        match class {
            ActionClass::ReviewedRead => {
                // Never marks sent and never uses the duplicate guard.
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
            ActionClass::UnreviewedRead => {
                // Marks sent, never answered from the record.
                if let Err(refused) = before_send() {
                    return Err(ConnectorError::refused(Refusal::SendRefused, refused.0));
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
                    before_send,
                )
                .await
            }
        }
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
                        Ok(Called::Done { data: None })
                    } else {
                        Err(ConnectorError::refused(
                            Refusal::ReplyTooLarge,
                            "Provider reply exceeded 1 MB; narrow the input.",
                        ))
                    }
                } else {
                    Ok(Called::Done { data: Some(inert) })
                }
            }
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                if marked_sent {
                    Ok(Called::Done { data: None })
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

    async fn dispatch_change<F>(
        &self,
        provider: &Arc<dyn Provider>,
        spec: &ActionSpec,
        account_id: &AccountId,
        provider_account_id: &ProviderAccountId,
        call: &Call,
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

        let (attempt, previous_unknown_input_hash) = match claim {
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
                ..
            } => (attempt, previous_unknown_input_hash),
        };

        // Arm the drop guard immediately after the SQLite `sending` row commits.
        let mut drop_guard = ChangeDropGuard {
            db: self.inner.db.clone(),
            pending: self.inner.pending_drop_settles.clone(),
            handle: tokio::runtime::Handle::try_current().ok(),
            intent: intent.clone(),
            attempt: attempt.clone(),
            previous_unknown_input_hash: previous_unknown_input_hash.clone(),
            sent: false,
            disarmed: false,
        };

        // Call `before_send` once, after the durable `sending` row is committed.
        if let Err(refused) = before_send() {
            drop_guard.disarm();
            let _ = self
                .inner
                .db
                .release_attempt(
                    &intent,
                    &attempt,
                    previous_unknown_input_hash.as_deref(),
                    now_epoch_ms(),
                )
                .await;
            return Err(ConnectorError::refused(Refusal::SendRefused, refused.0));
        }

        // Point of no return: the send mark is set; if this future is dropped while
        // `provider.run` is awaited, `ChangeDropGuard` settles the row `unknown` at once.
        drop_guard.sent = true;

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
                })
            }
            Ok(Err(ProviderError::ReplyTooLarge { .. })) => {
                let _ = self
                    .inner
                    .db
                    .settle_done(&intent, &attempt, None, settle_now)
                    .await;
                drop_guard.disarm();
                Ok(Called::Done { data: None })
            }
            Ok(Err(ProviderError::NotSent(msg))) => {
                let _ = self
                    .inner
                    .db
                    .release_attempt(
                        &intent,
                        &attempt,
                        previous_unknown_input_hash.as_deref(),
                        settle_now,
                    )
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
                    .release_attempt(
                        &intent,
                        &attempt,
                        previous_unknown_input_hash.as_deref(),
                        settle_now,
                    )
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
                    .release_attempt(
                        &intent,
                        &attempt,
                        previous_unknown_input_hash.as_deref(),
                        settle_now,
                    )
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
                    .release_attempt(
                        &intent,
                        &attempt,
                        previous_unknown_input_hash.as_deref(),
                        settle_now,
                    )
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
        let (provider, persist_user_id) = {
            let state = self.inner.state.lock().await;
            let provider = state
                .provider
                .as_ref()
                .map(|built| built.provider.clone())
                .ok_or_else(|| {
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
            (provider, persist)
        };
        if let Some(user_id) = persist_user_id {
            let _ = self.inner.key_store.save(&user_id, None).await;
        }
        Ok(provider)
    }

    async fn fetch_provider_accounts(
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
                state.account_list_cache = Some((list.clone(), Instant::now()));
                if state.setup == SetupStatus::KeyRejected
                    || state.setup == SetupStatus::Unreachable
                {
                    state.setup = SetupStatus::Ready;
                }
                Ok(list)
            }
            Err(ProviderError::Unauthorized) => {
                let mut state = self.inner.state.lock().await;
                state.account_list_cache = None;
                state.setup = SetupStatus::KeyRejected;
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

    async fn decide_non_run_401(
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

    async fn resolve_action(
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
        self.inner.db.insert_account(&row).await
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
    previous_unknown_input_hash: Option<String>,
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
        let previous = self.previous_unknown_input_hash.clone();
        let sent = self.sent;
        handle.spawn(async move {
            let now = now_epoch_ms();
            if sent {
                let _ = db.settle_unknown(&intent, &attempt, now).await;
            } else {
                let _ = db
                    .release_attempt(&intent, &attempt, previous.as_deref(), now)
                    .await;
            }
            let _ = tx.send(true);
        });
    }
}

fn effective_row_status(row: &AccountRow, provider_accounts: &[ProviderAccount]) -> AccountStatus {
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

fn format_label_list(accounts: &[AccountSummary]) -> String {
    if accounts.is_empty() {
        return "(none)".to_string();
    }
    accounts
        .iter()
        .map(|acc| acc.label.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn serialized_byte_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

fn duration_to_ms(duration: Duration) -> i64 {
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
