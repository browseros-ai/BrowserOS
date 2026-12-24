//! What the caller is told, and how.
//!
//! The loop's [`Outcome`] is everything that happened. This turns it into what
//! a caller branches on, which is deliberately a smaller thing: a word for code
//! and a sentence for a person, plus the numbers needed to judge the answer
//! rather than trust it.
//!
//! The sentence matters more than it looks. A run that handed back with a
//! status and nothing beside it told a caller only that something had gone
//! wrong, and measured live, that is exactly what one got twice in a single
//! errand.

use crate::gate::Handback;
use crate::pursue::{Decided, Outcome, Status, Stuck};
use crate::view::PageView;

/// One control, as a caller needs it to compose a better goal.
///
/// Three fields and no more. A reference so the caller can name it back, a role
/// so it knows what the thing is, and a name because that is what a goal is
/// written in. Its state is folded into one word where it has one, because
/// "ticked" is what a caller acts on and a struct of five optional booleans is
/// not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub reference: String,
    pub role: String,
    pub name: String,
    pub state: Option<String>,
}

/// The page a run ended on.
///
/// The reason this exists: a status and a sentence let a caller reword its goal
/// and hope. Control names let it change the goal to something the page can
/// actually satisfy. That difference is the whole pattern.
///
/// What is deliberately not here is the whole accessibility tree. Sending it
/// would put every intermediate page back into the caller's context, which is
/// the cost this design exists to avoid, so the text is budgeted and the
/// controls are named rather than described.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub url: String,
    pub title: String,
    /// Every control the last decision could choose from.
    pub controls: Vec<Shown>,
    /// What is covering the page, if anything, because a caller told to read a
    /// page a dialog is over reads the dialog.
    pub obstructed: Option<String>,
    /// Controls that exist and are not in `controls`, so a caller knows the
    /// list is partial rather than complete.
    pub omitted: usize,
}

/// Turns the page a run ended on into what the caller is shown.
#[must_use]
fn seen(view: &PageView, omitted: usize) -> Seen {
    Seen {
        url: view.url.clone(),
        title: view.title.clone(),
        controls: view
            .controls
            .iter()
            .filter(|control| control.is_offerable())
            .map(|control| Shown {
                reference: control.reference.clone(),
                role: control.role.clone(),
                name: control.name.clone(),
                state: control.state.describe(),
            })
            .collect(),
        obstructed: view.obstructed(),
        omitted,
    }
}

/// What the caller gets when a run ends.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    /// One word, for code to branch on.
    pub status: String,
    /// One sentence, for a person to read. True of what actually happened.
    pub said: String,
    /// Actions that actually ran, which is not the same as decisions asked for.
    pub actions: usize,
    /// How many of those changed the page.
    pub changed: usize,
    pub decisions: u32,
    /// Questions asked about a part of a page, which is more than `decisions`
    /// whenever a page did not fit in one question.
    pub batches: u32,
    /// How much of the page a decision could see, and how much it could not.
    pub offered: usize,
    pub omitted: usize,
    /// Controls retired for changing nothing when acted on.
    pub retired: usize,
    /// Images on the page carrying no accessible name.
    ///
    /// Reported because this model reads an accessibility tree, so whatever
    /// those pictures convey was invisible to every decision here. The caller
    /// has eyes and owns the screenshot tool.
    pub unlabelled_images: usize,
    /// How likely the last decision thought the goal was already satisfied.
    ///
    /// Reported, never acted on. A completion claim is not evidence, and this
    /// one is weaker than the DONE it sits beside, because DONE is chosen
    /// against competing alternatives and this has none to lose to.
    pub goal_met: Option<f64>,
    pub url: String,
    pub title: String,
    pub input_tokens: u64,
    /// The page it ended on, so a caller that has to try again can see what it
    /// is trying again against.
    pub page: Option<Seen>,
    /// One line saying what to change and try again, where there is one.
    ///
    /// Derived rather than guessed: every arm comes from what the run ended
    /// with and which judgement was weakest. This is the field that turns a
    /// failed first attempt into a better second goal, which is the whole
    /// reason a caller reads any of the rest.
    pub try_next: Option<String>,
    /// Decisions in order, distinguishing confirmed, unsent and unconfirmed actions.
    pub story: Vec<String>,
    /// Every decision, including its gate verdict or action outcome.
    ///
    /// The one thing a caller could not see. A run reported twelve scalars and
    /// a page, so three live failures in a row had to be diagnosed by reading
    /// the source of the thing that failed.
    pub decided: Vec<crate::pursue::Decided>,
}

/// Turns what happened into what the caller is told.
#[must_use]
pub fn tell(outcome: &Outcome) -> Told {
    let actions = outcome.trail.len();
    let changed = outcome
        .trail
        .iter()
        .filter(|step| step.page_changed)
        .count();

    let try_next = try_next(outcome);
    let mut decided = outcome.decided.clone();
    let story = story(outcome, &mut decided);
    Told {
        status: outcome.status.as_str().to_string(),
        said: said(outcome, &decided, changed, try_next.as_deref()),
        actions,
        changed,
        decisions: outcome.decisions,
        batches: outcome.batches,
        offered: outcome.offered,
        omitted: outcome.omitted,
        retired: outcome.retired,
        unlabelled_images: outcome.unlabelled_images,
        goal_met: outcome.goal_met,
        url: outcome.url_after.clone(),
        title: outcome.title.clone(),
        input_tokens: outcome.input_tokens,
        page: outcome
            .ended_on
            .as_ref()
            .map(|view| seen(view, outcome.omitted)),
        try_next,
        story,
        decided,
    }
}

/// What the caller could change, so a second attempt does better.
///
/// A mapping from what the run ended with, nothing more. Every arm is
/// reachable from a scripted model, so every arm has a test.
fn try_next(outcome: &Outcome) -> Option<String> {
    let weakest = outcome
        .decided
        .iter()
        .rev()
        .find_map(|decided| decided.weakest);
    let held_a_value = outcome
        .decided
        .iter()
        .rev()
        .any(|decided| decided.how == Some("FILL") && decided.verdict == "ran");

    let mut advice = match &outcome.status {
        Status::NeedsInput(Handback::NothingOffered, _) => {
            if outcome
                .ended_on
                .as_ref()
                .is_some_and(crate::view::PageView::can_search_itself)
            {
                "I searched this page and still found nothing. Name the control, or give me a \
                 destination."
            } else {
                "Name the control you mean, or give me a destination to go to."
            }
        }
        Status::NeedsInput(Handback::TooRiskyToGuess, _) => {
            "This one needs you to name the control. I will not guess at it."
        }
        Status::NeedsInput(Handback::NoFieldNamed, _) => {
            // Named where the run knows the field, because the caller's next
            // move is to supply a value for exactly that one.
            if let Some(field) = outcome
                .decided
                .iter()
                .rev()
                .find(|decided| decided.verdict == "handed_back")
                .and_then(|decided| decided.target_name.as_deref())
            {
                return Some(format!(
                    "Pass a value for {field:?} and run this again, and I will type it in."
                ));
            }
            "Pass the text to type as a value, and I will put it in the field."
        }
        Status::NeedsInput(Handback::ResultObserved, _) => {
            "Check the matching record that appeared before a write was sent."
        }
        Status::Stalled(Stuck::NotConfident) => match weakest {
            Some("which move to make") => {
                "Say what to do rather than what to find out. A goal with one verb decides faster."
            }
            Some("how to act on it") if held_a_value => {
                "That field already holds your text. Ask me to submit it."
            }
            Some("which control to use it on") => "Name the control, or narrow the page first.",
            _ => "Break the goal into one step and give me that step.",
        },
        Status::Stalled(Stuck::GoingInCircles) => {
            "It kept returning to pages it had already seen. Give it one step at a time."
        }
        Status::Stalled(Stuck::NothingChanged) => {
            "What it acted on did nothing. The control the goal needs may not be on this page."
        }
        Status::Stalled(Stuck::OnlyWaiting) => {
            "The page never settled. Try again, or give it a destination to load directly."
        }
        Status::Stalled(Stuck::BrowserKeptFailing) => {
            "Check that this is the right tab and read the page before trying again."
        }
        Status::Blocked(_) => "Nothing on this page can do that. It may need a different page.",
        Status::BudgetSpent => "Raise maxSteps, or split the goal in two.",
        Status::Satisfied | Status::Cancelled => return None,
        Status::NeedsInput(_, _) => return None,
    }
    .to_string();

    // How much of the page a decision could see is part of judging its answer,
    // and it changes what the caller should do about it.
    if outcome.omitted > 0 {
        advice.push_str(&format!(
            " I could only choose between {} of {} controls.",
            outcome.offered,
            outcome.offered + outcome.omitted
        ));
    }
    Some(advice)
}

/// Only a confirmed browser action belongs under "Done so far" on a hand back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoryKind {
    Done,
    NotDone,
    Uncertain,
    Decision,
}

impl Decided {
    #[must_use]
    fn story_kind(&self) -> StoryKind {
        match self.verdict {
            "ran" if !matches!(self.operation, "DONE" | "BLOCKED") => StoryKind::Done,
            "not_done" => StoryKind::NotDone,
            "uncertain" => StoryKind::Uncertain,
            _ => StoryKind::Decision,
        }
    }
}

fn story(outcome: &Outcome, decisions: &mut [Decided]) -> Vec<String> {
    let mut steps = outcome.trail.iter();
    let mut lines = Vec::with_capacity(decisions.len());
    for decided in decisions {
        let line = match decided.story_kind() {
            StoryKind::Done => match steps.next() {
                Some(step) => ran(decided, step),
                None => {
                    decided.verdict = "uncertain";
                    unconfirmed(decided)
                }
            },
            StoryKind::NotDone => format!(
                "chose to {}, but did not because {}",
                choice(decided),
                decided.why.as_deref().unwrap_or("the action was not sent")
            ),
            StoryKind::Uncertain => unconfirmed(decided),
            StoryKind::Decision => match decided.operation {
                "DONE" => "said the goal was met".into(),
                "BLOCKED" => "said nothing on this page could do it".into(),
                _ => refused(decided, outcome),
            },
        };
        lines.push(line);
    }
    lines
}

fn unconfirmed(decided: &Decided) -> String {
    format!(
        "tried to {}, but the browser did not confirm it. It may or may not have happened. \
         Read the page before trying again",
        choice(decided)
    )
}

fn choice(decided: &Decided) -> String {
    let verb = match (decided.operation, decided.how) {
        ("ACT", Some("CLICK")) => "click",
        ("ACT", Some("FILL")) => "type into",
        ("ACT", Some("SUBMIT")) => return "submit it".into(),
        ("ACT", Some("SCROLL")) => return "scroll the page".into(),
        ("ACT", Some("CHECK")) => "tick",
        ("ACT", Some("UNCHECK")) => "untick",
        ("ACT", Some("HOVER")) => "hover over",
        ("ACT", Some("SELECT")) => "set",
        ("ACT", Some("PRESS")) => "press a key on",
        ("NAVIGATE", _) => "navigate to",
        ("BACK", _) => return "go back".into(),
        ("RELOAD", _) => return "reload the page".into(),
        ("TABS", _) => "switch to tab",
        ("WAIT", _) => return "wait for the page".into(),
        _ => "act on",
    };
    let target = decided
        .target_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(decided.target.as_deref())
        .unwrap_or("the page");
    format!("{verb} {target}")
}

/// What a refused decision says about itself.
fn refused(decided: &Decided, outcome: &Outcome) -> String {
    let what = decided.operation.to_lowercase();
    match (decided.verdict, decided.weakest) {
        ("handed_back", _) => format!(
            "none of the {} controls it could choose between would do",
            outcome.offered
        ),
        (_, Some(weakest)) => format!(
            "{what} was too close to call on {weakest}{}",
            match (decided.margin, decided.needed) {
                (Some(margin), Some(needed)) =>
                    format!(", leading by {margin:.2} where it needed {needed:.2}"),
                _ => String::new(),
            }
        ),
        _ => format!("{what} was refused"),
    }
}

/// What a decision that ran says about itself, with what it moved.
fn ran(decided: &Decided, step: &crate::pursue::Step) -> String {
    let on = decided
        .target_name
        .as_deref()
        .filter(|name| !name.trim().is_empty());
    let moved = step
        .moved
        .iter()
        .map(|moved| format!(", and {:?} became {:?}", moved.was, moved.now))
        .collect::<Vec<_>>()
        .join("");

    let did = match (decided.operation, decided.how) {
        ("ACT", Some("FILL")) => match (&step.value, on) {
            (Some(text), Some(name)) => format!("typed {text:?} into {name}"),
            (Some(text), None) => format!("typed {text:?}"),
            (None, Some(name)) => format!("typed into {name}"),
            (None, None) => "typed something".to_string(),
        },
        ("ACT", Some("SUBMIT")) => "submitted it".to_string(),
        ("ACT", Some("SCROLL")) => "scrolled the page".to_string(),
        ("ACT", Some(how)) => {
            // Past tense, because the story is a record of what happened. The
            // vocabulary's own words are imperatives.
            let did = match how {
                "CLICK" => "clicked",
                "CHECK" => "ticked",
                "UNCHECK" => "unticked",
                "HOVER" => "hovered over",
                "SELECT" => "set",
                "PRESS" => "pressed a key on",
                other => other,
            };
            match on {
                Some(name) => format!("{did} {name}"),
                None => did.to_string(),
            }
        }
        ("NAVIGATE", _) => match on {
            Some(name) => format!("went to {name}"),
            None => "went to another page".to_string(),
        },
        (operation, _) => operation.to_lowercase(),
    };

    let arrived = if !step.url_after.is_empty()
        && (decided.how == Some("SUBMIT") || decided.operation == "NAVIGATE")
    {
        format!(", and the page became {}", step.url_after)
    } else {
        String::new()
    };

    format!("{did}{arrived}{moved}")
}

/// One sentence, which has to be true of what happened.
fn said(
    outcome: &Outcome,
    decisions: &[Decided],
    changed: usize,
    try_next: Option<&str>,
) -> String {
    let actions = outcome.trail.len();
    let attempts = decisions
        .iter()
        .filter(|decision| decision.story_kind() == StoryKind::Uncertain)
        .map(choice)
        .collect::<Vec<_>>();
    let did = match actions {
        0 if !attempts.is_empty() => String::new(),
        0 => "It took no action".to_string(),
        1 => "It took one action".to_string(),
        many => format!("It took {many} actions"),
    };
    let moved = match (actions, changed) {
        (0, _) => String::new(),
        (_, 0) => ", none of which changed the page".to_string(),
        (a, c) if a == c => String::new(),
        (_, c) => format!(", {c} of which changed the page"),
    };

    let mut did = format!("{did}{moved}");
    if !attempts.is_empty() {
        if actions > 0 {
            did.push_str(". ");
        }
        did.push_str(&format!(
            "It tried to {}, but the browser did not confirm the result",
            attempts.join(" and to ")
        ));
    }

    let ended = if outcome.url_after.is_empty() {
        String::new()
    } else {
        format!(" It ended on {}.", outcome.url_after)
    };
    let next = try_next.map_or(String::new(), |line| format!(" {line}"));
    let sentence = match &outcome.status {
        Status::Satisfied if outcome.confirmed_by.is_some() => {
            format!("{did}. A new record confirmed the result.")
        }
        Status::Satisfied => {
            format!("{did}, and then said every requirement of the goal was visible on the page.")
        }
        Status::Blocked(why) => format!("{did}, then stopped: {why}."),
        Status::Stalled(stuck) => {
            format!("{did}, then stopped making progress ({}).", stuck.as_str())
        }
        Status::NeedsInput(_, why) => format!("{did}, then came back to you: {why}."),
        Status::BudgetSpent => {
            format!("{did}, and ran out of steps before the goal was met.")
        }
        Status::Cancelled => {
            format!("{did}, then something outside the run stopped it before the goal was met.")
        }
    };
    format!("{sentence}{ended}{next}")
}

impl Told {
    pub fn story_lines(&self) -> impl Iterator<Item = (StoryKind, &str)> {
        self.decided
            .iter()
            .map(Decided::story_kind)
            .zip(self.story.iter().map(String::as_str))
    }

    /// Whether the caller still has something to do.
    #[must_use]
    pub fn wants_the_caller(&self) -> bool {
        !matches!(self.status.as_str(), "satisfied" | "answered")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Handback;
    use crate::pursue::{Status, Step, Stuck};
    use crate::vocabulary::{How, Operation};

    fn step(changed: bool) -> Step {
        Step {
            operation: Operation::Act,
            how: Some(How::Click),
            target: Some("e1".to_string()),
            value: None,
            confidence: 0.9,
            page_changed: changed,
            moved: Vec::new(),
            url_after: "https://example.test/".to_string(),
            input_tokens: 1_000,
        }
    }

    fn filled(text: &str, url: &str) -> Step {
        Step {
            how: Some(How::Fill),
            value: Some(text.to_string()),
            url_after: url.to_string(),
            ..step(true)
        }
    }

    fn submitted(url: &str) -> Step {
        Step {
            how: Some(How::Submit),
            target: None,
            url_after: url.to_string(),
            ..step(true)
        }
    }

    fn clicked_and_moved(was: &str, now: &str) -> Step {
        Step {
            moved: vec![crate::view::Moved {
                reference: "e63".to_string(),
                was: was.to_string(),
                now: now.to_string(),
            }],
            ..step(true)
        }
    }

    fn decision_that_ran(
        operation: &'static str,
        how: Option<&'static str>,
        target_name: Option<&str>,
    ) -> crate::pursue::Decided {
        crate::pursue::Decided {
            operation,
            how,
            target: Some("e1".to_string()),
            target_name: target_name.map(str::to_string),
            verdict: "ran",
            weakest: None,
            margin: None,
            needed: None,
            share: None,
            why: None,
            batch: 1,
            input_tokens: 1_000,
        }
    }

    fn outcome(status: Status, trail: Vec<Step>) -> Outcome {
        Outcome {
            status,
            confirmed_by: None,
            observed_by: None,
            offered: 12,
            omitted: 180,
            retired: 0,
            decisions: 2,
            batches: 2,
            input_tokens: 2_000,
            writes: 0,
            trail,
            decided: Vec::new(),
            url_before: "https://example.test/".to_string(),
            url_after: "https://example.test/after".to_string(),
            title: "A page".to_string(),
            goal_met: Some(0.81),
            unlabelled_images: 3,
            ended_on: None,
        }
    }

    /// A page with a control on it. The point of the fixture is that the
    /// control survives into the reply, so the caller can name it back.
    fn ended_on(status: Status) -> Outcome {
        let mut controls = vec![
            crate::view::Control {
                reference: "e7".to_string(),
                clickable: false,
                role: "button".to_string(),
                name: "Filters".to_string(),
                value: None,
                state: crate::view::ControlState::default(),
                options: Vec::new(),
                guard: 0,
                group: None,
            },
            crate::view::Control {
                reference: "e8".to_string(),
                clickable: false,
                role: "checkbox".to_string(),
                name: "In stock".to_string(),
                value: None,
                state: crate::view::ControlState {
                    checked: Some(false),
                    ..crate::view::ControlState::default()
                },
                options: Vec::new(),
                guard: 0,
                group: None,
            },
        ];
        // Disabled controls are not offered, so they are not shown either.
        controls.push(crate::view::Control {
            reference: "e9".to_string(),
            clickable: false,
            role: "button".to_string(),
            name: "Apply".to_string(),
            value: None,
            state: crate::view::ControlState {
                disabled: true,
                ..crate::view::ControlState::default()
            },
            options: Vec::new(),
            guard: 0,
            group: None,
        });
        let view = PageView::from_snapshot_parts(
            "https://example.test/results",
            "Results",
            "two hundred results",
            controls,
        );
        Outcome {
            ended_on: Some(view),
            ..outcome(status, vec![step(false)])
        }
    }

    /// The field the previous attempt did not have. Without it a caller that
    /// gets `not_confident` can only reword its goal and hope; with it, the
    /// caller can see that a Filters button exists and say so.
    #[test]
    fn a_run_that_could_not_finish_hands_back_the_page_it_stopped_on() {
        let told = tell(&ended_on(Status::Stalled(
            crate::pursue::Stuck::NotConfident,
        )));
        let page = told.page.expect("the page it stopped on");
        assert_eq!(page.url, "https://example.test/results");
        assert_eq!(page.title, "Results");
        let named: Vec<&str> = page
            .controls
            .iter()
            .map(|control| control.name.as_str())
            .collect();
        assert_eq!(named, vec!["Filters", "In stock"]);
        assert!(
            !named.contains(&"Apply"),
            "a disabled control was never offered, so showing it would invite a \
             goal that cannot be carried out"
        );
        assert_eq!(
            page.controls[1].state.as_deref(),
            Some("unchecked"),
            "a word, because that is what a caller acts on"
        );
        assert_eq!(page.omitted, 180, "and it says the list is partial");
    }

    /// A run that never read a page has no page to hand back, and says so
    /// rather than inventing an empty one.
    #[test]
    fn a_run_that_never_saw_a_page_hands_back_none() {
        let told = tell(&outcome(Status::Cancelled, Vec::new()));
        assert!(told.page.is_none());
    }

    #[test]
    fn a_satisfied_run_says_what_it_did_before_claiming_anything() {
        let told = tell(&outcome(Status::Satisfied, vec![step(true), step(true)]));
        assert_eq!(told.status, "satisfied");
        assert!(told.said.starts_with("It took 2 actions"));
        assert!(told.said.contains("said every requirement"));
    }

    /// A run that acted and changed nothing must not read like one that worked.
    #[test]
    fn a_run_that_changed_nothing_says_so() {
        let told = tell(&outcome(
            Status::Stalled(Stuck::NothingChanged),
            vec![step(false), step(false)],
        ));
        assert!(
            told.said.contains("none of which changed the page"),
            "{}",
            told.said
        );
        assert_eq!(told.changed, 0);
    }

    #[test]
    fn a_partly_effective_run_counts_only_what_landed() {
        let told = tell(&outcome(Status::BudgetSpent, vec![step(true), step(false)]));
        assert!(
            told.said.contains("1 of which changed the page"),
            "{}",
            told.said
        );
        assert_eq!(told.actions, 2);
        assert_eq!(told.changed, 1);
    }

    /// The hand-back that measured badly: a status with nothing beside it told
    /// a caller only that something had gone wrong.
    #[test]
    fn a_hand_back_carries_the_reason_as_well_as_the_word() {
        let told = tell(&outcome(
            Status::NeedsInput(
                Handback::TooRiskyToGuess,
                "ACT on \"Place order\" needs confidence 0.85 and had 0.70".to_string(),
            ),
            vec![],
        ));
        assert_eq!(told.status, "too_risky_to_guess");
        assert!(told.said.contains("needs confidence 0.85"));
        assert!(told.wants_the_caller());
    }

    /// How much of the page a decision could not see is part of judging its
    /// answer, so it travels on every ending.
    #[test]
    fn what_the_decision_could_not_see_is_always_reported() {
        let told = tell(&outcome(Status::Satisfied, vec![step(true)]));
        assert_eq!(told.offered, 12);
        assert_eq!(told.omitted, 180);
        assert_eq!(told.unlabelled_images, 3);
    }

    /// A completion claim travels as a number for the caller to weigh, never as
    /// permission.
    #[test]
    fn the_completion_claim_is_reported_not_acted_on() {
        let told = tell(&outcome(Status::BudgetSpent, vec![step(false)]));
        assert_eq!(told.goal_met, Some(0.81));
        assert_eq!(
            told.status, "budget_spent",
            "a confident claim does not change how the run ended"
        );
    }

    /// Being stopped from outside is not the same as running out of steps, and
    /// saying so plainly is what would have made a day of diagnosis an hour.
    #[test]
    fn being_cancelled_does_not_read_as_running_out_of_steps() {
        let told = tell(&outcome(Status::Cancelled, vec![]));
        assert_eq!(told.status, "cancelled");
        assert!(
            !told.said.contains("ran out of steps"),
            "a run that took no steps cannot have run out of them: {}",
            told.said
        );
        assert!(told.said.contains("stopped it"), "{}", told.said);
    }

    #[test]
    fn a_run_that_did_nothing_does_not_claim_it_did() {
        let told = tell(&outcome(Status::BudgetSpent, vec![]));
        assert!(told.said.starts_with("It took no action"), "{}", told.said);
    }

    /// A refused decision says which judgement was close and by how much,
    /// which is the thing a caller needs in order to reword a goal.
    #[test]
    fn the_story_says_why_a_decision_was_refused() {
        let mut got = outcome(Status::Stalled(Stuck::NotConfident), vec![]);
        got.decided = vec![crate::pursue::Decided {
            operation: "ACT",
            how: Some("CLICK"),
            target: None,
            target_name: None,
            verdict: "explored",
            weakest: Some("how to act on it"),
            margin: Some(0.06),
            needed: Some(0.30),
            share: Some(0.44),
            why: None,
            batch: 1,
            input_tokens: 100,
        }];

        let told = tell(&got);

        assert_eq!(
            told.story,
            vec![
                "act was too close to call on how to act on it, leading by 0.06 where it needed 0.30"
                    .to_string()
            ]
        );
    }

    /// A hand-back says how much it was choosing between, because "none of
    /// these" means something different over eight controls than over 254.
    #[test]
    fn the_story_says_how_much_it_was_choosing_between() {
        let mut got = outcome(
            Status::NeedsInput(Handback::NothingOffered, "none will do".to_string()),
            vec![],
        );
        got.offered = 254;
        got.decided = vec![crate::pursue::Decided {
            operation: "ACT",
            how: Some("CLICK"),
            target: None,
            target_name: None,
            verdict: "handed_back",
            weakest: None,
            margin: None,
            needed: None,
            share: None,
            why: Some("none of the options offered for this step can advance the goal".to_string()),
            batch: 1,
            input_tokens: 100,
        }];

        let told = tell(&got);

        assert_eq!(
            told.story,
            vec!["none of the 254 controls it could choose between would do".to_string()]
        );
    }

    fn refused_on(
        weakest: &'static str,
        how: Option<&'static str>,
        verdict: &'static str,
    ) -> crate::pursue::Decided {
        crate::pursue::Decided {
            operation: "ACT",
            how,
            target: None,
            target_name: None,
            verdict,
            weakest: Some(weakest),
            margin: Some(0.06),
            needed: Some(0.30),
            share: Some(0.44),
            why: None,
            batch: 1,
            input_tokens: 100,
        }
    }

    /// The case from the caller-side tests: it typed into the box and then
    /// could not choose between filling it again and submitting it.
    #[test]
    fn a_filled_field_is_told_to_be_submitted() {
        let mut got = outcome(Status::Stalled(Stuck::NotConfident), vec![]);
        got.omitted = 0;
        got.decided = vec![
            decision_that_ran("ACT", Some("FILL"), Some("Search Amazon.in")),
            refused_on("how to act on it", Some("FILL"), "explored"),
        ];

        let told = tell(&got);

        assert_eq!(
            told.try_next.as_deref(),
            Some("That field already holds your text. Ask me to submit it.")
        );
    }

    /// An informational goal that lost its operation head is told to say what
    /// to do instead of what to find out.
    #[test]
    fn a_thin_operation_head_is_told_to_name_an_action() {
        let mut got = outcome(Status::Stalled(Stuck::NotConfident), vec![]);
        got.decided = vec![refused_on("which move to make", None, "explored")];

        let told = tell(&got);

        assert!(
            told.try_next
                .as_deref()
                .is_some_and(|line| line.starts_with("Say what to do")),
            "got {:?}",
            told.try_next
        );
    }

    /// A refusal on a page that can search itself has already been searched,
    /// so the advice is different from one on a page that cannot.
    #[test]
    fn a_refusal_names_what_the_caller_can_supply() {
        let mut got = outcome(
            Status::NeedsInput(Handback::NothingOffered, "none will do".to_string()),
            vec![],
        );
        got.omitted = 0;
        got.decided = vec![refused_on(
            "which control to use it on",
            Some("CLICK"),
            "handed_back",
        )];

        let told = tell(&got);

        assert_eq!(
            told.try_next.as_deref(),
            Some("Name the control you mean, or give me a destination to go to.")
        );
    }

    /// A loop is told to be given one step at a time.
    #[test]
    fn going_in_circles_is_told_to_go_one_step_at_a_time() {
        let got = outcome(Status::Stalled(Stuck::GoingInCircles), vec![]);

        let told = tell(&got);

        assert!(
            told.try_next
                .as_deref()
                .is_some_and(|line| line.contains("one step at a time")),
            "got {:?}",
            told.try_next
        );
    }

    /// How much of the page it could see changes what the caller should do, so
    /// it is appended wherever it applies.
    #[test]
    fn a_page_it_could_only_partly_see_says_so() {
        let mut got = outcome(Status::BudgetSpent, vec![]);
        got.offered = 254;
        got.omitted = 46;

        let told = tell(&got);

        assert_eq!(
            told.try_next.as_deref(),
            Some(
                "Raise maxSteps, or split the goal in two. I could only choose between 254 of 300 controls."
            )
        );
    }

    /// A run that finished has nothing to advise, and saying nothing is the
    /// honest answer rather than filling the field.
    #[test]
    fn a_run_that_finished_is_given_no_advice() {
        assert!(tell(&outcome(Status::Satisfied, vec![])).try_next.is_none());
        assert!(tell(&outcome(Status::Cancelled, vec![])).try_next.is_none());
    }

    #[test]
    fn every_ending_counts_only_the_lines_with_their_own_confirmed_effects() {
        let mut endings = vec![
            Status::Satisfied,
            Status::Cancelled,
            Status::BudgetSpent,
            Status::Blocked("no move".into()),
        ];
        endings.extend(
            [
                Stuck::NotConfident,
                Stuck::GoingInCircles,
                Stuck::NothingChanged,
                Stuck::OnlyWaiting,
                Stuck::BrowserKeptFailing,
            ]
            .map(Status::Stalled),
        );
        endings.extend(
            [
                Handback::TooRiskyToGuess,
                Handback::NothingOffered,
                Handback::NoFieldNamed,
                Handback::AskedTooOften,
                Handback::Unverifiable,
            ]
            .map(|why| Status::NeedsInput(why, "help".into())),
        );

        for ending in endings {
            let mut got = outcome(
                ending,
                vec![
                    filled("orchids", "https://example.test/"),
                    submitted("https://example.test/results"),
                    clicked_and_moved("Cart 0", "Cart 1"),
                ],
            );
            got.decided = vec![
                Decided {
                    verdict: "not_done",
                    why: Some("the control was set aside".into()),
                    ..decision_that_ran("ACT", Some("FILL"), Some("First field"))
                },
                decision_that_ran("ACT", Some("FILL"), Some("Search")),
                Decided {
                    verdict: "uncertain",
                    ..decision_that_ran("ACT", Some("CLICK"), Some("Filter"))
                },
                decision_that_ran("ACT", Some("SUBMIT"), None),
                refused_on("which move to make", None, "explored"),
                decision_that_ran("ACT", Some("CLICK"), Some("Add")),
            ];
            let told = tell(&got);
            let done: Vec<_> = told
                .story_lines()
                .filter_map(|(kind, line)| (kind == StoryKind::Done).then_some(line))
                .collect();
            assert_eq!(done.len(), told.actions, "{}", told.status);
            assert_eq!(
                done,
                [
                    "typed \"orchids\" into Search",
                    "submitted it, and the page became https://example.test/results",
                    "clicked Add, and \"Cart 0\" became \"Cart 1\"",
                ]
            );
            assert!(told.said.starts_with("It took 3 actions"));
            assert!(told.said.contains("tried to click Filter"));
            assert_eq!(
                told.story[0],
                "chose to type into First field, but did not because the control was set aside"
            );
            assert_eq!(
                told.story[2],
                "tried to click Filter, but the browser did not confirm it. It may or may not have happened. Read the page before trying again"
            );
        }
    }

    /// The amazon case as the caller would read it back: what it typed, that
    /// it submitted, and that the cart moved.
    #[test]
    fn the_story_reads_as_what_the_run_did() {
        let mut got = outcome(Status::Satisfied, vec![]);
        got.trail = vec![
            filled("sensodyne toothpaste", "https://amazon.test/"),
            submitted("https://amazon.test/s?k=sensodyne+toothpaste"),
            clicked_and_moved("0 items in cart", "2 items in cart"),
        ];
        got.decided = vec![
            decision_that_ran("ACT", Some("FILL"), Some("Search Amazon.in")),
            decision_that_ran("ACT", Some("SUBMIT"), None),
            decision_that_ran("ACT", Some("CLICK"), Some("Add to cart")),
        ];

        let told = tell(&got);

        assert_eq!(
            told.story,
            vec![
                "typed \"sensodyne toothpaste\" into Search Amazon.in".to_string(),
                "submitted it, and the page became https://amazon.test/s?k=sensodyne+toothpaste"
                    .to_string(),
                "clicked Add to cart, and \"0 items in cart\" became \"2 items in cart\""
                    .to_string(),
            ]
        );
    }
}

#[cfg(test)]
mod naming_the_missing_field {
    use super::*;
    use crate::pursue::Decided;

    fn handed_back_on(field: Option<&str>) -> Outcome {
        let mut outcome = Outcome {
            status: Status::NeedsInput(
                Handback::NoFieldNamed,
                "this step needs text typed into a field".to_string(),
            ),
            confirmed_by: None,
            observed_by: None,
            offered: 12,
            omitted: 0,
            retired: 0,
            decisions: 2,
            batches: 1,
            input_tokens: 2_000,
            writes: 0,
            trail: Vec::new(),
            decided: Vec::new(),
            url_before: "https://example.test/".to_string(),
            url_after: "https://example.test/".to_string(),
            title: "A page".to_string(),
            goal_met: None,
            unlabelled_images: 0,
            ended_on: None,
        };
        outcome.decided = vec![Decided {
            operation: "ACT",
            how: Some("FILL"),
            target: Some("e17".to_string()),
            target_name: field.map(str::to_string),
            verdict: "handed_back",
            weakest: None,
            margin: None,
            needed: None,
            share: None,
            why: None,
            batch: 1,
            input_tokens: 1_000,
        }];
        outcome
    }

    /// A caller told only that something was missing has to guess which field.
    #[test]
    fn the_advice_names_the_field_to_supply() {
        let told = tell(&handed_back_on(Some("Where to? ")));
        let advice = told.try_next.expect("a hand-back carries advice");
        assert!(advice.contains("Where to?"), "{advice}");
    }

    #[test]
    fn an_unnamed_field_still_gets_the_general_advice() {
        let told = tell(&handed_back_on(None));
        let advice = told.try_next.expect("a hand-back carries advice");
        assert!(advice.contains("value"), "{advice}");
    }
}
