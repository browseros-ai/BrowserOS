//! The host's side of one operation.
//!
//! claw-sdk implements [`OpEnv`] over its dispatcher's `OpCtx`
//! (`crates/neo-sdk/neo-server/src/builtins/playwright_ops.rs`), and tests over a plain struct. The crate borrows it for one `Playwright::invoke` and never
//! stores it.
//!
//! Deliberately absent: a cancel token and the run's deadline. The dispatcher races every
//! handler with both and drops the op's future (skeleton D7, steps 4 and 5), and everything
//! an op leaves behind in the page is cleaned up by `Drop` guards, which run on that drop too.
//! A second way to stop would be a second cleanup path to get right.
//!
//! An abort is not a stop. Playwright's `signal` option fails one op as its own timeout does,
//! with the op's call log and an `operation was aborted: <reason>` line (upstream's
//! `Progress.abort`), so it reaches the op through [`OpEnv::aborted`], which `OpScope`'s waits
//! race exactly as they race the op's deadline: the op returns its error through the timeout
//! path it already has, and nothing is dropped from outside.

use std::future;
use std::sync::Arc;

use browseros_core::{BrowserView, ProtocolSession, SessionId, TabId, TargetId};
use futures_util::future::BoxFuture;
use neo_trace::ErrorOwner;
use serde_json::Value;

use crate::{FileAccess, OverlayOp, RunState};

/// A host's working overlay, entered by the SDK on the resolved native tab.
/// A capture borrows the session without starting a hold. The opaque data is
/// supplied by the host when it starts the run.
pub trait WorkingOverlay: Send + Sync {
    /// Dropping the returned guard ends this action, including on cancellation.
    fn enter(
        self: Arc<Self>,
        tab: TabId,
        host_data: &Value,
        action: OverlayOp,
    ) -> BoxFuture<'static, Option<Box<dyn OverlayGuard>>>;
}

/// The top document's isolated world, where the host mounted the shield.
pub trait OverlayGuard: Send + Sync {
    /// Use the drawing session for hit tests, input yields and capture hiding.
    fn session(&self) -> &ProtocolSession;
}

/// What one operation needs from the host that runs it.
pub trait OpEnv: Send + Sync {
    /// The run's admitted browser view. An op admits its page through it once (the profile
    /// and window scope check) and then sends its own calls on that page's session.
    fn view(&self) -> &BrowserView;

    /// This run's Playwright state. The host keeps exactly one per run (claw-sdk: the run's
    /// `RunCtx::slot::<RunState>()`) and drops it with the run.
    fn run_state(&self) -> &Arc<RunState>;

    /// Whether `tab` is one this run may not see or reach. neo-server hides its own blank tab,
    /// which keeps the browser alive when every other tab closes, from every run, and, from a
    /// run bound to a task, every tab outside that task's family. The crate leaves such a tab out
    /// of `context.pages()`, out of page and popup events, out of `page.opener()` and out of the
    /// tabs a context listener attaches to; the host's own door refuses any op that names it. The
    /// default hides no tab.
    fn hides_tab(&self, _tab: TabId) -> bool {
        false
    }

    /// Resolves once the host's answer for a tab in a listing or an event is settled. The browser
    /// lists a tab, and announces it, a moment before the host can tell whose it is: neo-server
    /// marks its blank tab only once it opened or adopted it, and a bound run's own new tab is
    /// its own only once [`OpEnv::opened_tab`] named it. So a listing or a page event is checked
    /// against [`OpEnv::hides_tab`] only after this. `listed` is the fresh listing a script is
    /// about to be shown, each tab with its address (empty for an event): a host that keeps a tab
    /// only while it is blank hands back one that now shows a page first, so the script sees it.
    /// A host that waits for the run's other opens never waits for this op's own. The default
    /// waits for nothing.
    fn tabs_settled<'a>(&'a self, _listed: &'a [(TabId, &'a str)]) -> BoxFuture<'a, ()> {
        Box::pin(future::ready(()))
    }

    /// This op opened `tab` (`context.newPage`), and the browser just named it: before the tab
    /// is readied, and before any listing or event can show it to the run's other ops. A host
    /// that hides tabs from a run counts it as the run's own from here. The default ignores it.
    fn opened_tab(&self, _tab: TabId) {}

    /// The browser announced `popup` as opened by `opener`. The crate says so just before it
    /// judges a popup or a new page that has an opener, so a host that lets a popup follow its
    /// opener (neo-server: a bound run sees a popup of its family's tab) knows the link before
    /// it answers [`OpEnv::hides_tab`] for the popup. The default ignores it.
    fn popup_opened(&self, _popup: TabId, _opener: TabId) {}

    /// Whether this browser runs in hosted mode. Hosted BrowserOS suppresses console and
    /// page-error events by design (`events/event_op.rs`, `lease_runtime`), so listeners for
    /// them stay silent and a one-shot wait is refused. Hosts supply their startup mode; the
    /// library never reads process environment. Existing hosts default to non-hosted.
    fn hosted_mode(&self) -> bool {
        false
    }

    /// Whether this click should draw the agent cursor on the live page.
    fn draws_cursor(&self) -> bool {
        false
    }

    /// The top-level session where the host draws this tab's working overlay. Input
    /// and screenshots must reach that same isolated world, even for a frame action.
    fn overlay_session(&self) -> Option<&ProtocolSession> {
        None
    }

    /// Host filesystem policy, consulted at the actual IO gateways. SDK hosts always supply
    /// one. The default preserves standalone engine consumers that own their own IO policy.
    fn file_access(&self) -> Option<&FileAccess> {
        None
    }

    /// Re-runs the host's attempt-stage policies (the owner's takeover lock on the op's tab),
    /// right before the op's first write to the page, because the owner may have taken over
    /// while the op waited.
    fn recheck(&self) -> Result<(), Refusal>;

    /// Validate the admitted close target before sending. A guarded close
    /// must use this exact target and socket, even if the tab swaps contents.
    fn prepare_close<'a>(
        &'a self,
        _target: &'a TargetId,
        _unload: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<bool, Refusal>> {
        Box::pin(future::ready(Ok(false)))
    }

    /// The op is about to change the page. Write-once on the host side; delivery is derived
    /// from it. The crate calls it only from the one place it marks an op sent, right after
    /// `recheck`.
    fn mark_sent(&self);

    /// The op is about to send script into a page's main world, the page's own JavaScript world,
    /// where a site can notice it, rather than Neo's isolated world. The host records it as a
    /// write-once fact of the op, as it records `mark_sent`. The crate calls it right before each
    /// such send, so an op refused or failed before any of its script went out never reports
    /// it. Most sends follow the host's recheck; Neo's own script a gateway sends before it (the
    /// evaluator a page script runs through, a worker's global) reports too, since a refusal at
    /// the send after it leaves that script run. The crate's module `op_scope` lists the sends.
    /// The default ignores it.
    fn main_world(&self) {}

    /// The op read a tab's frame tree that is not whole: an out-of-process frame's subtree could
    /// not be read, or no tree came back at all (`page.frames`, `page/frame_tree.rs`). The host
    /// stores it on the op's record, so a host can find a run whose script was handed a short
    /// tree; the frames themselves stay in the op's answer. The default ignores it.
    fn frames_incomplete(&self) {}

    /// One line of Playwright's call log, mirrored into the op's trace record. Lines never
    /// carry a typed value.
    fn note(&self, line: String);

    /// `page`'s frame tree (the page is on tab `tab`), for the host to hand the run's prelude in
    /// its page facts, so `page.frames()` stays live after any op (FR-2; sdk-skeleton's C6).
    /// `frames` is `{"seq": n, "frames": [{"id", "parentId", "name", "url"}, ...]}`: the main
    /// frame first, every frame's `parentId` naming one listed before it (`null` for the main
    /// frame), and `seq` growing with each report of the run, so the prelude applies only a
    /// newer tree. Frame names and URLs are the page's own text. The default ignores it, and
    /// the crate does not report yet.
    fn report_frames(&self, _tab: TabId, _frames: Value) {}

    /// A delivered close and the page target the watcher saw destroyed. The host compares
    /// that target with its current tab binding even after the event leaves the bounded log.
    /// The record sequence lets the host approve its precise callback position in a batch.
    /// Hosts without cached page facts may leave this callback empty.
    fn report_close(&self, _tab: TabId, _target: &TargetId, _seq: u64) {}

    /// The target this operation admitted for its own page. The host compares this with
    /// the later cache observation before allowing a result payload to refresh page state.
    fn report_target(&self, _tab: TabId, _target: &TargetId) {}

    /// A page event may observe a navigation performed by the page rather than an SDK goto.
    /// Refresh the host's cached URL before delivering that event's reply. Hosts without
    /// cached page facts can ignore this observation.
    fn report_navigation(&self, _tab: TabId) {}

    /// The reason the script gave when it aborted this op through Playwright's `signal` option,
    /// as upstream prints it (an `Error` reason's message, else the reason as a string), once it
    /// has. `None` while the op runs unaborted, and always for a host that offers no abort.
    fn abort_reason(&self) -> Option<String> {
        None
    }

    /// Resolves once the script aborts this op, when [`OpEnv::abort_reason`] reads `Some`.
    /// Cheap to call again: each wait of the op races a fresh one. The default never resolves.
    fn aborted(&self) -> BoxFuture<'_, ()> {
        Box::pin(future::pending())
    }

    /// The op is about to send trusted input to `tab` or capture it, both of which wait for
    /// the tab's next frame. A host may make it its window's active tab first, where Chromium
    /// draws it (on Linux a background tab gets one frame a second). Best effort: the op goes
    /// on however this ends, and the crate bounds it by the op's timeout. The default does
    /// nothing.
    fn bring_forward(&self, _tab: TabId) -> BoxFuture<'_, ()> {
        Box::pin(future::ready(()))
    }
}

/// A host policy refused the op (`owner_has_control`, `page_private`, ...). It reaches the
/// agent unchanged, so the host's owner and code are what the script sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// Who must act, as the policy decided: `Host` for a takeover, `Script` for a busy page.
    pub owner: ErrorOwner,
    /// The policy's stable code, such as `owner_has_control`.
    pub code: String,
    /// The policy's message.
    pub message: String,
    /// The host's own code, when `code` is `host_error`.
    pub host_code: Option<String>,
}
