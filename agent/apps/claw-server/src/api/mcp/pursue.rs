//! The browser, as the decision loop needs it.
//!
//! Pursue uses core's snapshot refs, so its moves must use the matching core
//! handlers. Bind those handlers independently of what the agent can discover,
//! but dispatch each move normally for guards, the working overlay and audit.

mod evidence;

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use browseros_core::{
    BrowserSession, BrowserView, DocumentMark, PageId,
    snapshot::{SnapshotMode, SnapshotOptions},
};
use browseros_decide::drive::{ActError, ControlFacts, Driver, Journey, Move, Performed};
use browseros_decide::gate::Decision;
use browseros_decide::view::PageView;
use browseros_decide::vocabulary::{How, Operation};
use browseros_mcp::{
    OutputFileAccess, TargetStore, ToolDef, token_estimate::estimate_text_tokens, tools,
};
use neo_server::hosted::url_scheme;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::AppState;
use crate::api::mcp::dispatch::{DispatchStage, ToolCall, ToolIdentity, dispatch_with_stage};
use crate::ids::SessionId;

const PERSON_TOOK_OVER: &str = "a person took over the page";

/// How long to let a page keep changing before reading it anyway.
///
/// In code rather than by asking the model to wait: a wait decision costs a
/// whole request, and this costs milliseconds.
///
/// What this replaces was a flat 120ms sleep, which is shorter than one DOM
/// quiet interval, so a page that was still moving was read as though it had
/// stopped. The loop decides whether a move did anything by comparing
/// fingerprints, so a read taken too early reports that a working control did
/// nothing, and the control is retired.
const SETTLE_BUDGET: Duration = Duration::from_millis(1_500);

/// The same, for a wait the model chose and paid a whole request for.
///
/// Longer than the settle every observe already does, because otherwise WAIT
/// would be a request spent on nothing and the honest change would be to drop
/// it from the vocabulary.
const WAITED_FOR_BUDGET: Duration = Duration::from_millis(5_000);

/// Waits for the page to stop changing, for a bounded time.
///
/// jev cannot write a selector or a substring, and a wait decision costs it a whole request, so
/// the loop passes its own budget instead of the short default an agent's action gets.
///
/// Read through the task's view, so the page resolved is the one its profile and window binding
/// admit. The mark is taken before the move, so a navigation the move caused is waited out rather
/// than mistaken for an older one.
///
/// The outcome is deliberately discarded. `BudgetExpired` means the page is still moving and the
/// ceiling was reached, which is the case the ceiling is for; `Skipped` means the page could not
/// be evaluated, and a snapshot is still the right next move.
async fn settle(view: &BrowserView, page: u32, mark: DocumentMark, budget: Duration) {
    let page_id = PageId(page);
    if let Ok(session) = view.page_session(page_id.clone()).await {
        let _ = browseros_core::settle::wait_for_action_settle(
            &session,
            view.signals(),
            &page_id,
            mark,
            budget,
        )
        .await;
    }
}

// Keep the original tool definitions, including the names and page metadata
// that dispatch and the cockpit use to attribute each move.
static ACT: LazyLock<ToolDef> = LazyLock::new(tools::act::definition);
static NAVIGATE: LazyLock<ToolDef> = LazyLock::new(tools::navigate::definition);

pub struct PageDriver {
    session: Arc<BrowserSession>,
    page: u32,
    session_id: SessionId,
    identity: ToolIdentity,
    /// Which profile, window and tab group this session is bound to, captured once for the run.
    /// Every read and settle goes through it, as every tool call does.
    view: BrowserView,
    target_store: Arc<dyn TargetStore>,
    default_tab_group_id: Option<String>,
    state: AppState,
    output_files: OutputFileAccess,
    cancel: CancellationToken,
    /// Where the page's document events stood before the last move, for the settle after it.
    mark: Mutex<Option<DocumentMark>>,
    pages_read: AtomicU32,
    page_tokens: AtomicI64,
}

/// The page states neo read itself during a run, none of which went to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PageReads {
    pub pages: u32,
    /// The audit log's token estimate for those pages' text.
    pub tokens: i64,
}

impl PageDriver {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session: Arc<BrowserSession>,
        page: u32,
        session_id: SessionId,
        identity: ToolIdentity,
        view: BrowserView,
        target_store: Arc<dyn TargetStore>,
        default_tab_group_id: Option<String>,
        state: AppState,
        output_files: OutputFileAccess,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            session,
            page,
            session_id,
            identity,
            view,
            target_store,
            default_tab_group_id,
            state,
            output_files,
            cancel,
            mark: Mutex::new(None),
            pages_read: AtomicU32::new(0),
            page_tokens: AtomicI64::new(0),
        }
    }

    /// What this run has read of the page so far.
    pub fn reads(&self) -> PageReads {
        PageReads {
            pages: self.pages_read.load(Ordering::Relaxed),
            tokens: self.page_tokens.load(Ordering::Relaxed),
        }
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    /// One tool call, with tokens whose lifetimes are its own.
    ///
    /// The three token slots are not interchangeable, and passing one token into
    /// all three is a run-ending bug rather than a tidy shortcut. `dispatch_with_stage`
    /// ends every call by cancelling both the dispatch token and the call token,
    /// so a loop that hands over its own long-lived token gets that token
    /// cancelled by its first action and reports itself finished before its
    /// second decision. Measured in the wild: every pursue run ended after
    /// exactly one decision.
    ///
    /// So each call gets a fresh dispatch token and a fresh child of the run's
    /// token. A child dies when its parent does, which is what cancellation
    /// needs, and cancelling a child leaves the parent alone, which is what the
    /// loop needs.
    fn call_to(&self, tool: &ToolDef, args: Value) -> ToolCall {
        ToolCall::new(
            tool.clone(),
            args,
            self.session_id.clone(),
            Some(self.identity.clone()),
            Some(Arc::clone(&self.session)),
            // Captured once for the run rather than per call. A view is a
            // snapshot of which window and tab group this session is bound to,
            // which does not change under a run working one page, and capturing
            // it per decision would put a round trip in front of every action.
            Some(self.view.clone()),
            Arc::clone(&self.target_store),
            self.cancel.child_token(),
            self.cancel.child_token(),
            CancellationToken::new(),
            self.default_tab_group_id.clone(),
            self.state.clone(),
            self.output_files.clone(),
        )
    }

    async fn run(&self, tool: &ToolDef, args: Value) -> Result<(), ActError> {
        // The SDK admits Pursue once. A person can take over while the
        // decisions worker is answering, or between focusing and clicking.
        let page = PageId(self.page);
        self.state
            .page_hold
            .drain_overlay_events(&self.session, &page)
            .await;
        let tab = self
            .session
            .pages
            .get_tab_id(page)
            .await
            .ok_or(ActError::NotSent("the page is no longer open"))?;
        if self.state.neo.owner_has_control(tab) {
            self.cancel.cancel();
            return Err(ActError::NotSent(PERSON_TOOK_OVER));
        }
        if self.stopped() {
            return Err(ActError::NotSent("the run was stopped"));
        }
        let call = self.call_to(tool, args);
        // The SDK can drop its handler mid-action. Let the cancelled dispatch finish
        // its observers and release the session registration even after that drop.
        let (stage, result) = tokio::spawn(dispatch_with_stage(call))
            .await
            .map_err(|error| ActError::Unreachable(error.to_string()))?;
        action_result(stage, result)
    }

    fn set_mark(&self) {
        let mark = self.view.signals().document_mark(&PageId(self.page));
        if let Ok(mut slot) = self.mark.lock() {
            *slot = Some(mark);
        }
    }

    /// The mark taken before the last move, or where the page stands now when nothing moved.
    fn take_mark(&self) -> DocumentMark {
        self.mark
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .unwrap_or_else(|| self.view.signals().document_mark(&PageId(self.page)))
    }

    /// The act tool's arguments for one decision.
    fn args_for(&self, decision: &Decision) -> Option<Value> {
        let how = decision.how?;
        // The loop observes the page itself, so the act tool's readback is built
        // and then dropped. `resolve_diff_detail(None)` is `Full`, so leaving
        // this out renders a whole page diff into a result nothing reads.
        let mut args = json!({ "page": self.page, "kind": how.act_kind(), "diff": "none" });
        if let Some(reference) = &decision.target {
            args["ref"] = json!(reference);
        }
        match how {
            How::Fill | How::Select => {
                args["value"] = json!(decision.value.clone()?);
            }
            How::Press | How::Submit => {
                args["key"] = json!(decision.key.clone()?);
            }
            How::Scroll => {
                args["direction"] = json!(
                    decision
                        .direction
                        .map(|way| way.as_str().to_lowercase())
                        .unwrap_or_else(|| "down".to_string())
                );
            }
            How::Click | How::Check | How::Uncheck | How::Hover => {}
        }
        Some(args)
    }

    async fn act(&self, decision: &Decision) -> Result<(), ActError> {
        let Some(args) = self.args_for(decision) else {
            return Err(ActError::NotSent("the action was missing an argument"));
        };
        self.run(&ACT, args).await?;
        // No sleep here. The observe that follows waits for the page to stop
        // changing, and sleeping first only delays the start of that wait.
        Ok(())
    }

    async fn travel(&self, journey: &Journey) -> Result<(), ActError> {
        match journey {
            Journey::To(destination) => {
                if url_scheme::refused_page_kind(&destination.url).is_some() {
                    return Err(ActError::NotSent("the page URL is not allowed"));
                }
                if let Some(scheme) = url_scheme::url_scheme(&destination.url)
                    && !matches!(scheme.as_str(), "http" | "https")
                {
                    return Err(ActError::NotSent("only http(s) URLs are allowed"));
                }
            }
            Journey::Back => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct History {
                    current_index: i64,
                    entries: Vec<HistoryEntry>,
                }
                #[derive(Deserialize)]
                struct HistoryEntry {
                    url: String,
                }
                let raw = self
                    .view
                    .cdp_json_for_page(PageId(self.page), "Page.getNavigationHistory", "{}")
                    .await
                    .map_err(|_| ActError::NotSent("could not verify the tab's history"))?;
                let history: History = serde_json::from_str(&raw)
                    .map_err(|_| ActError::NotSent("could not read the tab's history"))?;
                let target = history
                    .current_index
                    .checked_sub(1)
                    .and_then(|idx| usize::try_from(idx).ok())
                    .and_then(|idx| history.entries.get(idx));
                if target.is_some_and(|entry| url_scheme::refuses_page(&entry.url)) {
                    return Err(ActError::NotSent(
                        "the previous history entry is a person-only page",
                    ));
                }
            }
            Journey::Again => {
                let info = self
                    .view
                    .page(PageId(self.page))
                    .await
                    .map_err(|_| ActError::NotSent("the page is no longer open"))?;
                if url_scheme::refuses_page(&info.url) {
                    return Err(ActError::NotSent("the page is a person-only page"));
                }
            }
            Journey::Tab(_) => return Err(ActError::NotOffered(Operation::Tabs)),
        }
        self.run(&NAVIGATE, journey_args(self.page, journey)?).await
    }
}

/// Every observation reads the same captured page. Never move to a different tab.
fn journey_args(page: u32, journey: &Journey) -> Result<Value, ActError> {
    match journey {
        Journey::To(destination) => Ok(json!({ "page": page, "url": destination.url })),
        Journey::Back => Ok(json!({ "page": page, "action": "back" })),
        Journey::Again => Ok(json!({ "page": page, "action": "reload" })),
        Journey::Tab(_) => Err(ActError::NotOffered(Operation::Tabs)),
    }
}

impl Driver for PageDriver {
    fn stopped(&self) -> bool {
        self.cancel.is_cancelled()
    }

    async fn observe(&self) -> Result<PageView, String> {
        let mark = self.take_mark();
        settle(&self.view, self.page, mark, SETTLE_BUDGET).await;
        if let Ok(info) = self.view.page(PageId(self.page)).await
            && let Some(kind) = url_scheme::refused_page_kind(&info.url)
        {
            self.cancel.cancel();
            return Err(kind.refusal_message("Neo does not act on this tab"));
        }
        let observer = self
            .view
            .observe(PageId(self.page))
            .await
            .map_err(|error| error.to_string())?;
        let snapshot = observer
            .snapshot_with_options(SnapshotOptions {
                mode: SnapshotMode::Full,
                depth: None,
            })
            .await
            .map_err(|error| error.to_string())?;
        if let Some(kind) = url_scheme::refused_page_kind(&snapshot.url) {
            self.cancel.cancel();
            return Err(kind.refusal_message("Neo withholds this page"));
        }
        self.pages_read.fetch_add(1, Ordering::Relaxed);
        self.page_tokens.fetch_add(
            i64::try_from(estimate_text_tokens(&snapshot.text)).unwrap_or(i64::MAX),
            Ordering::Relaxed,
        );
        let title = self
            .view
            .page(PageId(self.page))
            .await
            .map(|info| info.title)
            .unwrap_or_default();
        let mut view = PageView::from_snapshot(snapshot.url, title, &snapshot.text, &snapshot.refs);
        // The measured cost of this design assumes a budgeted state. Applying it
        // here rather than in each caller means a real run gets the same state a
        // measurement does.
        view.budget_text(PageView::TEXT_BUDGET);
        Ok(view)
    }

    async fn describe(&self, reference: &str, enter: bool) -> Option<ControlFacts> {
        evidence::describe(&self.view, PageId(self.page), reference, enter, false).await
    }

    async fn prepare(&self, decision: &Decision, checked: Option<&ControlFacts>) -> bool {
        let key = matches!(decision.how, Some(How::Press | How::Submit));
        let Some(reference) = decision.target.as_deref() else {
            return !key;
        };
        let focus = self
            .run(
                &ACT,
                json!({ "page": self.page, "kind": "focus", "ref": reference }),
            )
            .await;
        // Non-key actions can work on unfocusable controls. A key, however,
        // always goes to the active element, irrespective of the supplied ref.
        if self.stopped() || (key && focus.is_err()) {
            return false;
        }
        let Some(checked) = checked else {
            return !key;
        };
        let enter = decision.key.as_deref() == Some("Enter");
        evidence::describe(&self.view, PageId(self.page), reference, enter, key)
            .await
            .as_ref()
            == Some(checked)
    }

    async fn lines_at(&self, address: &str) -> Result<Vec<String>, String> {
        evidence::read(&self.view, PageId(self.page), address, &self.cancel).await
    }

    async fn perform(&self, act: &Move) -> Result<Performed, ActError> {
        self.set_mark();
        match act {
            Move::Act(decision) => {
                self.act(decision).await?;
                // Whether it moved is decided by the loop looking again, not by
                // what the tool said about itself.
                Ok(Performed::Moved)
            }
            Move::Travel(journey) => {
                self.travel(journey).await?;
                Ok(Performed::Moved)
            }
            Move::Settle => {
                let mark = self.take_mark();
                settle(&self.view, self.page, mark, WAITED_FOR_BUDGET).await;
                Ok(Performed::Unmoved)
            }
        }
    }
}

fn action_result(
    stage: DispatchStage,
    result: Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
) -> Result<(), ActError> {
    match stage {
        DispatchStage::StoppedBeforeExecution => Err(ActError::NotSent("the run was stopped")),
        DispatchStage::Rejected => {
            let person = result.is_ok_and(|reply| {
                first_text(&reply) == crate::services::page_hold::person_control_message()
            });
            Err(ActError::NotSent(if person {
                PERSON_TOOK_OVER
            } else {
                "the browser refused the action before it started"
            }))
        }
        DispatchStage::Sent => {
            let reply = result.map_err(|error| ActError::Unreachable(error.to_string()))?;
            if !reply.is_error.unwrap_or(false) {
                return Ok(());
            }
            let text = first_text(&reply);
            Err(if covered_or_gone(&text) {
                ActError::GoneOrCovered(text)
            } else {
                ActError::Refused(text)
            })
        }
    }
}

fn first_text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether a refusal means the control moved, vanished, or is behind something.
///
/// All one case on purpose. A retry clears none of them, and treating "is
/// covered by" as retryable is what let a run spend four attempts on one
/// control while an overlay sat on top of it.
fn covered_or_gone(reason: &str) -> bool {
    let reason = reason.to_lowercase();
    [
        "no longer",
        "not found",
        "stale",
        "is covered by",
        "detached",
    ]
    .iter()
    .any(|phrase| reason.contains(phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_after_dispatch_never_proves_the_action_was_not_sent() {
        use crate::services::page_hold::{INTERRUPTED_MESSAGE, person_control_message};
        use rmcp::model::{CallToolResult, ContentBlock};

        for message in [INTERRUPTED_MESSAGE.to_string(), person_control_message()] {
            let reply = CallToolResult::error(vec![ContentBlock::text(message)]);
            assert!(matches!(
                action_result(DispatchStage::Sent, Ok(reply)),
                Err(ActError::Refused(_))
            ));
        }
    }

    /// A destination marked for a new tab used to open one while the run kept reading the old
    /// page. Every destination now loads in the page pursue is working on.
    #[test]
    fn a_destination_always_loads_in_the_working_page() {
        let destination = browseros_decide::offer::Destination {
            label: "Cart".to_string(),
            url: "https://shop.test/cart".to_string(),
            new_tab: true,
        };
        assert_eq!(
            journey_args(7, &Journey::To(destination)),
            Ok(json!({ "page": 7, "url": "https://shop.test/cart" }))
        );
    }

    /// The bug that ended every run after one decision.
    ///
    /// Dispatch cancels the call token when a call finishes. If that token is
    /// the run's own, the run is over after its first action.
    #[test]
    fn a_finished_call_does_not_end_the_run_that_made_it() {
        let run_token = CancellationToken::new();

        // What dispatch does at the end of every call, to both tokens it owns.
        let per_call = run_token.child_token();
        per_call.cancel();
        CancellationToken::new().cancel();

        assert!(
            !run_token.is_cancelled(),
            "the loop must still be alive after one of its own actions"
        );
    }

    /// And cancelling the run still stops anything it is in the middle of.
    #[test]
    fn cancelling_the_run_cancels_a_call_in_flight() {
        let run_token = CancellationToken::new();
        let per_call = run_token.child_token();
        run_token.cancel();
        assert!(per_call.is_cancelled());
    }

    #[test]
    fn a_covered_control_reads_the_same_as_a_vanished_one() {
        assert!(covered_or_gone(
            "ref e12 is covered by <div class=\"overlay\">"
        ));
        assert!(covered_or_gone("ref e12 no longer exists"));
        assert!(covered_or_gone("the handle is stale"));
        assert!(
            !covered_or_gone("the page is still loading"),
            "that one is worth waiting for"
        );
    }
}

#[cfg(test)]
mod page_moves_tests;
