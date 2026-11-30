//! `page.consoleMessages()` and `page.pageErrors()`: the console messages and uncaught errors a
//! page logged before the script asked, read on demand.
//!
//! Neo attaches pages with `Runtime` off (a site times the inspector's console serialization to
//! detect it, `browseros_core::runtime_lease`), so nothing collects a page's console as it
//! happens. The browser stores it anyway and replays it when `Runtime` is switched on, so each
//! call switches it on and straight off again on the page's session, the same window core opens
//! after an action to summarize its console (`PageSignals::replay_console_history`):
//!
//! ```text
//!  no lease held ── Runtime.enable (replay arrives first) ── Runtime.disable ── the replay
//!  a lease held  ── nothing sent: reporting is live for a listener ── what the event log
//!                   recorded for this page's listeners of that kind, or a refusal when no run
//!                   listens for it (the lease is a binding's, or the other kind's listener's)
//! ```
//!
//! The target watcher drops these replays (it reads an unleased page session's reports as core's
//! harvest), so a read never reaches a run's `console` or `pageerror` listeners. Hosted BrowserOS
//! reports neither to any CDP session (`event_op.rs`, `lease_runtime`), so both refuse there.

use browseros_cdp::CdpEvent;
use browseros_core::TargetId;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::events::PageEventKind;
use crate::events::event_reader::{self, ConsoleMessage, PageError};
use crate::events::page_event::{self, ConsoleParams, ExceptionParams, PageEvent};
use crate::op_scope::OpScope;
use crate::op_spec::{OpSpec, PAGE};
use crate::target::PageRef;
use crate::wire::options;
use crate::{ErrorCode, Playwright, PlaywrightError};

/// How many of the newest entries a read returns, as upstream keeps (`ensureArrayLimit`).
const KEPT: usize = 200;

pub(crate) const MESSAGES_SPEC: OpSpec = OpSpec::read(
    "page.consoleMessages",
    PAGE,
    "the console messages the page logged, as the browser still stores them",
);

pub(crate) const ERRORS_SPEC: OpSpec = OpSpec::read(
    "page.pageErrors",
    PAGE,
    "the uncaught errors the page threw, as the browser still stores them",
);

/// `page.consoleMessages({ filter })` and `page.pageErrors({ filter })`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ConsoleHistoryInput")]
pub(crate) struct HistoryInput {
    page: PageRef,
    #[serde(default)]
    #[ts(optional)]
    filter: Option<HistoryFilter>,
}
options!(HistoryInput, flat);

/// Upstream's `ConsoleMessagesFilter`. The browser replays only the current document's history,
/// so both read the same from it; they differ only on what a listener's records hold.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, TS)]
#[ts(rename = "ConsoleHistoryFilter")]
enum HistoryFilter {
    #[serde(rename = "all")]
    All,
    #[serde(rename = "since-navigation")]
    SinceNavigation,
}

/// Upstream's `PageConsoleMessagesResult`.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ConsoleMessages")]
pub(crate) struct Messages {
    messages: Vec<ConsoleMessage>,
}

/// Upstream's `PagePageErrorsResult`.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "PageErrors")]
pub(crate) struct Errors {
    errors: Vec<PageError>,
}

/// `page.consoleMessages`.
pub(crate) async fn messages(
    pw: &Playwright,
    scope: &OpScope<'_>,
    input: HistoryInput,
) -> Result<Messages, PlaywrightError> {
    let history = history(pw, scope, &input, PageEventKind::Console).await?;
    let messages = history
        .iter()
        .filter_map(|report| match report {
            PageEvent::Console(message) => Some(event_reader::console_info(message)),
            _ => None,
        })
        .collect();
    Ok(Messages {
        messages: newest(messages),
    })
}

/// `page.pageErrors`.
pub(crate) async fn errors(
    pw: &Playwright,
    scope: &OpScope<'_>,
    input: HistoryInput,
) -> Result<Errors, PlaywrightError> {
    let history = history(pw, scope, &input, PageEventKind::PageError).await?;
    let errors = history
        .iter()
        .filter_map(|report| match report {
            PageEvent::PageError(error) => Some(event_reader::page_error_info(error)),
            _ => None,
        })
        .collect();
    Ok(Errors {
        errors: newest(errors),
    })
}

/// The page's console messages and page errors, oldest first: the browser's replay, or while a
/// lease keeps `Runtime` on, what the event log recorded for the page's listeners of `kind`.
async fn history(
    pw: &Playwright,
    scope: &OpScope<'_>,
    input: &HistoryInput,
    kind: PageEventKind,
) -> Result<Vec<PageEvent>, PlaywrightError> {
    let method = match kind {
        PageEventKind::PageError => "pageErrors",
        _ => "consoleMessages",
    };
    if scope.hosted_mode() {
        return Err(scope.fail(
            ErrorCode::Unsupported,
            &format!(
                "Hosted BrowserOS reports no console messages or page errors; \
                 page.{method}() is unavailable in hosted mode"
            ),
        ));
    }
    let admitted = scope.admit(pw.browser(), input.page.tab()).await?;
    let session = &admitted.session.session;
    let target = admitted.session.target_id.clone();
    let crash = scope.begin_protocol(session);
    let replayed = pw
        .browser()
        .page_signals
        .replay_console_history(session)
        .await
        .map_err(|error| scope.protocol_error(&crash, &error))?;
    let Some(events) = replayed else {
        // A lease holds reporting on, so the browser replays nothing. Only a run listening for
        // `kind` on this tab makes the watcher record it; a lease taken for anything else (an
        // exposed binding, a listener for the other kind) leaves the log without it, and an
        // empty list would read as a page that logged nothing.
        if !pw.events().wants(&target, kind) {
            return Err(scope.fail(
                ErrorCode::Unsupported,
                &format!(
                    "page.{method}() cannot read this page's history while an exposed binding or \
                     another listener keeps console reporting on; listen with page.on('{}') \
                     before the page logs instead",
                    kind.name()
                ),
            ));
        }
        scope.log(format!(
            "page.{method}(): a listener keeps console reporting on for this page, so this \
             returns what was recorded while it listened"
        ));
        return Ok(recorded(pw, &target, input.filter));
    };
    Ok(events
        .iter()
        .filter_map(|event| report(&target, event))
        .collect())
}

/// A replayed `Runtime` event as the record a listener would have received.
fn report(target: &TargetId, event: &CdpEvent) -> Option<PageEvent> {
    match event.method.as_str() {
        "Runtime.consoleAPICalled" => {
            let params = ConsoleParams::deserialize(&event.params).ok()?;
            Some(PageEvent::Console(page_event::ConsoleMessage::from_params(
                target.clone(),
                params,
            )))
        }
        "Runtime.exceptionThrown" => {
            let params = ExceptionParams::deserialize(&event.params).ok()?;
            Some(PageEvent::PageError(page_event::PageError::from_params(
                target.clone(),
                params,
            )))
        }
        _ => None,
    }
}

/// The page's console and error records in the event log, by default only those after its
/// latest main-frame navigation, as upstream's `since-navigation`.
fn recorded(pw: &Playwright, target: &TargetId, filter: Option<HistoryFilter>) -> Vec<PageEvent> {
    let hub = pw.events();
    let after = match filter {
        Some(HistoryFilter::All) => 0,
        Some(HistoryFilter::SinceNavigation) | None => hub.navigated_at(target).unwrap_or(0),
    };
    hub.read_tab_after(target, after)
        .records
        .into_iter()
        .map(|record| record.event)
        .filter(|event| match event {
            PageEvent::Console(message) => &message.target == target,
            PageEvent::PageError(error) => &error.target == target,
            _ => false,
        })
        .collect()
}

/// The last [`KEPT`] of `entries`.
fn newest<T>(mut entries: Vec<T>) -> Vec<T> {
    let excess = entries.len().saturating_sub(KEPT);
    entries.drain(..excess);
    entries
}

#[cfg(test)]
mod tests {
    use browseros_cdp::CdpEvent;
    use browseros_core::TargetId;
    use serde_json::json;

    use super::{HistoryFilter, HistoryInput, KEPT, newest, report};
    use crate::events::page_event::PageEvent;

    fn target() -> TargetId {
        TargetId("tab".to_owned())
    }

    fn event(method: &str, params: serde_json::Value) -> CdpEvent {
        CdpEvent {
            method: method.to_owned(),
            params,
            session_id: None,
        }
    }

    #[test]
    fn a_replayed_log_call_reads_as_a_console_message_of_its_level() {
        let replayed = event(
            "Runtime.consoleAPICalled",
            json!({
                "type": "info",
                "args": [{ "type": "string", "value": "booted" }, { "type": "number", "value": 3 }],
                "timestamp": 1_700_000_000_000.5,
                "stackTrace": { "callFrames": [{
                    "functionName": "", "url": "https://example.test/app.js",
                    "lineNumber": 4, "columnNumber": 2
                }] }
            }),
        );
        let Some(PageEvent::Console(message)) = report(&target(), &replayed) else {
            panic!("a console call is a console message");
        };
        assert_eq!(message.kind, "info");
        assert_eq!(message.text, "booted 3");
        assert_eq!(message.location.url, "https://example.test/app.js");
        assert_eq!(message.location.line_number, 4);
    }

    #[test]
    fn a_replayed_exception_reads_as_a_page_error() {
        let replayed = event(
            "Runtime.exceptionThrown",
            json!({
                "timestamp": 1.0,
                "exceptionDetails": {
                    "text": "Uncaught",
                    "exception": {
                        "type": "object", "subtype": "error",
                        "description": "TypeError: x is undefined\n    at boot (https://example.test/app.js:1:2)"
                    }
                }
            }),
        );
        let Some(PageEvent::PageError(error)) = report(&target(), &replayed) else {
            panic!("an exception is a page error");
        };
        assert_eq!(error.name, "TypeError");
        assert_eq!(error.message, "x is undefined");
    }

    #[test]
    fn other_events_and_malformed_reports_are_skipped() {
        assert!(report(&target(), &event("Page.loadEventFired", json!({}))).is_none());
        assert!(report(&target(), &event("Runtime.consoleAPICalled", json!({}))).is_none());
    }

    #[test]
    fn a_read_keeps_the_newest_two_hundred() {
        let kept = newest((0..KEPT + 5).collect::<Vec<_>>());
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept.first(), Some(&5));
    }

    #[test]
    fn the_input_takes_upstreams_filter_names() -> Result<(), serde_json::Error> {
        let input: HistoryInput = serde_json::from_value(json!({
            "page": { "$neo": "page", "tab": 7 },
            "filter": "since-navigation"
        }))?;
        assert_eq!(input.filter, Some(HistoryFilter::SinceNavigation));
        let input: HistoryInput = serde_json::from_value(
            json!({ "page": { "$neo": "page", "tab": 7 }, "filter": "all" }),
        )?;
        assert_eq!(input.filter, Some(HistoryFilter::All));
        Ok(())
    }
}
