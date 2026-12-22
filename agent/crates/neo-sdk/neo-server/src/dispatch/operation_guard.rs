//! How an op ends, decided once.

use std::sync::Arc;
use std::thread;
use std::time::Instant;

use browseros_core::TabId;
use neo_telemetry::OpSettled;
use neo_trace::{
    Delivery, Effect, EpochMillis, ErrorRecord, OperationEnded, OperationId, OperationKind,
    OperationSite, OperationStarted, Outcome, PageState, TraceSink, Values,
};
use serde_json::Value;
use tokio::sync::oneshot;

use super::dispatcher::NAME_CHARS;
use super::op_ctx::OpState;
use super::telemetry_verdict::{op_counting, op_delivery, op_failure, op_outcome, op_site, op_url};
use super::{
    Answer, CallSite, ErrorCode, FrameVersion, LeafError, Lifetime, MethodSpec, Observation,
    OpFailure, OpLine, OpReply, OperationError, PageFact, RunCtx, StopReason, clip,
};
use crate::browser::PageRef;

/// Ends one op exactly once: the trace's `op_ended`, the run's telemetry, the run's ledger, and
/// the caller's reply. The record, the telemetry and the reply carry the same outcome, as the
/// method produced it.
///
/// [`OperationGuard::finish`] is the normal path and consumes the guard. `Drop` is the
/// backstop for an op whose future went away without an answer: its task was aborted at
/// teardown, never polled after a closed run refused it, or unwound from a panic. Drop settles
/// it with the run's stop reason, or as a panic, with delivery still derived from the sent
/// flag. Nothing here touches the JS runtime: the guard lives in an op task, never inside
/// QuickJS, so it is safe wherever the op's future is dropped.
pub(super) struct OperationGuard {
    open: Option<Open>,
}

struct Open {
    state: Arc<OpState>,
    /// The operation's recorded tab, even when its fact is withheld at release.
    tab: Option<TabId>,
    /// The start record while it waits for the tab of the run's lazy page ([`StartTab::Lazy`]).
    /// Whatever ends the op first sends it before the end record.
    unsent: Option<Unsent>,
    spec: MethodSpec,
    site: Option<CallSite>,
    run: Arc<RunCtx>,
    trace: TraceSink,
    reply: oneshot::Sender<OpReply>,
    /// When the door opened the op: its telemetry's start and duration. Telemetry has no start
    /// hook, so this and `raw_name` are all an op costs it before it settles.
    opened_at: Instant,
    /// The name as the caller wrote it, kept only when the door found no method under it (its
    /// spec is then the door's `unknown`): the op's span names it, and no metric ever sees it.
    raw_name: Option<String>,
}

/// What opening an op records. A plain data bag.
pub(super) struct OpStart {
    pub(super) state: Arc<OpState>,
    /// The name as the caller wrote it, so an unknown name is on the record as typed. The trace
    /// writer clips it.
    pub(super) name: String,
    pub(super) spec: MethodSpec,
    /// The raw input. The trace writer bounds it at the operation's end.
    pub(super) args: Value,
    /// The tab the call named, before the door checks it.
    pub(super) tab: StartTab,
    pub(super) site: Option<CallSite>,
    pub(super) reply: oneshot::Sender<OpReply>,
}

/// An op's start record as the door opened it, before its tab is known: a lazy page delays the
/// send ([`Unsent::sent`]).
struct Unsent {
    id: OperationId,
    parent: Option<OperationId>,
    name: String,
    // A lazy default page delays the start event; retain the original script location here.
    site: Option<CallSite>,
    /// The method's record kind (`MethodSpec::record`).
    kind: OperationKind,
    effect: Effect,
    /// The raw input. The trace writer bounds it at the operation's end.
    args: Value,
    /// When the door opened the op, however late its record is sent.
    at: EpochMillis,
}

/// The tab an op's start record names.
#[derive(Clone, Copy, Debug)]
pub(super) enum StartTab {
    /// The tab the call named, or `None` for a method with no page: recorded at once.
    Named(Option<TabId>),
    /// The run's lazy page, which has no tab until the door opens it. The start is recorded
    /// once the door resolved the page ([`OperationGuard::started_on`]), so the op is on its
    /// tab's record before any rule runs: a lock's settle counts it as that tab's open write,
    /// and the trace's screenshot and `?tab=` listings find it.
    Lazy,
}

/// How the run step ended, as the door saw it.
#[derive(Debug)]
pub(super) enum Ending {
    /// The method returned this value.
    Returned(Value),
    /// The method failed, with or without saying whether the browser answered.
    Failed(LeafError),
    /// The door refused before or after the run step: bad input, a gate, a rule, a dead target.
    Refused(OperationError),
    /// The run stopped under it, whether the door's race cut it or its task was aborted.
    Stopped(StopReason),
    /// Its task panicked.
    Panicked,
    /// It was dropped with no stop and no panic: the runtime shut down under it.
    Lost,
}

/// The decided end of an op: a pure function of whether it was sent, its spec (effect and
/// lifetime) and its ending. The trace, the reply and the run's effects all read this one value,
/// so they cannot disagree (skeleton D7 rule 5). A plain data bag.
#[derive(Debug, PartialEq)]
pub(super) struct Settlement {
    pub(super) outcome: Outcome,
    pub(super) delivery: Delivery,
    pub(super) retryable: bool,
    pub(super) result: Settled,
}

/// What an op ended with, as its trace record and its reply carry it.
#[derive(Debug, PartialEq)]
pub(super) enum Settled {
    /// The method's value.
    Value(Value),
    /// The op failed: the error is on its record and in its reply.
    Failed(OperationError),
    /// Prelude event work that the run's stop cut. Pumps and synchronous listener setup
    /// have no script-owned promise to await, so teardown is not a failure: their records
    /// carry no error. A caller still waiting internally gets the stop's error; the prelude
    /// handles it after its script has gone.
    Retired(StopReason),
}

impl Settlement {
    /// The caller receives the full answer. Host operations retain only a verdict because
    /// either a value or an error message can repeat the private argument.
    fn recorded_answer(
        &self,
        kind: OperationKind,
        id: OperationId,
    ) -> (Option<Value>, Option<ErrorRecord>) {
        match &self.result {
            Settled::Value(_) if kind == OperationKind::HostCall => (None, None),
            Settled::Value(value) => (Some(value.clone()), None),
            Settled::Failed(error) => {
                let mut record = error.record(self.retryable, Some(id));
                if kind == OperationKind::HostCall {
                    "[redacted]".clone_into(&mut record.message);
                }
                (None, Some(record))
            }
            Settled::Retired(_) => (None, None),
        }
    }

    /// The delivery table. Not sent is `not_sent`, whatever happened. Sent and answered is
    /// `done`; sent and unanswered is `unknown`. Stops, panics and drops are always unanswered,
    /// and so is a leaf error that did not say. Retrying is safe when nothing was sent or the
    /// op only reads. A stop retires a background pull rather than failing it.
    #[must_use]
    pub(super) fn decide(sent: bool, spec: &MethodSpec, ending: Ending) -> Self {
        let (outcome, answer, result) = match ending {
            Ending::Returned(value) => (Outcome::Ok, Answer::Definite, Settled::Value(value)),
            Ending::Failed(leaf) => (
                Outcome::Error,
                leaf.answer.unwrap_or(Answer::Ambiguous),
                Settled::Failed(leaf.error),
            ),
            Ending::Refused(error) => (Outcome::Error, Answer::Definite, Settled::Failed(error)),
            Ending::Stopped(reason) => {
                let result = match spec.lifetime {
                    Lifetime::Operation => Settled::Failed(reason.error()),
                    Lifetime::Background => Settled::Retired(reason),
                };
                (Outcome::Cancelled, Answer::Ambiguous, result)
            }
            Ending::Panicked => (
                Outcome::Error,
                Answer::Ambiguous,
                Settled::Failed(OperationError::neo(
                    ErrorCode::INTERNAL_ERROR,
                    "the operation failed inside Neo",
                )),
            ),
            Ending::Lost => (
                Outcome::Cancelled,
                Answer::Ambiguous,
                Settled::Failed(OperationError::neo(
                    ErrorCode::INTERNAL_ERROR,
                    "the operation was dropped before it finished",
                )),
            ),
        };
        let delivery = match (sent, answer) {
            (false, Answer::Definite | Answer::Ambiguous) => Delivery::NotSent,
            (true, Answer::Definite) => Delivery::Done,
            (true, Answer::Ambiguous) => Delivery::Unknown,
        };
        let retryable = match (delivery, spec.effect) {
            (Delivery::NotSent, Effect::Read | Effect::Write)
            | (Delivery::Done | Delivery::Unknown, Effect::Read) => true,
            (Delivery::Done | Delivery::Unknown, Effect::Write) => false,
        };
        Self {
            outcome,
            delivery,
            retryable,
            result,
        }
    }
}

impl OperationGuard {
    /// Opens the op: records `op_started` before any rule runs, so refusals are on the record
    /// too (skeleton D7 rule 3). A channel send; it never waits on disk. An op on the run's lazy
    /// page holds its start until [`OperationGuard::started_on`], still before the rules.
    pub(super) fn start(trace: &TraceSink, run: &Arc<RunCtx>, start: OpStart) -> Self {
        let OpStart {
            state,
            mut name,
            spec,
            args,
            tab,
            site,
            reply,
        } = start;
        // The start row precedes any refusal. A script can put arbitrary input in its name.
        if trace.metadata_only() && name != spec.name {
            spec.name.clone_into(&mut name);
        }
        // An unregistered name, kept for the span as the door's refusal shows it: clipped, since a
        // script can send any string. A registered method's name is its spec's.
        let raw_name = (name != spec.name)
            .then(|| clip(name.chars().take(NAME_CHARS + 1).collect(), NAME_CHARS));
        let opened = Unsent {
            id: state.id(),
            parent: state.parent_id(),
            site: recorded_site(&spec, site),
            name,
            kind: spec.record,
            effect: spec.effect,
            // Host inputs can contain account details and values for private fills.
            args: if spec.record == OperationKind::HostCall {
                Value::Null
            } else {
                args
            },
            at: EpochMillis::now(),
        };
        let unsent = match tab {
            StartTab::Named(tab) => {
                trace.op_started(opened.sent(tab));
                None
            }
            StartTab::Lazy => Some(opened),
        };
        Self {
            open: Some(Open {
                state,
                tab: match tab {
                    StartTab::Named(tab) => tab,
                    StartTab::Lazy => None,
                },
                unsent,
                spec,
                site,
                run: Arc::clone(run),
                trace: trace.clone(),
                reply,
                opened_at: Instant::now(),
                raw_name,
            }),
        }
    }

    /// Records a held start ([`StartTab::Lazy`]) on the tab the door resolved. Called before the
    /// rules run; a no-op for a start already recorded.
    pub(super) fn started_on(&mut self, tab: Option<TabId>) {
        if let Some(open) = &mut self.open
            && let Some(unsent) = open.unsent.take()
        {
            open.tab = tab;
            open.trace.op_started(unsent.sent(tab));
        }
    }

    /// Settles the op and answers its caller.
    pub(super) fn finish(
        mut self,
        ending: Ending,
        pages: Vec<PageFact>,
        default_page: Option<PageRef>,
        observed: Option<Observation>,
        frames: Vec<FrameVersion>,
    ) {
        if let Some(open) = self.open.take() {
            settle(open, ending, pages, default_page, observed, frames);
        }
    }

    /// [`finish`](Self::finish) for an op the door ended before it ran: no page facts and no
    /// observation of its own.
    pub(super) fn end_early(
        self,
        ending: Ending,
        default_page: Option<PageRef>,
        frames: Vec<FrameVersion>,
    ) {
        self.finish(ending, Vec::new(), default_page, None, frames);
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        if let Some(open) = self.open.take() {
            let ending = if thread::panicking() {
                Ending::Panicked
            } else {
                open.run.stop_reason().map_or(Ending::Lost, Ending::Stopped)
            };
            settle(open, ending, Vec::new(), None, None, Vec::new());
        }
    }
}

/// Shared by `finish` and `Drop`, so it is sync: channel sends and std locks only.
fn settle(
    open: Open,
    ending: Ending,
    pages: Vec<PageFact>,
    default_page: Option<PageRef>,
    observed: Option<Observation>,
    frames: Vec<FrameVersion>,
) {
    let Open {
        state,
        tab,
        unsent,
        mut spec,
        site,
        run,
        trace,
        reply,
        opened_at,
        raw_name,
    } = open;
    // An op that ended before the door resolved its page (a gate, a stop, a page that would not
    // open) still has every op id on the record: its start goes first, with no tab.
    if let Some(unsent) = unsent {
        trace.op_started(unsent.sent(None));
    }
    let id = state.id();
    let sent_at = state.sent_at();
    let pumped = state.after_pump();
    if state.has_side_effect() {
        spec.effect = Effect::Write;
    }
    let settlement = Settlement::decide(sent_at.is_some(), &spec, ending);
    log_notes(&trace, &state, &spec, id, tab);
    let (result, error) = settlement.recorded_answer(spec.record, id);
    // The host's private typing keeps no page facts at all, on the record or in the reply: a
    // form that submits by GET on its last character puts the typed value in the address, and a
    // page can echo it into its title (protected-fill ruling R13). Its tab is enough to find it.
    let pages = match spec.record {
        OperationKind::Protected => Vec::new(),
        OperationKind::Builtin
        | OperationKind::Defined
        | OperationKind::Next { .. }
        | OperationKind::HostCall => pages,
    };
    let page_after = match spec.record {
        OperationKind::Protected | OperationKind::HostCall => tab.map(|tab| PageState {
            tab_id: Some(tab),
            url: None,
            title: None,
        }),
        OperationKind::Builtin | OperationKind::Defined | OperationKind::Next { .. } => {
            recorded_page_state(&pages, tab)
        }
    };
    // The op's one telemetry report, from the values its record gets. Before the reply wakes the
    // script, so a run that fails on this op's error ends after telemetry has it, and that error
    // is counted once. The URL is the record's own: telemetry never asks the browser.
    run.telemetry().op_settled(OpSettled {
        op: spec.name,
        raw_name: raw_name.as_deref(),
        op_id: &id,
        site: recorded_site(&spec, site).map(op_site),
        tab_id: tab.map(|tab| tab.0),
        started: opened_at,
        outcome: op_outcome(settlement.outcome),
        delivery: op_delivery(settlement.delivery),
        counting: op_counting(spec.metrics, recorded_site(&spec, site)),
        error: op_failure(&settlement.result),
        url: op_url(spec.record, page_after.as_ref()),
    });
    trace.op_ended(OperationEnded {
        id,
        outcome: settlement.outcome,
        delivery: settlement.delivery,
        sent_at,
        result,
        error,
        page_after,
        main_world: state.main_world(),
        frames_incomplete: state.frames_incomplete(),
        at: EpochMillis::now(),
    });
    let line = OpLine {
        operation: id,
        name: spec.name,
        site,
    };
    run.settled(line, &spec, &settlement);
    let Settlement {
        delivery,
        retryable,
        result,
        ..
    } = settlement;
    let outcome = match result {
        Settled::Value(value) => Ok(value),
        Settled::Failed(error) => Err(error),
        Settled::Retired(reason) => Err(reason.error()),
    };
    // A departed caller is normal during teardown.
    let _ = reply.send(OpReply {
        outcome: outcome.map_err(|error| OpFailure {
            error,
            delivery,
            retryable,
            operation: id,
        }),
        pages,
        observed,
        default_page,
        picked_page: state.bound_page(),
        pumped,
        completed_publications: state.take_publications(),
        frames,
    });
}

/// The op's call-log lines. Notes remain debug output, not stored values. The settings watcher
/// flips the trace's live values flag before answering; each line checks it, so a change also
/// reaches operations in flight. The host's private typing keeps no call-log line at all, as it
/// keeps no page address (ruling R35): a shared typing helper's note could name the page, or
/// worse.
fn log_notes(
    trace: &TraceSink,
    state: &OpState,
    spec: &MethodSpec,
    id: OperationId,
    tab: Option<TabId>,
) {
    let notes = state.take_notes();
    // A tab's frame tree that Neo could not read whole is never silent: its read's notes
    // (neo-playwright `frame_tree::frames`) name the frame and the error, at warn, whatever the
    // values policy. They hold no page value, only a frame id and a browser error.
    if spec.name == "page.frames" {
        for note in notes.iter().filter(|note| note.starts_with("frame tree ")) {
            tracing::warn!(operation = %id, tab = ?tab, %note, "a tab's frame tree is not whole");
        }
    }
    for note in notes
        .into_iter()
        .filter(|_| spec.record != OperationKind::Protected)
    {
        if trace.values() == Values::On {
            tracing::debug!(operation = %id, method = spec.name, %note, "op note");
        }
    }
}

/// The call site an op's records name. Background pulls must not borrow the script stack that
/// started them: the subscription prelude supplies an explicit site for public listener changes
/// and an empty site for its own pump and bookkeeping, so that ownership is preserved.
fn recorded_site(spec: &MethodSpec, site: Option<CallSite>) -> Option<CallSite> {
    match spec.lifetime {
        Lifetime::Background if !neo_trace::is_subscription(spec.name) => None,
        Lifetime::Operation | Lifetime::Background => site,
    }
}

/// A missing target fact must not turn a related page into the operation's trace target.
fn recorded_page_state(pages: &[PageFact], tab: Option<TabId>) -> Option<PageState> {
    let page = match tab {
        Some(tab) => pages.iter().find(|page| page.tab == tab),
        None => pages.first(),
    }?;
    Some(page.page_state())
}

impl Unsent {
    /// The record as it is sent now, on `tab`.
    fn sent(self, tab: Option<TabId>) -> OperationStarted {
        let Self {
            id,
            parent,
            name,
            site,
            kind,
            effect,
            args,
            at,
        } = self;
        OperationStarted {
            site: site.map(|site| OperationSite {
                line: site.line,
                column: site.column,
            }),
            id,
            parent,
            name,
            kind,
            effect,
            tab,
            args,
            at,
        }
    }
}

#[cfg(test)]
mod tests {
    use neo_trace::{Delivery, Effect, ErrorOwner, Outcome};
    use serde_json::json;

    use super::{Ending, Settled, Settlement};
    use crate::dispatch::{ErrorCode, LeafError, Lifetime, MethodSpec, OperationError, StopReason};

    fn error() -> OperationError {
        OperationError::website(ErrorCode::CDP_ERROR, "the page said no")
    }

    /// One row of the table: an ending and what it must decide. A plain data bag.
    struct Row {
        name: &'static str,
        ending: fn() -> Ending,
        outcome: Outcome,
        delivery_if_sent: Delivery,
    }

    fn rows() -> Vec<Row> {
        let row = |name, ending, outcome, delivery_if_sent| Row {
            name,
            ending,
            outcome,
            delivery_if_sent,
        };
        vec![
            row(
                "returned",
                || Ending::Returned(json!(1)),
                Outcome::Ok,
                Delivery::Done,
            ),
            row(
                "failed, definite",
                || Ending::Failed(LeafError::definite(error())),
                Outcome::Error,
                Delivery::Done,
            ),
            row(
                "failed, ambiguous",
                || Ending::Failed(LeafError::ambiguous(error())),
                Outcome::Error,
                Delivery::Unknown,
            ),
            row(
                "failed, unclassified",
                || Ending::Failed(LeafError::from(error())),
                Outcome::Error,
                Delivery::Unknown,
            ),
            row(
                "refused",
                || Ending::Refused(error()),
                Outcome::Error,
                Delivery::Done,
            ),
            row(
                "stopped",
                || Ending::Stopped(StopReason::Deadline),
                Outcome::Cancelled,
                Delivery::Unknown,
            ),
            row(
                "panicked",
                || Ending::Panicked,
                Outcome::Error,
                Delivery::Unknown,
            ),
            row(
                "lost",
                || Ending::Lost,
                Outcome::Cancelled,
                Delivery::Unknown,
            ),
        ]
    }

    #[test]
    fn the_delivery_table() {
        for Row {
            name,
            ending,
            outcome,
            delivery_if_sent,
        } in rows()
        {
            for effect in [Effect::Read, Effect::Write] {
                let spec = MethodSpec::new("test.op", effect);
                let unsent = Settlement::decide(false, &spec, ending());
                assert_eq!(unsent.outcome, outcome, "{name}");
                assert_eq!(
                    unsent.delivery,
                    Delivery::NotSent,
                    "{name}: nothing sent is not_sent"
                );
                assert!(
                    unsent.retryable,
                    "{name}: nothing sent is always safe to repeat"
                );

                let sent = Settlement::decide(true, &spec, ending());
                assert_eq!(sent.outcome, outcome, "{name}");
                assert_eq!(sent.delivery, delivery_if_sent, "{name}, sent");
                assert_eq!(
                    sent.retryable,
                    effect == Effect::Read,
                    "{name}, sent: only a read is safe to repeat"
                );
            }
        }
    }

    #[test]
    fn a_stopped_op_carries_the_stops_owner() {
        let spec = MethodSpec::new("test.op", Effect::Write);
        let settled = Settlement::decide(true, &spec, Ending::Stopped(StopReason::CallerLeft));
        let Settled::Failed(error) = settled.result else {
            panic!("a stopped operation fails: {:?}", settled.result);
        };
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Host, ErrorCode::CANCELLED),
            "the caller left, so the host owns the cut"
        );
    }

    #[test]
    fn a_stop_retires_a_background_pull_with_no_error() {
        let pull = MethodSpec {
            lifetime: Lifetime::Background,
            ..MethodSpec::new("test.pull", Effect::Read)
        };
        for reason in [
            StopReason::ScriptReturned,
            StopReason::Deadline,
            StopReason::CallerLeft,
            StopReason::Shutdown,
            StopReason::Crashed,
        ] {
            let settled = Settlement::decide(false, &pull, Ending::Stopped(reason));
            assert_eq!(
                (settled.outcome, settled.delivery, settled.result),
                (
                    Outcome::Cancelled,
                    Delivery::NotSent,
                    Settled::Retired(reason)
                ),
                "{reason:?}: the run's end is how a pull ends, so nothing failed"
            );
        }
        for (name, ending) in [("panicked", Ending::Panicked), ("lost", Ending::Lost)] {
            let settled = Settlement::decide(false, &pull, ending);
            assert!(
                matches!(settled.result, Settled::Failed(_)),
                "{name}: Neo lost the pull, which is no normal end"
            );
        }
    }
}
