//! Upstream's pointer actions, driven from Rust: `_retryWithProgressIfNotConnected` (the outer
//! loop, server/frames.ts) around `_retryPointerAction` and `_performPointerAction` (the inner
//! loop, server/dom.ts) at v1.64.1, with their call-log lines. `action.rs` has the diagram.
//!
//! Three invariants carry the design:
//! - **Input after `Sent`.** Each attempt calls `OpScope::send_effect` right before its first
//!   input event and never earlier, so the host re-runs its policies before every attempt
//!   that sends, and a refused recheck sends nothing. [`PageInput`] dispatches device events
//!   with the `Sent`; external drops dispatch their synthetic drag events in the probe.
//! - **Nothing left behind.** The interceptor is disarmed by its [`ArmGuard`] and held keys
//!   and buttons are released by [`PageInput`] on every exit, the host dropping the future
//!   included; `dragTo`'s button, held between its halves, by its [`Drag`]; the focus lease is
//!   restored by its guard in `action_op.rs`.
//! - **No frame above takes the input.** An element in an out-of-process frame gets its burst on
//!   that frame's own session, in its own pixels ([`FrameInput`]): the browser routes
//!   root-session input by its own copy of the layout, which trails a scroll in another process,
//!   and under that lag hands a press to the frame above. Where the burst must stay on the root
//!   session (`force`, a drag, a transformed frame, a scaled tab), no button goes down until the
//!   frame saw the attempt's move arrive ([`PointerRunner::route`]).

use std::future;
use std::sync::Arc;
use std::time::Duration;

use browseros_cdp::CdpError;
use browseros_core::viewport::ViewportMode;
use browseros_core::{CoreError, ProtocolSession, SessionId};
use serde::Deserialize;
use tokio::time::Instant;
use ts_rs::TS;

use crate::action::actionability::{PointerKind, Requirements, requirements, state_name};
use crate::action::arm_guard::ArmGuard;
use crate::action::attempt_log::AttemptLog;
use crate::action::cover::{self, CoverWatch, Seat, Waiting};
use crate::action::frame_projection::{self, Projection};
use crate::action::pointer_quads::{self, Placement as QuadPlacement};
use crate::action::protocol_scroll;
use crate::action::requested_navigations::{NavigationCut, RequestedNavigations};
use crate::action::subject::Subject;
use crate::backoff::{Backoff, STABLE_GAP};
use crate::input::{
    self, BurstFailure, ClickCursor, ClickOptions, InputDevices, InputStep, Modifiers, MouseButton,
    PageInput, Point as PagePoint, UnknownKey,
};
use crate::locator_handler::Prechecks;
use crate::op_scope::{OpScope, Sent};
use crate::page::OpPage;
use crate::probe::{
    ArmPlan, CoverMark, DropEntry, Edit, FilePayload, Hit, HitAction, OwnAllowed, OwnCase,
    OwnPress, PageText, Point, ProbeFailure, ProbeReply, ProbeRequest, ProbeTarget, Ran, Read,
    Rect, Resolution, ScrollPlan, Want,
};
use crate::resolve::{self, Resolved};
use crate::target::{Strictness, Target};
use crate::world::Pin;
use crate::{ErrorCode, Playwright, PlaywrightError, TimedOut};

/// The route check's tries before the attempt starts over, and the gap between them: the
/// browser's copy of the layout moves on when the scrolled frame's process draws again, a
/// frame or two after the scroll (measured: the release of a burst whose press went astray
/// reached the right frame 4 ms later).
const ROUTE_CHECKS: usize = 8;
const ROUTE_GAP: Duration = Duration::from_millis(16);

/// How long an interceptor outlives the latest moment its op can still send an event: the op's
/// timeout, or the waits of its burst for an op without one. The probe's expiry only frees a
/// page whose Rust lost it (a dropped connection); one that fired while the burst still ran
/// would let its later events through unintercepted, and a `trial` would click.
const ARM_MARGIN: Duration = Duration::from_secs(3);

/// The longest delay a page's `setTimeout` keeps; a longer one fires at once.
const MAX_TIMER_MS: u64 = 2_147_483_647;

/// Upstream's scroll alignment per attempt: the protocol's if-needed first, then bottom,
/// center and top, which gets an element out from under sticky headers and footers.
const SCROLL_ROTATION: [ScrollPlan; 4] = [
    ScrollPlan::Protocol,
    ScrollPlan::End,
    ScrollPlan::Center,
    ScrollPlan::Start,
];

/// One pointer action: which of upstream's actions it is and the input it plans.
#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "force, trial and scroll are independent Playwright options; cursor distinguishes an explicit click from checking"
)]
pub(crate) struct PointerAction {
    pub(crate) kind: PointerKind,
    /// Only explicit clicks animate, even though checking a box also presses the mouse.
    pub(crate) cursor: bool,
    pub(crate) perform: Perform,
    pub(crate) wait_after: WaitAfter,
    /// Skips the states, stability and every hit test, as upstream's `force`.
    pub(crate) force: bool,
    /// Sends the input with the interceptor blocking all of it, as upstream's `trial`.
    pub(crate) trial: bool,
    /// The point inside the element's padding box; its middle when `None`.
    pub(crate) position: Option<Point>,
    /// Upstream's `modifiers` option: held for the input, as names (`ControlOrMeta` resolves
    /// by the browser's platform). `None` leaves the keyboard as it is.
    pub(crate) modifiers: Option<Vec<&'static str>>,
    /// `false` is 1.64.1's `scroll: 'none'`.
    pub(crate) scroll: bool,
}

impl PointerAction {
    /// Upstream runs the locator handlers before each attempt unless `force` is set, and never
    /// for `dragTo`'s drop half, so a handler cannot move the mouse while the button is held.
    /// For the source half, `drag` gives the tab's input back first, or skips them once the
    /// press went out ([`Drag::free_unless_pressed`]).
    fn prechecks(&self, drag: Option<&mut Drag>) -> Prechecks {
        if self.force || self.kind == PointerKind::DragTarget {
            return Prechecks::Skip;
        }
        if drag.is_some_and(|drag| !drag.free_unless_pressed()) {
            return Prechecks::Skip;
        }
        Prechecks::Run
    }
}

/// `dragTo`'s two pointer actions, in upstream's order.
#[derive(Clone, Debug)]
pub(crate) struct DragPhases {
    /// Upstream's `move and down` on the dragged element: a move, then the left button down.
    pub(crate) down: PointerAction,
    /// Upstream's `move and up` on the drop target: a move in `steps`, then the button up.
    pub(crate) up: PointerAction,
}

/// What the input does at the element's point.
#[derive(Clone, Debug)]
pub(crate) enum Perform {
    /// `mouse.click`: a move, then a press and a release per click.
    Click(ClickOptions),
    /// `mouse.move` in one step.
    Move,
    /// `dragTo`'s first half: a move, then the left button down and held.
    MoveAndDown,
    /// `dragTo`'s second half: a move in `steps`, then the left button up.
    MoveAndUp { steps: u32 },
    /// Synthetic external drag events, after the same pointer checks as mouse input.
    Drop(Arc<DropData>),
}

/// External payload shared by pointer retries; bytes are prepared once before page work.
#[derive(Clone, Debug)]
pub(crate) struct DropData {
    pub(crate) payloads: Vec<FilePayload>,
    pub(crate) data: Vec<DropEntry>,
}

/// What a pointer action waits for once its input is out, upstream's `waitAfter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitAfter {
    /// `click`: its verdict, then every navigation its input requested.
    Navigations,
    /// Upstream's `"disabled"` (dblclick, hover, check, drag): its verdict only.
    Verdict,
    /// `click({ noWaitAfter: true })`, upstream's `false`: neither. The interceptor is still
    /// stopped, and a miss is not retried.
    Nothing,
}

/// A burst sent on an out-of-process frame's own session ([`PointerRunner::frame_input`]).
///
/// Root-session input reaches such a frame only through the browser's targeting, which follows
/// its own copy of every frame's layout. That copy trails a scroll in another process, and
/// while a scroll changes how much of an out-of-process frame shows, the frame's new surface
/// has no hit-test data for about a frame: Chromium then asks the renderers, cannot square
/// their answer with its stale transforms (the async hit test's coordinate check, Chromium
/// 666763b5e), and gives the event to the frame above. Measured on F8 (four frames down, after
/// the click's own scroll of a3): the approach move reached c4 at its button, and 1.7 ms later
/// the press went to a3, on its `<iframe>`, in 21 of 200 runs; the interceptor saw only the
/// release and read the click as done. A burst on the frame's own session is targeted from
/// that frame down, so nothing above it can take it.
struct FrameInput {
    session: ProtocolSession,
    /// From the main viewport's pixels, where the burst is planned and the tab's mouse state
    /// stays, to the frame's own.
    shift: PagePoint,
}

/// [`PointerRunner::frame_input`]'s rule, without the runner: the shift from the main viewport's
/// pixels to the element's own session's, when the browser would otherwise pick the frame
/// (`browser_routes`), the tab's pointer scale is 1 and the placement gave a point in that frame.
fn frame_shift(
    browser_routes: bool,
    scale: f64,
    own: Option<PagePoint>,
    page: PagePoint,
) -> Option<PagePoint> {
    let own = own?;
    if !browser_routes || (scale - 1.0).abs() > f64::EPSILON {
        return None;
    }
    Some(PagePoint {
        x: own.x - page.x,
        y: own.y - page.y,
    })
}

/// Where the route check left the attempt.
enum Route {
    /// The element's frame saw the move: its buttons may follow.
    Reached,
    /// It never did within [`ROUTE_CHECKS`]: measure again.
    Lost,
    /// The element's world went away under the check.
    Reresolve,
}

/// Why the inner loop handed control back.
enum Inner {
    Done,
    /// The element went away, or its frame did: resolve the locator again.
    Reresolve,
}

/// A `checkable` read's value (the generated probe `Checkable`): upstream's `elementState(el,
/// 'checked')`, which follows a label to its control.
#[derive(Clone, Copy, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkable {
    checked: bool,
    radio: bool,
}

/// One probe call's outcome, with the op's timeout and the liveness rule applied.
enum Called {
    Reply(ProbeReply),
    /// The world went away under the call.
    Gone,
    Expired,
}

/// `dragTo` from its press to after its release: the tab's input, held across both halves so no
/// other op's input comes between them, and the left button let go on every exit that did not
/// release it (a drop target never found, a timeout, a refused recheck, the host dropping the
/// op), so the tab's next input does not start from a button the page still holds. Upstream
/// leaves it down. `Drop` cannot await: the release is owed, and goes out before any later
/// input (`PageInput`).
struct Drag {
    /// Taken by the source half's first attempt that reaches its input, and given back by
    /// [`Drag::free_unless_pressed`] until the press goes out: a locator handler the source's
    /// checkpoint runs sends input of its own, which would otherwise wait on this drag.
    input: Option<PageInput>,
    /// A `trial` drag's press interceptor, which blocks every event in the dragged element's
    /// frame. Kept unread until the drag ends, and dropped after `input`, so a release owed at
    /// the press reaches the page blocked: the trial clicks nothing. Its disarm takes the lock
    /// and sends what is owed first (`ArmGuard`).
    trial_press: Option<ArmGuard>,
}

impl Drag {
    /// Before a checkpoint of the source half: gives the tab's input back unless the left
    /// button is down. `false` while it is: the checkpoint must not run then, as upstream skips
    /// it for the drop half, since a handler's input would wait on this drag's release.
    fn free_unless_pressed(&mut self) -> bool {
        if self
            .input
            .as_ref()
            .is_some_and(|input| input.holds(MouseButton::Left))
        {
            return false;
        }
        self.input = None;
        true
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        if let Some(input) = &mut self.input {
            input.let_go(MouseButton::Left);
        }
    }
}

/// Runs one pointer action on one locator or element handle: finds the element, waits until it
/// is ready, retries, and plans the mouse input. [`PageInput`] sends it.
pub(crate) struct PointerRunner<'a> {
    pw: &'a Playwright,
    scope: &'a OpScope<'a>,
    page: &'a OpPage<'a>,
    subject: Subject<'a>,
    strictness: Strictness,
    /// Something matched at least once, so a timeout is `not_actionable`, not `no_match`.
    matched: bool,
    /// Correlates completed input with its independently published navigation events.
    navigation_cut: Option<NavigationCut>,
    /// The covers the inner loop's completed checks found (`cover.rs`), for what a timeout
    /// under one says.
    covers: CoverWatch,
    /// What of the target's own took the last press that landed by itself (covered-click C),
    /// so a checking action whose state did not change says which.
    pressed_by: Option<OwnCase>,
    /// A press through the own wrapper of a checkbox, a radio or a switch: its pin and its state
    /// before, read again after a plain click, since only the state shows what the press did.
    wrapper_before: Option<(Pin, bool)>,
    /// Covered-click B: the covered answer of an action that stopped early, kept for
    /// [`PointerRunner::answered`] while the action leaves through the timeout's own exit.
    early_answer: Option<PlaywrightError>,
    /// The cover's facts could not be read when the action would have stopped early: it keeps
    /// the whole wait, since the timing never comes before the facts.
    early_unread: bool,
    cursor: ClickCursor,
}

impl<'a> PointerRunner<'a> {
    pub(crate) fn new(
        pw: &'a Playwright,
        scope: &'a OpScope<'a>,
        page: &'a OpPage<'a>,
        target: &'a Target,
        strictness: Strictness,
    ) -> Self {
        Self {
            pw,
            scope,
            page,
            subject: Subject::new(page, scope, target, strictness),
            strictness,
            matched: false,
            navigation_cut: None,
            covers: CoverWatch::new(),
            pressed_by: None,
            wrapper_before: None,
            early_answer: None,
            early_unread: false,
            cursor: ClickCursor::default(),
        }
    }

    /// Runs `action` to completion, a definite failure, or the op's timeout.
    pub(crate) async fn run(&mut self, action: &PointerAction) -> Result<(), PlaywrightError> {
        self.run_holding(action, None).await
    }

    /// A journal cut only when this action actually committed a requested navigation.
    pub(crate) fn navigation_cut(&self) -> Option<NavigationCut> {
        self.navigation_cut
    }

    /// `dragTo`: `phases.down` on this runner's element, then `phases.up` on `to`'s, both under
    /// one [`Drag`].
    pub(crate) async fn drag_to(
        mut self,
        to: &'a Target,
        phases: &DragPhases,
    ) -> Result<(), PlaywrightError> {
        let mut drag = Drag {
            input: None,
            trial_press: None,
        };
        self.run_holding(&phases.down, Some(&mut drag)).await?;
        PointerRunner::new(self.pw, self.scope, self.page, to, self.strictness)
            .run_holding(&phases.up, Some(&mut drag))
            .await
    }

    /// [`PointerRunner::run`], every attempt under `drag`'s hold of the tab's input once it took
    /// it, and under a lock of its own otherwise.
    async fn run_holding(
        &mut self,
        action: &PointerAction,
        drag: Option<&mut Drag>,
    ) -> Result<(), PlaywrightError> {
        self.cursor = ClickCursor::new(action.cursor && !action.trial && self.scope.draws_cursor());
        let ran = self.attempts(action, drag).await;
        self.answered(action, ran).await
    }

    /// A timeout under a cover says what covers the element (`cover.rs`); an action that stopped
    /// early (covered-click B) answers what it kept; any other answer passes as it is.
    async fn answered<T>(
        &mut self,
        action: &PointerAction,
        ran: Result<T, PlaywrightError>,
    ) -> Result<T, PlaywrightError> {
        match ran {
            Err(error) if error.timed_out() == TimedOut::Yes => {
                if let Some(answer) = self.early_answer.take() {
                    return Err(answer);
                }
                let name = requirements(action.kind).name;
                Err(cover::covered_timeout(self.scope, self.page, &self.covers, name, error).await)
            }
            other => other,
        }
    }

    /// [`PointerRunner::run_holding`]'s attempts, until one is done, fails, or times out.
    async fn attempts(
        &mut self,
        action: &PointerAction,
        mut drag: Option<&mut Drag>,
    ) -> Result<(), PlaywrightError> {
        self.subject.log_waiting();
        let backoff = Backoff::outer(self.scope.timeout());
        for attempt in 0.. {
            if let Some(input) = drag.as_deref_mut().and_then(|drag| drag.input.as_mut()) {
                input.restore_overlay().await;
            }
            let prechecks = action.prechecks(drag.as_deref_mut());
            let Some(located) = self
                .next_location(backoff, attempt, action, prechecks)
                .await?
            else {
                continue;
            };
            match self
                .on_element(&located, None, action, drag.as_deref_mut())
                .await?
            {
                Inner::Done => {
                    self.wrapper_state(&located).await?;
                    return Ok(());
                }
                // A cover's count starts again when the locator resolves again.
                Inner::Reresolve => self.covers.cleared(),
            }
        }
        Err(self.timed_out())
    }

    /// After a plain click through the own wrapper of a checkbox, a radio or a switch: only the
    /// state shows what such a press did, so an unchanged one gets a line in the call log, which
    /// the trace keeps as the op's note.
    async fn wrapper_state(&mut self, located: &Resolved) -> Result<(), PlaywrightError> {
        let Some((pin, before)) = self.wrapper_before.take() else {
            return Ok(());
        };
        if let Some(after) = self.checkable(located, pin).await?
            && after.checked == before
        {
            self.scope.log(
                "  its own wrapper took the press, and the control's state did not change"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// `check`, `uncheck` and `setChecked`, as upstream's `_setChecked`: read the state, click
    /// only if it differs, then verify the click changed it. A state that is already right
    /// sends nothing, and neither does unchecking a checked radio, which no click can do.
    pub(crate) async fn set_checked(
        &mut self,
        checked: bool,
        action: &PointerAction,
    ) -> Result<(), PlaywrightError> {
        let ran = self.checking(checked, action).await;
        self.answered(action, ran).await
    }

    /// [`PointerRunner::set_checked`]'s attempts.
    async fn checking(
        &mut self,
        checked: bool,
        action: &PointerAction,
    ) -> Result<(), PlaywrightError> {
        self.subject.log_waiting();
        let backoff = Backoff::outer(self.scope.timeout());
        for attempt in 0.. {
            let prechecks = action.prechecks(None);
            let Some(located) = self
                .next_location(backoff, attempt, action, prechecks)
                .await?
            else {
                continue;
            };
            let Some(pin) = self.pin(&located).await? else {
                continue;
            };
            let Some(before) = self.checkable(&located, pin).await? else {
                continue;
            };
            if before.checked == checked {
                return Ok(());
            }
            if !checked && before.radio {
                return Err(self.scope.fail(
                    ErrorCode::PageError,
                    "Cannot uncheck radio button. Radio buttons can only be unchecked by \
                     selecting another radio button in the same group.",
                ));
            }
            self.pressed_by = None;
            match self.on_element(&located, Some(pin), action, None).await? {
                Inner::Done => {}
                Inner::Reresolve => {
                    self.covers.cleared();
                    continue;
                }
            }
            // The checking action verifies the state itself, below.
            self.wrapper_before = None;
            if action.trial {
                return Ok(());
            }
            return match self.checkable(&located, pin).await? {
                Some(after) if after.checked == checked => Ok(()),
                Some(_) => Err(self
                    .scope
                    .fail(ErrorCode::PageError, &unchanged(self.pressed_by))),
                None => Err(self.scope.fail(
                    ErrorCode::ElementDetached,
                    "Element is not attached to the DOM",
                )),
            };
        }
        Err(self.timed_out())
    }

    /// The outer loop's wait before attempt `attempt`, the locator handlers, then one
    /// resolution. `None` while the locator matches nothing yet, or its element sits in a
    /// hidden frame.
    async fn next_location(
        &mut self,
        backoff: Backoff,
        attempt: usize,
        action: &PointerAction,
        prechecks: Prechecks,
    ) -> Result<Option<Resolved>, PlaywrightError> {
        if self.scope.sleep(backoff.wait(attempt)).await.is_err() {
            return Err(self.timed_out());
        }
        let locating = self.subject.locate(attempt, prechecks);
        let Ok(located) = self.scope.within(locating).await else {
            return Err(self.timed_out());
        };
        let Some(located) = located? else {
            return Ok(None);
        };
        if !action.force && !located.frame_visible() {
            self.matched = true;
            self.scope
                .log("  element is inside a hidden frame, retrying".to_owned());
            return Ok(None);
        }
        Ok(Some(located))
    }

    /// Pins the locator's element for `check`, which reads it before it clicks it.
    async fn pin(&mut self, located: &Resolved) -> Result<Option<Pin>, PlaywrightError> {
        let request = ProbeRequest::Resolve {
            target: self.subject.first_target(),
            strictness: self.strictness,
            want: Want::Element,
        };
        match self.call(located, &request).await? {
            Called::Reply(ProbeReply::Element { pin, resolved, .. }) => {
                self.matched = true;
                if let Some(resolved) = resolved {
                    self.scope.log(resolved.log_line());
                }
                Ok(Some(pin))
            }
            Called::Reply(ProbeReply::None { stale_ref: None } | ProbeReply::Detached) => Ok(None),
            Called::Reply(other) => Err(self.subject.refused(other)),
            Called::Gone => self.subject.lost(located).map(|()| None),
            Called::Expired => Err(self.timed_out()),
        }
    }

    /// Whether the pinned checkbox or radio is checked, and whether it is a radio; `None` once
    /// it left the page.
    async fn checkable(
        &mut self,
        located: &Resolved,
        pin: Pin,
    ) -> Result<Option<Checkable>, PlaywrightError> {
        let request = ProbeRequest::Read {
            target: ProbeTarget::Pin(pin),
            strictness: self.strictness,
            frame_visible: located.frame_visible(),
            read: Read::Checkable,
        };
        match self.call(located, &request).await? {
            Called::Reply(ProbeReply::Read { value, .. }) => {
                serde_json::from_value(value.into_value())
                    .map(Some)
                    .map_err(|error| {
                        self.scope.fail(
                            ErrorCode::Internal,
                            &format!("a checkable read did not decode: {error}"),
                        )
                    })
            }
            Called::Reply(ProbeReply::Detached | ProbeReply::None { stale_ref: None }) => Ok(None),
            Called::Reply(other) => Err(self.subject.refused(other)),
            Called::Gone => self.subject.lost(located).map(|()| None),
            Called::Expired => Err(self.timed_out()),
        }
    }

    /// The inner loop on one located element: upstream's `_retryPointerAction`.
    #[expect(
        clippy::too_many_lines,
        reason = "one attempt is upstream's _performPointerAction read top to bottom; its steps \
                  share the attempt's pin, measurement, lock and guard"
    )]
    async fn on_element(
        &mut self,
        located: &Resolved,
        mut pin: Option<Pin>,
        action: &PointerAction,
        mut drag: Option<&mut Drag>,
    ) -> Result<Inner, PlaywrightError> {
        let req = requirements(action.kind);
        let trial = if action.trial { " (trial run)" } else { "" };
        let inner = Backoff::inner();
        // The attempt's lines wait until the element is seen (`attempt_log.rs`).
        let mut attempt = AttemptLog::new(self.scope, pin.is_some());
        let mut glide_rechecks = 0;
        for pass in 0.. {
            // A glide needs fresh geometry, not the next scroll alignment and retry delay.
            let retry = pass - glide_rechecks;
            let wait = inner.wait(retry);
            if pass == 0 {
                attempt.log(format!("attempting {} action{trial}", req.name));
            } else if retry > 0 {
                attempt.log(format!("retrying {} action{trial}", req.name));
                if !wait.is_zero() {
                    attempt.log(format!("  waiting {}ms", wait.as_millis()));
                }
            }
            if let Some(input) = drag.as_deref_mut().and_then(|drag| drag.input.as_mut()) {
                input.restore_overlay().await;
            }
            if self.scope.sleep(wait).await.is_err() {
                return Err(self.timed_out());
            }
            // A retry runs the locator handlers, as upstream's `_retryAction` does before each
            // attempt; the outer pass ran the first attempt's just before it.
            if retry > 0 && action.prechecks(drag.as_deref_mut()) == Prechecks::Run {
                match self.scope.within(self.subject.run_handlers()).await {
                    Ok(checked) => checked?,
                    Err(_expired) => return Err(self.timed_out()),
                }
            }

            // ① Resolve or reuse the pin, check the states, scroll, measure.
            if !action.force {
                attempt.log(format!("  waiting for element to be {}", req.waits_for()));
            }
            let scroll = if action.scroll {
                SCROLL_ROTATION
                    .get(retry % SCROLL_ROTATION.len())
                    .copied()
                    .unwrap_or(ScrollPlan::Protocol)
            } else {
                ScrollPlan::None
            };
            let target = pin.map_or_else(|| self.subject.first_target(), ProbeTarget::Pin);
            // The protocol's scroll needs the pinned node and, like the probe's own scrolls,
            // follows the state checks: this request resolves and checks, and
            // `protocol_scrolled` below scrolls and measures.
            let first = match scroll {
                ScrollPlan::Protocol => ScrollPlan::None,
                other => other,
            };
            let measure = self.act_request(located, action, &req, target, first, None);
            let mut called = self.call(located, &measure).await?;
            match &called {
                // A pass's first request resolves the locator: upstream logs what it resolved
                // to before the attempt's own lines.
                Called::Reply(reply @ (ProbeReply::Measured { .. } | ProbeReply::State { .. })) => {
                    attempt.found_with(reply.resolution().map(Resolution::log_line));
                }
                // The locator matches nothing yet: back to the outer loop with nothing logged, as
                // upstream's `continuePolling`. Once the element was seen, this is a detach.
                Called::Reply(ProbeReply::None { stale_ref: None }) if !attempt.is_found() => {
                    return Ok(Inner::Reresolve);
                }
                _ => {}
            }
            if scroll == ScrollPlan::Protocol
                && let Called::Reply(ProbeReply::Measured { pin: pinned, .. }) = called
            {
                called = self
                    .protocol_scrolled(located, action, &req, pinned)
                    .await?;
            }
            let measured = match called {
                Called::Reply(ProbeReply::Measured {
                    pin: pinned,
                    rect,
                    point,
                    in_view,
                    border_offset,
                    ..
                }) => {
                    self.matched = true;
                    pin = Some(pinned);
                    Measurement {
                        rect,
                        point,
                        in_view,
                        border_offset,
                    }
                }
                Called::Reply(ProbeReply::State { missing, .. }) => {
                    self.matched = true;
                    if action.force {
                        return Err(self.forced("Element is not visible"));
                    }
                    self.covers.cleared();
                    self.scope
                        .log(format!("  element is not {}", state_name(missing)));
                    continue;
                }
                Called::Reply(ProbeReply::None { stale_ref: None } | ProbeReply::Detached) => {
                    return self.detached_from_dom();
                }
                Called::Reply(other) => return Err(self.subject.refused(other)),
                Called::Gone => return self.subject.lost(located).map(|()| Inner::Reresolve),
                Called::Expired => return Err(self.timed_out()),
            };
            if !action.force && self.scope.sleep(STABLE_GAP).await.is_err() {
                return Err(self.timed_out());
            }
            let Some(pin) = pin else {
                continue;
            };

            // ── The tab's input lock, from the parents' hit tests to the verdict, or longer
            // when the caller holds it (a drag, from its press to its release). ──
            let root = self.page.root_session();
            let root_id = root.session_id().cloned();
            let scale = self.scope.view().pointer_scale(self.page.core_page());
            let mut own = None;
            let input = match drag.as_deref_mut() {
                Some(drag) => match drag.input {
                    Some(ref mut input) => input,
                    None => drag.input.insert(input::hold(self.scope, self.page).await?),
                },
                None => own.insert(input::hold(self.scope, self.page).await?),
            };
            input.yield_pointer(self.scope).await?;
            let (mut page_point, browser_mapped, mut own_point) =
                match self.place(located, pin, measured, action).await? {
                    Placed::At {
                        point,
                        browser_mapped,
                        own,
                    } => (point, browser_mapped, own),
                    Placed::Covered { by, cover, hop, at } => {
                        self.log_hit_refused(&req, by);
                        self.saw_above(located, hop, at, cover)?;
                        if self.stopped_early(action).await {
                            return Err(self.timed_out());
                        }
                        continue;
                    }
                    Placed::Outside => {
                        if action.force {
                            return Err(self.forced("Element is outside of the viewport"));
                        }
                        self.covers.cleared();
                        self.log_steps_before_hit(&req);
                        self.scope
                            .log("  element is outside of the viewport".to_owned());
                        continue;
                    }
                    Placed::Reresolve => return Ok(Inner::Reresolve),
                };

            // The burst is built on a copy of the tab's devices, which the tab takes only as the
            // burst goes out, so a refused attempt leaves the mouse where it was.
            let mut planned = input.plan();
            let mut burst = burst(&mut planned, page_point, action)?;

            // ② Arm the interceptor while the element still has ①'s rect.
            let mut guard = None;
            let mut destination = measured.point;
            let mut accepted_press = None;
            // Covered-click C's line for a press of the target's own, logged once the press has
            // landed: a refused send or a missed verdict logs none, and a retry no second one.
            let mut own_note = None;
            if !action.force {
                let token = self.page.state().next_token();
                let plan = ArmPlan {
                    action: req.hit,
                    block_all: action.trial,
                    token,
                    expiry_ms: arm_expiry(self.scope.timeout(), &burst),
                    expect_rect: Some(measured.rect),
                    browser_mapped,
                };
                let arm = self.act_request(
                    located,
                    action,
                    &req,
                    ProbeTarget::Pin(pin),
                    ScrollPlan::None,
                    Some(plan),
                );
                match self.call(located, &arm).await? {
                    Called::Reply(ProbeReply::Armed {
                        point, own: press, ..
                    }) => {
                        // From every armed reply, so a retry that arms on the control itself does
                        // not keep an earlier attempt's own press for the checking error or the
                        // wrapper's state read.
                        self.pressed_by = press.as_ref().map(|press| press.case);
                        self.wrapper_before = press
                            .as_ref()
                            .and_then(|press| press.checked)
                            .map(|checked| (pin, checked));
                        let armed = ArmGuard::new(
                            self.scope,
                            located.world().clone(),
                            token,
                            Arc::clone(self.page.state().input()),
                            scale,
                        );
                        // Covered-click C: the interceptor is armed on what is the target's own,
                        // at that case's point, and the input goes there (a transformed frame gets
                        // no such press).
                        if press.is_some() && point != measured.point {
                            // Redirected labels need the same rounding, control clearance
                            // and parent hit checks as the point verified after travel.
                            let at = Measurement { point, ..measured };
                            let (moved, moved_own) =
                                match self.place(located, pin, at, action).await? {
                                    Placed::At { point, own, .. } => (point, own),
                                    Placed::Covered { by, cover, hop, at } => {
                                        drop(armed);
                                        self.log_hit_refused(&req, by);
                                        self.saw_above(located, hop, at, cover)?;
                                        if self.stopped_early(action).await {
                                            return Err(self.timed_out());
                                        }
                                        continue;
                                    }
                                    Placed::Outside => {
                                        drop(armed);
                                        self.covers.cleared();
                                        self.scope
                                            .log("  element is outside of the viewport".to_owned());
                                        continue;
                                    }
                                    Placed::Reresolve => {
                                        drop(armed);
                                        return Ok(Inner::Reresolve);
                                    }
                                };
                            planned = input.plan();
                            page_point = moved;
                            own_point = moved_own;
                            burst = self::burst(&mut planned, page_point, action)?;
                        }
                        self.covers.cleared();
                        own_note = press.as_ref().map(own_line);
                        destination = point;
                        accepted_press = press;
                        guard = Some(armed);
                    }
                    Called::Reply(ProbeReply::Measured { in_view, .. }) => {
                        self.covers.cleared();
                        self.scope.log(if in_view {
                            "  element is not stable".to_owned()
                        } else {
                            "  element is outside of the viewport".to_owned()
                        });
                        continue;
                    }
                    Called::Reply(ProbeReply::State { missing, .. }) => {
                        self.covers.cleared();
                        self.scope
                            .log(format!("  element is not {}", state_name(missing)));
                        continue;
                    }
                    Called::Reply(ProbeReply::Covered { by, cover }) => {
                        self.log_hit_refused(&req, by);
                        self.covers
                            .saw(own_seat(located, pin, measured.point), cover);
                        if self.stopped_early(action).await {
                            return Err(self.timed_out());
                        }
                        continue;
                    }
                    Called::Reply(ProbeReply::None { stale_ref: None } | ProbeReply::Detached) => {
                        return self.detached_from_dom();
                    }
                    Called::Reply(other) => {
                        return Err(self.subject.refused(other));
                    }
                    Called::Gone => {
                        return self.subject.lost(located).map(|()| Inner::Reresolve);
                    }
                    Called::Expired => return Err(self.timed_out()),
                }
                self.scope.log(format!("  element is {}", req.waits_for()));
            }
            // Arming checks the target's own cover and can redirect a label press. A glide
            // uses that accepted point, then the next pass checks the page again before input.
            let glide = self.cursor.needs_glide(self.scope, page_point);
            let approach = input::approach(&burst)
                .filter(|_| !action.force && matches!(action.perform, Perform::Click(_)));
            // Both a glide and the actual mouse moves can take hundreds of ms. The
            // first trusted press seen then can be the person's, especially in a
            // trial. Disarm synchronously: Drop queues cleanup behind this same lock.
            if (glide || approach.is_some())
                && let Some(mut armed) = guard.take()
            {
                let stopped = self
                    .scope
                    .within(armed.verdict(self.scope, self.page))
                    .await;
                match stopped {
                    Ok(Ok(_)) => {}
                    Ok(Err(ProbeFailure::Gone(_))) => {
                        return self.subject.lost(located).map(|()| Inner::Reresolve);
                    }
                    Ok(Err(failure)) => return Err(resolve::failed(self.scope, failure)),
                    Err(_expired) => return Err(self.timed_out()),
                }
            }
            if glide {
                input.restore_overlay().await;
                drop(own);
                self.cursor.glide(self.scope, &root, page_point).await?;
                glide_rechecks += 1;
                continue;
            }
            self.scope.log("  scrolling into view if needed".to_owned());
            self.scope.log("  done scrolling".to_owned());
            if action.force {
                self.scope.log("  forcing action".to_owned());
            }

            // External drops share the pointer's checks and input lock, but do not move
            // the device. Chromium's DataTransfer survives this isolated-world dispatch.
            if let Perform::Drop(payload) = &action.perform {
                let request = ProbeRequest::Edit {
                    pin,
                    edit: Edit::Drop {
                        payloads: payload.payloads.clone(),
                        data: payload.data.clone(),
                        point: measured.point,
                    },
                };
                let _sent = self.scope.send_effect()?;
                // A failed call that provably never ran may be resolved again. Once
                // dispatch may have happened, do not replay the website's drop handler.
                let reply = self
                    .scope
                    .within(self.subject.call(located, &request))
                    .await;
                match reply {
                    Ok(Ok(ProbeReply::Value { value })) => {
                        if value.into_value() == "accepted" {
                            return Ok(Inner::Done);
                        }
                        return Err(self.scope.fail(ErrorCode::PageError,
                            "Drop target did not accept the drop — its dragover handler did not call preventDefault()"));
                    }
                    Ok(Ok(ProbeReply::Detached)) => return self.detached_from_dom(),
                    Ok(Ok(other)) => return Err(self.subject.refused(other).after_input()),
                    Ok(Err(ProbeFailure::Gone(Ran::No))) => {
                        return self.subject.lost(located).map(|()| Inner::Reresolve);
                    }
                    Ok(Err(failure)) => {
                        return Err(resolve::failed(self.scope, failure).after_input());
                    }
                    Err(_expired) => return Err(self.timed_out().after_input()),
                }
            }

            // ③④⑤ The input. `send_effect` runs here, right before the first event, on every
            // attempt; a refusal returns before anything is marked or sent.
            // An element in an out-of-process frame takes its whole burst on that frame's own
            // session, so the browser never picks the frame (`FrameInput`). Otherwise, where the
            // browser picks it, the frame's count of trusted moves before the approach, which
            // the route check waits to see grow. It needs no interceptor: a forced press waits
            // for it too.
            let into_frame = self
                .frame_input(
                    located,
                    root_id.as_ref(),
                    req.hit,
                    scale,
                    own_point,
                    page_point,
                )
                .filter(|_| !action.force && !action.kind.is_drag() && input::one_point(&burst));
            let route = match input::approach(&burst).filter(|_| {
                into_frame.is_none() && self.browser_routes(located, root_id.as_ref(), req.hit)
            }) {
                None => None,
                Some(approach) => match self.call(located, &ProbeRequest::Moves).await? {
                    Called::Reply(ProbeReply::Moves { moves }) => Some((moves, approach)),
                    Called::Reply(other) => return Err(self.subject.refused(other)),
                    Called::Gone => return self.subject.lost(located).map(|()| Inner::Reresolve),
                    Called::Expired => return Err(self.timed_out()),
                },
            };
            let expiry_ms = arm_expiry(self.scope.timeout(), &burst);
            self.cursor.ripple(self.scope, &root, page_point).await?;
            let sent = self.scope.send_effect()?;
            let dialogs_from = self.pw.events().head();
            // Every action that reads its verdict watches the navigations its input requests:
            // a pending one ends the verdict's wait, and a click then waits for them to finish.
            let mut navigations = (action.wait_after != WaitAfter::Nothing).then(|| {
                let sessions = root_id
                    .iter()
                    .chain(located.world().session_id())
                    .cloned()
                    .collect();
                RequestedNavigations::watch(self.pw.browser().cdp_events(), sessions)
            });
            self.scope.log(format!("  performing {} action", req.name));
            let frame_route = into_frame.is_some();
            let sending = if let Some(prefix) = approach.or_else(|| route.map(|(_, count)| count)) {
                // Keep the original burst, modifiers, navigation watch and route. No
                // button is down until the pinned destination passes a fresh check.
                if let Some(frame) = into_frame {
                    input.route_mouse(frame.session);
                    burst = input::shifted(burst, frame.shift);
                }
                if let Err(failure) = input.send_first(&sent, self.scope, burst, prefix).await {
                    if frame_route
                        && matches!(
                            failure,
                            BurstFailure::Cdp(CoreError::Cdp(CdpError::SessionGone))
                        )
                    {
                        return self.subject.lost(located).map(|()| Inner::Reresolve);
                    }
                    return Err(self.burst_failed(failure, dialogs_from));
                }
                if let Some((before, _)) = route {
                    match self
                        .route(located, input, &sent, before, dialogs_from)
                        .await?
                    {
                        Route::Reached => {}
                        Route::Lost => continue,
                        Route::Reresolve => return Ok(Inner::Reresolve),
                    }
                }
                if approach.is_some() {
                    let at = Measurement {
                        point: destination,
                        ..measured
                    };
                    match self.place(located, pin, at, action).await? {
                        Placed::At {
                            point,
                            own,
                            browser_mapped: mapped,
                        } if point == page_point
                            && own == own_point
                            && mapped == browser_mapped => {}
                        Placed::Reresolve => return Ok(Inner::Reresolve),
                        Placed::Covered { by, cover, hop, at } => {
                            self.log_covered(by);
                            self.saw_above(located, hop, at, cover)?;
                            continue;
                        }
                        Placed::At { .. } | Placed::Outside => continue,
                    }
                    let token = self.page.state().next_token();
                    let arm = self.act_request(
                        located,
                        action,
                        &req,
                        ProbeTarget::Pin(pin),
                        ScrollPlan::None,
                        Some(ArmPlan {
                            action: req.hit,
                            block_all: action.trial,
                            token,
                            expiry_ms,
                            expect_rect: Some(measured.rect),
                            browser_mapped,
                        }),
                    );
                    match self.call(located, &arm).await? {
                        Called::Reply(ProbeReply::Armed { point, own, .. }) => {
                            guard = Some(ArmGuard::new(
                                self.scope,
                                located.world().clone(),
                                token,
                                Arc::clone(self.page.state().input()),
                                scale,
                            ));
                            // Even a new valid label point invalidates the queued coordinates.
                            if point != destination || own != accepted_press {
                                continue;
                            }
                        }
                        Called::Reply(ProbeReply::Covered { by, cover }) => {
                            self.log_covered(by);
                            self.covers
                                .saw(own_seat(located, pin, measured.point), cover);
                            continue;
                        }
                        Called::Reply(ProbeReply::Measured { .. } | ProbeReply::State { .. }) => {
                            continue;
                        }
                        Called::Reply(
                            ProbeReply::None { stale_ref: None } | ProbeReply::Detached,
                        ) => {
                            return self.detached_from_dom();
                        }
                        Called::Reply(other) => return Err(self.subject.refused(other)),
                        Called::Gone => {
                            return self.subject.lost(located).map(|()| Inner::Reresolve);
                        }
                        Called::Expired => return Err(self.timed_out()),
                    }
                    self.scope.recheck()?;
                }
                input.resume(&sent, self.scope, planned).await
            } else if let Some(frame) = into_frame {
                let steps = input::shifted(burst, frame.shift);
                input
                    .send_planned_mouse_on(&sent, self.scope, planned, steps, &frame.session)
                    .await
            } else {
                input.send_planned(&sent, self.scope, planned, burst).await
            };
            // A frame can navigate or close in response to mousedown, even before
            // its reply. Never retry a press that may have landed in that frame.
            let sending = match sending {
                Err(BurstFailure::Cdp(CoreError::Cdp(CdpError::SessionGone))) if frame_route => {
                    if !input.pressed() {
                        return self.subject.lost(located).map(|()| Inner::Reresolve);
                    }
                    Ok(())
                }
                result => result,
            };
            if let Err(failure) = sending {
                return Err(self.burst_failed(failure, dialogs_from));
            }

            // ⑥ The verdict: did the trusted events reach the element?
            if let Some(mut guard) = guard {
                let trial_press = action.trial && matches!(action.perform, Perform::MoveAndDown);
                if action.wait_after == WaitAfter::Nothing {
                    // Upstream stops the interceptor without waiting for what it saw; the
                    // guard's disarm does the same.
                    drop(guard);
                } else if let Some(drag) = drag.as_deref_mut().filter(|_| trial_press) {
                    // Its verdict goes unread: arming already hit-tested the point, and a trial
                    // presses nothing the page sees.
                    drag.trial_press = Some(guard);
                } else {
                    // Upstream reads the verdict racing its frame's pending navigation and takes
                    // a navigation for a landed input: the frame would not answer until it ends,
                    // which may be never. The guard is then abandoned, not awaited.
                    let frame = located.world().frame().clone();
                    let read = self.scope.within(guard.verdict(self.scope, self.page));
                    let navigating = async {
                        match navigations.as_mut() {
                            Some(watch) => watch.pending_in(&frame).await,
                            None => future::pending().await,
                        }
                    };
                    let read = tokio::select! {
                        biased;
                        read = read => Some(read),
                        () = navigating => None,
                    };
                    // `None`: the element's frame is navigating, so the input landed.
                    if let Some(read) = read {
                        let Ok(verdict) = read else {
                            return Err(self.input_timed_out(dialogs_from));
                        };
                        // A world gone under the verdict means the input navigated or closed
                        // the frame: it landed, as upstream reads a failed `stop()`.
                        match verdict {
                            Ok(ProbeReply::Verdict { hit: Hit::Done(_) })
                            | Err(ProbeFailure::Gone(_)) => {}
                            Ok(ProbeReply::Verdict {
                                hit: Hit::Missed { by },
                            }) => {
                                self.log_covered(by);
                                self.covers.missed(own_seat(located, pin, measured.point));
                                if self.stopped_early(action).await {
                                    return Err(self.timed_out());
                                }
                                continue;
                            }
                            Ok(other) => {
                                return Err(self.subject.refused(other).after_input());
                            }
                            Err(failure) => {
                                return Err(resolve::failed(self.scope, failure).after_input());
                            }
                        }
                    } else {
                        guard.abandon();
                    }
                }
            }
            drop(own);
            if let Some(line) = own_note {
                self.scope.log(line);
            }
            let done = if action.trial { "trial " } else { "" };
            self.scope.log(format!("  {done}{} action done", req.name));
            self.scope
                .log("  waiting for scheduled navigations to finish".to_owned());
            if let Some(navigations) =
                navigations.filter(|_| action.wait_after == WaitAfter::Navigations)
            {
                let settled = navigations
                    .settle(self.scope)
                    .await
                    .map_err(|_expired| self.scope.timed_out(ErrorCode::WaitTimeout))?;
                self.navigation_cut = settled
                    .publication(
                        self.scope,
                        self.pw.events(),
                        self.page.target_id(),
                        dialogs_from,
                    )
                    .await?;
            }
            self.scope.log("  navigations have finished".to_owned());
            return Ok(Inner::Done);
        }
        Err(self.timed_out())
    }

    /// Where this element's burst goes when it lives in an out-of-process frame, or a frame
    /// inside one: that frame's own session, in its own pixels (`own`, from the placement), so
    /// the browser starts its targeting at that frame and can never hand an event to a frame
    /// above. `None` keeps the root session and its route check: an element on the root
    /// session, a drop target or a touch preview (as [`PointerRunner::browser_routes`]), a point
    /// only the browser could map (a transformed frame), and a tab whose pointer scale is not 1,
    /// whose frames' pixels this session's coordinates are not known to share. The caller also
    /// keeps there a forced action, which skipped the parents' hit tests, so a page above that
    /// covers the frame must still take its input as upstream's does; `dragTo`, whose button is
    /// held across two bursts and released on the root session; and a burst with moves on the
    /// way to its point, which belong to the frames they cross.
    fn frame_input(
        &self,
        located: &Resolved,
        root: Option<&SessionId>,
        hit: HitAction,
        scale: f64,
        own: Option<PagePoint>,
        page: PagePoint,
    ) -> Option<FrameInput> {
        let shift = frame_shift(self.browser_routes(located, root, hit), scale, own, page)?;
        Some(FrameInput {
            session: located.world().session().clone(),
            shift,
        })
    }

    /// Whether the browser, not the page, picks the frame this element's input goes to: the
    /// element's world is on another session than the tab's root, an out-of-process frame or a
    /// frame inside one. Then the route check runs, unless nothing would show the move: the
    /// mobile preview's touch emulation keeps pointer moves from the page, and a drop's moves
    /// reach it as drag events.
    fn browser_routes(&self, located: &Resolved, root: Option<&SessionId>, hit: HitAction) -> bool {
        let touch = self
            .scope
            .view()
            .current_viewport(self.page.core_page())
            .is_some_and(|viewport| viewport.mode() == ViewportMode::Mobile);
        located.world().session_id() != root && hit != HitAction::Drag && !touch
    }

    /// Sends the approach's last move again, [`ROUTE_GAP`] apart, until the element's frame
    /// counts more trusted moves than the `before` it had ahead of the approach. Measured on F8
    /// (an OOPIF three frames down): right after the click's own scroll moved an ancestor in
    /// another process, the browser handed the burst's first events to that ancestor, on its
    /// `<iframe>` element, and once to a button under the old layout; the interceptor saw only
    /// the release, so the verdict read done for a click that never happened. A forced click,
    /// with no interceptor, sent its press to the ancestor's button the same way.
    async fn route(
        &self,
        located: &Resolved,
        input: &mut PageInput,
        sent: &Sent<'_>,
        before: u64,
        dialogs_from: u64,
    ) -> Result<Route, PlaywrightError> {
        let request = ProbeRequest::Moves;
        for check in 0..ROUTE_CHECKS {
            if check > 0 {
                if self.scope.sleep(ROUTE_GAP).await.is_err() {
                    return Err(self.input_timed_out(dialogs_from));
                }
                if let Err(failure) = input.repeat_move(sent, self.scope).await {
                    return Err(self.burst_failed(failure, dialogs_from));
                }
            }
            let called = self
                .call(located, &request)
                .await
                .map_err(PlaywrightError::after_input)?;
            match called {
                Called::Reply(ProbeReply::Moves { moves }) if moves > before => {
                    return Ok(Route::Reached);
                }
                Called::Reply(ProbeReply::Moves { .. }) => {
                    if check == 0 {
                        self.scope.log(
                            "  waiting for the pointer to reach the element's frame".to_owned(),
                        );
                    }
                }
                Called::Reply(other) => {
                    return Err(self.subject.refused(other).after_input());
                }
                Called::Gone => return self.subject.lost(located).map(|()| Route::Reresolve),
                Called::Expired => return Err(self.input_timed_out(dialogs_from)),
            }
        }
        Ok(Route::Lost)
    }

    /// A burst that could not go out whole.
    fn burst_failed(&self, failure: BurstFailure, dialogs_from: u64) -> PlaywrightError {
        match failure {
            BurstFailure::Refused(error) => error,
            BurstFailure::Expired => self.input_timed_out(dialogs_from),
            BurstFailure::Cdp(error) => self.scope.core_error(&error).after_input(),
        }
    }

    /// Builds the `act` request for this action's row.
    fn act_request(
        &self,
        located: &Resolved,
        action: &PointerAction,
        req: &Requirements,
        target: ProbeTarget,
        scroll: ScrollPlan,
        arm: Option<ArmPlan>,
    ) -> ProbeRequest {
        ProbeRequest::Act {
            target,
            strictness: self.strictness,
            retarget: req.retarget,
            states: if action.force {
                Vec::new()
            } else {
                req.states.to_vec()
            },
            frame_visible: located.frame_visible(),
            scroll,
            position: action.position,
            arm,
            own: self.own_allowed(action),
        }
    }

    /// Covered-click C: what of the target's own this action may press when its point is
    /// covered. A click with no script `position`, not forced, not a trial and not under the
    /// conformance flag; a wrapper only as the cover that stood its checks. A dblclick keeps the
    /// covered answer, as on main: it is two presses, the guard at delivery asks only the first,
    /// and through a checkbox's own wrapper the second press toggles it back.
    fn own_allowed(&self, action: &PointerAction) -> Option<OwnAllowed> {
        (action.kind == PointerKind::Click
            && action.position.is_none()
            && !action.force
            && !action.trial
            && !self.scope.conformance())
        .then(|| OwnAllowed {
            wrapper: self.covers.wrapper_allowed(),
        })
    }

    /// Covered-click B: whether this action stops waiting now, asked at each covered sighting,
    /// before any input of the next attempt, so it never interrupts a press. When the watch says
    /// stop (`cover.rs`'s `decide`: the same cover stood 5 s and 4 checks, not loading, under a
    /// timeout nobody chose, outside the conformance flag), the covered answer is built now and
    /// kept; the caller then leaves through the timeout's own exit, so the disarm and a held
    /// button's owed release happen as on a timeout. Facts that cannot be read keep the wait.
    async fn stopped_early(&mut self, action: &PointerAction) -> bool {
        if self.early_unread {
            return false;
        }
        let Some(stop) = self.covers.early(Instant::now(), Waiting::of(self.scope)) else {
            return false;
        };
        let name = requirements(action.kind).name;
        let answer =
            cover::covered_answer(self.scope, self.page, &self.covers, name, Some(stop)).await;
        self.early_unread = answer.is_none();
        self.early_answer = answer;
        self.early_answer.is_some()
    }

    /// The pinned element after the protocol's scroll (`protocol_scroll.rs`): the `act` that
    /// measures where the scroll left it.
    async fn protocol_scrolled(
        &self,
        located: &Resolved,
        action: &PointerAction,
        req: &Requirements,
        pin: Pin,
    ) -> Result<Called, PlaywrightError> {
        let scrolled =
            protocol_scroll::scroll_if_needed(self.scope, self.page, located.world(), pin);
        let Ok(scrolled) = self.scope.within(scrolled).await else {
            return Ok(Called::Expired);
        };
        match scrolled {
            Ok(()) => {}
            Err(ProbeFailure::Gone(_)) => return Ok(Called::Gone),
            Err(failure) => return Err(resolve::failed(self.scope, failure)),
        }
        let measure = self.act_request(
            located,
            action,
            req,
            ProbeTarget::Pin(pin),
            ScrollPlan::Protocol,
            None,
        );
        self.call(located, &measure).await
    }

    /// The element's frame-local point in the main viewport, with every parent frame's hit
    /// test unless `force`.
    async fn place(
        &mut self,
        located: &Resolved,
        pin: Pin,
        measured: Measurement,
        action: &PointerAction,
    ) -> Result<Placed, PlaywrightError> {
        // The host button may be the obstruction on the topmost iframe.
        // Relocation changes hit testing, so repeat the full projection once.
        let placed = self.project_point(located, pin, measured, action).await?;
        let at = match &placed {
            Placed::At { point, .. } => *point,
            Placed::Covered { hop: 0, at, .. } => PagePoint { x: at.x, y: at.y },
            _ => return Ok(placed),
        };
        if PageInput::clear_control(self.scope, at).await? {
            return self.project_point(located, pin, measured, action).await;
        }
        Ok(placed)
    }

    async fn project_point(
        &mut self,
        located: &Resolved,
        pin: Pin,
        measured: Measurement,
        action: &PointerAction,
    ) -> Result<Placed, PlaywrightError> {
        let projected = frame_projection::project(
            self.scope,
            self.page,
            located.path(),
            measured.point,
            !action.force && measured.in_view,
            frame_projection::Asker::Click,
        );
        let Ok(projected) = self.scope.within(projected).await else {
            return Err(self.timed_out());
        };
        match projected? {
            Projection::At { .. } if !measured.in_view => Ok(Placed::Outside),
            Projection::At { page, levels } => {
                let at = frame_projection::round_point(page);
                let own = frame_projection::round_point(frame_projection::own_session_point(
                    located.path(),
                    located.world(),
                    measured.point,
                    &levels,
                ));
                Ok(Placed::At {
                    point: PagePoint { x: at.x, y: at.y },
                    browser_mapped: false,
                    own: Some(PagePoint { x: own.x, y: own.y }),
                })
            }
            Projection::Covered { by, cover, hop, at } => {
                Ok(Placed::Covered { by, cover, hop, at })
            }
            // Only the look's question answers it; a click's point outside a page reads so.
            Projection::Unseen => Ok(Placed::Outside),
            Projection::Transformed => {
                // Chromium maps transformed content into its target viewport. As upstream,
                // parent translation hit tests give way to the actual event interceptor.
                let offset = measured.border_offset;
                let placed = self
                    .scope
                    .within(pointer_quads::point(
                        self.scope, self.page, located, pin, offset,
                    ))
                    .await
                    .map_err(|_expired| self.timed_out())?;
                match placed {
                    Ok(QuadPlacement::At(at)) => {
                        let at = frame_projection::round_point(at);
                        Ok(Placed::At {
                            point: PagePoint { x: at.x, y: at.y },
                            browser_mapped: true,
                            own: None,
                        })
                    }
                    Ok(QuadPlacement::Outside) => Ok(Placed::Outside),
                    Ok(QuadPlacement::Detached) => {
                        self.subject.detached().map(|()| Placed::Reresolve)
                    }
                    Err(ProbeFailure::Gone(_)) => {
                        self.subject.lost(located).map(|()| Placed::Reresolve)
                    }
                    Err(failure) => Err(resolve::failed(self.scope, failure)),
                }
            }
            // A parent's document or its iframe went away: the frames are re-entered on the
            // next pass.
            Projection::Gone => Ok(Placed::Reresolve),
        }
    }

    /// A parent page's hit test found a cover: where, for its facts.
    fn saw_above(
        &mut self,
        located: &Resolved,
        hop: usize,
        at: Point,
        cover: Option<CoverMark>,
    ) -> Result<(), PlaywrightError> {
        let Some(parent) = located.path().hops().get(hop) else {
            return Err(self.scope.fail(
                ErrorCode::Internal,
                "a parent page's hit test named a page the path does not hold",
            ));
        };
        let seat = Seat {
            world: parent.parent.clone(),
            target: frame_projection::iframe_target(self.scope, parent)?,
            point: at,
            above: Some(hop),
        };
        self.covers.saw(seat, cover);
        Ok(())
    }

    /// A hit test that refused before any input: upstream checks the hit target only after the
    /// states held and the element scrolled (dom.ts `_performPointerAction`), so its log has
    /// those lines first, then whose markup intercepts pointer events.
    fn log_hit_refused(&self, req: &Requirements, by: PageText) {
        self.log_steps_before_hit(req);
        self.log_covered(by);
    }

    /// The lines upstream logs between the states holding and its viewport and hit checks,
    /// which a refusal at either check follows.
    fn log_steps_before_hit(&self, req: &Requirements) {
        self.scope.log(format!("  element is {}", req.waits_for()));
        self.scope.log("  scrolling into view if needed".to_owned());
        self.scope.log("  done scrolling".to_owned());
    }

    /// Upstream's `<element> intercepts pointer events` line: the element's description, the
    /// page's own markup.
    fn log_covered(&self, by: PageText) {
        self.scope
            .log(format!("  {} intercepts pointer events", by.into_line()));
    }

    /// One request in the located world, rooted at the handle's node when there is one.
    async fn call(
        &self,
        located: &Resolved,
        request: &ProbeRequest,
    ) -> Result<Called, PlaywrightError> {
        let Ok(asked) = self.scope.within(self.subject.call(located, request)).await else {
            return Ok(Called::Expired);
        };
        match asked {
            Ok(reply) => Ok(Called::Reply(reply)),
            Err(ProbeFailure::Gone(_)) => Ok(Called::Gone),
            Err(failure) => Err(resolve::failed(self.scope, failure)),
        }
    }

    /// The element went away between two requests: a locator resolves again, a handle fails.
    fn detached_from_dom(&self) -> Result<Inner, PlaywrightError> {
        self.subject.detached()?;
        Ok(Inner::Reresolve)
    }

    /// Upstream's `TimeoutError`: `no_match` while nothing matched, `not_actionable` after.
    fn timed_out(&self) -> PlaywrightError {
        self.scope.timed_out(if self.matched {
            ErrorCode::NotActionable
        } else {
            ErrorCode::NoMatch
        })
    }

    /// The op's timeout passed while its input or verdict was in flight. That is ambiguous
    /// whatever else holds. A dialog the page opened meanwhile is the usual cause: Chromium
    /// acknowledges no input and answers no page call until it closes (measured), and Neo
    /// holds it for a run that listens for dialogs. The call log names it.
    fn input_timed_out(&self, dialogs_from: u64) -> PlaywrightError {
        if let Some(kind) = self
            .pw
            .events()
            .open_dialog_after(dialogs_from, self.page.target_id())
        {
            self.scope.log(format!(
                "  a {kind} dialog is open and blocks the page; accept or dismiss it in the \
                 page.on('dialog') listener"
            ));
        }
        self.scope.timed_out(ErrorCode::NotActionable)
    }

    /// Upstream's `NonRecoverableDOMError` under `force`: the element cannot take the input
    /// at all, and `force` does not wait.
    fn forced(&self, message: &str) -> PlaywrightError {
        self.scope.fail(ErrorCode::NotActionable, message)
    }
}

/// ①'s answer, in the element frame's pixels.
#[derive(Clone, Copy, Debug)]
struct Measurement {
    rect: Rect,
    point: Point,
    in_view: bool,
    border_offset: Option<Point>,
}

/// Where the input goes.
enum Placed {
    At {
        point: PagePoint,
        browser_mapped: bool,
        /// The same point in the pixels of the topmost frame on the element's own session
        /// ([`frame_projection::own_session_point`]); `None` for a browser-mapped point, which
        /// only the main viewport has.
        own: Option<PagePoint>,
    },
    /// Browser-mapped quads leave no substantial area inside the root viewport.
    Outside,
    /// A parent frame's element is in the way: its description, page text of that frame;
    /// which cover it is; the parent's index on the path and the point there.
    Covered {
        by: PageText,
        cover: Option<CoverMark>,
        hop: usize,
        at: Point,
    },
    Reresolve,
}

/// Where the element's own frame tested its cover: the pinned element at its click point.
fn own_seat(located: &Resolved, pin: Pin, point: Point) -> Seat {
    Seat {
        world: located.world().clone(),
        target: ProbeTarget::Pin(pin),
        point,
        above: None,
    }
}

/// The interceptor's expiry, in the probe's milliseconds: [`ARM_MARGIN`] past the op's
/// `timeout`, or past `burst`'s own waits when the op waits forever.
fn arm_expiry(timeout: Option<Duration>, burst: &[InputStep]) -> u64 {
    let lasts = timeout
        .unwrap_or_else(|| input::waits(burst))
        .saturating_add(ARM_MARGIN);
    u64::try_from(lasts.as_millis())
        .unwrap_or(MAX_TIMER_MS)
        .min(MAX_TIMER_MS)
}

/// A checking action's error when its press left the state as it was: upstream's words, and
/// which of the target's own took the press when one did (covered-click C).
fn unchanged(pressed_by: Option<OwnCase>) -> String {
    let taken = match pressed_by {
        None => return "Clicking the checkbox did not change its state".to_owned(),
        Some(OwnCase::Label) => "its own label",
        Some(OwnCase::Wrapper) => "its own wrapper",
        Some(OwnCase::Point) => "a clear point of it",
    };
    format!("Clicking the checkbox did not change its state: {taken} took the press")
}

/// The call log's one line for a press that landed by itself, in one fixed form a host can
/// count with one match (`takes the press: `); the trace keeps it as the op's note.
fn own_line(press: &OwnPress) -> String {
    let markup = press.markup.as_deref().unwrap_or_default();
    match press.case {
        OwnCase::Label => format!("  its own label takes the press: {markup}"),
        OwnCase::Wrapper => format!("  its own wrapper takes the press: {markup}"),
        OwnCase::Point => format!(
            "  a clear point of it takes the press: {}",
            press.position.map(cover::point_text).unwrap_or_default()
        ),
    }
}

/// The input of one attempt, built on a copy of the tab's devices (`PageInput::plan`), which
/// advances through all of it: upstream's `ensureModifiers`, the action's mouse events, and the
/// modifiers put back.
fn burst(
    devices: &mut InputDevices,
    at: PagePoint,
    action: &PointerAction,
) -> Result<Vec<InputStep>, PlaywrightError> {
    let modifier_failed = |error: UnknownKey| {
        PlaywrightError::new(ErrorCode::Internal, format!("a modifier key: {error}"))
    };
    let mut steps = Vec::new();
    let restore = match &action.modifiers {
        Some(names) => {
            let wanted = names
                .iter()
                .filter_map(|name| devices.keyboard.modifier_named(name))
                .fold(Modifiers::default(), Modifiers::with);
            let (restore, down) = devices
                .keyboard
                .ensure_modifiers(wanted)
                .map_err(modifier_failed)?;
            steps.extend(down);
            Some(restore)
        }
        None => None,
    };
    let held = devices.keyboard.modifiers();
    match &action.perform {
        Perform::Click(options) => steps.extend(devices.mouse.click(at, *options, held)),
        Perform::Drop(_) => {}
        Perform::Move => steps.extend(devices.mouse.move_to(at, 1, held)),
        Perform::MoveAndDown => {
            steps.extend(devices.mouse.move_to(at, 1, held));
            steps.extend(devices.mouse.down(MouseButton::Left, 1, held));
        }
        Perform::MoveAndUp { steps: moves } => {
            steps.extend(devices.mouse.move_to(at, *moves, held));
            steps.extend(devices.mouse.up(MouseButton::Left, 1, held));
        }
    }
    if let Some(restore) = restore {
        let (_, up) = devices
            .keyboard
            .ensure_modifiers(restore)
            .map_err(modifier_failed)?;
        steps.extend(up);
    }
    Ok(steps)
}

#[cfg(test)]
mod tests;
