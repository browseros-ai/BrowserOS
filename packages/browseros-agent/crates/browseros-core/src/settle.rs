use crate::{
    CoreError, PageId, PageJs, ProtocolSession,
    page_signals::{DocumentMark, DocumentSince, PageSignals},
    pages::PageSession,
    timeouts,
};
use serde::Deserialize;
use std::{future::Future, str::FromStr, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout, timeout_at},
};

/// How [`wait_for_action_settle`] ended. Every outcome lets the caller read the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettleOutcome {
    Settled { navigation_observed: bool },
    BudgetExpired,
    Skipped { reason: String },
}

/// Whether a page's own content has stopped changing.
///
/// Arrival (goto, tab creation, evaluate) and the post-action settle read the same probe
/// counter. It only ever counts up and a read never resets it, so readers on one page cannot
/// disturb each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// The content was showing and the mutation counter did not move across a
    /// quiet interval.
    Stable,
    /// The ceiling was reached while the page was still changing, or still
    /// blank. Acting is still the right next move; the caller just knows the
    /// page was not finished.
    StillMoving,
    /// The page could not be read. Advisory, exactly like `SettleOutcome::Skipped`.
    Unknown { reason: String },
}

/// Installs the readiness counter if it is missing, then reads it.
///
/// Install and read are one call on purpose. A navigation replaces the body
/// and takes the observer with it, so a reader that only read would see a
/// counter frozen at zero on the new document and call a page that is still
/// filling in "stable". Reporting `installed` lets the caller discard the
/// reading that re-armed it rather than compare across the gap.
/// Reads the page's mutation counter, installing the observer if it is absent.
///
/// Known limit: a `MutationObserver` subtree does not cross an iframe or a
/// shadow boundary, so a change confined to embedded content leaves this
/// counter still. Covering those roots means observing each one and tracking
/// their lifetimes; until then a caller can be told a page is quiet while
/// embedded content is still moving.
const READINESS_PROBE_JS: &str = r#"
(() => {
  const g = globalThis;
  const root = document.body || document.documentElement;
  let s = g.__browseros_ready;
  let installed = false;
  if (!s || !s.observer || s.root !== root) {
    if (s && s.observer) { try { s.observer.disconnect(); } catch (_) {} }
    s = { n: 0, observer: null, root: root };
    if (root && typeof MutationObserver !== 'undefined') {
      s.observer = new MutationObserver(() => { s.n += 1; });
      s.observer.observe(root, {
        childList: true,
        subtree: true,
        attributes: true,
        characterData: true
      });
    }
    g.__browseros_ready = s;
    installed = true;
  }
  const body = document.body;
  const showing = !!body &&
    (body.childElementCount > 0 || (body.textContent || '').trim().length > 0);
  return {
    n: s.n,
    installed: installed,
    showing: showing,
    complete: document.readyState === 'complete'
  };
})()
"#;

/// One reading of a page's readiness counter.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ReadinessReading {
    /// Mutations the observer has seen since it was installed.
    #[serde(rename = "n")]
    pub count: u64,
    /// Whether this call re-armed the observer. When it did, `count` started
    /// over and cannot be compared with the reading before it.
    pub installed: bool,
    /// Whether the body has anything in it.
    pub showing: bool,
    /// Whether the document reports itself finished.
    pub complete: bool,
}

impl ReadinessReading {
    /// Quiet is only evidence of readiness once there is something to be quiet
    /// about.
    ///
    /// A tab one interval old can be quiet because it has not started, and
    /// calling that ready hands back a blank page. `complete` is the other
    /// sufficient answer, and it is what keeps a genuinely empty document
    /// (about:blank, a 204) from burning the whole ceiling.
    #[must_use]
    pub fn settled_enough(self) -> bool {
        self.showing || self.complete
    }
}

/// How an arrival (`goto` / tab-open) load wait ends its settle. Agent09's
/// `settleMode`: `quiet` keeps the shipped behaviour, `dom-ready` is the escape
/// for pages whose DOM never goes quiet, `none` does not wait at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettleMode {
    #[default]
    Quiet,
    DomReady,
    None,
}

impl SettleMode {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            SettleMode::Quiet => "quiet",
            SettleMode::DomReady => "dom-ready",
            SettleMode::None => "none",
        }
    }
}

impl FromStr for SettleMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "quiet" => Ok(SettleMode::Quiet),
            "dom-ready" => Ok(SettleMode::DomReady),
            "none" => Ok(SettleMode::None),
            other => Err(format!(
                "unknown settleMode {other:?}; expected \"quiet\", \"dom-ready\" or \"none\""
            )),
        }
    }
}

/// `settleMode` + `maxSettleMs` for an arrival load. Defaults are wired to the
/// shipped constants, not placeholders: quiet interval
/// [`timeouts::ACTION_SETTLE_DOM_QUIET`] (100 ms) and arrival ceiling
/// [`timeouts::ARRIVAL_READY_BUDGET`] (1500 ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleOptions {
    pub mode: SettleMode,
    /// `None` keeps the arrival ceiling. `Some` is the caller's `maxSettleMs`.
    pub max_settle_ms: Option<Duration>,
    pub quiet: Duration,
}

impl Default for SettleOptions {
    fn default() -> Self {
        Self {
            mode: SettleMode::Quiet,
            max_settle_ms: None,
            quiet: timeouts::ACTION_SETTLE_DOM_QUIET,
        }
    }
}

impl SettleOptions {
    /// The ceiling this wait may use before `caller_budget` cuts it shorter.
    /// A caller budget is a hard cap (the remaining run budget), never a way
    /// to stretch an arrival wait past its own ceiling.
    #[must_use]
    pub fn effective_ceiling(&self, caller_budget: Duration) -> Duration {
        self.max_settle_ms
            .unwrap_or(timeouts::ARRIVAL_READY_BUDGET)
            .min(caller_budget)
    }
}

/// Why an arrival settle ended the way it did. Timeout reasons are data, not
/// errors: a ceiling expiry returns `partial: true` (see [`ArrivalSettle`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrivalSettleReason {
    #[default]
    Quiet,
    DomReady,
    SkippedNone,
    TimeoutStillMutating,
    TimeoutNeverShowing,
    TimeoutNeverComplete,
    Unreadable,
}

impl ArrivalSettleReason {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            ArrivalSettleReason::Quiet => "quiet",
            ArrivalSettleReason::DomReady => "dom-ready",
            ArrivalSettleReason::SkippedNone => "none",
            ArrivalSettleReason::TimeoutStillMutating => "timeout-still-mutating",
            ArrivalSettleReason::TimeoutNeverShowing => "timeout-never-showing",
            ArrivalSettleReason::TimeoutNeverComplete => "timeout-never-complete",
            ArrivalSettleReason::Unreadable => "unreadable",
        }
    }

    /// The timeout reason for the last readings a ceiling-expired wait saw.
    #[must_use]
    pub fn timeout(mode: SettleMode, ever_showing: bool, complete: bool) -> Self {
        if !ever_showing {
            ArrivalSettleReason::TimeoutNeverShowing
        } else if mode == SettleMode::DomReady && !complete {
            ArrivalSettleReason::TimeoutNeverComplete
        } else {
            ArrivalSettleReason::TimeoutStillMutating
        }
    }
}

/// Outcome of an arrival settle wait. Timeout is `Ok` with `partial: true`:
/// the page handle was registered before the wait and stays registered, so a
/// follow-up snapshot/read resolves instead of reporting `Unknown page`.
/// `network_events_ignored` is 0 by construction: the shipped probe counts
/// no network activity, so websocket/long-poll traffic can only delay quiet
/// when it actually mutates the DOM, which the counter correctly reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalSettle {
    pub settled: bool,
    pub partial: bool,
    pub elapsed_ms: u64,
    pub mode: SettleMode,
    pub reason: ArrivalSettleReason,
    pub mutations_observed: u64,
    pub network_events_ignored: u64,
    pub showing: bool,
    pub complete: bool,
    /// The registry rebound this page onto a replacement target mid-load and
    /// the exit re-resolution adopted it by tab (W2-17 semantics): the settle
    /// outcome stands, and callers additionally surface the target change as
    /// load data (`page_target_changed …; re-resolved by tab …`) instead of
    /// failing the load or handing back the replaced incarnation.
    pub target_changed: bool,
}

impl Default for ArrivalSettle {
    fn default() -> Self {
        Self {
            settled: false,
            partial: false,
            elapsed_ms: 0,
            mode: SettleMode::Quiet,
            reason: ArrivalSettleReason::SkippedNone,
            mutations_observed: 0,
            network_events_ignored: 0,
            showing: false,
            complete: false,
            target_changed: false,
        }
    }
}

impl ArrivalSettle {
    #[must_use]
    pub fn skipped_none(mode: SettleMode, elapsed_ms: u64) -> Self {
        Self {
            settled: true,
            partial: false,
            elapsed_ms,
            mode,
            reason: ArrivalSettleReason::SkippedNone,
            mutations_observed: 0,
            network_events_ignored: 0,
            showing: false,
            complete: false,
            target_changed: false,
        }
    }

    /// No settle wait ran at all (a download answered before arrival).
    #[must_use]
    pub fn not_applicable(mode: SettleMode) -> Self {
        Self {
            settled: false,
            ..Self::skipped_none(mode, 0)
        }
    }

    /// The JSON shape tools serialise next to the page id on a partial arrival:
    /// `{"partial":true,"elapsedMs":…,"reason":"timeout-still-mutating",…}`.
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "partial": self.partial,
            "settled": self.settled,
            "elapsedMs": self.elapsed_ms,
            "settleMode": self.mode.as_str(),
            "reason": self.reason.as_str(),
            "mutations": self.mutations_observed,
            "networkEventsIgnored": self.network_events_ignored,
            "showing": self.showing,
            "complete": self.complete,
            "targetChanged": self.target_changed,
        })
    }
}

/// Installs the readiness counter if it is missing, then reads it once.
///
/// For callers running their own loop and their own timeout, such as the
/// navigation wait, which has a dialog check to interleave.
pub async fn read_readiness(session: &ProtocolSession) -> Result<ReadinessReading, CoreError> {
    let call = PageJs::isolated(session).eval::<Option<ReadinessReading>>(READINESS_PROBE_JS);
    // Bounded like every other call on the settle path. The probe is advisory,
    // so a page whose main thread is busy must not park it for the transport's
    // default, which is two orders of magnitude longer than the budget any
    // caller of this function is working to.
    let reading = match timeout(timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT, call).await {
        Ok(result) => result?,
        Err(_elapsed) => {
            return Err(CoreError::Message(format!(
                "the readiness probe did not answer within {}ms",
                timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT.as_millis()
            )));
        }
    };
    reading.ok_or_else(|| CoreError::Message("the readiness probe returned nothing".to_string()))
}

/// Waits until the page's content stops changing, or the ceiling is reached.
///
/// This is readiness as the agent experiences it. The load lifecycle answers a
/// different question, one about the network, and on a commercial page it
/// answers it late or never: measured on this tool surface, three of seven
/// page opens returned on a 3000ms exhaustion rather than on any signal, and
/// the work that followed each took under 25ms.
pub async fn wait_for_representation_stable(
    session: &ProtocolSession,
    budget: Duration,
) -> Readiness {
    if budget.is_zero() {
        return Readiness::StillMoving;
    }
    let deadline = Instant::now() + budget;
    let mut previous: Option<u64> = None;
    loop {
        let reading = match read_reading(session, deadline).await {
            Ok(reading) => reading,
            Err(readiness) => return readiness,
        };
        if !reading.installed && previous == Some(reading.count) && reading.settled_enough() {
            return Readiness::Stable;
        }
        previous = Some(reading.count);
        if sleep_for_budget(timeouts::ACTION_SETTLE_DOM_QUIET, deadline)
            .await
            .is_err()
        {
            return Readiness::StillMoving;
        }
    }
}

/// [`wait_for_representation_stable`] with agent09's options: the same probe
/// readings, reported as an [`ArrivalSettle`] instead of a bare [`Readiness`].
/// A ceiling expiry (or an unreadable page) is a partial result, never an
/// error and never a reason to drop the page handle.
pub async fn wait_for_representation_settle(
    session: &ProtocolSession,
    opts: &SettleOptions,
    caller_budget: Duration,
) -> ArrivalSettle {
    let started = Instant::now();
    if opts.mode == SettleMode::None {
        return ArrivalSettle::skipped_none(opts.mode, 0);
    }
    let ceiling = opts.effective_ceiling(caller_budget);
    let report = |settled: bool,
                  reason: ArrivalSettleReason,
                  mutations_observed: u64,
                  showing: bool,
                  complete: bool|
     -> ArrivalSettle {
        ArrivalSettle {
            settled,
            partial: !settled,
            elapsed_ms: started.elapsed().as_millis() as u64,
            mode: opts.mode,
            reason,
            mutations_observed,
            network_events_ignored: 0,
            showing,
            complete,
            target_changed: false,
        }
    };
    if ceiling.is_zero() {
        return report(
            false,
            ArrivalSettleReason::timeout(opts.mode, false, false),
            0,
            false,
            false,
        );
    }
    let deadline = started + ceiling;
    let mut previous: Option<u64> = None;
    let mut mutations_observed: u64 = 0;
    let mut ever_showing = false;
    let mut last_showing = false;
    let mut last_complete = false;
    loop {
        let reading = match read_reading(session, deadline).await {
            Ok(reading) => reading,
            Err(Readiness::Unknown { .. }) => {
                return report(
                    false,
                    ArrivalSettleReason::Unreadable,
                    mutations_observed,
                    last_showing,
                    last_complete,
                );
            }
            Err(_) => {
                return report(
                    false,
                    ArrivalSettleReason::timeout(opts.mode, ever_showing, last_complete),
                    mutations_observed,
                    last_showing,
                    last_complete,
                );
            }
        };
        ever_showing |= reading.showing;
        last_showing = reading.showing;
        last_complete = reading.complete;
        let settled_reason = match opts.mode {
            SettleMode::DomReady if reading.showing && reading.complete => {
                Some(ArrivalSettleReason::DomReady)
            }
            SettleMode::Quiet
                if !reading.installed
                    && previous == Some(reading.count)
                    && reading.settled_enough() =>
            {
                Some(ArrivalSettleReason::Quiet)
            }
            _ => None,
        };
        if let Some(reason) = settled_reason {
            return report(
                true,
                reason,
                mutations_observed,
                last_showing,
                last_complete,
            );
        }
        if !reading.installed
            && let Some(previous_count) = previous
        {
            mutations_observed += reading.count.abs_diff(previous_count);
        }
        previous = Some(reading.count);
        if sleep_for_budget(opts.quiet, deadline).await.is_err() {
            return report(
                false,
                ArrivalSettleReason::timeout(opts.mode, ever_showing, last_complete),
                mutations_observed,
                last_showing,
                last_complete,
            );
        }
    }
}

async fn read_reading(
    session: &ProtocolSession,
    deadline: Instant,
) -> Result<ReadinessReading, Readiness> {
    let reading = call_with_deadline(
        PageJs::isolated(session).eval::<Option<ReadinessReading>>(READINESS_PROBE_JS),
        deadline,
    )
    .await
    .map_err(into_readiness)?;
    reading.ok_or_else(|| Readiness::Unknown {
        reason: "the readiness probe returned nothing".to_string(),
    })
}

/// Waits until the effect of something done after `mark` has landed on the page.
///
/// What lands is what the accessibility tree shows, which is what callers read next: a
/// main-frame document that started after the mark reaching DOMContentLoaded, then the DOM
/// holding still for one quiet interval. Images, iframes and the load event are not waited on.
///
/// ```text
///  mark ─▶ main-frame navigation since the mark?    PageSignals, pushed by CDP
///           ├─ none ────────────────────────────┐
///           └─ wait for its DOMContentLoaded ───┴─▶ readiness probe quiet for one interval
/// ```
///
/// `budget` covers an in-page change. A navigation raises it to the arrival ceiling: a new
/// document takes longer, and a read of half of it misleads. Used after an MCP action (before
/// its diff) and after a decision-loop move (before its next look); the mark must be taken
/// before the action, since a link's navigation can be reported before the click's own reply.
pub async fn wait_for_action_settle(
    page: &PageSession,
    signals: &PageSignals,
    page_id: &PageId,
    mark: DocumentMark,
    budget: Duration,
) -> SettleOutcome {
    let started = Instant::now();
    let mut deadline = started + budget;
    let mut changes = signals.document_changes();
    let main_frame = page.target_id.as_str();
    let mut navigation_observed = false;
    let mut previous: Option<u64> = None;
    loop {
        // A dialog freezes the renderer: no document or probe answer comes until it closes.
        if let Some(line) = signals.pending_dialog_line(page_id) {
            return SettleOutcome::Skipped { reason: line };
        }
        let since = signals.document_since(page_id, main_frame, mark);
        if since != DocumentSince::Unchanged && !navigation_observed {
            navigation_observed = true;
            deadline = deadline.max(started + timeouts::ARRIVAL_READY_BUDGET);
        }
        if since == DocumentSince::Loading {
            // The old document is still showing; reading it now would settle on the page
            // being left.
            if let Err(outcome) = wait_for_document_event(&mut changes, deadline).await {
                return outcome;
            }
            previous = None;
            continue;
        }
        match read_with_deadline(&page.session, deadline).await {
            Ok(Some(reading)) => {
                if !reading.installed && previous == Some(reading.count) && reading.settled_enough()
                {
                    return SettleOutcome::Settled {
                        navigation_observed,
                    };
                }
                previous = Some(reading.count);
            }
            Ok(None) => previous = None,
            Err(outcome) => return outcome,
        }
        if let Err(outcome) = sleep_for_budget(timeouts::ACTION_SETTLE_DOM_QUIET, deadline).await {
            return outcome;
        }
    }
}

/// Waits for the next document event on any page, for at most one quiet interval, so the
/// caller re-checks dialogs and its own page often even if an event never comes.
async fn wait_for_document_event(
    changes: &mut watch::Receiver<u64>,
    deadline: Instant,
) -> Result<(), SettleOutcome> {
    let until = deadline.min(Instant::now() + timeouts::ACTION_SETTLE_DOM_QUIET);
    match timeout_at(until, changes.changed()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_closed)) => Err(SettleOutcome::Skipped {
            reason: "page signals stopped".to_string(),
        }),
        Err(_elapsed) if Instant::now() >= deadline => Err(SettleOutcome::BudgetExpired),
        Err(_elapsed) => Ok(()),
    }
}

/// One readiness reading; `None` when the page could not answer this time, as while a
/// committing navigation replaces its context. Only a lost target ends the wait early, the way
/// navigation's own readiness wait treats it.
async fn read_with_deadline(
    session: &ProtocolSession,
    deadline: Instant,
) -> Result<Option<ReadinessReading>, SettleOutcome> {
    let call_budget = remaining(deadline)?.min(timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT);
    match timeout(call_budget, read_readiness(session)).await {
        Ok(Ok(reading)) => Ok(Some(reading)),
        Ok(Err(error @ CoreError::Target(_))) => Err(SettleOutcome::Skipped {
            reason: error.to_string(),
        }),
        Ok(Err(_)) => Ok(None),
        Err(_elapsed) => {
            remaining(deadline)?;
            Ok(None)
        }
    }
}

fn into_readiness(outcome: SettleOutcome) -> Readiness {
    match outcome {
        SettleOutcome::Skipped { reason } => Readiness::Unknown { reason },
        _ => Readiness::StillMoving,
    }
}

async fn call_with_deadline<T, Fut>(future: Fut, deadline: Instant) -> Result<T, SettleOutcome>
where
    Fut: Future<Output = Result<T, CoreError>>,
{
    let call_budget = remaining(deadline)?.min(timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT);
    match timeout(call_budget, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(SettleOutcome::Skipped {
            reason: err.to_string(),
        }),
        Err(_elapsed) => {
            if remaining(deadline).is_err() {
                Err(SettleOutcome::BudgetExpired)
            } else {
                Err(SettleOutcome::Skipped {
                    reason: format!("CDP call timed out after {}ms", call_budget.as_millis()),
                })
            }
        }
    }
}

fn remaining(deadline: Instant) -> Result<Duration, SettleOutcome> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(SettleOutcome::BudgetExpired)
}

async fn sleep_for_budget(duration: Duration, deadline: Instant) -> Result<(), SettleOutcome> {
    let remaining = remaining(deadline)?;
    if remaining < duration {
        sleep(remaining).await;
        return Err(SettleOutcome::BudgetExpired);
    }
    sleep(duration).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        BrowserSession, BrowserSessionHooks, CoreError, SessionId, connection::CdpConnection,
        timeouts,
    };
    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use futures_util::future::BoxFuture;
    use serde_json::{Value, json};
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::{
        sync::{broadcast, mpsc},
        time::Instant,
    };

    #[derive(Debug)]
    struct HarnessState {
        /// Successive answers for the readiness probe. The last one repeats
        /// once the queue runs dry, so a test can say "stays blank forever"
        /// with a single entry.
        readiness: VecDeque<Value>,
        readiness_last: Value,
        /// When set, the readiness probe never answers, standing in for a page
        /// whose main thread is too busy to schedule the evaluation.
        stall_readiness: bool,
    }

    struct HarnessConnection {
        state: Mutex<HarnessState>,
        events: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
    }

    impl HarnessConnection {
        fn new(state: HarnessState) -> Arc<Self> {
            let (events, _rx) = broadcast::channel(1);
            Arc::new(Self {
                state: Mutex::new(state),
                events,
                targeted: TargetedEvents::default(),
            })
        }
    }

    impl CdpConnection for HarnessConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                // Checked and released before parking: a std MutexGuard is not
                // Send, so it must not be alive across the await below.
                let stalls = {
                    let state = self.state.lock().map_err(|_err| CdpError::Protocol {
                        code: -1,
                        message: "poisoned test state".to_string(),
                    })?;
                    state.stall_readiness
                        && method == "Runtime.evaluate"
                        && params
                            .get("expression")
                            .and_then(Value::as_str)
                            .is_some_and(|expression| expression.contains("__browseros_ready"))
                };
                if stalls {
                    std::future::pending::<()>().await;
                }
                let mut state = self.state.lock().map_err(|_err| CdpError::Protocol {
                    code: -1,
                    message: "poisoned test state".to_string(),
                })?;
                match method {
                    "Browser.getTabs" => Ok(json!({ "tabs": [tab_json()] })),
                    "Browser.getTabInfo" => Ok(json!({ "tab": tab_json() })),
                    "Target.attachToTarget" => Ok(json!({ "sessionId": "session-1" })),
                    "Page.enable"
                    | "DOM.enable"
                    | "Runtime.enable"
                    | "Accessibility.enable"
                    | "Runtime.runIfWaitingForDebugger" => Ok(json!({})),
                    "Runtime.evaluate" => {
                        let expression = params
                            .get("expression")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if expression.contains("__browseros_ready") {
                            if let Some(next) = state.readiness.pop_front() {
                                state.readiness_last = next;
                            }
                            return Ok(json!({ "result": { "value": state.readiness_last } }));
                        }
                        Ok(json!({ "result": { "value": 0 } }))
                    }
                    _ => Ok(json!({})),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Ok("{}".to_string()) })
        }

        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            self.events.subscribe()
        }

        fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
            self.targeted.subscribe(method)
        }

        fn is_connected(&self) -> bool {
            true
        }

        fn connection_epoch(&self) -> u64 {
            1
        }
    }

    /// One readiness answer, as the probe reports it.
    fn reading(n: u64, installed: bool, showing: bool, complete: bool) -> Value {
        json!({ "n": n, "installed": installed, "showing": showing, "complete": complete })
    }

    async fn harness_reading(
        readiness: impl Into<VecDeque<Value>>,
    ) -> Result<(Arc<BrowserSession>, crate::PageId), CoreError> {
        let connection = HarnessConnection::new(HarnessState {
            readiness: readiness.into(),
            readiness_last: reading(0, false, true, true),
            stall_readiness: false,
        });
        let session = BrowserSession::new(connection, BrowserSessionHooks::default());
        let pages = session.pages.list().await?;
        let Some(page) = pages.first() else {
            return Err(CoreError::Message("missing harness page".to_string()));
        };
        Ok((session, page.page_id.clone()))
    }

    fn tab_json() -> Value {
        json!({
            "tabId": 101,
            "targetId": "target-1",
            "url": "https://example.test/",
            "title": "Test",
            "isActive": true,
            "isLoading": false,
            "loadProgress": 1.0,
            "isPinned": false,
            "isHidden": false,
            "windowId": 1,
            "index": 0
        })
    }

    /// The post-action budget has to reach a second probe read, and a navigation raises it to the
    /// arrival ceiling, which only helps if that ceiling is the larger of the two.
    #[test]
    fn action_budgets_leave_room_for_a_quiet_interval_and_a_navigation() {
        assert!(timeouts::ACTION_SETTLE_DEFAULT_TIMEOUT > timeouts::ACTION_SETTLE_DOM_QUIET * 2);
        assert!(timeouts::ARRIVAL_READY_BUDGET > timeouts::ACTION_SETTLE_DEFAULT_TIMEOUT);
    }

    async fn stalled_session() -> Result<(Arc<BrowserSession>, crate::PageId), CoreError> {
        let connection = HarnessConnection::new(HarnessState {
            readiness: VecDeque::new(),
            readiness_last: reading(0, false, true, true),
            stall_readiness: true,
        });
        let session = BrowserSession::new(connection, BrowserSessionHooks::default());
        let pages = session.pages.list().await?;
        let page = pages
            .first()
            .ok_or_else(|| CoreError::Message("missing harness page".to_string()))?;
        Ok((session, page.page_id.clone()))
    }

    /// A probe that cannot be scheduled must give up on its own budget, not on
    /// the transport's, which is 60s and would strand the caller.
    #[tokio::test]
    async fn an_unschedulable_probe_gives_up_on_the_settle_budget() -> Result<(), CoreError> {
        let (session, page_id) = stalled_session().await?;
        let page = session.pages.get_session(page_id).await?;
        let start = Instant::now();
        let Err(error) = super::read_readiness(&page.session).await else {
            return Err(CoreError::Message(
                "a stalled probe must not answer".to_string(),
            ));
        };
        assert!(
            error.to_string().contains("did not answer"),
            "unexpected error {error}"
        );
        assert!(
            start.elapsed() < timeouts::ACTION_SETTLE_CDP_CALL_TIMEOUT * 4,
            "the probe should give up on its own budget, took {:?}",
            start.elapsed()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_showing_page_is_stable_after_one_quiet_interval() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(0, true, true, false),
            reading(0, false, true, false),
        ]))
        .await?;
        let start = Instant::now();
        let outcome = super::wait_for_representation_stable(
            &session.pages.get_session(page_id).await?.session,
            timeouts::ARRIVAL_READY_BUDGET,
        )
        .await;
        assert_eq!(outcome, super::Readiness::Stable);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "a settled page should answer in about one quiet interval, took {:?}",
            start.elapsed()
        );
        Ok(())
    }

    /// Quiet because it has not started is not ready.
    ///
    /// Without this floor the first interval after a tab is created answers
    /// "stable" for a blank document, and the caller acts on nothing.
    #[tokio::test]
    async fn a_blank_page_is_not_called_ready() -> Result<(), CoreError> {
        let (session, page_id) =
            harness_reading(VecDeque::from([reading(0, false, false, false)])).await?;
        let budget = Duration::from_millis(400);
        let start = Instant::now();
        let outcome = super::wait_for_representation_stable(
            &session.pages.get_session(page_id).await?.session,
            budget,
        )
        .await;
        assert_eq!(outcome, super::Readiness::StillMoving);
        assert!(start.elapsed() >= Duration::from_millis(300));
        Ok(())
    }

    /// A document that really is empty should not burn the whole ceiling.
    #[tokio::test]
    async fn a_blank_but_complete_document_is_ready() -> Result<(), CoreError> {
        let (session, page_id) =
            harness_reading(VecDeque::from([reading(0, false, false, true)])).await?;
        let start = Instant::now();
        let outcome = super::wait_for_representation_stable(
            &session.pages.get_session(page_id).await?.session,
            timeouts::ARRIVAL_READY_BUDGET,
        )
        .await;
        assert_eq!(outcome, super::Readiness::Stable);
        assert!(start.elapsed() < Duration::from_millis(500));
        Ok(())
    }

    /// A reinstall means the counter restarted, so the reading that re-armed
    /// it carries nothing to compare against.
    #[tokio::test]
    async fn a_reinstalled_counter_is_never_compared_across() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(0, true, true, false),
            reading(0, true, true, false),
            reading(0, true, true, false),
        ]))
        .await?;
        let outcome = super::wait_for_representation_stable(
            &session.pages.get_session(page_id).await?.session,
            Duration::from_millis(400),
        )
        .await;
        assert_eq!(outcome, super::Readiness::StillMoving);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_still_filling_in_waits_for_it_to_stop() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(0, true, true, false),
            reading(4, false, true, false),
            reading(9, false, true, false),
            reading(9, false, true, false),
        ]))
        .await?;
        let start = Instant::now();
        let outcome = super::wait_for_representation_stable(
            &session.pages.get_session(page_id).await?.session,
            timeouts::ARRIVAL_READY_BUDGET,
        )
        .await;
        assert_eq!(outcome, super::Readiness::Stable);
        assert!(
            start.elapsed() >= Duration::from_millis(300),
            "three intervals should have passed, took {:?}",
            start.elapsed()
        );
        Ok(())
    }

    // ---- Issue 3: agent09 scenarios as upstream equivalents (W2-10) ----
    // Agent09's prototype counted network events separately; the shipped probe
    // has no such counter, so its two network scenarios collapse into the
    // mutations-only assertions below (network noise cannot block quiet by
    // construction, and `network_events_ignored` stays 0).

    #[test]
    fn issue3_defaults_wire_to_shipped_constants_and_modes_parse() {
        use std::str::FromStr;
        let defaults = super::SettleOptions::default();
        assert_eq!(defaults.mode, super::SettleMode::Quiet);
        assert_eq!(defaults.quiet, timeouts::ACTION_SETTLE_DOM_QUIET);
        assert_eq!(defaults.quiet, Duration::from_millis(100));
        // No maxSettleMs: the 1500 ms arrival ceiling, capped by any caller budget.
        assert_eq!(timeouts::ARRIVAL_READY_BUDGET, Duration::from_millis(1_500));
        assert_eq!(
            defaults.effective_ceiling(Duration::from_secs(60)),
            Duration::from_millis(1_500)
        );
        assert_eq!(
            defaults.effective_ceiling(Duration::from_millis(200)),
            Duration::from_millis(200)
        );
        let capped = super::SettleOptions {
            max_settle_ms: Some(Duration::from_millis(400)),
            ..defaults
        };
        assert_eq!(
            capped.effective_ceiling(Duration::from_secs(60)),
            Duration::from_millis(400)
        );
        assert_eq!(
            super::SettleMode::from_str("quiet").unwrap(),
            super::SettleMode::Quiet
        );
        assert_eq!(
            super::SettleMode::from_str("dom-ready").unwrap(),
            super::SettleMode::DomReady
        );
        assert_eq!(
            super::SettleMode::from_str("none").unwrap(),
            super::SettleMode::None
        );
        assert!(super::SettleMode::from_str("network-idle").is_err());
    }

    async fn settle_report(
        session: &crate::BrowserSession,
        page_id: crate::PageId,
        opts: &super::SettleOptions,
        caller_budget: Duration,
    ) -> Result<super::ArrivalSettle, CoreError> {
        let page = session.pages.get_session(page_id).await?;
        Ok(super::wait_for_representation_settle(&page.session, opts, caller_budget).await)
    }

    #[tokio::test]
    async fn issue3_static_page_settles_quiet_not_partial() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(3, true, true, true),
            reading(3, false, true, true),
        ]))
        .await?;
        let report = settle_report(
            &session,
            page_id.clone(),
            &super::SettleOptions::default(),
            Duration::from_secs(5),
        )
        .await?;
        assert!(report.settled && !report.partial, "{report:?}");
        assert_eq!(report.reason, super::ArrivalSettleReason::Quiet);
        assert_eq!(report.mutations_observed, 0);
        assert_eq!(report.network_events_ignored, 0);
        assert!(report.elapsed_ms >= 100 && report.elapsed_ms < 1_500);
        assert!(!report.target_changed);
        Ok(())
    }

    #[tokio::test]
    async fn issue3_forever_mutating_page_is_partial_at_ceiling_not_error() -> Result<(), CoreError>
    {
        let readings: VecDeque<Value> = (0..12).map(|n| reading(n, n == 0, true, true)).collect();
        let (session, page_id) = harness_reading(readings).await?;
        let report = settle_report(
            &session,
            page_id.clone(),
            &super::SettleOptions::default(),
            Duration::from_millis(350),
        )
        .await?;
        assert!(report.partial && !report.settled, "{report:?}");
        assert_eq!(
            report.reason,
            super::ArrivalSettleReason::TimeoutStillMutating
        );
        assert!(report.mutations_observed > 0, "{report:?}");
        assert!(report.elapsed_ms >= 300, "{report:?}");
        let json = report.to_json_value();
        assert_eq!(json["partial"], true);
        assert_eq!(json["reason"], "timeout-still-mutating");
        // The handle survives a partial settle: still in the registry.
        assert!(session.pages.get_info(page_id).await.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn issue3_dom_ready_settles_a_mutating_complete_page() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(0, true, true, true),
            reading(7, false, true, true),
        ]))
        .await?;
        let opts = super::SettleOptions {
            mode: super::SettleMode::DomReady,
            ..super::SettleOptions::default()
        };
        let report =
            settle_report(&session, page_id.clone(), &opts, Duration::from_secs(5)).await?;
        assert!(report.settled && !report.partial, "{report:?}");
        assert_eq!(report.reason, super::ArrivalSettleReason::DomReady);
        Ok(())
    }

    #[tokio::test]
    async fn issue3_none_mode_returns_immediately_without_probing() -> Result<(), CoreError> {
        // A stalled probe would hang any probing wait; `none` must not probe.
        let (session, page_id) = stalled_session().await?;
        let opts = super::SettleOptions {
            mode: super::SettleMode::None,
            ..super::SettleOptions::default()
        };
        let report =
            settle_report(&session, page_id.clone(), &opts, Duration::from_secs(5)).await?;
        assert!(report.settled && !report.partial, "{report:?}");
        assert_eq!(report.reason, super::ArrivalSettleReason::SkippedNone);
        assert_eq!(report.elapsed_ms, 0);
        Ok(())
    }

    #[tokio::test]
    async fn issue3_eventually_quiet_page_settles_not_partial() -> Result<(), CoreError> {
        let (session, page_id) = harness_reading(VecDeque::from([
            reading(0, true, true, false),
            reading(4, false, true, false),
            reading(9, false, true, false),
            reading(9, false, true, false),
        ]))
        .await?;
        let report = settle_report(
            &session,
            page_id.clone(),
            &super::SettleOptions::default(),
            timeouts::ARRIVAL_READY_BUDGET,
        )
        .await?;
        assert!(report.settled && !report.partial, "{report:?}");
        assert!(report.mutations_observed >= 5, "{report:?}");
        Ok(())
    }

    #[tokio::test]
    async fn issue3_never_showing_page_partials_with_reason() -> Result<(), CoreError> {
        let (session, page_id) =
            harness_reading(VecDeque::from([reading(0, false, false, false)])).await?;
        let report = settle_report(
            &session,
            page_id.clone(),
            &super::SettleOptions::default(),
            Duration::from_millis(350),
        )
        .await?;
        assert!(report.partial && !report.settled, "{report:?}");
        assert_eq!(
            report.reason,
            super::ArrivalSettleReason::TimeoutNeverShowing
        );
        Ok(())
    }

    /// Agent09's did-not-answer case, upstream shape: an unreadable page is a
    /// partial result, and its registry handle is retained for a later retry.
    #[tokio::test]
    async fn issue3_unreadable_page_partials_and_keeps_handle() -> Result<(), CoreError> {
        let (session, page_id) = stalled_session().await?;
        let report = settle_report(
            &session,
            page_id.clone(),
            &super::SettleOptions::default(),
            Duration::from_millis(400),
        )
        .await?;
        assert!(report.partial && !report.settled, "{report:?}");
        assert_eq!(report.reason, super::ArrivalSettleReason::Unreadable);
        assert!(session.pages.get_info(page_id).await.is_some());
        Ok(())
    }
}
