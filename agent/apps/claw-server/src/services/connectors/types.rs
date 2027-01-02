//! Public domain types for the connectors module.
//!
//! Uses the settled vocabulary throughout: connector, account, label, address, action,
//! access, connect request, and provider. Provider-specific identifiers (`ProviderAccountId`)
//! never appear in script-facing types (`Search`, `Found`, `Call`, `Called`).

use super::{inert::Inert, plan::PlanRefusal};
use crate::{db::connectors::AccountAccess, ids::SessionId};
use browseros_core::TabId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt,
    sync::{Arc, Mutex as StdMutex},
};
use ulid::Ulid;

/// Canonical overview returned by `Connectors::overview` and every cockpit mutation route.
pub type Overview = claw_api::models::ConnectorsOverview;

/// Full app catalog returned by `Connectors::catalog` and `GET /api/v1/connectors/catalog`.
pub type Catalog = claw_api::models::ConnectorsCatalog;

/// Wire view of an open connect or reconnect request (never carries consent URLs or provider ids).
pub type RequestView = claw_api::models::ConnectorConnectRequest;

macro_rules! opaque_id {
    ($name:ident, $prefix:literal) => {
        #[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn generate() -> Self {
                Self(format!("{}_{}", $prefix, Ulid::new()))
            }

            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            #[must_use]
            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }
    };
}

opaque_id!(AccountId, "acc");
opaque_id!(ProviderAccountId, "ca");
opaque_id!(RequestId, "req");

/// What the person allows an account to be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    ReadAndChange,
}

impl From<AccountAccess> for Access {
    fn from(value: AccountAccess) -> Self {
        match value {
            AccountAccess::Read => Self::Read,
            AccountAccess::ReadAndChange => Self::ReadAndChange,
        }
    }
}

impl From<Access> for AccountAccess {
    fn from(value: Access) -> Self {
        match value {
            Access::Read => Self::Read,
            Access::ReadAndChange => Self::ReadAndChange,
        }
    }
}

/// Effective status of a local account as seen by callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Connected,
    Expired,
    Removing,
}

/// Script-facing action effect (`read` for reviewed reads, `change` for everything else).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionEffect {
    Read,
    Change,
}

/// Internal three-way classification of an action (design 7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    /// On `READS` in `reviewed.rs` and carries no create, update, or destructive hint.
    ReviewedRead,
    /// Not on `READS`; provider hints read-only with no change hint. Needs change access and
    /// marks sent, but is sent fresh every time rather than replayed from the ledger.
    UnreviewedRead,
    /// Everything else, including missing hints and contradictory hints.
    Change,
}

impl ActionClass {
    #[must_use]
    pub const fn effect(self) -> ActionEffect {
        match self {
            Self::ReviewedRead => ActionEffect::Read,
            Self::UnreviewedRead | Self::Change => ActionEffect::Change,
        }
    }

    #[must_use]
    pub const fn marks_sent(self) -> bool {
        !matches!(self, Self::ReviewedRead)
    }

    #[must_use]
    pub const fn uses_duplicate_guard(self) -> bool {
        matches!(self, Self::Change)
    }
}

/// Best-effort action hints reported by the provider.
///
/// Hints can never widen access or make an unreviewed call retryable; a change hint
/// (`create`, `update`, `destructive`) always overrides a read-only hint or a `READS` entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionHints {
    pub read_only: bool,
    pub create: bool,
    pub update: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

impl ActionHints {
    #[must_use]
    pub fn from_tags(tags: &[String]) -> Self {
        let mut hints = Self::default();
        for tag in tags {
            match tag.as_str() {
                "readOnlyHint" => hints.read_only = true,
                "createHint" => hints.create = true,
                "updateHint" => hints.update = true,
                "destructiveHint" => hints.destructive = true,
                "idempotentHint" => hints.idempotent = true,
                "openWorldHint" => hints.open_world = true,
                _ => {}
            }
        }
        hints
    }

    #[must_use]
    pub const fn has_change_hint(self) -> bool {
        self.create || self.update || self.destructive
    }
}

/// Request for `Connectors::search` (`neo.searchConnectors`).
#[derive(Debug, Clone, Default)]
pub struct Search {
    pub query: Option<String>,
    pub connector: Option<String>,
    pub limit: u8,
}

/// Response from `Connectors::search`.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub actions: Vec<ActionSummary>,
    pub accounts: Vec<AccountSummary>,
}

/// One action returned to a script by `search`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionSummary {
    pub action: String,
    pub connector: String,
    pub title: String,
    pub summary: String,
    pub effect: ActionEffect,
    pub input: Value,
}

/// One account summary visible to a script (no provider ids, no `removing` rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub connector: String,
    pub label: String,
    pub address: Option<String>,
    pub status: AccountStatus,
    pub access: Access,
}

/// Snapshot of a connected local account returned on `ConnectState::Connected`.
/// Carries only the local `AccountId`, never a provider account id or consent URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub id: AccountId,
    pub connector: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub address_confirmed: bool,
    pub status: AccountStatus,
    pub access: Access,
    pub connected_at: String,
}

/// How a connect or reconnect request is initiated (design sections 5 and 7.4).
#[derive(Debug, Clone)]
pub enum ConnectAsk {
    /// Raised by an agent (`neo.connectAccount`). Opens nothing; waits in `asked` for Continue.
    ByAgent {
        connector: String,
        label: String,
        reason: Option<String>,
        asked_by: Option<String>,
        session: SessionId,
    },
    /// Started directly by the person from the Connectors page.
    ByPerson {
        connector: String,
        label: String,
        access: Access,
        from: Option<TabId>,
    },
    /// Started directly by the person pressing Reconnect on an existing local account.
    Reconnect {
        account: AccountId,
        access: Access,
        from: Option<TabId>,
    },
}

/// Person's confirmation sent to `Connectors::confirm` (design sections 5, 7.4, 7.5, and 9).
#[derive(Debug, Clone)]
pub enum Confirm {
    /// Continue: answers an agent ask, reopens a paused sign-in, or restarts sign-in from
    /// `authorizing` or `confirm_identity` ("Sign in again").
    Continue { access: Access, from: Option<TabId> },
    /// Answers `confirm_identity` after a reconnect. Both `same` and `access` are required;
    /// omitting `access` is refused with [`Refusal::InvalidInput`].
    Account { same: bool, access: Option<Access> },
}

/// Outcome returned by `Connectors::connect` (design sections 4 and 5).
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectState {
    Connected(AccountView),
    Waiting(RequestView),
    Cancelled,
    TimedOut,
    Failed,
}

/// Request for `Connectors::call` (`neo.callConnector`).
#[derive(Debug, Clone)]
pub struct Call {
    pub action: String,
    /// Local label of the account to run as. Always required.
    pub account: String,
    pub input: Value,
    /// Optional explicit idempotency key for change intents.
    pub key: Option<String>,
    /// Set true only after reading the app to confirm an unresolved change is missing.
    pub after_check: bool,
}

/// Why a call stopped before running because of account state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsAccountReason {
    NotConnected,
    Expired,
    ChangesOff,
}

/// Non-error outcome of `Connectors::call`.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// Action ran now. `data` is `None` when an unreviewed read or change returned > 1 MB
    /// (design 7.8) or when a listed file action's reply could not be downloaded or saved
    /// (design 7.9, carrying a link-free `note`).
    Done {
        data: Option<Inert>,
        note: Option<String>,
    },
    /// Change was already completed within the last 24 hours; nothing was sent now.
    AlreadyDone { data: Option<Inert>, at_ms: i64 },
    /// Account missing, expired, or read-only for a change; nothing ran.
    NeedsAccount {
        reason: NeedsAccountReason,
        connector: String,
        accounts: Vec<AccountSummary>,
    },
    /// Earlier attempt for this change intent has no certain outcome; nothing was sent now.
    WriteUnresolved { sent_at_ms: i64 },
}

/// Error returned by the caller's `before_send` hook to prevent dispatch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SendRefused(pub String);

/// Provider setup status reported by the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStatus {
    Ready,
    NotSetUp,
    Unreachable,
}

/// Whether hosted connectors are active or available on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedState {
    On,
    NeedsPlan,
    Off,
}

/// Definite provider refusal classes issued before running an action (design 7.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectKind {
    /// HTTP 400: bad input or parameter mismatch.
    BadInput,
    /// HTTP 402: provider usage/wallet limit.
    UsageLimit,
    /// HTTP 403: provider permission refusal.
    Permission,
    /// HTTP 404: missing tool or account.
    NotFound,
    /// HTTP 410: retired/deprecated tool.
    Retired,
    /// HTTP 413: request payload too large.
    TooLarge,
    /// HTTP 422: connected account state refused (maps to `needs_account: expired`).
    AccountState,
    /// HTTP 429: provider rate limit.
    RateLimit,
    /// Provider held the call for approval with documented proof it did not run.
    HeldForApproval,
    /// Provider dropped the session; adapter forgets it and next `prepare` recreates it.
    SessionGone,
    /// Account was outside the last `prepare` pin set.
    NotPrepared,
    /// Connector has no provider-managed sign-in flow.
    NoManagedAuth,
    /// Hosted relay refused before forwarding because connectors are paused or unavailable (503).
    ServiceUnavailable,
    /// Hosted relay refused before forwarding with another confirmed `x-neo-delivery: not_sent` status.
    RelayRefused,
}

/// Classified local or definite provider refusals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Bad input shape, missing account, unknown action, schema mismatch, or reused key with
    /// different input. Maps to `INVALID_INPUT` (`not_sent`).
    InvalidInput,
    /// Hosted connectors are not active on this computer. Maps to `UNSUPPORTED` (`not_sent`).
    NotConfigured,
    /// Feature gated to a higher plan tier. Maps to `UNSUPPORTED` / HTTP 403 `not_entitled`.
    PlanRequired(PlanRefusal),
    /// Held action (until handled by `FILE_READS`) or provider meta action. Maps to `UNSUPPORTED`.
    UnsupportedAction,
    /// Same change is already in flight (< 90 s). Maps to retryable `HOST_ERROR` (`not_sent`).
    InFlight,
    /// Preparing the call (schema, account list, session/pins) failed before `before_send`.
    /// Maps to retryable `HOST_ERROR` (`not_sent`).
    PrepareFailed,
    /// Caller's `before_send` callback refused the send. Nothing was sent.
    SendRefused,
    /// The single request failed to leave this computer. When `marked_sent` is true, the SDK
    /// send mark was already set so delivery is `done` (definite); when false (reviewed read),
    /// it is retryable `not_sent`.
    NotLeftComputer { marked_sent: bool },
    /// Provider refused before running. Definite failure (`done` when `marked_sent`, retryable
    /// for a reviewed read), except when `confirmed_not_sent` carries a hosted relay's
    /// `x-neo-delivery: not_sent` confirmation through as `not_sent`.
    ProviderRefused {
        kind: RejectKind,
        marked_sent: bool,
        confirmed_not_sent: bool,
    },
    /// Reviewed read failed with an unclear provider error (retryable `HOST_ERROR`, not marked sent).
    ProviderUnclear,
    /// Reviewed read reply exceeded 1 MB (`HOST_ERROR`: narrow the input).
    ReplyTooLarge,
    /// Hosted relay could not be reached (HTTP 503).
    ProviderUnreachable,
    /// A connect request is currently open, blocking key changes, other connects, or label conflicts (HTTP 409).
    RequestOpen,
    /// Local account id does not exist or is not owned by this user (HTTP 404).
    AccountNotFound,
    /// Connect request id does not match any open or remembered ended request (HTTP 404).
    RequestNotFound,
    /// Connector already holds the maximum number of active accounts (HTTP 422 `limit_reached`).
    LimitReached,
    /// Active label already exists for this connector (HTTP 409).
    LabelTaken,
    /// Label violates `[a-z][a-z0-9-]{0,23}` (HTTP 422).
    InvalidLabel,
}

/// Errors returned by `Connectors` methods.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectorError {
    /// Action did not run, or failed definitely as classified by `kind`.
    #[error("{message}")]
    Refused { kind: Refusal, message: String },
    /// A change or unreviewed read was sent and what happened is not certain.
    /// Maps to `HOST_ERROR` ambiguous / delivery `unknown`.
    #[error("{message}")]
    Unanswered { message: String },
}

impl ConnectorError {
    #[must_use]
    pub fn refused(kind: Refusal, message: impl Into<String>) -> Self {
        Self::Refused {
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn unanswered(message: impl Into<String>) -> Self {
        Self::Unanswered {
            message: message.into(),
        }
    }
}

/// Allow-listed metadata captured progressively during [`super::Connectors::call_with_audit`].
///
/// Only catalog words (`connector`, `connector_name`, `action`, `action_title`), validated local
/// labels, the three-way [`ActionClass`], and whether `before_send` already ran are ever recorded
/// here—never inputs, results, addresses, keys, or provider ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallAuditSnapshot {
    pub connector: Option<String>,
    pub connector_name: Option<String>,
    pub action: Option<String>,
    pub action_title: Option<String>,
    pub label: Option<String>,
    pub class: Option<ActionClass>,
    pub marked_sent: bool,
}

/// Thread-safe handle shared between the `run` host and `Connectors::call_with_audit` so audit
/// metadata remains accurate on errors and on synchronous SDK timeout drops.
#[derive(Debug, Clone, Default)]
pub struct CallAuditTracker {
    inner: Arc<StdMutex<CallAuditSnapshot>>,
}

impl CallAuditTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn snapshot(&self) -> CallAuditSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set_action(
        &self,
        connector: String,
        connector_name: String,
        action: String,
        action_title: Option<String>,
        class: ActionClass,
    ) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.connector = Some(connector);
        guard.connector_name = Some(connector_name);
        guard.action = Some(action);
        guard.action_title = action_title;
        guard.class = Some(class);
    }

    pub(super) fn set_label(&self, label: String) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .label = Some(label);
    }

    pub(super) fn mark_sent(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .marked_sent = true;
    }
}
