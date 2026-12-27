//! In-memory `Synthetic` adapter implementing all nine `Provider` port methods.
//!
//! Models multiple projects and multiple users inside one shared state so isolation,
//! project-key replacement, pin enforcement (`prepare` before `run`), scripted failures,
//! scripted links, and request recording are exercised deterministically with zero network.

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
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;
use ulid::Ulid;
use url::Url;

pub const DEFAULT_PROJECT: &str = "proj_default";
/// Default provider user id used by [`Synthetic::hosted_factory`] in offline tests.
pub const DEFAULT_HOSTED_USER: &str = "usr_hosted";
/// Internal key registered by [`Synthetic::with_default_fixture`] for synthetic test worlds.
pub const SYNTHETIC_TEST_KEY: &str = "synthetic";
pub const DEFAULT_CONSENT_HOST: &str = "connect.composio.dev";
/// RFC 2606 `.test` consent host used by interactive synthetic test fixtures so tests never
/// contact any external domain.
pub const SYNTHETIC_INTERACTIVE_CONSENT_HOST: &str = "synthetic-consent.example.test";
pub const DEFAULT_FILE_HOST: &str = "files.composio.test";
const MAX_FILE_REDIRECTS: usize = 5;

/// Scripted response for `Synthetic`'s `Provider::fetch_file`.
#[derive(Debug, Clone)]
pub enum SyntheticFile {
    Bytes(Vec<u8>),
    Redirect(Url),
}

/// Scripted outcome for a `Provider::run` call.
#[derive(Clone)]
pub enum SyntheticOutcome {
    Succeed(Value),
    RefuseBeforeRun {
        kind: RejectKind,
        message: String,
    },
    /// Simulates HTTP 200 with an in-band failure (mapped to `ProviderError::Unclear`).
    Http200Failure(String),
    Unauthorized,
    /// Simulates a request that never left this computer.
    NotSent(String),
    /// Simulates dropping the reply after the request left.
    DropReplyAfterSending,
    /// Simulates a reply larger than 1 MB.
    OversizeReply,
    /// Pauses inside `run` after pin checks and request recording: signals `started`, waits
    /// for `release`, then yields `then`. Used to test racing calls and dropped futures.
    Gated {
        started: Arc<Notify>,
        release: Arc<Notify>,
        then: Box<SyntheticOutcome>,
    },
}

impl fmt::Debug for SyntheticOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Succeed(_) => f.write_str("Succeed(..)"),
            Self::RefuseBeforeRun { kind, message } => f
                .debug_struct("RefuseBeforeRun")
                .field("kind", kind)
                .field("message", message)
                .finish(),
            Self::Http200Failure(msg) => f.debug_tuple("Http200Failure").field(msg).finish(),
            Self::Unauthorized => f.write_str("Unauthorized"),
            Self::NotSent(msg) => f.debug_tuple("NotSent").field(msg).finish(),
            Self::DropReplyAfterSending => f.write_str("DropReplyAfterSending"),
            Self::OversizeReply => f.write_str("OversizeReply"),
            Self::Gated { then, .. } => f.debug_struct("Gated").field("then", then).finish(),
        }
    }
}

/// Scripted lifecycle behavior for a pending `Provider::link` account.
#[derive(Debug, Clone)]
pub enum SyntheticLinkOutcome {
    /// Transitions to `Active` on the next `accounts()` poll (or immediately when triggered),
    /// optionally exposing a display string and a confirmed identity-read address.
    Finish {
        display: Option<String>,
        confirmed_address: Option<String>,
    },
    /// Remains `Initiated` (person closed or abandoned the consent page).
    Abandon,
    /// Transitions to `Failed` (sign-in failed upstream).
    Fail,
    /// Transitions to `Expired` (link expired upstream).
    Expire,
    /// Finishes `Active` as a different confirmed account address.
    DifferentAddress {
        address: String,
        display: Option<String>,
    },
    /// Finishes `Active` with neither display string nor confirmed address.
    NoAddress,
}

/// One request recorded by `Synthetic` (never includes any secret key).
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedRequest {
    Catalog {
        user_id: String,
        query: Option<String>,
    },
    Search {
        user_id: String,
        query: String,
        connector: Option<String>,
        limit: u8,
    },
    Action {
        user_id: String,
        name: String,
    },
    Accounts {
        user_id: String,
    },
    Link {
        user_id: String,
        connector: String,
        alias: String,
    },
    Delete {
        user_id: String,
        account: ProviderAccountId,
    },
    Prepare {
        user_id: String,
        usable: Vec<ProviderAccountId>,
    },
    Run {
        user_id: String,
        account: ProviderAccountId,
        action: String,
        input: Value,
    },
    FetchFile {
        user_id: String,
        link: Url,
        limit: u64,
    },
}

#[derive(Debug, Clone)]
struct StoredAccount {
    project_id: String,
    user_id: String,
    account: ProviderAccount,
    /// Optional address returned when an identity-read action runs for this account.
    confirmed_address: Option<String>,
    pending_transition: Option<SyntheticLinkOutcome>,
    /// Interactive fixture countdown before a pending link transitions.
    polls_until_transition: u8,
}

struct World {
    provider_name: String,
    consent_hosts: Vec<String>,
    file_hosts: Vec<String>,
    /// Maps accepted API key -> project id.
    accepted_keys: HashMap<String, String>,
    unreachable: bool,
    catalog: Vec<ConnectorInfo>,
    actions: HashMap<String, ActionSpec>,
    accounts: Vec<StoredAccount>,
    /// Last prepared account pin set per `(project_id, user_id)`.
    prepared_pins: HashMap<(String, String), HashSet<ProviderAccountId>>,
    /// One-shot queued errors for `accounts()`.
    accounts_errors: VecDeque<Result<(), ProviderError>>,
    /// Persistent error override for `accounts()` when set.
    persistent_accounts_error: Option<ProviderError>,
    /// Persistent error override for `catalog()` when set.
    persistent_catalog_error: Option<ProviderError>,
    /// One-shot queued outcomes for `prepare()`.
    prepare_outcomes: VecDeque<Result<(), ProviderError>>,
    /// Persistent error override for `prepare()` when set.
    persistent_prepare_error: Option<ProviderError>,
    /// Per-action queued outcomes for `run()`.
    action_outcomes: HashMap<String, VecDeque<SyntheticOutcome>>,
    /// Global queued outcomes for `run()` (consulted after per-action queue).
    run_outcomes: VecDeque<SyntheticOutcome>,
    /// Queued scripted link outcomes.
    link_outcomes: VecDeque<SyntheticLinkOutcome>,
    /// Optional automatic link completion for interactive synthetic fixture mode:
    /// number of `accounts()` polls before an unscripted pending link finishes with a synthetic
    /// `*@example.test` address. Left `None` by `with_default_fixture()` so tests keep full
    /// explicit control over link timing.
    auto_finish_after_polls: Option<u8>,
    /// Per-connector counter for synthetic interactive addresses (`personal@example.test`,
    /// `work@example.test`, etc.).
    auto_finish_counts: HashMap<String, usize>,
    /// Optional override for the next `link` redirect URL (tests non-https / foreign host).
    link_urls: VecDeque<Url>,
    /// Queued errors for `delete()`.
    delete_outcomes: VecDeque<Result<(), ProviderError>>,
    /// Optional one-shot gate pausing the next `delete()` call (`started`, `release`).
    delete_gate: Option<(Arc<Notify>, Arc<Notify>)>,
    /// Optional one-shot gate pausing the next `catalog()` call (`started`, `release`).
    catalog_gate: Option<(Arc<Notify>, Arc<Notify>)>,
    /// Scripted file downloads and redirects keyed by URL string.
    files: HashMap<String, SyntheticFile>,
    /// Most recently created pending account id from `link()`.
    latest_linked_id: Option<ProviderAccountId>,
    requests: Vec<RecordedRequest>,
}

/// Shared in-memory provider backing one or more `SyntheticProvider` handles.
#[derive(Clone)]
pub struct Synthetic {
    world: Arc<Mutex<World>>,
}

impl fmt::Debug for Synthetic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately omit `accepted_keys` so no key can ever leak through `Debug`.
        let Ok(world) = self.world.lock() else {
            return f.write_str("Synthetic(<locked>)");
        };
        f.debug_struct("Synthetic")
            .field("provider_name", &world.provider_name)
            .field("unreachable", &world.unreachable)
            .field("accounts_count", &world.accounts.len())
            .field("actions_count", &world.actions.len())
            .field("requests_count", &world.requests.len())
            .finish()
    }
}

impl Synthetic {
    /// Creates an empty synthetic world with no accepted keys yet.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            world: Arc::new(Mutex::new(World {
                provider_name: "Synthetic".to_string(),
                consent_hosts: vec![DEFAULT_CONSENT_HOST.to_string()],
                file_hosts: vec![DEFAULT_FILE_HOST.to_string()],
                accepted_keys: HashMap::new(),
                unreachable: false,
                catalog: Vec::new(),
                actions: HashMap::new(),
                accounts: Vec::new(),
                prepared_pins: HashMap::new(),
                accounts_errors: VecDeque::new(),
                persistent_accounts_error: None,
                persistent_catalog_error: None,
                prepare_outcomes: VecDeque::new(),
                persistent_prepare_error: None,
                action_outcomes: HashMap::new(),
                run_outcomes: VecDeque::new(),
                link_outcomes: VecDeque::new(),
                auto_finish_after_polls: None,
                auto_finish_counts: HashMap::new(),
                link_urls: VecDeque::new(),
                delete_outcomes: VecDeque::new(),
                delete_gate: None,
                catalog_gate: None,
                files: HashMap::new(),
                latest_linked_id: None,
                requests: Vec::new(),
            })),
        }
    }

    /// Creates a synthetic world preloaded with the default synthetic project, featured
    /// connectors (Gmail, Google Calendar, Slack), and representative reviewed, unreviewed,
    /// held, and change actions.
    #[must_use]
    pub fn with_default_fixture() -> Self {
        let synthetic = Self::empty();
        synthetic.accept_key(SYNTHETIC_TEST_KEY, DEFAULT_PROJECT);
        synthetic.register_connector(ConnectorInfo {
            id: "gmail".to_string(),
            name: "Gmail".to_string(),
            summary: "Read and send email with Gmail.".to_string(),
            logo_url: None,
            category: Some("Email".to_string()),
        });
        synthetic.register_connector(ConnectorInfo {
            id: "googlecalendar".to_string(),
            name: "Google Calendar".to_string(),
            summary: "Read and manage Google Calendar events.".to_string(),
            logo_url: None,
            category: Some("Calendar".to_string()),
        });
        synthetic.register_connector(ConnectorInfo {
            id: "slack".to_string(),
            name: "Slack".to_string(),
            summary: "Read and post Slack messages.".to_string(),
            logo_url: None,
            category: Some("Messaging".to_string()),
        });

        for spec in default_actions() {
            synthetic.register_action(spec);
        }
        if let Ok(default_file_url) = Url::parse(&format!(
            "https://{DEFAULT_FILE_HOST}/default/attachment.pdf"
        )) {
            synthetic.register_file(
                &default_file_url,
                b"%PDF-1.4 synthetic-attachment\n".to_vec(),
            );
        }
        synthetic
    }

    /// Creates a synthetic world for interactive synthetic test sessions: uses an RFC 2606
    /// `.test` consent host (zero outbound network) and automatically completes unscripted
    /// sign-in links after two `accounts()` polls with a confirmed `*@example.test` address.
    #[must_use]
    pub fn with_interactive_fixture() -> Self {
        let synthetic = Self::with_default_fixture();
        {
            let mut world = synthetic.lock_world();
            world.consent_hosts = vec![SYNTHETIC_INTERACTIVE_CONSENT_HOST.to_string()];
            world.auto_finish_after_polls = Some(2);
        }
        synthetic
    }

    /// Returns a `HostedProviderFactory` backed by this shared `Synthetic` world under
    /// [`DEFAULT_HOSTED_USER`].
    #[must_use]
    pub fn hosted_factory(&self) -> HostedProviderFactory {
        self.hosted_factory_for(DEFAULT_HOSTED_USER)
    }

    /// Returns a `HostedProviderFactory` backed by this shared `Synthetic` world bound to a
    /// specific synthetic provider user id (for cross-user isolation tests).
    #[must_use]
    pub fn hosted_factory_for(&self, user_id: impl Into<String>) -> HostedProviderFactory {
        let shared = self.clone();
        let user_id = user_id.into();
        Arc::new(move |_billing: &Billing| {
            let (name, consent_hosts) = {
                let world = shared.lock_world();
                (world.provider_name.clone(), world.consent_hosts.clone())
            };
            Some(BuiltProvider {
                provider: Arc::new(SyntheticProvider {
                    world: shared.world.clone(),
                    key: Secret::new(SYNTHETIC_TEST_KEY.to_string()),
                    user_id: user_id.clone(),
                }),
                name,
                consent_hosts,
            })
        })
    }

    /// Builds one `Provider` handle bound to a specific `(key, user_id)`.
    #[must_use]
    pub fn provider_for(&self, key: Secret, user_id: impl Into<String>) -> Arc<dyn Provider> {
        Arc::new(SyntheticProvider {
            world: self.world.clone(),
            key,
            user_id: user_id.into(),
        })
    }

    pub fn accept_key(&self, key: impl Into<String>, project_id: impl Into<String>) {
        self.lock_world()
            .accepted_keys
            .insert(key.into(), project_id.into());
    }

    pub fn revoke_key(&self, key: &str) {
        self.lock_world().accepted_keys.remove(key);
    }

    pub fn set_unreachable(&self, unreachable: bool) {
        self.lock_world().unreachable = unreachable;
    }

    pub fn set_provider_name(&self, name: impl Into<String>) {
        self.lock_world().provider_name = name.into();
    }

    pub fn set_account_identity(
        &self,
        id: &ProviderAccountId,
        display: Option<String>,
        confirmed_address: Option<String>,
    ) {
        let mut world = self.lock_world();
        if let Some(entry) = world.accounts.iter_mut().find(|a| a.account.id == *id) {
            entry.account.display = display;
            entry.confirmed_address = confirmed_address;
        }
    }

    #[must_use]
    pub fn latest_linked_account_id(&self) -> Option<ProviderAccountId> {
        self.lock_world().latest_linked_id.clone()
    }

    pub fn gate_next_delete(&self, started: Arc<Notify>, release: Arc<Notify>) {
        self.lock_world().delete_gate = Some((started, release));
    }

    pub fn gate_next_catalog(&self, started: Arc<Notify>, release: Arc<Notify>) {
        self.lock_world().catalog_gate = Some((started, release));
    }

    pub fn register_connector(&self, info: ConnectorInfo) {
        let mut world = self.lock_world();
        world.catalog.retain(|existing| existing.id != info.id);
        world.catalog.push(info);
    }

    pub fn set_catalog(&self, items: Vec<ConnectorInfo>) {
        self.lock_world().catalog = items;
    }

    pub fn register_action(&self, spec: ActionSpec) {
        self.lock_world().actions.insert(spec.action.clone(), spec);
    }

    pub fn add_account(
        &self,
        project_id: impl Into<String>,
        user_id: impl Into<String>,
        account: ProviderAccount,
        confirmed_address: Option<String>,
    ) {
        let mut world = self.lock_world();
        world
            .accounts
            .retain(|existing| existing.account.id != account.id);
        world.accounts.push(StoredAccount {
            project_id: project_id.into(),
            user_id: user_id.into(),
            account,
            confirmed_address,
            pending_transition: None,
            polls_until_transition: 0,
        });
    }

    pub fn set_account_status(&self, id: &ProviderAccountId, status: ProviderAccountStatus) {
        let mut world = self.lock_world();
        if let Some(entry) = world.accounts.iter_mut().find(|a| a.account.id == *id) {
            entry.account.status = status;
        }
    }

    pub fn set_account_disabled(&self, id: &ProviderAccountId, disabled: bool) {
        let mut world = self.lock_world();
        if let Some(entry) = world.accounts.iter_mut().find(|a| a.account.id == *id) {
            entry.account.disabled = disabled;
        }
    }

    pub fn remove_account(&self, id: &ProviderAccountId) {
        self.lock_world()
            .accounts
            .retain(|entry| entry.account.id != *id);
    }

    pub fn has_account(&self, id: &ProviderAccountId) -> bool {
        self.lock_world()
            .accounts
            .iter()
            .any(|entry| entry.account.id == *id)
    }

    pub fn push_accounts_outcome(&self, outcome: Result<(), ProviderError>) {
        self.lock_world().accounts_errors.push_back(outcome);
    }

    pub fn set_persistent_accounts_error(&self, error: Option<ProviderError>) {
        self.lock_world().persistent_accounts_error = error;
    }

    pub fn set_persistent_catalog_error(&self, error: Option<ProviderError>) {
        self.lock_world().persistent_catalog_error = error;
    }

    pub fn push_prepare_outcome(&self, outcome: Result<(), ProviderError>) {
        self.lock_world().prepare_outcomes.push_back(outcome);
    }

    pub fn set_persistent_prepare_error(&self, error: Option<ProviderError>) {
        self.lock_world().persistent_prepare_error = error;
    }

    pub fn push_run_outcome(&self, outcome: SyntheticOutcome) {
        self.lock_world().run_outcomes.push_back(outcome);
    }

    pub fn push_action_outcome(&self, action: impl Into<String>, outcome: SyntheticOutcome) {
        self.lock_world()
            .action_outcomes
            .entry(action.into())
            .or_default()
            .push_back(outcome);
    }

    pub fn push_link_outcome(&self, outcome: SyntheticLinkOutcome) {
        self.lock_world().link_outcomes.push_back(outcome);
    }

    pub fn push_link_url(&self, url: Url) {
        self.lock_world().link_urls.push_back(url);
    }

    pub fn push_delete_outcome(&self, outcome: Result<(), ProviderError>) {
        self.lock_world().delete_outcomes.push_back(outcome);
    }

    pub fn register_file(&self, url: &Url, bytes: Vec<u8>) {
        self.lock_world()
            .files
            .insert(url.to_string(), SyntheticFile::Bytes(bytes));
    }

    pub fn register_file_redirect(&self, from: &Url, to: Url) {
        self.lock_world()
            .files
            .insert(from.to_string(), SyntheticFile::Redirect(to));
    }

    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.lock_world().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.lock_world().requests.clear();
    }

    #[must_use]
    pub fn run_count(&self) -> usize {
        self.lock_world()
            .requests
            .iter()
            .filter(|req| matches!(req, RecordedRequest::Run { .. }))
            .count()
    }

    #[must_use]
    pub fn prepare_calls(&self) -> Vec<Vec<ProviderAccountId>> {
        self.lock_world()
            .requests
            .iter()
            .filter_map(|req| match req {
                RecordedRequest::Prepare { usable, .. } => Some(usable.clone()),
                _ => None,
            })
            .collect()
    }

    fn lock_world(&self) -> std::sync::MutexGuard<'_, World> {
        self.world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct SyntheticProvider {
    world: Arc<Mutex<World>>,
    key: Secret,
    user_id: String,
}

impl fmt::Debug for SyntheticProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyntheticProvider")
            .field("key", &self.key)
            .field("user_id", &self.user_id)
            .finish()
    }
}

impl SyntheticProvider {
    fn lock_world(&self) -> std::sync::MutexGuard<'_, World> {
        self.world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn auth_project(&self, world: &World) -> Result<String, ProviderError> {
        if world.unreachable {
            return Err(ProviderError::NotSent(
                "synthetic provider is unreachable".to_string(),
            ));
        }
        world
            .accepted_keys
            .get(self.key.expose())
            .cloned()
            .ok_or(ProviderError::Unauthorized)
    }
}

#[async_trait::async_trait]
impl Provider for SyntheticProvider {
    async fn catalog(&self, query: Option<&str>) -> Result<Vec<ConnectorInfo>, ProviderError> {
        let gate = self.lock_world().catalog_gate.take();
        if let Some((started, release)) = gate {
            started.notify_waiters();
            release.notified().await;
        }
        let mut world = self.lock_world();
        world.requests.push(RecordedRequest::Catalog {
            user_id: self.user_id.clone(),
            query: query.map(str::to_string),
        });
        if let Some(err) = world.persistent_catalog_error.clone() {
            return Err(err);
        }
        let _project = self.auth_project(&world)?;
        let needle = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_ascii_lowercase);
        let items = world
            .catalog
            .iter()
            .filter(|item| match &needle {
                None => true,
                Some(q) => {
                    item.id.to_ascii_lowercase().contains(q)
                        || item.name.to_ascii_lowercase().contains(q)
                        || item.summary.to_ascii_lowercase().contains(q)
                }
            })
            .cloned()
            .collect();
        Ok(items)
    }

    async fn search(
        &self,
        query: &str,
        connector: Option<&str>,
        limit: u8,
    ) -> Result<Vec<ActionSpec>, ProviderError> {
        let mut world = self.lock_world();
        let _project = self.auth_project(&world)?;
        world.requests.push(RecordedRequest::Search {
            user_id: self.user_id.clone(),
            query: query.to_string(),
            connector: connector.map(str::to_string),
            limit,
        });
        let needle = query.trim().to_ascii_lowercase();
        let connector_filter = connector.map(str::to_ascii_lowercase);
        let mut matches: Vec<ActionSpec> = world
            .actions
            .values()
            .filter(|spec| {
                if let Some(ref wanted) = connector_filter
                    && spec.connector.to_ascii_lowercase() != *wanted
                {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                let haystack = format!(
                    "{} {} {} {}",
                    spec.action, spec.connector, spec.title, spec.summary
                )
                .to_ascii_lowercase();
                needle
                    .split_whitespace()
                    .any(|term| haystack.contains(term))
            })
            .cloned()
            .collect();
        matches.sort_by(|a, b| a.action.cmp(&b.action));
        matches.truncate(usize::from(limit));
        Ok(matches)
    }

    async fn action(&self, name: &str) -> Result<Option<ActionSpec>, ProviderError> {
        let mut world = self.lock_world();
        let _project = self.auth_project(&world)?;
        world.requests.push(RecordedRequest::Action {
            user_id: self.user_id.clone(),
            name: name.to_string(),
        });
        let found = world
            .actions
            .values()
            .find(|spec| spec.action.eq_ignore_ascii_case(name))
            .cloned();
        Ok(found)
    }

    async fn accounts(&self) -> Result<Vec<ProviderAccount>, ProviderError> {
        let mut world = self.lock_world();
        world.requests.push(RecordedRequest::Accounts {
            user_id: self.user_id.clone(),
        });
        if let Some(err) = world.persistent_accounts_error.clone() {
            return Err(err);
        }
        if let Some(queued) = world.accounts_errors.pop_front() {
            queued?;
        }
        let project_id = self.auth_project(&world)?;

        // Advance any pending scripted link transitions belonging to this `(project, user)`.
        for entry in &mut world.accounts {
            if entry.project_id != project_id || entry.user_id != self.user_id {
                continue;
            }
            if entry.polls_until_transition > 0 {
                entry.polls_until_transition -= 1;
                if entry.polls_until_transition > 0 {
                    continue;
                }
            }
            if let Some(transition) = entry.pending_transition.take() {
                match transition {
                    SyntheticLinkOutcome::Finish {
                        display,
                        confirmed_address,
                    } => {
                        entry.account.status = ProviderAccountStatus::Active;
                        entry.account.display = display;
                        entry.confirmed_address = confirmed_address;
                    }
                    SyntheticLinkOutcome::Abandon => {
                        entry.account.status = ProviderAccountStatus::Initiated;
                    }
                    SyntheticLinkOutcome::Fail => {
                        entry.account.status = ProviderAccountStatus::Failed;
                    }
                    SyntheticLinkOutcome::Expire => {
                        entry.account.status = ProviderAccountStatus::Expired;
                    }
                    SyntheticLinkOutcome::DifferentAddress { address, display } => {
                        entry.account.status = ProviderAccountStatus::Active;
                        entry.account.display = display;
                        entry.confirmed_address = Some(address);
                    }
                    SyntheticLinkOutcome::NoAddress => {
                        entry.account.status = ProviderAccountStatus::Active;
                        entry.account.display = None;
                        entry.confirmed_address = None;
                    }
                }
            }
        }

        let accounts = world
            .accounts
            .iter()
            .filter(|entry| entry.project_id == project_id && entry.user_id == self.user_id)
            .map(|entry| entry.account.clone())
            .collect();
        Ok(accounts)
    }

    async fn link(&self, connector: &str, alias: &str) -> Result<Link, ProviderError> {
        let mut world = self.lock_world();
        let project_id = self.auth_project(&world)?;
        world.requests.push(RecordedRequest::Link {
            user_id: self.user_id.clone(),
            connector: connector.to_string(),
            alias: alias.to_string(),
        });
        if !world
            .catalog
            .iter()
            .any(|item| item.id.eq_ignore_ascii_case(connector))
        {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NoManagedAuth,
                message: format!("connector '{connector}' does not support managed sign-in"),
            });
        }
        let pending_id = ProviderAccountId::generate();
        let connector_lc = connector.to_ascii_lowercase();
        let (transition, polls_until_transition) = match world.link_outcomes.pop_front() {
            Some(outcome) => (Some(outcome), 0),
            None => match world.auto_finish_after_polls {
                Some(polls) => {
                    let count = world
                        .auto_finish_counts
                        .entry(connector_lc.clone())
                        .or_insert(0);
                    *count += 1;
                    let addr = synthetic_interactive_address(&connector_lc, *count);
                    (
                        Some(SyntheticLinkOutcome::Finish {
                            display: Some(addr.clone()),
                            confirmed_address: Some(addr),
                        }),
                        polls,
                    )
                }
                None => (None, 0),
            },
        };
        let redirect_url = match world.link_urls.pop_front() {
            Some(url) => url,
            None => {
                let consent_host = world
                    .consent_hosts
                    .first()
                    .map(String::as_str)
                    .unwrap_or(DEFAULT_CONSENT_HOST);
                Url::parse(&format!("https://{consent_host}/link/{}", Ulid::new()))
                    .map_err(|err| ProviderError::Unclear(err.to_string()))?
            }
        };
        world.accounts.push(StoredAccount {
            project_id,
            user_id: self.user_id.clone(),
            account: ProviderAccount {
                id: pending_id.clone(),
                connector: connector_lc,
                status: ProviderAccountStatus::Initiated,
                disabled: false,
                display: None,
            },
            confirmed_address: None,
            pending_transition: transition,
            polls_until_transition,
        });
        world.latest_linked_id = Some(pending_id.clone());
        Ok(Link {
            pending_account_id: pending_id,
            redirect_url,
        })
    }

    async fn delete(&self, account: &ProviderAccountId) -> Result<(), ProviderError> {
        let gate = self.lock_world().delete_gate.take();
        if let Some((started, release)) = gate {
            started.notify_waiters();
            release.notified().await;
        }
        let mut world = self.lock_world();
        let project_id = self.auth_project(&world)?;
        world.requests.push(RecordedRequest::Delete {
            user_id: self.user_id.clone(),
            account: account.clone(),
        });
        if let Some(queued) = world.delete_outcomes.pop_front() {
            queued?;
        }
        let before = world.accounts.len();
        world.accounts.retain(|entry| {
            !(entry.project_id == project_id
                && entry.user_id == self.user_id
                && entry.account.id == *account)
        });
        if world.accounts.len() == before {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::NotFound,
                message: format!("account '{}' not found for this user", account.as_str()),
            });
        }
        Ok(())
    }

    async fn prepare(&self, usable: &[ProviderAccountId]) -> Result<(), ProviderError> {
        let mut world = self.lock_world();
        world.requests.push(RecordedRequest::Prepare {
            user_id: self.user_id.clone(),
            usable: usable.to_vec(),
        });
        if let Some(err) = world.persistent_prepare_error.clone() {
            return Err(err);
        }
        if let Some(queued) = world.prepare_outcomes.pop_front() {
            queued?;
        }
        let project_id = self.auth_project(&world)?;
        // Reject any account id that does not belong to this `(project_id, user_id)`.
        for id in usable {
            let owned = world.accounts.iter().any(|entry| {
                entry.project_id == project_id
                    && entry.user_id == self.user_id
                    && entry.account.id == *id
            });
            if !owned {
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::Permission,
                    message: "cannot prepare an account outside this user".to_string(),
                });
            }
        }
        let set: HashSet<ProviderAccountId> = usable.iter().cloned().collect();
        world
            .prepared_pins
            .insert((project_id, self.user_id.clone()), set);
        Ok(())
    }

    async fn run(
        &self,
        account: &ProviderAccountId,
        action: &ActionSpec,
        input: &Value,
    ) -> Result<Inert, ProviderError> {
        if account.as_str().eq_ignore_ascii_case("instant_account") {
            return Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::BadInput,
                message: "instant_account is not permitted".to_string(),
            });
        }

        let outcome = {
            let mut world = self.lock_world();
            let project_id = self.auth_project(&world)?;
            world.requests.push(RecordedRequest::Run {
                user_id: self.user_id.clone(),
                account: account.clone(),
                action: action.action.clone(),
                input: input.clone(),
            });

            // Enforce ownership and session pin set from the last `prepare`.
            let confirmed_address = match world.accounts.iter().find(|entry| {
                entry.project_id == project_id
                    && entry.user_id == self.user_id
                    && entry.account.id == *account
            }) {
                Some(stored) => stored.confirmed_address.clone(),
                None => {
                    return Err(ProviderError::RefusedBeforeRun {
                        kind: RejectKind::Permission,
                        message: "account does not belong to this user".to_string(),
                    });
                }
            };
            let pinned = world
                .prepared_pins
                .get(&(project_id.clone(), self.user_id.clone()))
                .is_some_and(|pins| pins.contains(account));
            if !pinned {
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::NotPrepared,
                    message: "account was not included in the last prepare".to_string(),
                });
            }

            // Pick scripted outcome: per-action queue first, then global queue, else default.
            let queued = world
                .action_outcomes
                .get_mut(&action.action)
                .and_then(VecDeque::pop_front)
                .or_else(|| world.run_outcomes.pop_front());
            match queued {
                Some(outcome) => outcome,
                None => default_run_reply(action, confirmed_address.as_deref(), input),
            }
        };

        resolve_outcome(outcome).await
    }

    async fn fetch_file(&self, link: &Url, limit: u64) -> Result<Vec<u8>, ProviderError> {
        let mut world = self.lock_world();
        let _project = self.auth_project(&world)?;
        world.requests.push(RecordedRequest::FetchFile {
            user_id: self.user_id.clone(),
            link: link.clone(),
            limit,
        });

        let mut current = link.clone();
        for hop in 0..=MAX_FILE_REDIRECTS {
            validate_synthetic_file_url(&current, &world.file_hosts)?;
            let Some(entry) = world.files.get(current.as_str()).cloned() else {
                return Err(ProviderError::RefusedBeforeRun {
                    kind: RejectKind::NotFound,
                    message: "scripted file not found".to_string(),
                });
            };
            match entry {
                SyntheticFile::Redirect(next) => {
                    if hop == MAX_FILE_REDIRECTS {
                        return Err(ProviderError::RefusedBeforeRun {
                            kind: RejectKind::Permission,
                            message: "file download exceeded maximum redirects".to_string(),
                        });
                    }
                    validate_synthetic_file_url(&next, &world.file_hosts)?;
                    current = next;
                }
                SyntheticFile::Bytes(bytes) => {
                    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
                        return Err(ProviderError::ReplyTooLarge { bytes: bytes.len() });
                    }
                    return Ok(bytes);
                }
            }
        }
        Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            message: "file download exceeded maximum redirects".to_string(),
        })
    }
}

fn validate_synthetic_file_url(url: &Url, allowed_hosts: &[String]) -> Result<(), ProviderError> {
    if !url.scheme().eq_ignore_ascii_case("https") {
        return Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            message: "file downloads require https".to_string(),
        });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            message: "file URL must not contain credentials".to_string(),
        });
    }
    let host = url.host_str().unwrap_or_default();
    if !allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
    {
        return Err(ProviderError::RefusedBeforeRun {
            kind: RejectKind::Permission,
            message: "file host is not on the allow-list".to_string(),
        });
    }
    Ok(())
}

async fn resolve_outcome(mut outcome: SyntheticOutcome) -> Result<Inert, ProviderError> {
    loop {
        match outcome {
            SyntheticOutcome::Succeed(value) => return Ok(Inert::new(value)),
            SyntheticOutcome::RefuseBeforeRun { kind, message } => {
                return Err(ProviderError::RefusedBeforeRun { kind, message });
            }
            SyntheticOutcome::Http200Failure(message) => {
                return Err(ProviderError::Unclear(format!(
                    "provider returned HTTP 200 failure: {message}"
                )));
            }
            SyntheticOutcome::Unauthorized => return Err(ProviderError::Unauthorized),
            SyntheticOutcome::NotSent(message) => return Err(ProviderError::NotSent(message)),
            SyntheticOutcome::DropReplyAfterSending => {
                return Err(ProviderError::Unclear(
                    "connection dropped after sending request".to_string(),
                ));
            }
            SyntheticOutcome::OversizeReply => {
                return Err(ProviderError::ReplyTooLarge {
                    bytes: 2 * 1024 * 1024,
                });
            }
            SyntheticOutcome::Gated {
                started,
                release,
                then,
            } => {
                started.notify_waiters();
                release.notified().await;
                outcome = *then;
            }
        }
    }
}

fn synthetic_interactive_address(connector: &str, sequence: usize) -> String {
    match (connector, sequence) {
        ("gmail", 1) => "personal@example.test".to_string(),
        ("gmail", 2) => "work@example.test".to_string(),
        ("googlecalendar", 1) => "work@example.test".to_string(),
        ("googlecalendar", 2) => "personal@example.test".to_string(),
        ("slack", 1) => "work@example.test".to_string(),
        _ => format!("{connector}-{sequence}@example.test"),
    }
}

fn default_run_reply(
    action: &ActionSpec,
    confirmed_address: Option<&str>,
    input: &Value,
) -> SyntheticOutcome {
    match action.action.as_str() {
        "GMAIL_GET_PROFILE" => {
            if let Some(addr) = confirmed_address {
                SyntheticOutcome::Succeed(json!({ "emailAddress": addr }))
            } else {
                SyntheticOutcome::Succeed(json!({}))
            }
        }
        "GOOGLECALENDAR_GET_CURRENT_USER" => {
            if let Some(addr) = confirmed_address {
                SyntheticOutcome::Succeed(json!({ "email": addr }))
            } else {
                SyntheticOutcome::Succeed(json!({}))
            }
        }
        "GMAIL_GET_ATTACHMENT" => {
            let name = input
                .get("file_name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("attachment.pdf");
            SyntheticOutcome::Succeed(json!({
                "file": {
                    "name": name,
                    "mimetype": "application/pdf",
                    "s3url": format!("https://{DEFAULT_FILE_HOST}/default/attachment.pdf"),
                }
            }))
        }
        _ => SyntheticOutcome::Succeed(json!({
            "ok": true,
            "action": action.action,
            "input": input,
        })),
    }
}

fn default_actions() -> Vec<ActionSpec> {
    vec![
        ActionSpec {
            action: "GMAIL_FETCH_EMAILS".to_string(),
            connector: "gmail".to_string(),
            title: "Fetch emails".to_string(),
            summary: "Search and list Gmail messages.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_results": { "type": "integer" },
                    "verbose": { "type": "boolean" },
                    "user_id": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GMAIL_FETCH_MESSAGE_BY_MESSAGE_ID".to_string(),
            connector: "gmail".to_string(),
            title: "Fetch message by id".to_string(),
            summary: "Fetch one Gmail message by id.".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["message_id"],
                "properties": {
                    "message_id": { "type": "string" },
                    "format": { "type": "string", "enum": ["minimal", "metadata", "full", "raw"] },
                    "user_id": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GMAIL_GET_PROFILE".to_string(),
            connector: "gmail".to_string(),
            title: "Get Gmail profile".to_string(),
            summary: "Return the authenticated Gmail profile.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "user_id": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GMAIL_GET_ATTACHMENT".to_string(),
            connector: "gmail".to_string(),
            title: "Get attachment".to_string(),
            summary: "Download a Gmail message attachment.".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["message_id", "attachment_id", "file_name"],
                "properties": {
                    "message_id": { "type": "string" },
                    "attachment_id": { "type": "string" },
                    "file_name": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GOOGLECALENDAR_GET_CURRENT_USER".to_string(),
            connector: "googlecalendar".to_string(),
            title: "Get current calendar user".to_string(),
            summary: "Identify the authenticated Google Calendar user.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GOOGLECALENDAR_EVENTS_LIST".to_string(),
            connector: "googlecalendar".to_string(),
            title: "List calendar events".to_string(),
            summary: "List events from a Google Calendar.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "calendar_id": { "type": "string" },
                    "query": { "type": "string" },
                    "time_min": { "type": "string" },
                    "time_max": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
            connector: "googlecalendar".to_string(),
            title: "Create event".to_string(),
            summary: "Create a Google Calendar event.".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["summary", "start_datetime"],
                "properties": {
                    "calendar_id": { "type": "string" },
                    "summary": { "type": "string" },
                    "start_datetime": { "type": "string" },
                    "timezone": { "type": "string" },
                    "event_duration_hour": { "type": "integer" },
                    "create_meeting_room": { "type": "boolean" },
                    "send_updates": { "type": "string", "enum": ["all", "externalOnly", "none"] },
                    "meta": { "type": "object" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                create: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "SLACK_LIST_MESSAGES".to_string(),
            connector: "slack".to_string(),
            title: "List Slack messages".to_string(),
            summary: "Read recent messages in a Slack channel.".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["channel"],
                "properties": {
                    "channel": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                read_only: true,
                ..Default::default()
            },
        },
        ActionSpec {
            action: "SLACK_SEND_MESSAGE".to_string(),
            connector: "slack".to_string(),
            title: "Send Slack message".to_string(),
            summary: "Post a message to a Slack channel.".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["channel", "text"],
                "properties": {
                    "channel": { "type": "string" },
                    "text": { "type": "string" }
                },
                "additionalProperties": false
            }),
            hints: ActionHints {
                create: true,
                ..Default::default()
            },
        },
    ]
}
