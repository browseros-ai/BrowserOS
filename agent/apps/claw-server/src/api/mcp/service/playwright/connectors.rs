//! Host callbacks for `neo.searchConnectors`, `neo.callConnector`, and `neo.connectAccount`.
//!
//! Translates script JSON arguments into `services::connectors` asks, wires `reservation.mark_sent()`
//! as the one-way `before_send` latch, maps module outcomes/errors to SDK host errors and deliveries
//! (design sections 4, 5, and 7.8), and records strictly allow-listed audit rows (design section 11)
//! even when a call errors or is dropped mid-flight by an SDK run timeout.

use std::{collections::BTreeMap, sync::Mutex};

use neo_server::hosted::{HostError, HostOperation};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::super::{HostGates, StartedSession};
use crate::{
    AppState,
    services::{
        connectors::{
            AccountSummary, ActionClass, Call, CallAuditSnapshot, CallAuditTracker, Called,
            ConnectAsk, ConnectState, ConnectorError, Found, NeedsAccountReason, Refusal,
            RejectKind, Search, SendRefused, format_epoch_ms_iso8601, validate,
        },
        neo::{
            ConnectorAudit, ConnectorAuditClass, RunOperation,
            methods::{ConnectorAction, Gate, Method},
        },
    },
};

const CONNECTORS_OFF_MESSAGE: &str =
    "Connectors are not set up yet. Save a provider key on the Connectors page first.";

/// Drop-safe recorder guaranteeing every connector step writes an allow-listed `ConnectorAudit`
/// into `RunHost.steps`, including when the SDK drops the callback future on a run timeout.
struct StepAuditGuard<'a> {
    steps: &'a Mutex<BTreeMap<String, RunOperation>>,
    id: &'a str,
    method: &'static str,
    call_tracker: Option<CallAuditTracker>,
    connect_target: Option<(Option<String>, Option<String>, Option<String>)>,
    finished: bool,
}

impl<'a> StepAuditGuard<'a> {
    fn new(
        steps: &'a Mutex<BTreeMap<String, RunOperation>>,
        id: &'a str,
        method: &'static str,
        call_tracker: Option<CallAuditTracker>,
    ) -> Self {
        Self {
            steps,
            id,
            method,
            call_tracker,
            connect_target: None,
            finished: false,
        }
    }

    fn set_connect_target(
        &mut self,
        connector: Option<String>,
        connector_name: Option<String>,
        label: Option<String>,
    ) {
        self.connect_target = Some((connector, connector_name, label));
    }

    fn finish(mut self, audit: ConnectorAudit, is_ok: bool) {
        self.finished = true;
        self.write(audit, is_ok);
    }

    fn write(&self, audit: ConnectorAudit, is_ok: bool) {
        if let Some(step) = self
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(self.id)
        {
            step.finish_connector(audit, is_ok);
        }
    }
}

impl Drop for StepAuditGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let audit = if let Some(ref tracker) = self.call_tracker {
            let snap = tracker.snapshot();
            let status = if snap.marked_sent {
                "unknown"
            } else {
                "failed"
            };
            audit_from_call_snapshot(self.method, &snap, status, None)
        } else if let Some((ref connector, ref connector_name, ref label)) = self.connect_target {
            ConnectorAudit {
                method: self.method.to_owned(),
                connector: connector.clone(),
                connector_name: connector_name.clone(),
                action: None,
                action_title: None,
                label: label.clone(),
                class: None,
                status: "failed".to_owned(),
                reason: None,
                duration_ms: 0,
            }
        } else {
            empty_audit(self.method, "failed")
        };
        self.write(audit, false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn invoke(
    state: &AppState,
    started: &StartedSession,
    cancel: &CancellationToken,
    steps: &Mutex<BTreeMap<String, RunOperation>>,
    id: &str,
    method: &Method,
    action: ConnectorAction,
    input: Value,
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let call_tracker = matches!(action, ConnectorAction::Call).then(CallAuditTracker::new);
    let guard = StepAuditGuard::new(steps, id, method.name, call_tracker.clone());

    if !HostGates::read(state).enabled(Gate::Connectors) {
        guard.finish(empty_audit(method.name, "refused"), false);
        return Err(HostError::unavailable(CONNECTORS_OFF_MESSAGE.to_owned()));
    }

    let reservation = match operation.reserve(&[]) {
        Ok(reservation) => reservation,
        Err(error) => {
            guard.finish(empty_audit(method.name, "refused"), false);
            return Err(error);
        }
    };

    match action {
        ConnectorAction::Search => invoke_search(state, cancel, method, input, guard).await,
        ConnectorAction::Call => {
            let tracker = call_tracker.unwrap_or_default();
            invoke_call(state, cancel, method, input, reservation, tracker, guard).await
        }
        ConnectorAction::Connect => {
            invoke_connect(state, started, cancel, method, input, guard).await
        }
    }
}

async fn invoke_search(
    state: &AppState,
    cancel: &CancellationToken,
    method: &Method,
    input: Value,
    guard: StepAuditGuard<'_>,
) -> Result<Value, HostError> {
    let ask = match parse_search_args(input) {
        Ok(ask) => ask,
        Err(error) => {
            guard.finish(empty_audit(method.name, "refused"), false);
            return Err(error);
        }
    };

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            guard.finish(empty_audit(method.name, "failed"), false);
            return Err(HostError::from("Run cancelled"));
        }
        result = state.connectors.search(ask) => result,
    };

    match result {
        Ok(found) => {
            guard.finish(empty_audit(method.name, "done"), true);
            Ok(serialize_found(found))
        }
        Err(error) => {
            let status = match &error {
                ConnectorError::Refused {
                    kind:
                        Refusal::InvalidInput
                        | Refusal::InvalidLabel
                        | Refusal::NotConfigured
                        | Refusal::PlanRequired(_)
                        | Refusal::UnsupportedAction,
                    ..
                } => "refused",
                _ => "failed",
            };
            guard.finish(empty_audit(method.name, status), false);
            Err(map_non_call_error(error))
        }
    }
}

async fn invoke_call(
    state: &AppState,
    cancel: &CancellationToken,
    method: &Method,
    input: Value,
    reservation: neo_server::hosted::HostReservation<'_>,
    tracker: CallAuditTracker,
    guard: StepAuditGuard<'_>,
) -> Result<Value, HostError> {
    let call = match parse_call_args(input) {
        Ok(call) => call,
        Err(error) => {
            guard.finish(empty_audit(method.name, "refused"), false);
            return Err(error);
        }
    };

    // Preserve the SDK's exact typed refusal if `mark_sent` rejects at the point of no return.
    let mut send_refusal: Option<HostError> = None;
    let before_send = || {
        reservation.mark_sent().map_err(|error| {
            let message = error.to_string();
            send_refusal = Some(error);
            SendRefused(message)
        })
    };

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let snap = tracker.snapshot();
            let (err, status) = if snap.marked_sent {
                (HostError::ambiguous("Run cancelled".to_owned()), "unknown")
            } else {
                (HostError::from("Run cancelled"), "failed")
            };
            guard.finish(audit_from_call_snapshot(method.name, &snap, status, None), false);
            return Err(err);
        }
        result = state.connectors.call_with_audit(call, &tracker, before_send) => result,
    };

    let snap = tracker.snapshot();
    if let Some(refused) = send_refusal {
        guard.finish(
            audit_from_call_snapshot(method.name, &snap, "refused", None),
            false,
        );
        return Err(refused);
    }

    match result {
        Ok(called) => {
            let (status, reason, value) = serialize_called(called);
            guard.finish(
                audit_from_call_snapshot(method.name, &snap, status, reason),
                true,
            );
            Ok(value)
        }
        Err(error) => {
            let is_reviewed_read = snap.class == Some(ActionClass::ReviewedRead);
            let (host_error, status) = map_call_error(error, is_reviewed_read);
            guard.finish(
                audit_from_call_snapshot(method.name, &snap, status, None),
                false,
            );
            Err(host_error)
        }
    }
}

async fn invoke_connect(
    state: &AppState,
    started: &StartedSession,
    cancel: &CancellationToken,
    method: &Method,
    input: Value,
    mut guard: StepAuditGuard<'_>,
) -> Result<Value, HostError> {
    let parsed = match parse_connect_args(input) {
        Ok(parsed) => parsed,
        Err(error) => {
            guard.finish(empty_audit(method.name, "refused"), false);
            return Err(error);
        }
    };

    let requested_connector = parsed.connector.clone();
    let known_connector = state
        .connectors
        .connector_display_name(&requested_connector)
        .await;
    let valid_label = validate::validate_label(&parsed.label)
        .ok()
        .map(|()| parsed.label.clone());
    guard.set_connect_target(
        known_connector.as_ref().map(|(id, _)| id.clone()),
        known_connector.as_ref().map(|(_, name)| name.clone()),
        valid_label.clone(),
    );

    let ask = ConnectAsk::ByAgent {
        connector: parsed.connector,
        label: parsed.label,
        reason: parsed.reason,
        asked_by: Some(started.agent_label.clone()).filter(|s| !s.trim().is_empty()),
        session: started.session.id().clone(),
    };
    let wait = state.connectors.connect_wait_chunk();

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let audit = ConnectorAudit {
                method: method.name.to_owned(),
                connector: known_connector.as_ref().map(|(id, _)| id.clone()),
                connector_name: known_connector.as_ref().map(|(_, name)| name.clone()),
                action: None,
                action_title: None,
                label: valid_label,
                class: None,
                status: "failed".to_owned(),
                reason: None,
                duration_ms: 0,
            };
            guard.finish(audit, false);
            return Err(HostError::from("Run cancelled"));
        }
        result = state.connectors.connect(ask, wait) => result,
    };

    match result {
        Ok(ConnectState::Connected(view)) => {
            let resolved_name = state
                .connectors
                .connector_display_name(&view.connector)
                .await
                .map(|(_, name)| name)
                .unwrap_or_else(|| view.connector.clone());
            let audit = ConnectorAudit {
                method: method.name.to_owned(),
                connector: Some(view.connector),
                connector_name: Some(resolved_name),
                action: None,
                action_title: None,
                label: Some(view.label.clone()),
                class: None,
                status: "connected".to_owned(),
                reason: None,
                duration_ms: 0,
            };
            guard.finish(audit, true);

            // Design section 4: `connected` carries `{ label, address?, access }`, never `identity` or ids.
            let mut account = json!({
                "label": view.label,
                "access": view.access,
            });
            if let Some(address) = view.address {
                account["address"] = Value::String(address);
            }
            Ok(json!({
                "status": "connected",
                "account": account,
            }))
        }
        Ok(ConnectState::Waiting(view)) => {
            let resolved_name = state
                .connectors
                .connector_display_name(&view.connector)
                .await
                .map(|(_, name)| name)
                .unwrap_or_else(|| view.connector.clone());
            let audit = ConnectorAudit {
                method: method.name.to_owned(),
                connector: Some(view.connector),
                connector_name: Some(resolved_name),
                action: None,
                action_title: None,
                label: Some(view.label),
                class: None,
                status: "waiting".to_owned(),
                reason: None,
                duration_ms: 0,
            };
            guard.finish(audit, true);
            Ok(json!({ "status": "waiting" }))
        }
        Ok(
            state_outcome @ (ConnectState::Cancelled
            | ConnectState::TimedOut
            | ConnectState::Failed),
        ) => {
            let status = match state_outcome {
                ConnectState::Cancelled => "cancelled",
                ConnectState::TimedOut => "timed_out",
                ConnectState::Failed => "failed",
                ConnectState::Connected(_) | ConnectState::Waiting(_) => unreachable!(),
            };
            let resolved = match known_connector {
                Some(pair) => Some(pair),
                None => {
                    state
                        .connectors
                        .connector_display_name(&requested_connector)
                        .await
                }
            };
            let audit = ConnectorAudit {
                method: method.name.to_owned(),
                connector: resolved.as_ref().map(|(id, _)| id.clone()),
                connector_name: resolved.as_ref().map(|(_, name)| name.clone()),
                action: None,
                action_title: None,
                label: valid_label,
                class: None,
                status: status.to_owned(),
                reason: None,
                duration_ms: 0,
            };
            guard.finish(audit, true);
            Ok(json!({ "status": status }))
        }
        Err(error) => {
            let (status, include_target) = match &error {
                ConnectorError::Refused {
                    kind: Refusal::RequestOpen,
                    ..
                } => ("busy", false),
                ConnectorError::Refused {
                    kind: Refusal::PrepareFailed | Refusal::ProviderUnreachable,
                    ..
                } => ("failed", true),
                ConnectorError::Refused {
                    kind: Refusal::InvalidInput | Refusal::InvalidLabel,
                    ..
                } => ("refused", false),
                ConnectorError::Refused { .. } => ("refused", true),
                ConnectorError::Unanswered { .. } => ("failed", true),
            };
            let audit = if include_target {
                ConnectorAudit {
                    method: method.name.to_owned(),
                    connector: known_connector.as_ref().map(|(id, _)| id.clone()),
                    connector_name: known_connector.as_ref().map(|(_, name)| name.clone()),
                    action: None,
                    action_title: None,
                    label: valid_label,
                    class: None,
                    status: status.to_owned(),
                    reason: None,
                    duration_ms: 0,
                }
            } else {
                empty_audit(method.name, status)
            };
            guard.finish(audit, false);
            Err(map_non_call_error(error))
        }
    }
}

fn parse_search_args(input: Value) -> Result<Search, HostError> {
    if input.is_null() {
        return Ok(Search::default());
    }
    let obj = expect_object(&input, "neo.searchConnectors")?;
    check_allowed_keys(
        obj,
        &["query", "connector", "limit"],
        "neo.searchConnectors",
    )?;

    let query = optional_string(obj, "query")?;
    let connector = optional_string(obj, "connector")?;
    let limit = match obj.get("limit") {
        None | Some(Value::Null) => 0,
        Some(value) => {
            let Some(n) = value.as_u64() else {
                return Err(HostError::invalid(
                    "neo.searchConnectors: limit must be an integer between 1 and 10".to_owned(),
                ));
            };
            if n == 0 {
                return Err(HostError::invalid(
                    "neo.searchConnectors: limit must be between 1 and 10".to_owned(),
                ));
            }
            u8::try_from(n).unwrap_or(u8::MAX)
        }
    };

    Ok(Search {
        query,
        connector,
        limit,
    })
}

fn parse_call_args(input: Value) -> Result<Call, HostError> {
    let mut obj = match input {
        Value::Object(map) => map,
        _ => {
            return Err(HostError::invalid(
                "neo.callConnector expects an options object".to_owned(),
            ));
        }
    };
    check_allowed_keys(
        &obj,
        &["action", "account", "input", "key", "afterCheck"],
        "neo.callConnector",
    )?;

    let action = match obj.remove("action") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value,
        Some(_) => {
            return Err(HostError::invalid(
                "neo.callConnector: action must be a string".to_owned(),
            ));
        }
    };
    let account = match obj.remove("account") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value,
        Some(_) => {
            return Err(HostError::invalid(
                "neo.callConnector: account must be a string label".to_owned(),
            ));
        }
    };
    let action_input = match obj.remove("input") {
        None | Some(Value::Null) => json!({}),
        Some(value) => value,
    };
    let key = match obj.remove("key") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value),
        Some(_) => {
            return Err(HostError::invalid(
                "neo.callConnector: key must be a string".to_owned(),
            ));
        }
    };
    let after_check = match obj.remove("afterCheck") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => value,
        Some(_) => {
            return Err(HostError::invalid(
                "neo.callConnector: afterCheck must be a boolean".to_owned(),
            ));
        }
    };

    Ok(Call {
        action,
        account,
        input: action_input,
        key,
        after_check,
    })
}

struct ConnectArgs {
    connector: String,
    label: String,
    reason: Option<String>,
}

fn parse_connect_args(input: Value) -> Result<ConnectArgs, HostError> {
    let obj = expect_object(&input, "neo.connectAccount")?;
    check_allowed_keys(obj, &["connector", "label", "reason"], "neo.connectAccount")?;

    let connector = optional_string(obj, "connector")?.unwrap_or_default();
    let label = optional_string(obj, "label")?.unwrap_or_default();
    let reason = optional_string(obj, "reason")?;

    Ok(ConnectArgs {
        connector,
        label,
        reason,
    })
}

fn expect_object<'a>(value: &'a Value, method: &str) -> Result<&'a Map<String, Value>, HostError> {
    value
        .as_object()
        .ok_or_else(|| HostError::invalid(format!("{method} expects an options object")))
}

fn check_allowed_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    method: &str,
) -> Result<(), HostError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(HostError::invalid(format!(
                "{method}: unknown option '{key}'"
            )));
        }
    }
    Ok(())
}

fn optional_string(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, HostError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(HostError::invalid(format!("{key} must be a string"))),
    }
}

fn serialize_found(found: Found) -> Value {
    let actions: Vec<Value> = found
        .actions
        .into_iter()
        .map(|item| {
            json!({
                "action": item.action,
                "connector": item.connector,
                "summary": item.summary,
                "effect": item.effect,
                "input": item.input,
            })
        })
        .collect();
    json!({
        "actions": actions,
        "accounts": serialize_account_summaries(&found.accounts),
    })
}

/// Script-facing account summary: always `address` (optional), never `identity` or ids.
fn serialize_account_summaries(accounts: &[AccountSummary]) -> Vec<Value> {
    accounts
        .iter()
        .map(|account| {
            let mut item = json!({
                "connector": account.connector,
                "label": account.label,
                "status": account.status,
                "access": account.access,
            });
            if let Some(ref address) = account.address {
                item["address"] = Value::String(address.clone());
            }
            item
        })
        .collect()
}

fn serialize_called(called: Called) -> (&'static str, Option<&'static str>, Value) {
    match called {
        Called::Done { data, note } => {
            let mut body = json!({ "status": "done" });
            if let Some(inert) = data {
                body["data"] = inert.into_value();
            }
            if let Some(note) = note {
                body["note"] = Value::String(note);
            }
            ("done", None, body)
        }
        Called::AlreadyDone { data, at_ms } => {
            let mut body = json!({
                "status": "already_done",
                "at": format_epoch_ms_iso8601(at_ms),
            });
            if let Some(inert) = data {
                body["data"] = inert.into_value();
            }
            ("already_done", None, body)
        }
        Called::NeedsAccount {
            reason,
            connector,
            accounts,
        } => {
            let reason_str = match reason {
                NeedsAccountReason::NotConnected => "not_connected",
                NeedsAccountReason::Expired => "expired",
                NeedsAccountReason::ChangesOff => "changes_off",
            };
            let body = json!({
                "status": "needs_account",
                "reason": reason_str,
                "connector": connector,
                "accounts": serialize_account_summaries(&accounts),
            });
            ("needs_account", Some(reason_str), body)
        }
        Called::WriteUnresolved { sent_at_ms } => {
            let body = json!({
                "status": "write_unresolved",
                "sentAt": format_epoch_ms_iso8601(sent_at_ms),
            });
            ("write_unresolved", None, body)
        }
    }
}

fn map_call_error(error: ConnectorError, is_reviewed_read: bool) -> (HostError, &'static str) {
    match error {
        ConnectorError::Unanswered { message } => (HostError::ambiguous(message), "unknown"),
        ConnectorError::Refused { kind, message } => match kind {
            Refusal::InvalidInput | Refusal::InvalidLabel => {
                (HostError::invalid(message), "refused")
            }
            Refusal::NotConfigured
            | Refusal::PlanRequired(_)
            | Refusal::UnsupportedAction
            | Refusal::LimitReached => (HostError::unavailable(message), "refused"),
            Refusal::InFlight | Refusal::SendRefused => (HostError::from(message), "refused"),
            Refusal::PrepareFailed => {
                let status = if is_reviewed_read {
                    "failed"
                } else {
                    "refused"
                };
                (HostError::from(message), status)
            }
            Refusal::NotLeftComputer { marked_sent } => {
                // Once `mark_sent()` ran, the SDK send latch is irreversible: `HostError::from`
                // produces a definite error with delivery `done`. For a reviewed read (`!marked_sent`),
                // it remains retryable with delivery `not_sent` and audit status `failed`.
                let status = if !marked_sent && is_reviewed_read {
                    "failed"
                } else {
                    "refused"
                };
                (HostError::from(message), status)
            }
            Refusal::ProviderRefused {
                kind,
                confirmed_not_sent,
                ..
            } => {
                let formatted = format!("provider refused ({}): {message}", reject_kind_name(kind));
                let host_error = if confirmed_not_sent {
                    HostError::confirmed_not_sent(formatted)
                } else {
                    HostError::from(formatted)
                };
                (host_error, "refused")
            }
            Refusal::ProviderUnclear | Refusal::ReplyTooLarge => {
                (HostError::from(message), "failed")
            }
            Refusal::ProviderUnreachable
            | Refusal::RequestOpen
            | Refusal::AccountNotFound
            | Refusal::RequestNotFound
            | Refusal::LabelTaken => (HostError::from(message), "refused"),
        },
    }
}

fn map_non_call_error(error: ConnectorError) -> HostError {
    match error {
        ConnectorError::Unanswered { message } => HostError::from(message),
        ConnectorError::Refused { kind, message } => match kind {
            Refusal::InvalidInput | Refusal::InvalidLabel => HostError::invalid(message),
            Refusal::NotConfigured
            | Refusal::PlanRequired(_)
            | Refusal::UnsupportedAction
            | Refusal::LimitReached => HostError::unavailable(message),
            _ => HostError::from(message),
        },
    }
}

fn reject_kind_name(kind: RejectKind) -> &'static str {
    match kind {
        RejectKind::BadInput => "bad_input",
        RejectKind::UsageLimit => "usage_limit",
        RejectKind::Permission => "permission",
        RejectKind::NotFound => "not_found",
        RejectKind::Retired => "retired",
        RejectKind::TooLarge => "too_large",
        RejectKind::AccountState => "account_state",
        RejectKind::RateLimit => "rate_limit",
        RejectKind::HeldForApproval => "held_for_approval",
        RejectKind::SessionGone => "session_gone",
        RejectKind::NotPrepared => "not_prepared",
        RejectKind::NoManagedAuth => "no_managed_auth",
        RejectKind::ServiceUnavailable => "service_unavailable",
        RejectKind::RelayRefused => "relay_refused",
    }
}

fn map_audit_class(class: ActionClass) -> ConnectorAuditClass {
    match class {
        ActionClass::ReviewedRead => ConnectorAuditClass::Read,
        ActionClass::UnreviewedRead => ConnectorAuditClass::UnreviewedRead,
        ActionClass::Change => ConnectorAuditClass::Change,
    }
}

fn audit_from_call_snapshot(
    method: &str,
    snap: &CallAuditSnapshot,
    status: &str,
    reason: Option<&str>,
) -> ConnectorAudit {
    ConnectorAudit {
        method: method.to_owned(),
        connector: snap.connector.clone(),
        connector_name: snap.connector_name.clone(),
        action: snap.action.clone(),
        action_title: snap.action_title.clone(),
        label: snap.label.clone(),
        class: snap.class.map(map_audit_class),
        status: status.to_owned(),
        reason: reason.map(str::to_owned),
        duration_ms: 0,
    }
}

fn empty_audit(method: &str, status: &str) -> ConnectorAudit {
    ConnectorAudit {
        method: method.to_owned(),
        connector: None,
        connector_name: None,
        action: None,
        action_title: None,
        label: None,
        class: None,
        status: status.to_owned(),
        reason: None,
        duration_ms: 0,
    }
}
