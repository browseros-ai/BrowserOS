//! What one `run` call answers.

use std::collections::BTreeMap;
use std::sync::Arc;

use neo_trace::{
    Delivery, DiagnosticCode, ErrorOwner, ErrorRecord, OperationId, PageState, RequestId,
    RunAccess, RunEffects, RunId, RunStatus, RunTabsScope,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dispatch::{
    ErrorCode, OpFailure, OpLine, OperationError, RunCtx, RunEnd, StopReason, TaskNote,
};
use crate::runtime::{LogLine, ScriptEnd, ScriptOutcome};

use super::ReplyTip;

/// What one `run` call answers: the MCP layer renders it, and the trace keeps
/// it as the run's replay, so a repeat of its `requestId` gets back exactly this, `id`
/// included, and renders the same way. A plain data bag.
///
/// `status` is `ok` exactly when `error` is `None`; `value` is the script's return value then,
/// and `null` otherwise.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunReply {
    /// Neo's id for the run: what the host looks it up by in the trace.
    pub(crate) id: RunId,
    /// How the run ended.
    pub(crate) status: ReplyStatus,
    /// Whether it changed anything, from its writes' delivery.
    pub(crate) effects: ReplyEffects,
    /// Bytes that a metadata-only host takes with the live reply. Neither MCP
    /// nor a stored request replay may serialize this side channel.
    #[serde(skip)]
    pub(crate) blobs: Arc<BTreeMap<String, Vec<u8>>>,
    /// Per-operation settled page metadata for a metadata-only host. Neither MCP
    /// nor a stored request replay may serialize this side channel.
    #[serde(skip)]
    pub(crate) page_states: Arc<BTreeMap<OperationId, PageState>>,
    /// The script's return value.
    #[serde(default)]
    pub(crate) value: Value,
    /// Why it did not return a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<ReplyError>,
    /// Its console lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) logs: Vec<LogLine>,
    /// Console lines past the run's limits.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) logs_dropped: usize,
    /// Writes that were sent and never confirmed: look at the page before repeating them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unknown: Vec<OpNote>,
    /// Ops still running when the script returned; they were cut short.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) not_awaited: Vec<OpNote>,
    /// Task recovery information, retained even when the script failed.
    #[serde(default)]
    pub(crate) tasks: Vec<TaskNote>,
    /// Hints for the model, decided once as the run ended (never on a failed run), so a replay
    /// renders them as the first reply did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) tips: Vec<ReplyTip>,
    /// Which tabs the run saw (`task` when bound to its task's tabs, `browser` otherwise), or for
    /// a call refused before it ran, would have seen. A reply an older Neo stored has none and
    /// reads `browser`, which is what its run saw.
    #[serde(default)]
    pub(crate) tabs_scope: RunTabsScope,
    /// The original run's restriction, retained in replay; normal and older replies omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) access: Option<RunAccess>,
}

/// How a run ended, as the caller sees it: the trace's `RunStatus` without the states a reply
/// never has (`running`, `interrupted`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReplyStatus {
    /// The script returned.
    Ok,
    /// The script failed, or the call was refused.
    Error,
    /// The caller left, or Neo shut down.
    Cancelled,
    /// The run's budget ran out.
    Timeout,
}

/// The trace's `RunEffects` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReplyEffects {
    /// No write was sent.
    None,
    /// Every write that was sent got a definite answer.
    Done,
    /// A write was sent and never confirmed.
    Unknown,
}

/// The trace's `Delivery` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReplyDelivery {
    /// Nothing reached the page.
    NotSent,
    /// The page answered.
    Done,
    /// Sent and never confirmed.
    Unknown,
}

/// Which part of a run a failure belongs to, for stage-aware diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunStage {
    /// The call's arguments or `_meta` were refused before admission.
    Request,
    /// `requestId` admission or replay lookup refused the call.
    Admission,
    /// Capturing the view, restored holders or default page failed or timed out.
    Prepare,
    /// The run started and its script, teardown or output persistence failed or stopped.
    Script,
}

impl RunStage {
    /// The wire and log name.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Admission => "admission",
            Self::Prepare => "prepare",
            Self::Script => "script",
        }
    }
}

/// The run's error, in the shape of the trace's `ErrorRecord`. A plain data bag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReplyError {
    /// Who must change to fix it.
    pub(crate) owner: ErrorOwner,
    /// The stable code.
    pub(crate) code: String,
    /// Optional detail from an uncaught operation failure. A rollback must still read a
    /// stored replay when a newer image wrote a diagnostic this version does not know.
    #[serde(
        default,
        deserialize_with = "DiagnosticCode::deserialize_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) diagnostic_code: Option<DiagnosticCode>,
    /// The human message, clipped to the reply's text budget.
    pub(crate) message: String,
    /// Whether repeating the whole run is safe: it changed nothing.
    pub(crate) retryable: bool,
    /// For an op's error that escaped the script: the op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) operation_id: Option<OperationId>,
    /// For an op's error that escaped the script: whether its write reached the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivery: Option<ReplyDelivery>,
    /// Optional stage attribution for a failure. Gated and optional so ordinary replies keep
    /// their exact bytes and older stored replays remain readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage: Option<RunStage>,
    /// Optional hint, in milliseconds, for a retryable transient failure. Never a promise the
    /// repeat will succeed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) retry_after_ms: Option<u64>,
}

/// One op in the reply's lines. A plain data bag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpNote {
    /// The op, `{run}.{seq}`.
    pub(crate) operation_id: OperationId,
    /// Its method.
    pub(crate) name: String,
    /// Where the script called it, `run:LINE:COL`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) site: Option<String>,
}

impl RunReply {
    /// The reply for a run that went through its script. A stop the run did not cause
    /// itself (the deadline, the caller, shutdown, a crash) decides the status, whatever the
    /// script did after it; otherwise the script's outcome does.
    #[must_use]
    pub(crate) fn build(run: &RunCtx, end: ScriptEnd) -> Self {
        let report = run.report();
        let effects = ReplyEffects::from(report.effects);
        // Repeating a run is safe only when it changed nothing.
        let retryable = effects == ReplyEffects::None;
        let stopped = run.stop_reason().and_then(status_of_stop);
        let (status, value, error) = match (stopped, end.outcome) {
            (Some((status, reason)), _) => (
                status,
                Value::Null,
                Some(ReplyError::from_error(&reason.error(), retryable)),
            ),
            (None, ScriptOutcome::Returned(value)) => (ReplyStatus::Ok, value, None),
            (None, ScriptOutcome::OperationFailed(failure)) => (
                ReplyStatus::Error,
                Value::Null,
                Some(ReplyError::from_failure(&failure, retryable)),
            ),
            (None, ScriptOutcome::Failed(error)) => (
                ReplyStatus::Error,
                Value::Null,
                Some(ReplyError::from_error(&error, retryable)),
            ),
            (None, ScriptOutcome::Stopped) => (
                ReplyStatus::Error,
                Value::Null,
                Some(ReplyError::from_error(
                    &OperationError::neo(
                        ErrorCode::INTERNAL_ERROR,
                        "the script stopped, and the run had no reason to stop it",
                    ),
                    retryable,
                )),
            ),
        };
        let (logs, logs_dropped) = end.logs.into_parts();
        Self {
            blobs: Arc::new(
                end.blobs
                    .into_iter()
                    .map(|blob| (blob.id.to_string(), blob.bytes))
                    .collect(),
            ),
            page_states: Arc::new(run.take_page_states()),
            id: run.id(),
            status,
            effects,
            value,
            error,
            logs,
            logs_dropped,
            unknown: report.unknown.iter().map(OpNote::from).collect(),
            not_awaited: report.not_awaited.iter().map(OpNote::from).collect(),
            tasks: Vec::new(),
            tabs_scope: run.scope().record(),
            access: run.access(),
            tips: Vec::new(),
        }
        .with_stage(RunStage::Script)
    }

    /// Whether the caller was given `text` whole: inside one string of the returned value, or
    /// one console line the reply kept. What decides whether a run's snapshot becomes its tab's
    /// delta baseline (`neo_playwright::RunState::settle_snapshot_baselines`): a slice, a length
    /// or a value the script computed from the text does not count, nor a line past the console
    /// limits.
    #[must_use]
    pub(crate) fn shows(&self, text: &str) -> bool {
        fn within(value: &Value, text: &str) -> bool {
            match value {
                Value::String(string) => string.contains(text),
                Value::Array(items) => items.iter().any(|item| within(item, text)),
                Value::Object(fields) => fields.values().any(|field| within(field, text)),
                Value::Null | Value::Bool(_) | Value::Number(_) => false,
            }
        }
        within(&self.value, text) || self.logs.iter().any(|line| line.text.contains(text))
    }

    /// This reply, saying `scope` for the tabs its run saw or would have seen: a call refused
    /// before it ran, or a run whose task ended without a reply, has no run to read it from.
    #[must_use]
    pub(crate) fn with_tabs_scope(mut self, scope: RunTabsScope) -> Self {
        self.tabs_scope = scope;
        self
    }

    /// Retains validated access on replies created before execution or after a crash.
    #[must_use]
    pub(crate) fn with_access(mut self, access: Option<RunAccess>) -> Self {
        self.access = access;
        self
    }

    /// Attributes a failure to `stage`; a successful reply has no error to attribute.
    #[must_use]
    pub(crate) fn with_stage(mut self, stage: RunStage) -> Self {
        if let Some(error) = &mut self.error {
            error.stage = Some(stage);
        }
        self
    }

    /// A call refused before it ran: nothing happened, so repeating it is safe.
    #[must_use]
    pub(crate) fn refused(id: RunId, error: &OperationError) -> Self {
        Self::failed(id, ReplyEffects::None, ReplyError::from_error(error, true))
            .with_stage(RunStage::Request)
    }

    /// A call stopped by its deadline, caller departure, or shutdown during pre-start capture or
    /// inventory: no script ran and no write was sent, so repeating it is safe.
    #[must_use]
    pub(crate) fn stopped_before_start(id: RunId, reason: StopReason) -> Self {
        let status = status_of_stop(reason).map_or(ReplyStatus::Error, |(status, _)| status);
        Self {
            status,
            ..Self::failed(
                id,
                ReplyEffects::None,
                ReplyError::from_error(&reason.error(), true),
            )
        }
        .with_stage(RunStage::Prepare)
    }

    /// The run's own task ended without a reply (it panicked). Its ops may have sent anything.
    #[must_use]
    pub(crate) fn crashed(id: RunId) -> Self {
        let error = OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            "the run failed inside Neo; its trace says what it sent",
        );
        Self::failed(
            id,
            ReplyEffects::Unknown,
            ReplyError::from_error(&error, false),
        )
        .with_stage(RunStage::Script)
    }

    /// A repeat of a `requestId` whose replay window has passed, as call `id` (D14). It is this
    /// call's own refusal: nothing ran and nothing was sent, while the first run's own id and
    /// effects stay in the trace, which the message points to. Not retryable, because a repeat
    /// gets the same refusal and the first run may have changed the page.
    #[must_use]
    pub(crate) fn duplicate(id: RunId, first: RunId) -> Self {
        let error = OperationError::host(
            ErrorCode::DUPLICATE_REQUEST,
            format_args!(
                "this requestId already ran as run {first}, whose result is no longer kept, so \
                 this call ran nothing; look that run up in the trace instead of repeating it"
            ),
        );
        let error = ReplyError {
            delivery: Some(ReplyDelivery::NotSent),
            ..ReplyError::from_error(&error, false)
        };
        Self::failed(id, ReplyEffects::None, error).with_stage(RunStage::Admission)
    }

    /// The trace's end record, with this reply as the replay when a repeat of `request` could
    /// ask for it.
    #[must_use]
    pub(crate) fn trace_end(&self, request: Option<&RequestId>) -> RunEnd {
        // Serialize the reply once; when a replay is kept, its value is the result's copy.
        let replay = request.and_then(|_| serde_json::to_value(self).ok());
        let result = match self.status {
            ReplyStatus::Ok => replay
                .as_ref()
                .and_then(|reply| reply.get("value"))
                .cloned()
                .or_else(|| Some(self.value.clone())),
            ReplyStatus::Error | ReplyStatus::Cancelled | ReplyStatus::Timeout => None,
        };
        RunEnd {
            status: self.status.trace_status(),
            error: self.error.as_ref().map(ReplyError::record),
            result,
            replay,
        }
    }

    fn failed(id: RunId, effects: ReplyEffects, error: ReplyError) -> Self {
        Self {
            id,
            status: ReplyStatus::Error,
            effects,
            blobs: Arc::default(),
            page_states: Arc::default(),
            value: Value::Null,
            error: Some(error),
            logs: Vec::new(),
            logs_dropped: 0,
            unknown: Vec::new(),
            not_awaited: Vec::new(),
            tasks: Vec::new(),
            tabs_scope: RunTabsScope::default(),
            access: None,
            tips: Vec::new(),
        }
    }
}

/// The status a stop decides, with the stop: every reason but the script's own return.
fn status_of_stop(reason: StopReason) -> Option<(ReplyStatus, StopReason)> {
    let status = match reason {
        StopReason::Deadline => ReplyStatus::Timeout,
        StopReason::CallerLeft | StopReason::Shutdown => ReplyStatus::Cancelled,
        StopReason::Crashed => ReplyStatus::Error,
        StopReason::ScriptReturned => return None,
    };
    Some((status, reason))
}

impl ReplyStatus {
    /// The trace's status for `RunEnded`.
    #[must_use]
    pub(crate) fn trace_status(self) -> RunStatus {
        match self {
            Self::Ok => RunStatus::Ok,
            Self::Error => RunStatus::Error,
            Self::Cancelled => RunStatus::Cancelled,
            Self::Timeout => RunStatus::Timeout,
        }
    }
}

impl From<RunEffects> for ReplyEffects {
    fn from(effects: RunEffects) -> Self {
        match effects {
            RunEffects::None => Self::None,
            RunEffects::Done => Self::Done,
            RunEffects::Unknown => Self::Unknown,
        }
    }
}

impl ReplyDelivery {
    /// The wire name, as the trace stores it.
    #[must_use]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NotSent => "not_sent",
            Self::Done => "done",
            Self::Unknown => "unknown",
        }
    }
}

impl From<Delivery> for ReplyDelivery {
    fn from(delivery: Delivery) -> Self {
        match delivery {
            Delivery::NotSent => Self::NotSent,
            Delivery::Done => Self::Done,
            Delivery::Unknown => Self::Unknown,
        }
    }
}

/// A backoff hint for a retryable transient failure; `None` when repeating is unsafe, the cause
/// is not transient, or the caller is the one that left.
fn retry_after_ms(code: ErrorCode, retryable: bool) -> Option<u64> {
    if !retryable {
        return None;
    }
    if code == ErrorCode::TRACE_UNAVAILABLE {
        return Some(500);
    }
    if code == ErrorCode::BROWSER_UNAVAILABLE
        || code == ErrorCode::BROWSER_DISCONNECTED
        || code == ErrorCode::RUN_TIMEOUT
        || code == ErrorCode::CDP_TIMEOUT
        || code == ErrorCode::PAGE_BUSY
        || code == ErrorCode::SHUTTING_DOWN
    {
        return Some(1000);
    }
    None
}

impl ReplyError {
    fn from_error(error: &OperationError, retryable: bool) -> Self {
        let code = error.code();
        Self {
            owner: error.owner(),
            code: code.as_str().to_owned(),
            diagnostic_code: error.diagnostic_code(),
            message: error.message().to_owned(),
            retryable,
            operation_id: None,
            delivery: None,
            stage: None,
            retry_after_ms: retry_after_ms(code, retryable),
        }
    }

    /// An op's failure that escaped the script: its owner and code, the op it came from, and
    /// what reached the page.
    fn from_failure(failure: &OpFailure, retryable: bool) -> Self {
        Self {
            operation_id: Some(failure.operation),
            delivery: Some(ReplyDelivery::from(failure.delivery)),
            ..Self::from_error(&failure.error, retryable)
        }
    }

    /// The trace's form.
    #[must_use]
    pub(crate) fn record(&self) -> ErrorRecord {
        ErrorRecord {
            diagnostic_code: self.diagnostic_code,
            owner: self.owner,
            code: self.code.clone(),
            message: self.message.clone(),
            host_code: None,
            retryable: self.retryable,
            operation_id: self.operation_id,
            cover: None,
        }
    }
}

impl From<&OpLine> for OpNote {
    fn from(line: &OpLine) -> Self {
        Self {
            operation_id: line.operation,
            name: line.name.to_owned(),
            site: line.site.map(|site| site.to_string()),
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if hands the field by reference"
)]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use neo_trace::{DiagnosticCode, ErrorOwner, OperationId, RunId};

    use super::{OpNote, ReplyDelivery, ReplyEffects, ReplyStatus, RunReply};
    use crate::dispatch::{ErrorCode, OperationError};
    use crate::runtime::{LogLevel, LogLine};

    #[test]
    fn a_stored_replay_reads_back_as_the_same_reply() -> Result<(), Box<dyn Error>> {
        let id = RunId::new();
        let mut reply = RunReply::duplicate(id, RunId::new());
        reply.logs = vec![LogLine {
            level: LogLevel::Warn,
            text: "careful".to_owned(),
        }];
        reply.logs_dropped = 3;
        reply.unknown = vec![OpNote {
            operation_id: OperationId::new(id, 4),
            name: "page.goto".to_owned(),
            site: Some("run:3:7".to_owned()),
        }];
        if let Some(error) = &mut reply.error {
            error.delivery = Some(ReplyDelivery::Unknown);
            error.operation_id = Some(OperationId::new(id, 4));
        }
        let stored = serde_json::to_value(&reply)?;
        assert_eq!(
            serde_json::from_value::<RunReply>(stored)?,
            reply,
            "a repeat of the requestId renders exactly what the first call got"
        );
        Ok(())
    }

    #[test]
    fn ordinary_replay_bytes_stay_identical_and_older_replies_have_no_access()
    -> Result<(), Box<dyn Error>> {
        let original = r#"{"id":"019a82c0-7b20-7000-8000-000000000001","status":"ok","effects":"none","value":42,"tasks":[],"tabsScope":"browser"}"#;
        let reply: RunReply = serde_json::from_str(original)?;
        assert_eq!(reply.access, None);
        assert_eq!(
            serde_json::to_string(&reply)?,
            original,
            "an absent optional restriction must not change an ordinary stored reply by a byte"
        );
        let old: RunReply = serde_json::from_value(serde_json::json!({
            "id": reply.id, "status": "ok", "effects": "none", "value": 42,
        }))?;
        assert_eq!(
            old.access, None,
            "pre-access stored replies remain readable"
        );
        Ok(())
    }

    #[test]
    fn a_stored_replay_ignores_an_unknown_diagnostic() -> Result<(), Box<dyn Error>> {
        for (wire, diagnostic) in [
            ("target_crashed", Some(DiagnosticCode::TargetCrashed)),
            ("future_diagnostic", None),
        ] {
            let error = OperationError::neo(ErrorCode::INTERNAL_ERROR, "A browser failure");
            let mut reply = RunReply::refused(RunId::new(), &error);
            reply.access = Some(neo_trace::RunAccess::Read);
            let mut stored = serde_json::to_value(&reply)?;
            stored["error"]["diagnosticCode"] = serde_json::json!(wire);
            let decoded: RunReply = serde_json::from_value(stored)?;
            reply
                .error
                .as_mut()
                .ok_or("the refused run has an error")?
                .diagnostic_code = diagnostic;
            assert_eq!(decoded, reply, "every other replay field is retained");
            if diagnostic.is_none() {
                assert!(
                    serde_json::to_value(decoded)?["error"]
                        .get("diagnosticCode")
                        .is_none(),
                    "unknown detail must not prevent reading or replaying the stored reply"
                );
            }
        }
        Ok(())
    }

    /// What decides whether a run's snapshot text becomes its tab's delta baseline: the text
    /// whole, in one returned string or one kept console line.
    #[test]
    fn a_reply_shows_a_text_only_whole_in_its_value_or_its_console() -> Result<(), Box<dyn Error>> {
        let reply: RunReply = serde_json::from_value(serde_json::json!({
            "id": RunId::new(),
            "status": "ok",
            "effects": "none",
            "value": { "page": ["intro", "- button \"Go\" [ref=e2]\n- link \"Help\""], "n": 42 },
            "logs": [{ "level": "log", "text": "seen: - heading \"Cart\"" }],
        }))?;
        assert!(reply.shows("- button \"Go\" [ref=e2]\n- link \"Help\""));
        assert!(reply.shows("- heading \"Cart\""), "a console line counts");
        assert!(
            !reply.shows("- button \"Go\" [ref=e2]\n- link \"Help\"\n- link \"More\""),
            "the returned string holds only part of the text"
        );
        assert!(
            !reply.shows("42"),
            "a number is not a string the caller read"
        );
        assert!(
            !reply.shows("intro- button"),
            "two strings are not joined into one"
        );
        Ok(())
    }

    #[test]
    fn a_refused_call_changed_nothing_and_says_so() {
        let error = OperationError::neo(ErrorCode::BROWSER_UNAVAILABLE, "not connected yet");
        let reply = RunReply::refused(RunId::new(), &error);
        assert_eq!(reply.status, ReplyStatus::Error);
        assert_eq!(reply.effects, ReplyEffects::None);
        let error = reply.error.as_ref();
        assert_eq!(error.map(|error| error.owner), Some(ErrorOwner::Neo));
        assert_eq!(
            error.map(|error| error.retryable),
            Some(true),
            "nothing ran, so repeating it is safe"
        );
    }
}
