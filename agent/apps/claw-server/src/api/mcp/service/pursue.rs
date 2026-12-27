//! Desktop neo.pursue runs one errand on one page through private page actions.

pub(super) mod writes;

use super::{StartedSession, page_naming};
use crate::{
    api::mcp::{
        dispatch::{ToolIdentity, linked_cancel_token},
        pursue::{PageDriver, PageReads},
    },
    error::AppResult,
    services::sessions::ClawTargetStore,
};
use browseros_decide::{
    offer::{Destination, NamedValue},
    pursue::{CONFIRM_BUDGET, Status},
    report::{StoryKind, Told, tell},
    run::{Budget, Offered, Run},
    vocabulary::Operation,
};
use browseros_mcp::{TargetStore, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const DEFAULT_MAX_STEPS: u64 = 12;
const MAX_STEPS: u64 = 40;
const MAX_SECONDS: u64 = 120;

/// How a run ends, as the caller acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    Completed,
    HandedBack,
    Cancelled,
}

impl Ending {
    pub(super) fn of(status: &Status) -> Self {
        match status {
            Status::Satisfied => Self::Completed,
            Status::Cancelled => Self::Cancelled,
            _ => Self::HandedBack,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::HandedBack => "handed_back",
            Self::Cancelled => "cancelled",
        }
    }
}

impl super::PageActions {
    pub(super) async fn pursue(
        &self,
        started: &StartedSession,
        raw_args: &Value,
        client_cancel: CancellationToken,
        before_write: impl FnOnce() -> AppResult<()>,
    ) -> ToolResult {
        let Some(page) = page_naming::native_tab(raw_args) else {
            return ToolResult::error("pursue needs the page to work on");
        };
        let options = match writes::parse(raw_args) {
            Ok(options) => options,
            Err(why) => return ToolResult::error(why),
        };
        let Some(goal) = raw_args
            .get("goal")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|goal| !goal.is_empty())
        else {
            return ToolResult::error("pursue needs a goal");
        };
        if !self
            .state
            .billing
            .has_feature(crate::services::billing::ULTRAFAST_FEATURE)
            .await
        {
            if started.session.pursue_handed_back() {
                return already_handed_back(page);
            }
            return not_started(page, "fast browsing is not on this plan");
        }
        let Some(oracle) = self
            .state
            .decisions
            .oracle(self.state.billing.clone())
            .await
        else {
            return not_started(page, "fast browsing is not available right now");
        };
        let writer = self.state.decisions.writer(self.state.billing.clone());
        let Some(browser_session) = self.state.browser.session().await else {
            return not_started(page, "no browser is connected");
        };
        // Resolve the SDK tab after the plan and browser checks so their handbacks take priority.
        let Some(host_page) = page_naming::host_page(&self.state, page).await else {
            return not_started(
                page,
                "that tab is no longer open; find it with context.pages() in run",
            );
        };
        let binding = match self.resolve_target(started.session.id()).await {
            Ok(binding) => binding,
            Err(error) => return not_started(page, &error.to_string()),
        };
        let view = super::capture_view(&self.state, browser_session.clone(), binding, false).await;
        let target_store: Arc<dyn TargetStore> = Arc::new(ClawTargetStore {
            bindings: self.state.targets.clone(),
            session: started.session.id().clone(),
        });
        let ownership_key = started.session.convo_id().clone();
        let ownership = self.state.sessions.ownership();
        let default_tab_group_id = match view.scope() {
            Ok(Some(scope)) => ownership
                .group_for_capture(
                    &ownership_key,
                    &scope.binding.intent.browser_profile_id,
                    scope.placement_window,
                    scope.binding.revision,
                )
                .await
                .and_then(|group| group.group_ref),
            Err(_) => None,
            Ok(None) => ownership.tab_group_ref(&ownership_key).await,
        };
        let cancel = linked_cancel_token(
            started.session.child_token(),
            client_cancel.child_token(),
            CancellationToken::new(),
        );
        let identity = ToolIdentity {
            session: started.session.clone(),
            agent: started.session.agent().clone(),
            ownership_key,
            agent_label: started.agent_label.clone(),
        };
        let Some((profile, url)) = writes::site(&view, host_page.clone()).await else {
            return not_started(page, "the browser profile or page could not be verified");
        };
        if let Some(kind) = neo_server::hosted::url_scheme::refused_page_kind(&url) {
            return ToolResult::error(kind.refusal_message("Neo does not act on this tab"));
        }
        let driver = PageDriver::new(
            browser_session,
            host_page.0,
            started.session.id().clone(),
            identity,
            view,
            target_store,
            default_tab_group_id,
            self.state.clone(),
            self.output_files.clone(),
            cancel,
        );

        let offered = Offered {
            destinations: destinations_from(raw_args),
            values: values_from(raw_args),
            tabs: Vec::new(),
            // Pursue is bound to the admitted page for the entire run.
            unavailable: vec![Operation::Tabs],
        };
        let budget = Budget {
            max_steps: u32::try_from(
                raw_args
                    .get("maxSteps")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_MAX_STEPS)
                    .clamp(1, MAX_STEPS),
            )
            .unwrap_or(12),
            max_seconds: MAX_SECONDS,
        };
        let run = Run::new(goal, budget).offering(offered);
        if let Err(error) = before_write() {
            return ToolResult::error(error.to_string());
        }
        let call = writes::Call {
            store: &self.state.pursue_writes,
            page,
            profile,
            url,
            used: started.session.pursue_handed_back(),
            options,
            budget: CONFIRM_BUDGET,
        };
        let outcome = match call.run(&driver, &oracle, writer.as_ref(), run).await {
            Ok(outcome) => outcome,
            Err(reply) => return reply,
        };
        let told = tell(&outcome);
        let ending = Ending::of(&outcome.status);
        if uses_up_pursue(ending, outcome.decisions) {
            started.session.mark_pursue_handed_back();
        }
        finished(
            page,
            ending,
            &told,
            outcome.writes,
            driver.reads(),
            outcome.confirmed_by.as_deref(),
            outcome.observed_by.as_deref(),
        )
    }
}

/// A task may keep using pursue while its runs keep finding a next step. The first hand back after
/// something was decided uses it up; a run that ended before deciding anything does not.
pub(super) fn uses_up_pursue(ending: Ending, decisions: u32) -> bool {
    ending == Ending::HandedBack && decisions > 0
}

/// A call after this task's pursue handed back: run carries the task from here.
pub(super) fn already_handed_back(page: i64) -> ToolResult {
    let said = format!(
        "neo already handed this task back, so it will not take it again. Carry on with run on page {page}. pursue is offered again once you start a new task with neo.createTask(name)."
    );
    ToolResult::text(
        said.clone(),
        Some(json!({
            "outcome": Ending::HandedBack.as_str(),
            "said": said,
            "continueWith": "run",
            "page": page,
            "story": [],
            "remaining": null,
            "confirmed":false,
            "status": "already_handed_back",
            "actions": 0,
            "decisions": 0,
            "jevTokens": 0,
            "writerCalls": 0,
        })),
    )
}

pub(super) fn not_started_message(page: i64, why: &str) -> String {
    format!(
        "neo's fast browsing did not start because {why}, so it is handing this task to you. Carry on with run on page {page}."
    )
}

/// A run that never asked anything: a hand back with nothing done, which leaves pursue usable.
pub(super) fn not_started(page: i64, why: &str) -> ToolResult {
    let said = not_started_message(page, why);
    ToolResult::text(
        said.clone(),
        Some(json!({
            "outcome": Ending::HandedBack.as_str(),
            "said": said,
            "continueWith": "run",
            "page": page,
            "story": [],
            "remaining": null,
            "confirmed":false,
            "status": "not_started",
            "actions": 0,
            "decisions": 0,
            "jevTokens": 0,
            "writerCalls": 0,
        })),
    )
}

fn finished(
    page: i64,
    ending: Ending,
    told: &Told,
    writes: u32,
    reads: PageReads,
    confirmed_by: Option<&str>,
    observed_by: Option<&str>,
) -> ToolResult {
    let text = match ending {
        Ending::Completed => format!("{}\nRead page {page} to confirm.", told.said),
        Ending::Cancelled => told.said.clone(),
        Ending::HandedBack => hand_back_text(
            page,
            &told.url,
            &told.said,
            told.story_lines(),
            told.try_next.as_deref(),
        ),
    };
    let mut body = json!({
        "outcome": ending.as_str(),
        "said": told.said,
        "page": page,
        "url": told.url,
        "story": told.story,
        "remaining": told.try_next,
        "status": told.status,
        "confirmed":confirmed_by.is_some(),
        "actions": told.actions,
        "decisions": told.decisions,
        "jevTokens": told.input_tokens,
        "writerCalls": writes,
        "pagesRead": reads.pages,
        "pageTokens": reads.tokens,
    });
    if let Some(line) = confirmed_by {
        body["confirmedBy"] = json!(line);
    }
    if let Some(line) = observed_by {
        body["observedBy"] = json!(line);
    }
    if ending == Ending::HandedBack {
        body["continueWith"] = json!("run");
    }
    ToolResult::text(text, Some(body))
}

/// What a hand back tells the agent: what neo did, what is left, and the one next step, so
/// run picks the task up where pursue stopped instead of starting it again.
fn hand_back_text<'a>(
    page: i64,
    url: &str,
    said: &str,
    story: impl IntoIterator<Item = (StoryKind, &'a str)>,
    remaining: Option<&str>,
) -> String {
    let mut done = Vec::new();
    let mut other = Vec::new();
    for (kind, line) in story {
        match kind {
            StoryKind::Done => done.push(line),
            StoryKind::NotDone | StoryKind::Uncertain | StoryKind::Decision => other.push(line),
        }
    }
    let mut text = if done.is_empty() {
        format!("neo is handing this back to you. {said}")
    } else {
        format!(
            "neo did part of this and is handing it back to you. {said} Done so far: {}.",
            done.join("; ")
        )
    };
    if !other.is_empty() {
        text.push_str(&format!("\nOther decisions: {}.", other.join("; ")));
    }
    match remaining.map(str::trim).filter(|next| !next.is_empty()) {
        Some(next) => text.push_str(&format!(" Still to do: {next}")),
        None => text.push_str(" neo could not tell what is left, so read the page first."),
    }
    let place = if url.is_empty() {
        format!("page {page}")
    } else {
        format!("page {page} ({url})")
    };
    text.push_str(&format!(
        "\nNext: finish this in one run script on {place}. "
    ));
    text.push_str(match (done.is_empty(), other.is_empty()) {
        (true, _) => "Do not call pursue again for this task.",
        (false, true) => "Do not repeat the steps above, and do not call pursue again for this task.",
        (false, false) => "Do not repeat the steps under 'Done so far', and do not call pursue again for this task.",
    });
    text
}

/// Destinations the caller authored, which is the only way this run may move.
fn destinations_from(raw_args: &Value) -> Vec<Destination> {
    raw_args
        .get("destinations")
        .and_then(Value::as_array)
        .map(|listed| {
            listed
                .iter()
                .filter_map(|entry| {
                    Some(Destination {
                        label: entry.get("label")?.as_str()?.to_string(),
                        url: entry.get("url")?.as_str()?.to_string(),
                        // Destinations always load in the page pursue works on; an old
                        // caller's `newTab` is ignored.
                        new_tab: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Values the caller supplied, typed only into a field jev chose for them.
fn values_from(raw_args: &Value) -> Vec<NamedValue> {
    raw_args
        .get("values")
        .and_then(Value::as_object)
        .map(|given| {
            given
                .iter()
                .filter_map(|(name, text)| {
                    Some(NamedValue::new(name.clone(), text.as_str()?.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_satisfied_run_is_completed() {
        assert_eq!(Ending::of(&Status::Satisfied), Ending::Completed);
        assert_eq!(Ending::of(&Status::Cancelled), Ending::Cancelled);
        assert_eq!(Ending::of(&Status::BudgetSpent), Ending::HandedBack);
        assert_eq!(
            Ending::of(&Status::Blocked("nothing".to_string())),
            Ending::HandedBack
        );
    }

    #[test]
    fn only_a_hand_back_after_a_decision_uses_pursue_up() {
        assert!(uses_up_pursue(Ending::HandedBack, 3));
        assert!(!uses_up_pursue(Ending::HandedBack, 0));
        assert!(!uses_up_pursue(Ending::Completed, 5));
        assert!(!uses_up_pursue(Ending::Cancelled, 2));
    }

    #[test]
    fn a_run_that_never_started_hands_back_without_an_error() {
        let result = not_started(3, "fast browsing is not available right now");
        assert!(!result.is_error);
        let body = result.structured_content.unwrap_or_default();
        assert_eq!(body["outcome"], "handed_back");
        assert_eq!(body["continueWith"], "run");
        assert_eq!(body["decisions"], 0);
    }

    #[test]
    fn a_hand_back_names_the_place_and_one_next_step() {
        let story = [
            (StoryKind::Done, "searched for Sensodyne"),
            (StoryKind::Done, "opened the 150g pack"),
        ];
        let text = hand_back_text(
            7,
            "https://shop.test/p/150g",
            "It needs a delivery pincode.",
            story,
            Some("enter a pincode and add it to the cart."),
        );
        assert!(
            text.contains("Done so far: searched for Sensodyne; opened the 150g pack."),
            "{text}"
        );
        assert!(text.contains("Still to do: enter a pincode"), "{text}");
        assert!(
            text.contains(
                "Next: finish this in one run script on page 7 (https://shop.test/p/150g)."
            ),
            "{text}"
        );
        assert!(
            text.contains("do not call pursue again for this task"),
            "{text}"
        );
    }

    #[test]
    fn only_confirmed_steps_are_skipped_on_hand_back() {
        let other = [
            (
                StoryKind::NotDone,
                "chose to click Next, but did not because the run was stopped",
            ),
            (
                StoryKind::Uncertain,
                "tried to click Save. Read the page before trying again",
            ),
            (StoryKind::Decision, "act was refused"),
        ];
        let text = hand_back_text(2, "", "It stopped.", other, None);
        assert!(!text.contains("Done so far"), "{text}");
        assert!(!text.contains("Do not repeat"), "{text}");
        assert!(!text.contains("did part"), "{text}");

        let mixed = [(StoryKind::Done, "clicked Start")]
            .into_iter()
            .chain(other);
        let text = hand_back_text(2, "", "It stopped.", mixed, None);
        assert!(
            text.contains("Done so far: clicked Start.\nOther decisions: "),
            "{text}"
        );
        for (_, line) in other {
            assert!(text.contains(line), "{text}");
        }
        assert!(
            text.contains("Do not repeat the steps under 'Done so far'"),
            "{text}"
        );
        assert!(!text.contains("Do not repeat the steps above"), "{text}");
    }

    #[test]
    fn a_hand_back_with_nothing_left_known_says_to_read_the_page() {
        let text = hand_back_text(2, "", "It stopped.", [], None);
        assert!(text.contains("read the page first"), "{text}");
        assert!(text.contains("one run script on page 2."), "{text}");
        assert!(!text.contains("Done so far"), "{text}");
    }

    #[test]
    fn run_names_pursue_first_and_other_tools_are_untouched() {
        let methods = crate::services::neo::methods::METHODS;
        let gated: Vec<_> = methods
            .iter()
            .filter(|method| {
                matches!(
                    method.gate,
                    Some(crate::services::neo::methods::Gate::Pursue)
                )
            })
            .map(|method| method.name)
            .collect();
        assert_eq!(gated, ["neo.pursue"]);
    }

    #[test]
    fn pursue_describes_itself_as_the_first_step() -> anyhow::Result<()> {
        let method = crate::services::neo::methods::by_name("neo.pursue")
            .ok_or_else(|| anyhow::anyhow!("missing neo.pursue"))?;
        assert!(method.description.contains("Give Pursue the whole goal"));
        assert!(
            method
                .description
                .contains("Finish safe steps with Playwright")
        );
        Ok(())
    }

    #[test]
    fn values_and_destinations_come_from_the_arguments() {
        let args = json!({
            "values": { "pincode": "600042", "bad": 4 },
            "destinations": [{ "label": "Cart", "url": "https://shop.test/cart", "newTab": true }, { "label": "no url" }],
        });
        let values = values_from(&args);
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].text, "600042");
        let destinations = destinations_from(&args);
        assert_eq!(destinations.len(), 1);
        assert!(
            !destinations[0].new_tab,
            "newTab is ignored: destinations load in the working page"
        );
    }
}
