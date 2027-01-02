//! In-memory connect-request registry and state machine (design sections 7.4, 7.5, and 9).
//!
//! Enforces:
//! - One open connect request per computer (join on same connector + label, busy otherwise).
//! - Three independent clocks started on entering each state: `asked` (20 m), `authorizing` (10 m),
//!   and `confirm_identity` (10 m).
//! - Consent URL validation (`https` + adapter-allowed host) before opening any tab.
//! - Every non-success ending closes the consent tab and its pop-ups (`PersonTabs::close`);
//!   success uses `PersonTabs::finish`.
//! - Cancel and Not now always win: the pending account is deleted even if it just turned active.
//! - Tab-closed and authorizing-timeout re-read once and rescue an active sign-in through the
//!   reconnect identity table (7.5), never bypassing `confirm_identity`.
//! - Continue again from `authorizing` or `confirm_identity` cleans up the prior account/tab and
//!   opens exactly one fresh link with a restarted `authorizing` clock.
//! - Post-sign-in address read holds `prepare_lock.write()` across `prepare` and `run` so no
//!   concurrent call drops the unrecorded account from session pins mid-read.
//! - Ended-without-connecting requests are remembered for 10 minutes with no failure cause.

use super::{
    ACCOUNT_LIMIT, Connectors, account_view_from_row, duration_to_ms, effective_row_status,
    format_epoch_ms_iso8601,
    plan::PlanAsk,
    provider::{BuiltProvider, Provider, ProviderAccount, ProviderAccountStatus, ProviderError},
    reviewed,
    tabs::{Place, TabError},
    types::{
        Access, AccountId, AccountStatus, AccountView, Confirm, ConnectAsk, ConnectState,
        ConnectorError, Overview, ProviderAccountId, Refusal, RequestId, RequestView,
    },
    validate,
};
use crate::{
    clock::now_epoch_ms,
    db::connectors::{AccountDbError, AccountRow, AccountRowState},
    ids::SessionId,
};
use browseros_core::TabId;
use claw_api::models::{
    ConnectorAccess, ConnectorAccountAddress, ConnectorConnectRequest, ConnectorEndedRequest,
    ConnectorEndedRequestStatus, ConnectorIdentityQuestion, ConnectorRequestPauseReason,
    ConnectorRequestStatus,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};
use ulid::Ulid;
use url::Url;

/// Internal phase of the single open connect request.
#[derive(Debug, Clone)]
pub(super) enum RequestPhase {
    Asked {
        paused_by: Option<ConnectorRequestPauseReason>,
    },
    Authorizing {
        pending_account_id: ProviderAccountId,
        consent_tab: TabId,
        place: Place,
    },
    ConfirmIdentity {
        signed_in_provider_id: ProviderAccountId,
        question: ConnectorIdentityQuestion,
        previous: ConnectorAccountAddress,
        signed_in: ConnectorAccountAddress,
        first_connected_at: String,
        recent_changes: i32,
    },
}

/// The single open connect or reconnect request held in memory.
pub(super) struct OpenRequest {
    pub(super) id: RequestId,
    pub(super) connector: String,
    pub(super) label: String,
    pub(super) reconnect_account_id: Option<AccountId>,
    pub(super) access: Option<Access>,
    pub(super) asked_by: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) session: Option<SessionId>,
    pub(super) asked_at_ms: i64,
    pub(super) phase: RequestPhase,
    pub(super) phase_started_at: Instant,
    /// Monotonically incremented on every phase transition or Continue-again restart so stale
    /// pollers, timers, or in-flight link calls never overwrite newer state.
    pub(super) phase_seq: u64,
    /// Broadcasts the terminal [`ConnectState`] to every waiting `connect()` caller.
    pub(super) outcome_tx: watch::Sender<Option<ConnectState>>,
}

impl OpenRequest {
    pub(super) fn to_view(&self) -> RequestView {
        let (status, paused_by, question, previous, signed_in, first_connected_at, recent_changes) =
            match &self.phase {
                RequestPhase::Asked { paused_by } => (
                    ConnectorRequestStatus::Asked,
                    *paused_by,
                    None,
                    None,
                    None,
                    None,
                    None,
                ),
                RequestPhase::Authorizing { .. } => (
                    ConnectorRequestStatus::Authorizing,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ),
                RequestPhase::ConfirmIdentity {
                    question,
                    previous,
                    signed_in,
                    first_connected_at,
                    recent_changes,
                    ..
                } => (
                    ConnectorRequestStatus::ConfirmIdentity,
                    None,
                    Some(*question),
                    Some(Box::new(previous.clone())),
                    Some(Box::new(signed_in.clone())),
                    Some(first_connected_at.clone()),
                    Some(*recent_changes),
                ),
            };

        let mut view = ConnectorConnectRequest::new(
            self.id.as_str().to_string(),
            self.connector.clone(),
            self.label.clone(),
            format_epoch_ms_iso8601(self.asked_at_ms),
            status,
        );
        view.account_id = self
            .reconnect_account_id
            .as_ref()
            .map(|id| id.as_str().to_string());
        view.access = self.access.map(to_wire_access);
        view.asked_by = self.asked_by.clone();
        view.reason = self.reason.clone();
        view.paused_by = paused_by;
        view.question = question;
        view.previous = previous;
        view.signed_in = signed_in;
        view.first_connected_at = first_connected_at;
        view.recent_changes = recent_changes;
        view
    }
}

/// Last connect request that ended without connecting, kept for ten minutes (design 7.4).
#[derive(Debug, Clone)]
pub(super) struct RememberedEnded {
    pub(super) id: RequestId,
    pub(super) connector: String,
    pub(super) label: String,
    pub(super) asked_by: Option<String>,
    pub(super) status: ConnectorEndedRequestStatus,
    pub(super) ended_at: Instant,
}

/// Ten-minute quiet-period answer remembered per `(connector, label)` independently of the
/// single visible ended card so dismissing the card or handling another connector never
/// re-raises a recently ended ask.
#[derive(Debug, Clone)]
pub(super) struct RememberedOutcome {
    pub(super) status: ConnectorEndedRequestStatus,
    pub(super) ended_at: Instant,
}

impl RememberedEnded {
    pub(super) fn to_wire(&self) -> ConnectorEndedRequest {
        let mut wire = ConnectorEndedRequest::new(
            self.id.as_str().to_string(),
            self.connector.clone(),
            self.label.clone(),
            self.status,
        );
        wire.asked_by = self.asked_by.clone();
        wire
    }
}

impl RememberedOutcome {
    pub(super) fn to_connect_state(&self) -> ConnectState {
        match self.status {
            ConnectorEndedRequestStatus::Cancelled => ConnectState::Cancelled,
            ConnectorEndedRequestStatus::TimedOut => ConnectState::TimedOut,
            ConnectorEndedRequestStatus::Failed => ConnectState::Failed,
        }
    }
}

#[derive(Default)]
pub(super) struct RequestRegistry {
    pub(super) open: Option<OpenRequest>,
    pub(super) ended: Option<RememberedEnded>,
    pub(super) recent_outcomes: std::collections::HashMap<(String, String), RememberedOutcome>,
}

impl RequestRegistry {
    pub(super) fn record_ended(&mut self, ended: RememberedEnded) {
        let key = (ended.connector.to_ascii_lowercase(), ended.label.clone());
        self.recent_outcomes.insert(
            key,
            RememberedOutcome {
                status: ended.status,
                ended_at: ended.ended_at,
            },
        );
        self.ended = Some(ended);
    }

    pub(super) fn recent_outcome(&self, connector: &str, label: &str) -> Option<ConnectState> {
        let key = (connector.to_ascii_lowercase(), label.to_string());
        self.recent_outcomes
            .get(&key)
            .map(RememberedOutcome::to_connect_state)
    }

    pub(super) fn clear_outcome(&mut self, connector: &str, label: &str) {
        let key = (connector.to_ascii_lowercase(), label.to_string());
        self.recent_outcomes.remove(&key);
    }

    pub(super) fn prune_ended(&mut self, retention: Duration) -> bool {
        self.recent_outcomes
            .retain(|_, outcome| outcome.ended_at.elapsed() < retention);
        if let Some(ref ended) = self.ended
            && ended.ended_at.elapsed() >= retention
        {
            self.ended = None;
            return true;
        }
        false
    }
}

struct AuthorizationCleanup {
    consent_tab: Option<TabId>,
    pending_account: Option<ProviderAccountId>,
}

struct AgentAsk {
    connector: String,
    label: String,
    reason: Option<String>,
    asked_by: Option<String>,
    session: SessionId,
}

impl Connectors {
    /// Starts or joins a connect/reconnect request and waits up to `wait` for a terminal outcome
    /// (design sections 4, 5, 7.4, and 7.5).
    pub async fn connect(
        &self,
        ask: ConnectAsk,
        wait: Duration,
    ) -> Result<ConnectState, ConnectorError> {
        let built = self.active_built_provider().await?;
        self.reap_expired_request_if_due().await;

        match ask {
            ConnectAsk::ByAgent {
                connector,
                label,
                reason,
                asked_by,
                session,
            } => {
                self.connect_by_agent(
                    built,
                    AgentAsk {
                        connector,
                        label,
                        reason,
                        asked_by,
                        session,
                    },
                    wait,
                )
                .await
            }
            ConnectAsk::ByPerson {
                connector,
                label,
                access,
                from,
            } => {
                self.connect_by_person(built, connector, label, access, from, wait)
                    .await
            }
            ConnectAsk::Reconnect {
                account,
                access,
                from,
            } => {
                self.connect_reconnect(built, account, access, from, wait)
                    .await
            }
        }
    }

    async fn connect_by_agent(
        &self,
        built: BuiltProvider,
        ask: AgentAsk,
        wait: Duration,
    ) -> Result<ConnectState, ConnectorError> {
        let AgentAsk {
            connector,
            label,
            reason,
            asked_by,
            session,
        } = ask;
        let connector = connector.trim().to_ascii_lowercase();
        let label = label.trim().to_string();
        if connector.is_empty() {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "connector is required",
            ));
        }
        if let Err(msg) = validate::validate_label(&label) {
            return Err(ConnectorError::refused(Refusal::InvalidLabel, msg));
        }

        // 1. Check whether an open request already exists: join on same target, busy otherwise.
        {
            let mut reg = self.inner.requests.lock().await;
            let pruned = reg.prune_ended(self.inner.waits.ended_retention);
            if pruned {
                self.announce_request_change();
            }
            if let Some(ref open) = reg.open {
                if open.connector.eq_ignore_ascii_case(&connector) && open.label == label {
                    let rx = open.outcome_tx.subscribe();
                    let req_id = open.id.clone();
                    let view = open.to_view();
                    drop(reg);
                    return self.wait_for_request(req_id, rx, view, wait).await;
                }
                return Err(ConnectorError::refused(
                    Refusal::RequestOpen,
                    "Another connect request is already open; try again once it finishes.",
                ));
            }
        }

        // 2. Check existing active accounts for this connector/label.
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        let provider_accounts = self.fetch_provider_accounts(&built.provider, false).await?;

        let existing_row = active_rows
            .iter()
            .find(|row| row.connector.eq_ignore_ascii_case(&connector) && row.label == label);

        let reconnect_account_id = if let Some(row) = existing_row {
            let status = effective_row_status(row, &provider_accounts);
            if status == AccountStatus::Connected {
                return Ok(ConnectState::Connected(account_view_from_row(
                    row,
                    AccountStatus::Connected,
                )));
            }
            Some(AccountId::new(row.id.clone()))
        } else {
            None
        };

        // 3. Check 10-minute ended-request memory per (connector, label) before raising anything new.
        {
            let mut reg = self.inner.requests.lock().await;
            let pruned = reg.prune_ended(self.inner.waits.ended_retention);
            if pruned {
                self.announce_request_change();
            }
            if let Some(state) = reg.recent_outcome(&connector, &label) {
                return Ok(state);
            }
        }

        // 4. For a new account (not reconnect), enforce the 5-account limit and plan rules.
        if reconnect_account_id.is_none() {
            let active_for_connector = active_rows
                .iter()
                .filter(|row| row.connector.eq_ignore_ascii_case(&connector))
                .count();
            if active_for_connector >= ACCOUNT_LIMIT {
                return Err(ConnectorError::refused(
                    Refusal::LimitReached,
                    format!("This connector already has the maximum of {ACCOUNT_LIMIT} accounts."),
                ));
            }
            self.check_plan(PlanAsk::UseConnectors).await?;
            if active_for_connector >= 1 {
                self.check_plan(PlanAsk::ExtraAccount).await?;
            }
        }

        // 5. Open the request in `asked` (nothing opens in the browser yet).
        let (req_id, phase_seq, rx, view) = {
            let mut reg = self.inner.requests.lock().await;
            if let Some(ref open) = reg.open {
                if open.connector.eq_ignore_ascii_case(&connector) && open.label == label {
                    let rx = open.outcome_tx.subscribe();
                    let req_id = open.id.clone();
                    let view = open.to_view();
                    drop(reg);
                    return self.wait_for_request(req_id, rx, view, wait).await;
                }
                return Err(ConnectorError::refused(
                    Refusal::RequestOpen,
                    "Another connect request is already open; try again once it finishes.",
                ));
            }

            let req_id = RequestId::generate();
            let (outcome_tx, _) = watch::channel(None);
            let rx = outcome_tx.subscribe();
            let open = OpenRequest {
                id: req_id.clone(),
                connector,
                label,
                reconnect_account_id,
                access: None,
                asked_by: asked_by.filter(|s| !s.trim().is_empty()),
                reason: reason.filter(|s| !s.trim().is_empty()),
                session: Some(session),
                asked_at_ms: now_epoch_ms(),
                phase: RequestPhase::Asked { paused_by: None },
                phase_started_at: Instant::now(),
                phase_seq: 1,
                outcome_tx,
            };
            let view = open.to_view();
            reg.open = Some(open);
            reg.ended = None;
            self.inner.request_open.store(true, Ordering::Release);
            (req_id, 1, rx, view)
        };

        self.announce_request_change();
        self.spawn_phase_timer(req_id.clone(), phase_seq, self.inner.waits.asked_timeout);

        self.wait_for_request(req_id, rx, view, wait).await
    }

    async fn connect_by_person(
        &self,
        built: BuiltProvider,
        connector: String,
        label: String,
        access: Access,
        from: Option<TabId>,
        wait: Duration,
    ) -> Result<ConnectState, ConnectorError> {
        let connector = connector.trim().to_ascii_lowercase();
        let label = label.trim().to_string();
        if connector.is_empty() {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "connector is required",
            ));
        }
        if let Err(msg) = validate::validate_label(&label) {
            return Err(ConnectorError::refused(Refusal::InvalidLabel, msg));
        }

        // Check active rows, label uniqueness, 5-account limit, and plan rules before opening.
        let active_rows = self
            .inner
            .db
            .list_active_accounts()
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
        if active_rows
            .iter()
            .any(|row| row.connector.eq_ignore_ascii_case(&connector) && row.label == label)
        {
            return Err(ConnectorError::refused(
                Refusal::LabelTaken,
                format!("An account labelled '{label}' already exists for {connector}."),
            ));
        }
        let active_for_connector = active_rows
            .iter()
            .filter(|row| row.connector.eq_ignore_ascii_case(&connector))
            .count();
        if active_for_connector >= ACCOUNT_LIMIT {
            return Err(ConnectorError::refused(
                Refusal::LimitReached,
                format!("This connector already has the maximum of {ACCOUNT_LIMIT} accounts."),
            ));
        }
        self.check_plan(PlanAsk::UseConnectors).await?;
        if active_for_connector >= 1 {
            self.check_plan(PlanAsk::ExtraAccount).await?;
        }

        let place = self.resolve_place(from).await;

        let (req_id, phase_seq, rx) = {
            let mut reg = self.inner.requests.lock().await;
            if reg.open.is_some() {
                return Err(ConnectorError::refused(
                    Refusal::RequestOpen,
                    "Another connect request is already open; finish or cancel it first.",
                ));
            }
            let req_id = RequestId::generate();
            let (outcome_tx, _) = watch::channel(None);
            let rx = outcome_tx.subscribe();
            let open = OpenRequest {
                id: req_id.clone(),
                connector: connector.clone(),
                label: label.clone(),
                reconnect_account_id: None,
                access: Some(access),
                asked_by: None,
                reason: None,
                session: None,
                asked_at_ms: now_epoch_ms(),
                phase: RequestPhase::Asked { paused_by: None },
                phase_started_at: Instant::now(),
                phase_seq: 1,
                outcome_tx,
            };
            reg.open = Some(open);
            reg.ended = None;
            reg.clear_outcome(&connector, &label);
            self.inner.request_open.store(true, Ordering::Release);
            (req_id, 1, rx)
        };

        self.announce_request_change();

        let Some(place) = place else {
            self.spawn_phase_timer(req_id.clone(), phase_seq, self.inner.waits.asked_timeout);
            let view = self.current_request_view(&req_id).await;
            return match view {
                Some(v) => self.wait_for_request(req_id, rx, v, wait).await,
                None => Ok(ConnectState::Cancelled),
            };
        };

        match self
            .begin_authorizing(&built, &req_id, phase_seq, &connector, access, place, true)
            .await
        {
            Ok(Some(terminal)) => Ok(terminal),
            Ok(None) => {
                let view = self.current_request_view(&req_id).await;
                match view {
                    Some(v) => self.wait_for_request(req_id, rx, v, wait).await,
                    None => Ok(rx.borrow().clone().unwrap_or(ConnectState::Failed)),
                }
            }
            Err(err) => Err(err),
        }
    }

    async fn connect_reconnect(
        &self,
        built: BuiltProvider,
        account: AccountId,
        access: Access,
        from: Option<TabId>,
        wait: Duration,
    ) -> Result<ConnectState, ConnectorError> {
        // Reconnect is never blocked by the 5-account limit and never plan-gated (design 7.5 & 7.7).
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

        let place = self.resolve_place(from).await;

        let (req_id, phase_seq, rx) = {
            let mut reg = self.inner.requests.lock().await;
            if reg.open.is_some() {
                return Err(ConnectorError::refused(
                    Refusal::RequestOpen,
                    "Another connect request is already open; finish or cancel it first.",
                ));
            }
            let req_id = RequestId::generate();
            let (outcome_tx, _) = watch::channel(None);
            let rx = outcome_tx.subscribe();
            let open = OpenRequest {
                id: req_id.clone(),
                connector: row.connector.clone(),
                label: row.label.clone(),
                reconnect_account_id: Some(account),
                access: Some(access),
                asked_by: None,
                reason: None,
                session: None,
                asked_at_ms: now_epoch_ms(),
                phase: RequestPhase::Asked { paused_by: None },
                phase_started_at: Instant::now(),
                phase_seq: 1,
                outcome_tx,
            };
            reg.open = Some(open);
            reg.ended = None;
            reg.clear_outcome(&row.connector, &row.label);
            self.inner.request_open.store(true, Ordering::Release);
            (req_id, 1, rx)
        };

        self.announce_request_change();

        let Some(place) = place else {
            self.spawn_phase_timer(req_id.clone(), phase_seq, self.inner.waits.asked_timeout);
            let view = self.current_request_view(&req_id).await;
            return match view {
                Some(v) => self.wait_for_request(req_id, rx, v, wait).await,
                None => Ok(ConnectState::Cancelled),
            };
        };

        match self
            .begin_authorizing(
                &built,
                &req_id,
                phase_seq,
                &row.connector,
                access,
                place,
                true,
            )
            .await
        {
            Ok(Some(terminal)) => Ok(terminal),
            Ok(None) => {
                let view = self.current_request_view(&req_id).await;
                match view {
                    Some(v) => self.wait_for_request(req_id, rx, v, wait).await,
                    None => Ok(rx.borrow().clone().unwrap_or(ConnectState::Failed)),
                }
            }
            Err(err) => Err(err),
        }
    }

    /// Confirms an open connect request: either Continue (`Confirm::Continue`) or answering a
    /// reconnect `confirm_identity` prompt (`Confirm::Account`). Returns the fresh [`Overview`].
    pub async fn confirm(
        &self,
        request: &RequestId,
        answer: Confirm,
    ) -> Result<Overview, ConnectorError> {
        let built = self.active_built_provider().await?;
        self.reap_expired_request_if_due().await;

        match answer {
            Confirm::Continue { access, from } => {
                self.confirm_continue(&built, request, access, from).await?;
                self.overview_cached().await
            }
            Confirm::Account { same, access } => {
                self.confirm_account_identity(&built, request, same, access)
                    .await?;
                self.overview_cached().await
            }
        }
    }

    async fn confirm_continue(
        &self,
        built: &BuiltProvider,
        request: &RequestId,
        requested_access: Access,
        from: Option<TabId>,
    ) -> Result<(), ConnectorError> {
        // First verify the request exists before asking the browser about `from`.
        {
            let reg = self.inner.requests.lock().await;
            let Some(ref open) = reg.open else {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            };
            if open.id != *request {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            }
        }

        // Place check: Continue from a non-cockpit tab or with no tab opens nothing and leaves
        // the request in its current state (`asked`).
        let Some(place) = self.resolve_place(from).await else {
            return Ok(());
        };

        // Atomically claim the transition (extracting any previous tab/account to clean up on
        // Continue-again / Sign-in-again so two links or two consent tabs never coexist).
        let (connector, effective_access, transition_seq, cleanup, transitioned_to_asked) = {
            let mut reg = self.inner.requests.lock().await;
            let Some(ref mut open) = reg.open else {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            };
            if open.id != *request {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            }

            let (effective_access, cleanup, transitioned_to_asked) = match &open.phase {
                RequestPhase::Asked { .. } => {
                    open.access = Some(requested_access);
                    (
                        requested_access,
                        AuthorizationCleanup {
                            consent_tab: None,
                            pending_account: None,
                        },
                        false,
                    )
                }
                RequestPhase::Authorizing {
                    pending_account_id,
                    consent_tab,
                    ..
                } => {
                    let kept_access = open.access.unwrap_or(requested_access);
                    let cleanup = AuthorizationCleanup {
                        consent_tab: Some(*consent_tab),
                        pending_account: Some(pending_account_id.clone()),
                    };
                    open.phase = RequestPhase::Asked { paused_by: None };
                    open.phase_started_at = Instant::now();
                    open.access = Some(kept_access);
                    (kept_access, cleanup, true)
                }
                RequestPhase::ConfirmIdentity {
                    signed_in_provider_id,
                    ..
                } => {
                    let kept_access = open.access.unwrap_or(requested_access);
                    let cleanup = AuthorizationCleanup {
                        consent_tab: None,
                        pending_account: Some(signed_in_provider_id.clone()),
                    };
                    open.phase = RequestPhase::Asked { paused_by: None };
                    open.phase_started_at = Instant::now();
                    open.access = Some(kept_access);
                    (kept_access, cleanup, true)
                }
            };

            open.phase_seq += 1;
            let seq = open.phase_seq;
            (
                open.connector.clone(),
                effective_access,
                seq,
                cleanup,
                transitioned_to_asked,
            )
        };

        // Clean up any prior consent tab and prior pending/signed-in account before creating
        // the single new link.
        if let Some(old_tab) = cleanup.consent_tab {
            self.inner.tabs.close(old_tab).await;
        }
        if let Some(old_pending) = cleanup.pending_account {
            let _ = built.provider.delete(&old_pending).await;
        }

        if let Err(err) = self
            .begin_authorizing(
                built,
                request,
                transition_seq,
                &connector,
                effective_access,
                place,
                false,
            )
            .await
        {
            let remaining = {
                let reg = self.inner.requests.lock().await;
                reg.open
                    .as_ref()
                    .filter(|o| {
                        o.id == *request
                            && o.phase_seq == transition_seq
                            && matches!(o.phase, RequestPhase::Asked { .. })
                    })
                    .map(|o| {
                        self.inner
                            .waits
                            .asked_timeout
                            .saturating_sub(o.phase_started_at.elapsed())
                    })
            };
            if let Some(remaining) = remaining {
                self.spawn_phase_timer(request.clone(), transition_seq, remaining);
                if transitioned_to_asked {
                    self.announce_request_change();
                }
            }
            return Err(err);
        }
        Ok(())
    }

    /// Creates a fresh link under a fresh opaque alias, validates the consent URL, opens one
    /// reserved consent tab in `place`, and starts the 10-minute `authorizing` clock & poller.
    ///
    /// Returns `Ok(Some(terminal))` if the request ended synchronously (e.g. invalid consent URL),
    /// `Ok(None)` if it is now open (`authorizing` or paused in `asked`), or `Err` if creating
    /// the link failed at the provider before opening anything.
    #[allow(clippy::too_many_arguments)]
    async fn begin_authorizing(
        &self,
        built: &BuiltProvider,
        req_id: &RequestId,
        expected_seq: u64,
        connector: &str,
        access: Access,
        place: Place,
        drop_request_on_link_error: bool,
    ) -> Result<Option<ConnectState>, ConnectorError> {
        let fresh_alias = format!("neo_{}", Ulid::new());
        let link = match built.provider.link(connector, &fresh_alias).await {
            Ok(link) => link,
            Err(ProviderError::Unauthorized) => {
                if drop_request_on_link_error {
                    self.drop_unstarted_request(req_id, expected_seq).await;
                }
                return Err(self.decide_non_run_401(&built.provider, "link").await);
            }
            Err(err) => {
                if drop_request_on_link_error {
                    self.drop_unstarted_request(req_id, expected_seq).await;
                }
                return Err(ConnectorError::refused(
                    Refusal::ProviderUnreachable,
                    format!("Could not create sign-in link: {err}"),
                ));
            }
        };

        // Validate consent URL strictly: https + adapter-allowed host, no embedded credentials.
        if !validate_consent_url(&link.redirect_url, &built.consent_hosts) {
            let _ = built.provider.delete(&link.pending_account_id).await;
            self.finish_request_without_connecting(
                req_id,
                Some(expected_seq),
                ConnectorEndedRequestStatus::Failed,
                true,
            )
            .await;
            return Ok(Some(ConnectState::Failed));
        }

        // Open the reserved consent tab in `place`.
        let consent_tab = match self
            .inner
            .tabs
            .open_consent(&link.redirect_url, &place)
            .await
        {
            Ok(tab) => tab,
            Err(TabError::NoWindow) => {
                let _ = built.provider.delete(&link.pending_account_id).await;
                let paused_seq = {
                    let mut reg = self.inner.requests.lock().await;
                    if let Some(ref mut open) = reg.open
                        && open.id == *req_id
                        && open.phase_seq == expected_seq
                    {
                        open.access = Some(access);
                        open.phase = RequestPhase::Asked {
                            paused_by: Some(ConnectorRequestPauseReason::NoWindow),
                        };
                        open.phase_started_at = Instant::now();
                        open.phase_seq += 1;
                        Some(open.phase_seq)
                    } else {
                        None
                    }
                };
                if let Some(seq) = paused_seq {
                    self.announce_request_change();
                    self.spawn_phase_timer(req_id.clone(), seq, self.inner.waits.asked_timeout);
                }
                return Ok(None);
            }
            Err(_browser_err) => {
                let _ = built.provider.delete(&link.pending_account_id).await;
                self.finish_request_without_connecting(
                    req_id,
                    Some(expected_seq),
                    ConnectorEndedRequestStatus::Failed,
                    true,
                )
                .await;
                return Ok(Some(ConnectState::Failed));
            }
        };

        // Commit `Authorizing` only if this request was not cancelled or superseded mid-flight.
        let committed_seq = {
            let mut reg = self.inner.requests.lock().await;
            if let Some(ref mut open) = reg.open
                && open.id == *req_id
                && open.phase_seq == expected_seq
            {
                open.access = Some(access);
                open.phase = RequestPhase::Authorizing {
                    pending_account_id: link.pending_account_id.clone(),
                    consent_tab,
                    place,
                };
                open.phase_started_at = Instant::now();
                open.phase_seq += 1;
                Some(open.phase_seq)
            } else {
                None
            }
        };

        if let Some(active_seq) = committed_seq {
            self.announce_request_change();
            self.spawn_authorizing_poller(req_id.clone(), active_seq);
            Ok(None)
        } else {
            // Cancelled or restarted while `link` / `open_consent` was running.
            self.inner.tabs.close(consent_tab).await;
            let _ = built.provider.delete(&link.pending_account_id).await;
            Ok(Some(ConnectState::Cancelled))
        }
    }

    async fn drop_unstarted_request(&self, req_id: &RequestId, expected_seq: u64) {
        let removed = {
            let mut reg = self.inner.requests.lock().await;
            if reg
                .open
                .as_ref()
                .is_some_and(|open| open.id == *req_id && open.phase_seq == expected_seq)
            {
                if let Some(open) = reg.open.take() {
                    let _ = open.outcome_tx.send(Some(ConnectState::Failed));
                }
                self.inner.request_open.store(false, Ordering::Release);
                true
            } else {
                false
            }
        };
        if removed {
            self.announce_request_change();
        }
    }

    async fn confirm_account_identity(
        &self,
        built: &BuiltProvider,
        request: &RequestId,
        same: bool,
        access: Option<Access>,
    ) -> Result<(), ConnectorError> {
        let Some(chosen_access) = access else {
            return Err(ConnectorError::refused(
                Refusal::InvalidInput,
                "access is required when confirming account identity",
            ));
        };

        let (old_account_id, signed_in_provider_id, signed_in_addr, phase_seq) = {
            let reg = self.inner.requests.lock().await;
            let Some(ref open) = reg.open else {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            };
            if open.id != *request {
                return Err(ConnectorError::refused(
                    Refusal::RequestNotFound,
                    "Connect request not found.",
                ));
            }
            match &open.phase {
                RequestPhase::ConfirmIdentity {
                    signed_in_provider_id,
                    signed_in,
                    ..
                } => {
                    let Some(ref old_id) = open.reconnect_account_id else {
                        return Err(ConnectorError::refused(
                            Refusal::InvalidInput,
                            "Connect request is not a reconnect.",
                        ));
                    };
                    (
                        old_id.clone(),
                        signed_in_provider_id.clone(),
                        signed_in.clone(),
                        open.phase_seq,
                    )
                }
                _ => {
                    return Err(ConnectorError::refused(
                        Refusal::InvalidInput,
                        "Connect request is not awaiting account identity confirmation.",
                    ));
                }
            }
        };

        let Some(old_row) = self
            .inner
            .db
            .find_account_by_id(old_account_id.as_str())
            .await
            .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?
        else {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account being reconnected no longer exists.",
            ));
        };
        if old_row.state != AccountRowState::Active {
            return Err(ConnectorError::refused(
                Refusal::AccountNotFound,
                "Account being reconnected is being removed.",
            ));
        }

        // Atomically claim and remove the open request before committing DB changes so a
        // concurrent cancel or timeout cannot double-act on `signed_in_provider_id`.
        let taken = {
            let mut reg = self.inner.requests.lock().await;
            if reg
                .open
                .as_ref()
                .is_some_and(|o| o.id == *request && o.phase_seq == phase_seq)
            {
                let open = reg.open.take();
                reg.ended = None;
                reg.clear_outcome(&old_row.connector, &old_row.label);
                self.inner.request_open.store(false, Ordering::Release);
                open
            } else {
                None
            }
        };
        let Some(taken_open) = taken else {
            return Err(ConnectorError::refused(
                Refusal::RequestNotFound,
                "Connect request is no longer open.",
            ));
        };

        let old_provider_id = ProviderAccountId::new(old_row.provider_account_id.clone());
        let account_view = if same {
            let swapped = self
                .inner
                .db
                .swap_provider_account(
                    &old_row.id,
                    signed_in_provider_id.as_str(),
                    chosen_access.into(),
                    signed_in_addr.address.as_deref(),
                    signed_in_addr.confirmed,
                )
                .await
                .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
            if !swapped {
                let _ = built.provider.delete(&signed_in_provider_id).await;
                let _ = taken_open.outcome_tx.send(Some(ConnectState::Failed));
                self.announce_request_change();
                return Err(ConnectorError::refused(
                    Refusal::AccountNotFound,
                    "Account being reconnected was removed.",
                ));
            }
            AccountView {
                id: AccountId::new(old_row.id.clone()),
                connector: old_row.connector.clone(),
                label: old_row.label.clone(),
                address: signed_in_addr.address.clone(),
                address_confirmed: signed_in_addr.confirmed,
                status: AccountStatus::Connected,
                access: chosen_access,
                connected_at: format_epoch_ms_iso8601(old_row.created_ms),
            }
        } else {
            let new_local_id = AccountId::generate();
            let now_ms = now_epoch_ms();
            let new_row = AccountRow {
                id: new_local_id.as_str().to_string(),
                connector: old_row.connector.clone(),
                label: old_row.label.clone(),
                address: signed_in_addr.address.clone(),
                address_confirmed: signed_in_addr.confirmed,
                provider_account_id: signed_in_provider_id.as_str().to_string(),
                access: chosen_access.into(),
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: now_ms,
            };
            let replaced = self
                .inner
                .db
                .replace_account_with_new(&old_row.id, &new_row)
                .await
                .map_err(|err| ConnectorError::refused(Refusal::PrepareFailed, err.to_string()))?;
            if !replaced {
                let _ = built.provider.delete(&signed_in_provider_id).await;
                let _ = taken_open.outcome_tx.send(Some(ConnectState::Failed));
                self.announce_request_change();
                return Err(ConnectorError::refused(
                    Refusal::AccountNotFound,
                    "Account being reconnected was removed.",
                ));
            }
            account_view_from_row(&new_row, AccountStatus::Connected)
        };

        // Remove the old provider account and update our cached provider account list.
        if old_provider_id != signed_in_provider_id {
            let _ = built.provider.delete(&old_provider_id).await;
            self.remove_from_cached_provider_accounts(&old_provider_id)
                .await;
        }

        let _ = taken_open
            .outcome_tx
            .send(Some(ConnectState::Connected(account_view)));
        self.announce_request_change();
        Ok(())
    }

    /// Fails and clears any open connect request when the active hosted provider disappears
    /// (for example when a plan ends), closing its consent tab so future connects are never wedged.
    pub(super) async fn fail_open_request_on_provider_loss(&self) {
        let consent_tab = {
            let mut reg = self.inner.requests.lock().await;
            let Some(open) = reg.open.take() else {
                self.inner.request_open.store(false, Ordering::Release);
                return;
            };
            self.inner.request_open.store(false, Ordering::Release);
            let tab = match &open.phase {
                RequestPhase::Authorizing { consent_tab, .. } => Some(*consent_tab),
                RequestPhase::Asked { .. } | RequestPhase::ConfirmIdentity { .. } => None,
            };
            reg.record_ended(RememberedEnded {
                id: open.id.clone(),
                connector: open.connector.clone(),
                label: open.label.clone(),
                asked_by: open.asked_by.clone(),
                status: ConnectorEndedRequestStatus::Failed,
                ended_at: Instant::now(),
            });
            let _ = open.outcome_tx.send(Some(ConnectState::Failed));
            tab
        };
        self.announce_request_change();
        if let Some(tab) = consent_tab {
            self.inner.tabs.close(tab).await;
        }
    }

    /// Declines or cancels an open connect request, or dismisses the card of an ended one.
    ///
    /// Cancel and Not now always win: any pending or newly signed-in provider account is deleted
    /// even if it just turned active, and any open consent tab (with pop-ups) is closed.
    pub async fn cancel(&self, request: &RequestId) -> Result<Overview, ConnectorError> {
        let built = self.active_built_provider().await?;
        self.reap_expired_request_if_due().await;

        let action = {
            let mut reg = self.inner.requests.lock().await;
            let pruned = reg.prune_ended(self.inner.waits.ended_retention);
            if pruned {
                self.announce_request_change();
            }

            if reg.open.as_ref().is_some_and(|open| open.id == *request) {
                let open = reg.open.take();
                self.inner.request_open.store(false, Ordering::Release);
                if let Some(open) = open {
                    let cleanup = match &open.phase {
                        RequestPhase::Asked { .. } => AuthorizationCleanup {
                            consent_tab: None,
                            pending_account: None,
                        },
                        RequestPhase::Authorizing {
                            pending_account_id,
                            consent_tab,
                            ..
                        } => AuthorizationCleanup {
                            consent_tab: Some(*consent_tab),
                            pending_account: Some(pending_account_id.clone()),
                        },
                        RequestPhase::ConfirmIdentity {
                            signed_in_provider_id,
                            ..
                        } => AuthorizationCleanup {
                            consent_tab: None,
                            pending_account: Some(signed_in_provider_id.clone()),
                        },
                    };
                    reg.record_ended(RememberedEnded {
                        id: open.id.clone(),
                        connector: open.connector.clone(),
                        label: open.label.clone(),
                        asked_by: open.asked_by.clone(),
                        status: ConnectorEndedRequestStatus::Cancelled,
                        ended_at: Instant::now(),
                    });
                    let _ = open.outcome_tx.send(Some(ConnectState::Cancelled));
                    Some(Some(cleanup))
                } else {
                    None
                }
            } else if reg.ended.as_ref().is_some_and(|e| e.id == *request) {
                reg.ended = None;
                Some(None)
            } else {
                None
            }
        };

        let Some(maybe_cleanup) = action else {
            return Err(ConnectorError::refused(
                Refusal::RequestNotFound,
                "Connect request not found.",
            ));
        };

        self.announce_request_change();

        if let Some(cleanup) = maybe_cleanup {
            if let Some(tab) = cleanup.consent_tab {
                self.inner.tabs.close(tab).await;
            }
            if let Some(pending) = cleanup.pending_account {
                let _ = built.provider.delete(&pending).await;
                self.remove_from_cached_provider_accounts(&pending).await;
            }
        }

        self.overview_cached().await
    }

    /// Called when the person explicitly stops a task or the server shuts down (design 7.4).
    ///
    /// Drops an `asked` request belonging to `session`, while leaving an `authorizing` or
    /// `confirm_identity` request alone because the person is already completing sign-in.
    pub async fn task_stopped(&self, session: &SessionId) {
        let stopped = {
            let mut reg = self.inner.requests.lock().await;
            let should_drop = reg.open.as_ref().is_some_and(|open| {
                open.session.as_ref() == Some(session)
                    && matches!(open.phase, RequestPhase::Asked { .. })
            });
            if should_drop {
                let open = reg.open.take();
                self.inner.request_open.store(false, Ordering::Release);
                if let Some(open) = open {
                    let _ = open.outcome_tx.send(Some(ConnectState::Cancelled));
                }
                true
            } else {
                false
            }
        };
        if stopped {
            self.announce_request_change();
        }
    }

    /// Advances any expired phase clock (`asked`, `authorizing`, `confirm_identity`) or expired
    /// 10-minute `ended` card deterministically, even if a background timer has not yet been
    /// polled.
    pub(super) async fn reap_expired_request_if_due(&self) {
        // First check `ended` retention and non-authorizing phase clocks (`asked` and
        // `confirm_identity`), which need no provider read before deciding expiry.
        enum ExpiredAction {
            None,
            EndedPruned,
            AskedExpired(RequestId, u64),
            AuthorizingExpired(RequestId, u64),
            ConfirmIdentityExpired {
                req_id: RequestId,
                seq: u64,
                signed_in_provider_id: ProviderAccountId,
            },
        }

        let action = {
            let mut reg = self.inner.requests.lock().await;
            let pruned = reg.prune_ended(self.inner.waits.ended_retention);
            if let Some(ref open) = reg.open {
                let elapsed = open.phase_started_at.elapsed();
                match &open.phase {
                    RequestPhase::Asked { .. } if elapsed >= self.inner.waits.asked_timeout => {
                        ExpiredAction::AskedExpired(open.id.clone(), open.phase_seq)
                    }
                    RequestPhase::Authorizing { .. }
                        if elapsed >= self.inner.waits.authorizing_timeout =>
                    {
                        ExpiredAction::AuthorizingExpired(open.id.clone(), open.phase_seq)
                    }
                    RequestPhase::ConfirmIdentity {
                        signed_in_provider_id,
                        ..
                    } if elapsed >= self.inner.waits.confirm_identity_timeout => {
                        ExpiredAction::ConfirmIdentityExpired {
                            req_id: open.id.clone(),
                            seq: open.phase_seq,
                            signed_in_provider_id: signed_in_provider_id.clone(),
                        }
                    }
                    _ if pruned => ExpiredAction::EndedPruned,
                    _ => ExpiredAction::None,
                }
            } else if pruned {
                ExpiredAction::EndedPruned
            } else {
                ExpiredAction::None
            }
        };

        match action {
            ExpiredAction::None => {}
            ExpiredAction::EndedPruned => {
                self.announce_request_change();
            }
            ExpiredAction::AskedExpired(req_id, seq) => {
                self.finish_request_without_connecting(
                    &req_id,
                    Some(seq),
                    ConnectorEndedRequestStatus::TimedOut,
                    true,
                )
                .await;
            }
            ExpiredAction::AuthorizingExpired(req_id, seq) => {
                let _ = self.poll_authorizing_once(&req_id, seq).await;
            }
            ExpiredAction::ConfirmIdentityExpired {
                req_id,
                seq,
                signed_in_provider_id,
            } => {
                let ended = self
                    .finish_request_without_connecting(
                        &req_id,
                        Some(seq),
                        ConnectorEndedRequestStatus::TimedOut,
                        true,
                    )
                    .await;
                if ended && let Ok(built) = self.active_built_provider().await {
                    let _ = built.provider.delete(&signed_in_provider_id).await;
                    self.remove_from_cached_provider_accounts(&signed_in_provider_id)
                        .await;
                }
            }
        }
    }

    fn spawn_phase_timer(&self, req_id: RequestId, phase_seq: u64, duration: Duration) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let cancel = self.inner.purge_cancel.child_token();
        handle.spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(duration) => {}
            }
            let still_same = {
                let reg = this.inner.requests.lock().await;
                reg.open
                    .as_ref()
                    .is_some_and(|o| o.id == req_id && o.phase_seq == phase_seq)
            };
            if still_same {
                this.reap_expired_request_if_due().await;
            }
        });
    }

    fn spawn_authorizing_poller(&self, req_id: RequestId, phase_seq: u64) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let cancel = self.inner.purge_cancel.child_token();
        let poll_interval = self.inner.waits.authorize_poll_interval;
        let authorizing_timeout = self.inner.waits.authorizing_timeout;
        handle.spawn(async move {
            let started = Instant::now();
            loop {
                let deadline = started + authorizing_timeout;
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                let sleep_for = remaining.min(poll_interval);
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(sleep_for) => {}
                }
                if !this.poll_authorizing_once(&req_id, phase_seq).await {
                    return;
                }
            }
        });
    }

    /// Runs one authorizing check (either timeout rescue or periodic poll + closed-tab check).
    /// Returns `true` while the request remains in this same `(req_id, phase_seq)` `Authorizing`
    /// phase, or `false` once it transitioned or ended.
    async fn poll_authorizing_once(&self, req_id: &RequestId, phase_seq: u64) -> bool {
        let _poll_guard = self.inner.authorize_poll_lock.lock().await;

        let snapshot = {
            let reg = self.inner.requests.lock().await;
            let Some(ref open) = reg.open else {
                return false;
            };
            if open.id != *req_id || open.phase_seq != phase_seq {
                return false;
            }
            match &open.phase {
                RequestPhase::Authorizing {
                    pending_account_id,
                    consent_tab,
                    place,
                } => (
                    pending_account_id.clone(),
                    *consent_tab,
                    place.clone(),
                    open.connector.clone(),
                    open.label.clone(),
                    open.access.unwrap_or(Access::Read),
                    open.reconnect_account_id.clone(),
                    open.phase_started_at.elapsed() >= self.inner.waits.authorizing_timeout,
                ),
                _ => return false,
            }
        };

        let (
            pending_id,
            consent_tab,
            place,
            connector,
            label,
            access,
            reconnect_account_id,
            timed_out,
        ) = snapshot;

        let Ok(built) = self.active_built_provider().await else {
            let ended = self
                .finish_request_without_connecting(
                    req_id,
                    Some(phase_seq),
                    ConnectorEndedRequestStatus::Failed,
                    true,
                )
                .await;
            if ended {
                self.inner.tabs.close(consent_tab).await;
            }
            return false;
        };

        // 1. Authorizing clock ran out: read the pending account once more; rescue if active!
        if timed_out {
            if let Ok(accounts) = self.fetch_provider_accounts(&built.provider, true).await
                && let Some(acc) = accounts.iter().find(|a| a.id == pending_id)
                && acc.is_usable()
            {
                self.complete_sign_in(
                    &built.provider,
                    req_id,
                    phase_seq,
                    &connector,
                    &label,
                    access,
                    reconnect_account_id,
                    acc.clone(),
                    consent_tab,
                    place,
                    accounts,
                )
                .await;
                return false;
            }

            let ended = self
                .finish_request_without_connecting(
                    req_id,
                    Some(phase_seq),
                    ConnectorEndedRequestStatus::TimedOut,
                    true,
                )
                .await;
            if ended {
                self.inner.tabs.close(consent_tab).await;
                let _ = built.provider.delete(&pending_id).await;
                self.remove_from_cached_provider_accounts(&pending_id).await;
            }
            return false;
        }

        // 2. Normal poll: inspect provider account status.
        let accounts = match self.fetch_provider_accounts(&built.provider, true).await {
            Ok(list) => list,
            Err(_) => {
                // Transient provider error while authorizing: check if tab is still open and keep waiting.
                if !self.inner.tabs.is_open(consent_tab).await {
                    self.return_to_asked_tab_closed(
                        &built.provider,
                        req_id,
                        phase_seq,
                        &pending_id,
                        consent_tab,
                    )
                    .await;
                    return false;
                }
                return true;
            }
        };

        if let Some(acc) = accounts.iter().find(|a| a.id == pending_id) {
            if acc.is_usable() {
                self.complete_sign_in(
                    &built.provider,
                    req_id,
                    phase_seq,
                    &connector,
                    &label,
                    access,
                    reconnect_account_id,
                    acc.clone(),
                    consent_tab,
                    place,
                    accounts,
                )
                .await;
                return false;
            }
            if acc.status == ProviderAccountStatus::Failed {
                let ended = self
                    .finish_request_without_connecting(
                        req_id,
                        Some(phase_seq),
                        ConnectorEndedRequestStatus::Failed,
                        true,
                    )
                    .await;
                if ended {
                    self.inner.tabs.close(consent_tab).await;
                    let _ = built.provider.delete(&pending_id).await;
                    self.remove_from_cached_provider_accounts(&pending_id).await;
                }
                return false;
            }
            if acc.status == ProviderAccountStatus::Expired {
                let ended = self
                    .finish_request_without_connecting(
                        req_id,
                        Some(phase_seq),
                        ConnectorEndedRequestStatus::TimedOut,
                        true,
                    )
                    .await;
                if ended {
                    self.inner.tabs.close(consent_tab).await;
                    let _ = built.provider.delete(&pending_id).await;
                    self.remove_from_cached_provider_accounts(&pending_id).await;
                }
                return false;
            }
        }

        // 3. Not active/failed/expired yet: check if the person closed the consent tab.
        if !self.inner.tabs.is_open(consent_tab).await {
            // Re-read once more: the account may have turned active just as the tab closed.
            if let Ok(rechecked) = self.fetch_provider_accounts(&built.provider, true).await
                && let Some(acc) = rechecked.iter().find(|a| a.id == pending_id)
            {
                if acc.is_usable() {
                    self.complete_sign_in(
                        &built.provider,
                        req_id,
                        phase_seq,
                        &connector,
                        &label,
                        access,
                        reconnect_account_id,
                        acc.clone(),
                        consent_tab,
                        place,
                        rechecked,
                    )
                    .await;
                    return false;
                }
                if acc.status == ProviderAccountStatus::Failed {
                    let ended = self
                        .finish_request_without_connecting(
                            req_id,
                            Some(phase_seq),
                            ConnectorEndedRequestStatus::Failed,
                            true,
                        )
                        .await;
                    if ended {
                        self.inner.tabs.close(consent_tab).await;
                        let _ = built.provider.delete(&pending_id).await;
                        self.remove_from_cached_provider_accounts(&pending_id).await;
                    }
                    return false;
                }
                if acc.status == ProviderAccountStatus::Expired {
                    let ended = self
                        .finish_request_without_connecting(
                            req_id,
                            Some(phase_seq),
                            ConnectorEndedRequestStatus::TimedOut,
                            true,
                        )
                        .await;
                    if ended {
                        self.inner.tabs.close(consent_tab).await;
                        let _ = built.provider.delete(&pending_id).await;
                        self.remove_from_cached_provider_accounts(&pending_id).await;
                    }
                    return false;
                }
            }

            self.return_to_asked_tab_closed(
                &built.provider,
                req_id,
                phase_seq,
                &pending_id,
                consent_tab,
            )
            .await;
            return false;
        }

        true
    }

    async fn return_to_asked_tab_closed(
        &self,
        provider: &Arc<dyn Provider>,
        req_id: &RequestId,
        phase_seq: u64,
        pending_id: &ProviderAccountId,
        consent_tab: TabId,
    ) {
        let new_seq = {
            let mut reg = self.inner.requests.lock().await;
            if let Some(ref mut open) = reg.open
                && open.id == *req_id
                && open.phase_seq == phase_seq
            {
                open.phase = RequestPhase::Asked {
                    paused_by: Some(ConnectorRequestPauseReason::SignInClosed),
                };
                open.phase_started_at = Instant::now();
                open.phase_seq += 1;
                Some(open.phase_seq)
            } else {
                None
            }
        };

        if let Some(seq) = new_seq {
            self.announce_request_change();
            self.inner.tabs.close(consent_tab).await;
            let _ = provider.delete(pending_id).await;
            self.remove_from_cached_provider_accounts(pending_id).await;
            self.spawn_phase_timer(req_id.clone(), seq, self.inner.waits.asked_timeout);
        }
    }

    /// Runs the post-sign-in address read and commits either a new account, an automatic
    /// same-account reconnect, or a transition to `confirm_identity` (design 7.5).
    #[allow(clippy::too_many_arguments)]
    async fn complete_sign_in(
        &self,
        provider: &Arc<dyn Provider>,
        req_id: &RequestId,
        phase_seq: u64,
        connector: &str,
        label: &str,
        access: Access,
        reconnect_account_id: Option<AccountId>,
        signed_in_account: ProviderAccount,
        consent_tab: TabId,
        place: Place,
        provider_accounts: Vec<ProviderAccount>,
    ) {
        let pending_id = signed_in_account.id.clone();

        // 1. Bounded post-sign-in address read (switched off by `auto_address_read == false`).
        let confirmed_address = if self.inner.waits.auto_address_read {
            self.read_confirmed_address(provider, connector, &pending_id, &provider_accounts)
                .await
        } else {
            None
        };

        let (new_address, new_confirmed) = match confirmed_address {
            Some(addr) => (Some(addr), true),
            None => match signed_in_account
                .display
                .as_deref()
                .and_then(parse_address_shaped)
            {
                Some(display_addr) => (Some(display_addr), false),
                None => (None, false),
            },
        };

        // 2. Re-check that this request was NOT cancelled or restarted while the address read ran.
        //    Cancel always wins: if the request is gone or moved on, delete `pending_id` and abort.
        let still_current = {
            let reg = self.inner.requests.lock().await;
            reg.open
                .as_ref()
                .is_some_and(|o| o.id == *req_id && o.phase_seq == phase_seq)
        };
        if !still_current {
            let _ = provider.delete(&pending_id).await;
            self.remove_from_cached_provider_accounts(&pending_id).await;
            return;
        }

        // 3. Reconnect vs new account.
        if let Some(old_account_id) = reconnect_account_id {
            let old_row = self
                .inner
                .db
                .find_account_by_id(old_account_id.as_str())
                .await
                .ok()
                .flatten();
            let Some(old_row) = old_row.filter(|r| r.state == AccountRowState::Active) else {
                // Account disappeared while reconnecting: fail cleanly and delete pending account.
                let ended = self
                    .finish_request_without_connecting(
                        req_id,
                        Some(phase_seq),
                        ConnectorEndedRequestStatus::Failed,
                        true,
                    )
                    .await;
                if ended {
                    self.inner.tabs.close(consent_tab).await;
                    let _ = provider.delete(&pending_id).await;
                    self.remove_from_cached_provider_accounts(&pending_id).await;
                }
                return;
            };

            let confirmed_same = old_row.address_confirmed
                && new_confirmed
                && match (old_row.address.as_deref(), new_address.as_deref()) {
                    (Some(old_a), Some(new_a)) => old_a.eq_ignore_ascii_case(new_a),
                    _ => false,
                };

            if confirmed_same {
                // Both addresses confirmed and equal: no question, swap provider id, keep local id
                // and label, apply chosen access, delete old provider account.
                let taken = {
                    let mut reg = self.inner.requests.lock().await;
                    if reg
                        .open
                        .as_ref()
                        .is_some_and(|o| o.id == *req_id && o.phase_seq == phase_seq)
                    {
                        let open = reg.open.take();
                        reg.ended = None;
                        reg.clear_outcome(connector, label);
                        self.inner.request_open.store(false, Ordering::Release);
                        open
                    } else {
                        None
                    }
                };
                let Some(taken_open) = taken else {
                    let _ = provider.delete(&pending_id).await;
                    self.remove_from_cached_provider_accounts(&pending_id).await;
                    return;
                };

                let old_provider_id = ProviderAccountId::new(old_row.provider_account_id.clone());
                let swapped = self
                    .inner
                    .db
                    .swap_provider_account(
                        &old_row.id,
                        pending_id.as_str(),
                        access.into(),
                        new_address.as_deref(),
                        true,
                    )
                    .await
                    .unwrap_or(false);

                if !swapped {
                    let _ = provider.delete(&pending_id).await;
                    let _ = taken_open.outcome_tx.send(Some(ConnectState::Failed));
                    self.inner.tabs.close(consent_tab).await;
                    self.announce_request_change();
                    return;
                }

                if old_provider_id != pending_id {
                    let _ = provider.delete(&old_provider_id).await;
                    self.remove_from_cached_provider_accounts(&old_provider_id)
                        .await;
                }

                let view = AccountView {
                    id: AccountId::new(old_row.id),
                    connector: old_row.connector,
                    label: old_row.label,
                    address: new_address,
                    address_confirmed: true,
                    status: AccountStatus::Connected,
                    access,
                    connected_at: format_epoch_ms_iso8601(old_row.created_ms),
                };
                self.inner.tabs.finish(consent_tab, &place).await;
                let _ = taken_open
                    .outcome_tx
                    .send(Some(ConnectState::Connected(view)));
                self.announce_request_change();
                return;
            }

            // Otherwise (confirmed different OR either unconfirmed): ALWAYS `confirm_identity`,
            // leaving the local row expired until the person answers with `same` and `access`.
            let question = if old_row.address_confirmed && new_confirmed {
                ConnectorIdentityQuestion::DifferentAccount
            } else {
                ConnectorIdentityQuestion::SameAccount
            };
            let since_ms =
                now_epoch_ms().saturating_sub(duration_to_ms(self.inner.waits.ledger_retention));
            let recent_changes = self
                .inner
                .db
                .count_recent_writes_for_account(&old_row.id, since_ms)
                .await
                .unwrap_or(0);
            let mut prev_addr = ConnectorAccountAddress::new(old_row.address_confirmed);
            prev_addr.address = old_row.address.clone();
            let mut signed_addr = ConnectorAccountAddress::new(new_confirmed);
            signed_addr.address = new_address.clone();
            let first_connected_at = format_epoch_ms_iso8601(old_row.created_ms);

            let confirm_seq = {
                let mut reg = self.inner.requests.lock().await;
                if let Some(ref mut open) = reg.open
                    && open.id == *req_id
                    && open.phase_seq == phase_seq
                {
                    open.phase = RequestPhase::ConfirmIdentity {
                        signed_in_provider_id: pending_id.clone(),
                        question,
                        previous: prev_addr,
                        signed_in: signed_addr,
                        first_connected_at,
                        recent_changes,
                    };
                    open.phase_started_at = Instant::now();
                    open.phase_seq += 1;
                    Some(open.phase_seq)
                } else {
                    None
                }
            };

            if let Some(seq) = confirm_seq {
                self.announce_request_change();
                // Return the person to the Connectors page where `confirm_identity` is rendered.
                self.inner.tabs.finish(consent_tab, &place).await;
                self.spawn_phase_timer(
                    req_id.clone(),
                    seq,
                    self.inner.waits.confirm_identity_timeout,
                );
            } else {
                let _ = provider.delete(&pending_id).await;
                self.remove_from_cached_provider_accounts(&pending_id).await;
            }
            return;
        }

        // New account: take the open request atomically and persist the local row.
        let taken = {
            let mut reg = self.inner.requests.lock().await;
            if reg
                .open
                .as_ref()
                .is_some_and(|o| o.id == *req_id && o.phase_seq == phase_seq)
            {
                let open = reg.open.take();
                reg.ended = None;
                self.inner.request_open.store(false, Ordering::Release);
                open
            } else {
                None
            }
        };
        let Some(taken_open) = taken else {
            let _ = provider.delete(&pending_id).await;
            self.remove_from_cached_provider_accounts(&pending_id).await;
            return;
        };

        let local_id = AccountId::generate();
        let row = AccountRow {
            id: local_id.as_str().to_string(),
            connector: connector.to_string(),
            label: label.to_string(),
            address: new_address,
            address_confirmed: new_confirmed,
            provider_account_id: pending_id.as_str().to_string(),
            access: access.into(),
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: now_epoch_ms(),
        };

        match self.inner.db.insert_account(&row).await {
            Ok(()) => {
                let view = account_view_from_row(&row, AccountStatus::Connected);
                self.inner.tabs.finish(consent_tab, &place).await;
                let _ = taken_open
                    .outcome_tx
                    .send(Some(ConnectState::Connected(view)));
                self.announce_request_change();
            }
            Err(
                AccountDbError::DuplicateLabel
                | AccountDbError::DuplicateProviderAccount
                | AccountDbError::Db(_),
            ) => {
                let _ = provider.delete(&pending_id).await;
                self.remove_from_cached_provider_accounts(&pending_id).await;
                {
                    let mut reg = self.inner.requests.lock().await;
                    reg.record_ended(RememberedEnded {
                        id: taken_open.id.clone(),
                        connector: taken_open.connector.clone(),
                        label: taken_open.label.clone(),
                        asked_by: taken_open.asked_by.clone(),
                        status: ConnectorEndedRequestStatus::Failed,
                        ended_at: Instant::now(),
                    });
                }
                self.inner.tabs.close(consent_tab).await;
                let _ = taken_open.outcome_tx.send(Some(ConnectState::Failed));
                self.announce_request_change();
            }
        }
    }

    /// Performs at most one bounded `IDENTITY_READS` read for `target_provider_id` (design 7.5).
    ///
    /// Holds `prepare_lock.write()` across BOTH `Provider::prepare` (with connected accounts plus
    /// `target_provider_id`) and `Provider::run` so no concurrent `call()`'s `prepare` can drop
    /// `target_provider_id` from session pins mid-read. Never retries and never fails the sign-in.
    pub(super) async fn read_confirmed_address(
        &self,
        provider: &Arc<dyn Provider>,
        connector: &str,
        target_provider_id: &ProviderAccountId,
        provider_accounts: &[ProviderAccount],
    ) -> Option<String> {
        let entry = reviewed::find_identity_read(connector)?;
        let timeout = self.inner.waits.address_read_timeout;

        let read_fut = async {
            let spec = self.resolve_action(provider, entry.action).await.ok()?;
            let input: Value =
                serde_json::from_str(entry.default_input).unwrap_or_else(|_| json!({}));

            let active_rows = self.inner.db.list_active_accounts().await.ok()?;
            let mut usable: Vec<ProviderAccountId> = active_rows
                .iter()
                .filter(|row| {
                    effective_row_status(row, provider_accounts) == AccountStatus::Connected
                })
                .map(|row| ProviderAccountId::new(row.provider_account_id.clone()))
                .collect();
            usable.push(target_provider_id.clone());
            usable.sort();
            usable.dedup();

            // Hold the write lock across `prepare` and `run` so any concurrent `call` waits on
            // `prepare_lock.read()` until the identity read completes.
            let _write_guard = self.inner.prepare_lock.write().await;
            provider.prepare(&usable).await.ok()?;
            let reply = provider.run(target_provider_id, &spec, &input).await.ok()?;
            extract_address_from_reply(reply.as_value(), entry.address_fields)
        };

        tokio::time::timeout(timeout, read_fut).await.ok().flatten()
    }

    async fn finish_request_without_connecting(
        &self,
        req_id: &RequestId,
        expected_seq: Option<u64>,
        status: ConnectorEndedRequestStatus,
        remember_ended: bool,
    ) -> bool {
        let terminal = match status {
            ConnectorEndedRequestStatus::Cancelled => ConnectState::Cancelled,
            ConnectorEndedRequestStatus::TimedOut => ConnectState::TimedOut,
            ConnectorEndedRequestStatus::Failed => ConnectState::Failed,
        };
        let ended = {
            let mut reg = self.inner.requests.lock().await;
            let matches = reg.open.as_ref().is_some_and(|o| {
                o.id == *req_id && expected_seq.is_none_or(|seq| o.phase_seq == seq)
            });
            if !matches {
                false
            } else if let Some(open) = reg.open.take() {
                self.inner.request_open.store(false, Ordering::Release);
                if remember_ended {
                    reg.record_ended(RememberedEnded {
                        id: open.id.clone(),
                        connector: open.connector.clone(),
                        label: open.label.clone(),
                        asked_by: open.asked_by.clone(),
                        status,
                        ended_at: Instant::now(),
                    });
                }
                let _ = open.outcome_tx.send(Some(terminal));
                true
            } else {
                false
            }
        };
        if ended {
            self.announce_request_change();
        }
        ended
    }

    async fn wait_for_request(
        &self,
        req_id: RequestId,
        mut rx: watch::Receiver<Option<ConnectState>>,
        initial_view: RequestView,
        wait: Duration,
    ) -> Result<ConnectState, ConnectorError> {
        if let Some(done) = rx.borrow().clone() {
            return Ok(done);
        }
        if wait.is_zero() {
            return Ok(ConnectState::Waiting(initial_view));
        }

        let waited = tokio::time::timeout(wait, rx.wait_for(|opt| opt.is_some()))
            .await
            .map(|res| res.map(|guard| guard.clone().unwrap_or(ConnectState::Failed)));
        match waited {
            Ok(Ok(done)) => Ok(done),
            Ok(Err(_)) => Ok(ConnectState::Cancelled),
            Err(_elapsed) => {
                self.reap_expired_request_if_due().await;
                if let Some(done) = rx.borrow().clone() {
                    return Ok(done);
                }
                let view = self
                    .current_request_view(&req_id)
                    .await
                    .unwrap_or(initial_view);
                Ok(ConnectState::Waiting(view))
            }
        }
    }

    async fn current_request_view(&self, req_id: &RequestId) -> Option<RequestView> {
        let reg = self.inner.requests.lock().await;
        reg.open
            .as_ref()
            .filter(|o| o.id == *req_id)
            .map(OpenRequest::to_view)
    }

    async fn resolve_place(&self, from: Option<TabId>) -> Option<Place> {
        let tab = from?;
        self.inner.tabs.place(tab).await
    }

    async fn remove_from_cached_provider_accounts(&self, id: &ProviderAccountId) {
        let mut state = self.inner.state.lock().await;
        if let Some((ref mut list, _)) = state.account_list_cache {
            list.retain(|acc| acc.id != *id);
        }
    }
}

/// Validates a provider consent URL (design 7.4): `https`, no embedded credentials, and host on
/// the adapter's allow-list.
pub(super) fn validate_consent_url(url: &Url, allowed_hosts: &[String]) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
}

/// Returns the trimmed address string when `raw` is shaped like an email address
/// (`local@domain.tld` with no whitespace or control characters), else `None`.
pub(super) fn parse_address_shaped(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 254 {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return None;
    }
    if !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return None;
    }
    if !domain.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Extracts a confirmed address string from an identity-read JSON reply using the entry's
/// allow-listed candidate field names (top-level or one-level nested wrapper object).
pub(super) fn extract_address_from_reply(value: &Value, fields: &[&str]) -> Option<String> {
    let obj = value.as_object()?;
    for field in fields {
        if let Some(raw) = obj.get(*field).and_then(Value::as_str)
            && let Some(addr) = parse_address_shaped(raw)
        {
            return Some(addr);
        }
    }
    for container_key in ["data", "response_data", "profile", "user", "calendar"] {
        if let Some(nested) = obj.get(container_key).and_then(Value::as_object) {
            for field in fields {
                if let Some(raw) = nested.get(*field).and_then(Value::as_str)
                    && let Some(addr) = parse_address_shaped(raw)
                {
                    return Some(addr);
                }
            }
        }
    }
    None
}

pub(super) fn to_wire_access(access: Access) -> ConnectorAccess {
    match access {
        Access::Read => ConnectorAccess::Read,
        Access::ReadAndChange => ConnectorAccess::ReadAndChange,
    }
}
