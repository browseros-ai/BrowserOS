//! A tab's input, held for one op's burst, and what a burst that stops part-way still owes.
//!
//! ```text
//!  TabInput (PageState, one per tab) ── tokio mutex, FIFO: holding it is holding the tab's input
//!  PageInput::hold ── lock ── send what an earlier burst still owes ── plan(): the burst, on a copy
//!     send_planned(&Sent, planned, steps) ── the copy becomes the tab's devices, then
//!                        ├─ Dispatch: Input.* on the tab's root session, pointer scale applied
//!                        └─ Wait: OpScope::sleep, Rust's clock
//!  dropped part-way (error, timeout, the host dropping the op)
//!     └─ the releases it owes go into TabInput.owed, each with the session its burst used; a
//!        spawned flush, or the next holder, whichever takes the lock first, sends them before
//!        anything else, each on its own session
//! ```
//!
//! A burst is built on a copy of the devices, which advances through all of it, and the copy
//! becomes the tab's only once the burst goes out, after the op's recheck: the state is where
//! the finished burst leaves it (`input_devices.rs`), and a burst refused before it went out
//! leaves the state as it found it. If the burst stops after pressing Shift or
//! the left button, the browser would still hold them while the state says they are up, and
//! the tab's next burst would start from a lie. So a burst that stops sends the matching
//! releases from its unsent rest, and they go out before any later burst, because every
//! holder flushes them first. An event counts as sent once it is on the wire, even if its
//! reply never came, so nothing is released twice.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use std::{fmt, mem};

use browseros_core::input::Point as CorePoint;
use browseros_core::{CoreError, ProtocolSession, overlay};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use neo_trace::ErrorOwner;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::input_devices::{Held, Hold, InputDevices, InputEvent, InputStep};
use super::keyboard::Platform;
use super::mouse::MouseButton;
use crate::op_scope::{OpScope, Sent};
use crate::page::OpPage;
use crate::probe::ReplayTarget;
use crate::{ErrorCode, PlaywrightError, Refusal, input};

/// The tab retains the in-flight reply so cancellation during a yield still
/// lets the next lock holder restore that exact yield before sending input.
struct OverlayYield {
    session: ProtocolSession,
    reply: Shared<BoxFuture<'static, overlay::Yield>>,
}

/// One tab's input state behind its input lock.
pub(crate) struct TabInput {
    devices: InputDevices,
    /// Releases a burst that stopped part-way still owes the browser, oldest first, each with
    /// the session its burst went out on: a key-up carries its key, so one owed by a burst into a
    /// cross-site frame (the private entry's) must never reach the page around that frame.
    owed: Vec<(ProtocolSession, InputEvent)>,
    pending_overlay_resume: Option<OverlayYield>,
}

/// Events can carry typed text, which never prints (STYLE P4); the count is enough.
impl fmt::Debug for TabInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabInput")
            .field("devices", &self.devices)
            .field("owed", &self.owed.len())
            .field(
                "pending_overlay_resume",
                &self.pending_overlay_resume.is_some(),
            )
            .finish()
    }
}

impl TabInput {
    /// A tab as upstream starts it: nothing held, the mouse at (0, 0).
    pub(crate) fn new(platform: Platform) -> Self {
        Self {
            devices: InputDevices::new(platform),
            owed: Vec::new(),
            pending_overlay_resume: None,
        }
    }

    /// Sends what earlier bursts owe, without their waits, each on the session its burst used.
    /// Every holder of the lock calls it before anything else. A tab or frame that closed holds
    /// nothing, so a failed send is dropped with the rest.
    pub(crate) async fn flush_owed(&mut self, pointer_scale: f64) {
        for (session, event) in mem::take(&mut self.owed) {
            let _released = dispatch(&session, pointer_scale, &event).await;
        }
        self.restore_overlay().await;
    }

    async fn restore_overlay(&mut self) {
        if let Some(pending) = &self.pending_overlay_resume {
            if let overlay::Yield::Yielded(id) = pending.reply.clone().await {
                overlay::resume_input(&pending.session, id).await;
            }
            self.pending_overlay_resume = None;
        }
    }
}

/// The tab's input for one op. Holding it is holding the tab's input lock.
#[must_use = "dropping it frees the tab's input lock, so another op's input can land between \
              this op's events"]
pub(crate) struct PageInput {
    tab: OwnedMutexGuard<TabInput>,
    /// The tab's root session, which routes keys to the focused frame and the mouse by hit
    /// testing, out-of-process iframes included.
    session: ProtocolSession,
    /// For the burst [`PageInput::send_planned_mouse_on`] is sending: the frame session its
    /// mouse events go to, while its keys stay on [`PageInput::session`].
    mouse_session: Option<ProtocolSession>,
    /// Core's factor for this tab's root session (`BrowserView::pointer_scale`).
    pointer_scale: f64,
    /// What the current burst pressed and has not released, and its unsent rest.
    held: Vec<Held>,
    rest: VecDeque<InputStep>,
    /// The last event sent, for [`Self::repeat_move`] and [`Self::private_burst_dispatched`].
    last: Option<InputEvent>,
    /// Whether the current burst put a mouse button down on the wire, for a caller that must
    /// tell a burst that stopped before its press from one that stopped after it.
    pressed: bool,
}

/// Why a burst stopped part-way.
#[derive(Debug)]
pub(crate) enum BurstFailure {
    /// The op's own Playwright timeout passed.
    Expired,
    Refused(PlaywrightError),
    Cdp(CoreError),
}

pub(crate) enum ScriptInput<'a> {
    Page,
    AfterEdit(Sent<'a>),
}

impl PageInput {
    /// Waits for the tab's input, in arrival order, and first sends what an earlier burst
    /// owes. Those sends are best effort: they only matter while the tab lives.
    pub(crate) async fn hold(
        tab: Arc<Mutex<TabInput>>,
        session: ProtocolSession,
        pointer_scale: f64,
    ) -> Self {
        let mut tab = tab.lock_owned().await;
        tab.flush_owed(pointer_scale).await;
        Self {
            tab,
            session,
            mouse_session: None,
            pointer_scale,
            held: Vec::new(),
            rest: VecDeque::new(),
            last: None,
            pressed: false,
        }
    }

    /// Check local takeover even if placement has no point yet.
    pub(crate) async fn yield_pointer(
        &mut self,
        scope: &OpScope<'_>,
    ) -> Result<(), PlaywrightError> {
        let Some(session) = scope.overlay_session() else {
            return Ok(());
        };
        self.yield_overlay(scope, session, overlay::Dispatch::Pointer)
            .await?;
        scope.recheck()
    }

    /// The bar lives in the root viewport even if the eventual press goes to
    /// a child session. A placement made before relocation needs a fresh hit test.
    pub(crate) async fn clear_control(
        scope: &OpScope<'_>,
        point: input::Point,
    ) -> Result<bool, PlaywrightError> {
        let Some(session) = scope.overlay_session() else {
            return Ok(false);
        };
        let at: CorePoint = point.into();
        let result = scope
            .within(overlay::prepare_pointer(session, &[at]))
            .await
            .map_err(|_expired| scope.timed_out(ErrorCode::NotActionable))?;
        scope.recheck()?;
        match result {
            Ok(moved) => Ok(moved),
            Err(CoreError::PersonControl) => Err(Self::takeover()),
            Err(_) => Err(Self::overlay_blocked()),
        }
    }

    fn overlay_blocked() -> PlaywrightError {
        Refusal {
            owner: ErrorOwner::Host,
            code: "overlay_blocked".to_owned(),
            message: CoreError::OverlayBlocked.to_string(),
            host_code: None,
        }
        .into()
    }

    fn takeover() -> PlaywrightError {
        Refusal {
            owner: ErrorOwner::Host,
            code: "owner_has_control".to_owned(),
            message: CoreError::PersonControl.to_string(),
            host_code: None,
        }
        .into()
    }

    async fn yield_overlay(
        &mut self,
        scope: &OpScope<'_>,
        session: &ProtocolSession,
        dispatch: overlay::Dispatch,
    ) -> Result<(), PlaywrightError> {
        if !matches!(dispatch, overlay::Dispatch::Pointer) {
            self.restore_overlay().await;
        }
        if self.tab.pending_overlay_resume.is_none() {
            let drawing = session.clone();
            let reply = async move { overlay::yield_dispatch(&drawing, dispatch).await }
                .boxed()
                .shared();
            self.tab.pending_overlay_resume = Some(OverlayYield {
                session: session.clone(),
                reply: reply.clone(),
            });
            let answer = scope
                .within(reply)
                .await
                .map_err(|_expired| scope.timed_out(ErrorCode::NotActionable))?;
            if answer == overlay::Yield::Person {
                return Err(Self::takeover());
            }
        }
        Ok(())
    }

    pub(crate) async fn restore_overlay(&mut self) {
        self.tab.restore_overlay().await;
    }

    /// A copy of the tab's keyboard and mouse to build a burst on. The tab keeps its own state
    /// until the burst goes out ([`PageInput::send_planned`], [`PageInput::resume`]), so a
    /// burst refused before it went out (an unknown key, a refused recheck) leaves nothing
    /// pressed or moved. Nothing else hands out the tab's devices.
    pub(crate) fn plan(&self) -> InputDevices {
        self.tab.devices.clone()
    }

    pub(crate) async fn send_script_input(
        &mut self,
        scope: &OpScope<'_>,
        page: &OpPage<'_>,
        planned: InputDevices,
        steps: Vec<InputStep>,
        source: ScriptInput<'_>,
    ) -> Result<(), PlaywrightError> {
        self.rest = steps.into();
        self.pressed = false;
        while let Some(InputStep::Wait(delay)) = self.rest.front() {
            self.wait(scope, *delay)
                .await
                .map_err(|failure| input::burst_failed(scope, failure))?;
            self.rest.pop_front();
        }
        self.prepare_dispatch(scope, Some(page)).await?;
        let sent = match source {
            ScriptInput::AfterEdit(sent) => {
                scope.recheck()?;
                sent
            }
            ScriptInput::Page => scope.send_effect()?,
        };
        self.tab.devices = planned;
        self.drain(&sent, scope, usize::MAX, Some(page))
            .await
            .map_err(|failure| input::burst_failed(scope, failure))
    }

    /// Makes `planned` the tab's devices, then sends `steps`, the burst built on them, in order.
    /// It takes the op's [`Sent`]: input goes out only after the host re-ran its policies and
    /// marked the op sent. From here on the burst counts as sent: one that stops part-way owes
    /// its releases.
    pub(crate) async fn send_planned(
        &mut self,
        sent: &Sent<'_>,
        scope: &OpScope<'_>,
        planned: InputDevices,
        steps: Vec<InputStep>,
    ) -> Result<(), BurstFailure> {
        self.tab.devices = planned;
        self.send_first(sent, scope, steps, usize::MAX).await
    }

    /// [`PageInput::send_planned`] with every event on `session` instead of the tab's root
    /// session. A pointer action into an out-of-process frame sends its burst there, in that
    /// frame's pixels, so no frame above can take it (`pointer_action.rs`, `FrameInput`). The
    /// private entry types into a box in a cross-site frame on that frame's own
    /// session, so its text lands in that frame or nowhere: measured on main, a key and an
    /// `Input.insertText` on a frame's session typed nothing anywhere once the top page had
    /// taken the focus, where the root session handed them to the thief's box
    /// (`claw-sdk/protected-fill/spikes/probe-2026-11-12`). The releases a stopped burst owes go
    /// out on `session` too, or not at all: a key-up carries its key (ruling R24).
    pub(crate) async fn send_planned_on(
        &mut self,
        sent: &Sent<'_>,
        scope: &OpScope<'_>,
        planned: InputDevices,
        steps: Vec<InputStep>,
        session: &ProtocolSession,
    ) -> Result<(), BurstFailure> {
        self.last = None;
        let root = mem::replace(&mut self.session, session.clone());
        let burst = self.send_planned(sent, scope, planned, steps).await;
        // A burst that stopped part-way owes its releases on `session`, never on the root
        // session, which would hand a key-up, and the key in it, to the page around the frame.
        // If the op is dropped before this line, `Drop` still finds `session` in place.
        if burst.is_err() {
            let owed = self.owed();
            self.tab
                .owed
                .extend(owed.into_iter().map(|event| (session.clone(), event)));
        }
        self.session = root;
        burst
    }

    /// After [`Self::send_planned_on`], whether it dispatched an event even if the reply failed.
    pub(crate) fn private_burst_dispatched(&self) -> bool {
        self.last.is_some()
    }

    /// [`PageInput::send_planned`] with the mouse events on `session`, an out-of-process frame's
    /// own, and every key on the tab's root session. A pointer action into such a frame sends its
    /// burst this way, its mouse events in that frame's pixels, so no frame above can take them
    /// (`pointer_action.rs`, `FrameInput`), while the modifiers it holds still reach the focused
    /// frame, as upstream's keyboard does. A burst that stops part-way owes each release on the
    /// session of its press.
    pub(crate) async fn send_planned_mouse_on(
        &mut self,
        sent: &Sent<'_>,
        scope: &OpScope<'_>,
        planned: InputDevices,
        steps: Vec<InputStep>,
        session: &ProtocolSession,
    ) -> Result<(), BurstFailure> {
        self.mouse_session = Some(session.clone());
        let burst = self.send_planned(sent, scope, planned, steps).await;
        // If the op is dropped before this line, `Drop` still finds `mouse_session` in place.
        if burst.is_err() {
            for event in self.owed() {
                let session = self.session_for(&event).clone();
                self.tab.owed.push((session, event));
            }
        }
        self.mouse_session = None;
        burst
    }

    /// Where `event` goes: a mouse event of a [`PageInput::send_planned_mouse_on`] burst to its
    /// frame session, anything else to [`PageInput::session`].
    fn session_for(&self, event: &InputEvent) -> &ProtocolSession {
        match (&self.mouse_session, event) {
            (Some(session), InputEvent::Mouse(_)) => session,
            _ => &self.session,
        }
    }

    /// A checked click owns this lock through both halves. Keep the frame
    /// route installed through resume and Drop, including any owed release.
    pub(crate) fn route_mouse(&mut self, session: ProtocolSession) {
        self.mouse_session = Some(session);
    }

    /// Sends the first `count` of `steps` and keeps the rest for [`PageInput::resume`]. The rest
    /// stays the burst's: dropped before it went out, it still releases what the first part
    /// pressed. The tab's devices stay as they were until the rest goes out, so a burst given up
    /// after its approach (moves, and keys its rest lets go) leaves no button the state says is
    /// down.
    pub(crate) async fn send_first(
        &mut self,
        sent: &Sent<'_>,
        scope: &OpScope<'_>,
        steps: Vec<InputStep>,
        count: usize,
    ) -> Result<(), BurstFailure> {
        self.rest = steps.into();
        self.pressed = false;
        self.drain(sent, scope, count, None).await
    }

    /// Whether the burst sent last put a mouse button down, its reply or not: a burst into a
    /// frame whose target went away under it pressed nothing when this is false.
    pub(crate) fn pressed(&self) -> bool {
        self.pressed
    }

    /// Makes `planned`, the devices [`PageInput::send_first`]'s burst was built on, the tab's,
    /// then sends what it kept.
    pub(crate) async fn resume(
        &mut self,
        sent: &Sent<'_>,
        scope: &OpScope<'_>,
        planned: InputDevices,
    ) -> Result<(), BurstFailure> {
        self.tab.devices = planned;
        self.drain(sent, scope, usize::MAX, None).await
    }

    /// Whether the tab's mouse holds `button`: a `dragTo` press, until its release.
    pub(crate) fn holds(&self, button: MouseButton) -> bool {
        self.tab.devices.mouse.holds(button)
    }

    /// Lets go of `button` if the tab's mouse still holds it: the release is planned on the
    /// tab's devices and owed, so it goes out once this input is dropped, before any later
    /// input. A `dragTo` press holds the left button across both halves; on an exit that never
    /// released it, this is its release.
    pub(crate) fn let_go(&mut self, button: MouseButton) {
        let tab = &mut *self.tab;
        if !tab.devices.mouse.holds(button) {
            return;
        }
        let modifiers = tab.devices.keyboard.modifiers();
        for step in tab.devices.mouse.up(button, 1, modifiers) {
            if let InputStep::Dispatch(event) = step {
                tab.owed.push((self.session.clone(), event));
            }
        }
    }

    /// Sends the last event again when it was a mouse move, outside the burst: a move holds
    /// nothing, so its repeat owes no release, and the pointer is already where it says.
    pub(crate) async fn repeat_move(
        &mut self,
        _sent: &Sent<'_>,
        scope: &OpScope<'_>,
    ) -> Result<(), BurstFailure> {
        self.yield_pointer(scope)
            .await
            .map_err(BurstFailure::Refused)?;
        let Some(event) = self.last.as_ref().filter(|event| event.is_mouse_move()) else {
            return Ok(());
        };
        let session = self.session_for(event);
        let crash = scope.begin_protocol(session);
        let dispatched = dispatch(session, self.pointer_scale, event);
        scope
            .within(dispatched)
            .await
            .map_err(|_expired| BurstFailure::Expired)?
            .map_err(|error| {
                crash.record(&error);
                BurstFailure::Cdp(error)
            })?;
        self.restore_overlay().await;
        Ok(())
    }

    async fn prepare_dispatch(
        &mut self,
        scope: &OpScope<'_>,
        script_page: Option<&OpPage<'_>>,
    ) -> Result<(), PlaywrightError> {
        let Some(step @ InputStep::Dispatch(event)) = self.rest.front() else {
            return Ok(());
        };
        if let Some(page) = script_page
            && step.may_edit()
        {
            page.protect_replay(ReplayTarget::Focused).await?;
        }
        let Some(session) = scope.overlay_session() else {
            return Ok(());
        };
        // A direct mouse call can press without a move. Check its actual destination,
        // even with a pending yield. Frame bursts were checked at their root point
        // before shifting. Only the last interpolated move needs a geometry check.
        if let InputEvent::Mouse(mouse) = event
            && self.mouse_session.is_none()
            && (matches!(mouse.hold(), Some(Hold::Press(_)))
                || (mouse.is_move()
                    && (self.rest.len() == 1
                        || matches!(
                            self.rest.get(1),
                            Some(InputStep::Dispatch(InputEvent::Mouse(next)))
                                if matches!(next.hold(), Some(Hold::Press(_)))
                        ))))
        {
            Self::clear_control(scope, mouse.at()).await?;
        }
        let permit = match event.hold() {
            Some(Hold::Press(Held::Key(code))) => overlay::Dispatch::KeyDown { code },
            Some(Hold::Release(Held::Key(code))) => overlay::Dispatch::KeyUp { code },
            _ if matches!(event, InputEvent::InsertText(_)) => overlay::Dispatch::BeforeInput,
            _ => overlay::Dispatch::Pointer,
        };
        self.yield_overlay(scope, session, permit).await
    }

    async fn wait(&mut self, scope: &OpScope<'_>, delay: Duration) -> Result<(), BurstFailure> {
        self.restore_overlay().await;
        scope
            .sleep(delay)
            .await
            .map_err(|_expired| BurstFailure::Expired)?;
        scope.recheck().map_err(BurstFailure::Refused)
    }

    async fn drain(
        &mut self,
        _sent: &Sent<'_>,
        scope: &OpScope<'_>,
        count: usize,
        script_page: Option<&OpPage<'_>>,
    ) -> Result<(), BurstFailure> {
        for index in 0..count {
            let first_dispatch_prepared = index == 0 && script_page.is_some();
            if !first_dispatch_prepared && matches!(self.rest.front(), Some(InputStep::Dispatch(_)))
            {
                self.prepare_dispatch(scope, script_page)
                    .await
                    .map_err(BurstFailure::Refused)?;
                scope.recheck().map_err(BurstFailure::Refused)?;
            }
            let Some(step) = self.rest.pop_front() else {
                break;
            };
            match step {
                InputStep::Wait(delay) => self.wait(scope, delay).await?,
                InputStep::Dispatch(event) => {
                    // Counted before the reply: the event is on the wire once sent.
                    self.note(&event);
                    let session = self.session_for(&event).clone();
                    let crash = scope.begin_protocol(&session);
                    let dispatched = dispatch(&session, self.pointer_scale, &event);
                    let replied = scope.within(dispatched).await;
                    self.last = Some(event);
                    replied
                        .map_err(|_expired| BurstFailure::Expired)?
                        .map_err(|error| {
                            crash.record(&error);
                            BurstFailure::Cdp(error)
                        })?;
                    self.restore_overlay().await;
                }
            }
        }
        Ok(())
    }

    fn note(&mut self, event: &InputEvent) {
        match event.hold() {
            Some(Hold::Press(held)) => {
                self.pressed |= matches!(held, Held::Button(_));
                self.held.push(held);
            }
            Some(Hold::Release(held)) => {
                if let Some(at) = self.held.iter().position(|pressed| *pressed == held) {
                    self.held.remove(at);
                }
            }
            None => {}
        }
    }

    /// The releases still owed: for each held key or button, its first release in the rest.
    fn owed(&mut self) -> Vec<InputEvent> {
        let mut held = mem::take(&mut self.held);
        let mut owed = Vec::new();
        for step in mem::take(&mut self.rest) {
            if let InputStep::Dispatch(event) = step
                && let Some(Hold::Release(released)) = event.hold()
                && let Some(at) = held.iter().position(|pressed| *pressed == released)
            {
                held.remove(at);
                owed.push(event);
            }
        }
        owed
    }
}

/// A burst that stopped part-way leaves its owed releases with the tab, beside any
/// [`PageInput::let_go`] owes, then spawns a flush in case no other op comes. `Drop` cannot
/// await, and the lock is released right after this.
impl Drop for PageInput {
    fn drop(&mut self) {
        for event in self.owed() {
            let session = self.session_for(&event).clone();
            self.tab.owed.push((session, event));
        }
        if self.tab.owed.is_empty() && self.tab.pending_overlay_resume.is_none() {
            return;
        }
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let tab = Arc::clone(OwnedMutexGuard::mutex(&self.tab));
        let scale = self.pointer_scale;
        drop(runtime.spawn(async move {
            let mut tab = tab.lock_owned().await;
            tab.flush_owed(scale).await;
        }));
    }
}

async fn dispatch(
    session: &ProtocolSession,
    pointer_scale: f64,
    event: &InputEvent,
) -> Result<Value, CoreError> {
    session
        .send_value(event.method(), event.params(pointer_scale))
        .await
}

#[cfg(test)]
mod tests;
