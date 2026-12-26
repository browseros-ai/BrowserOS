//! One operation in flight, and the proof a leaf must hold to change the page.
//!
//! ```text
//!  Playwright::invoke ── decode `call` ── OpScope::new ── family leaf
//!                                            │ admit(page)    once per op, through the run's view,
//!                                            │                after the tab's init-script removals
//!                                            │ admit_target   instead, for an op the browser
//!                                            │                carries out alone (close, opener)
//!                                            │ log(line)      Playwright's call log, mirrored to the trace
//!                                            │ sleep, within  Rust's clock against the op's own timeout
//!                                            │ require(cap)   at a capability's gateway: declared?
//!                                            └ send_effect()  recheck, then mark_sent ──▶ Sent
//!                                                             (then sending_main_world, past MainWorld's gateway)
//!                                                             └▶ input, navigation, element edits,
//!                                                                main-world script: each takes &Sent
//! ```
//!
//! Delivery is derived from one fact, whether the op was marked sent before its first write
//! (skeleton D7.5), so that fact is not left to convention. The host's env is private to the
//! scope, [`OpScope::send_effect`] is the only code that reaches `OpEnv::mark_sent`, it always
//! re-runs the host's attempt-stage policies first, and the [`Sent`] it returns is the only way
//! to call a function that changes the page. A leaf that never calls it, which is every read,
//! can neither mark itself sent nor reach an effect.
//!
//! The scope also tells the host which ops send script into a page's main world, where a site
//! can notice it ([`OpScope::sending_main_world`]), right before each such send: a `MainWorld`
//! gateway's `send_effect`, Neo's own script that gateway sends before its recheck (the evaluate
//! guard's evaluator, a worker's global lookup), each of the run's context scripts and bindings
//! a write's admission adds to its tab, a binding's cleanup when `disposable.dispose` removes
//! it, and a `javascript:` URL a `goto` sends. The op's static capabilities would miss the last
//! three: a `goto` declares none, yet it carries `context.exposeBinding`'s stub into a new tab.
//!
//! The scope also owns the op's CDP object group: every remote object the op asks for (an
//! iframe it hops through) lives in it, and dropping the scope releases it, whether the op
//! returned or the host dropped its future.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use browseros_core::pages::{PageInfo, PageSession};
use browseros_core::{
    BrowserSession, BrowserView, CoreError, PageAdmission, PageId, ProtocolSession, SessionId,
    TabId, TargetId,
};
use futures_util::future::{self, Either};
use neo_trace::Effect;
use serde_json::Value;
use tokio::time::{self, Instant};

use crate::call_log::CallLog;
use crate::events::{EventFence, RefusedTabs};
use crate::object_group::ObjectGroup;
use crate::op::Op;
use crate::op_spec::{Capability, OpSpec};
use crate::page::{RemovalFences, TabFence};
use crate::playwright_error::{self, TARGET_CRASH_MESSAGE};
use crate::target::CallHeader;
use crate::target_crashes::{TargetCrashes, TargetTicket};
use crate::url_scheme::RefusedPage;
use crate::{ErrorCode, OpEnv, PlaywrightError, ReadPath, RunState, WritePath};

pub(crate) use sent::Sent;

/// Which person-only page kinds an operation may still proceed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefusedAllowance {
    /// Refuses both `file:` and cockpit/new-tab documents.
    None,
    /// Allows departing a cockpit/new-tab document (main-frame non-`javascript:` `page.goto`).
    CockpitOnly,
    /// Allows closing either a `file:` or cockpit/new-tab tab (`page.close`).
    All,
}

impl RefusedAllowance {
    const fn allows(self, kind: RefusedPage) -> bool {
        match (self, kind) {
            (Self::All, _) | (Self::CockpitOnly, RefusedPage::Cockpit) => true,
            (Self::None, _) | (Self::CockpitOnly, RefusedPage::File) => false,
        }
    }
}

/// One operation in flight. Lives for one `Playwright::invoke`; every method takes `&self`,
/// so a leaf can log and read its deadline while it holds a [`Sent`].
pub(crate) struct OpScope<'env> {
    /// The host's side of this op. Private: leaves reach `mark_sent` only via `send_effect`.
    env: &'env dyn OpEnv,
    /// What the op is: its effect decides whether it may mark itself sent, and its
    /// capabilities which gateways it may pass.
    spec: OpSpec,
    /// The method the script called (`page.click`); every message starts with it.
    api: String,
    /// Captured once from the trusted call header, never from a request or world cache.
    conformance: bool,
    /// The header's covered-click B stamp: nothing chose this op's timeout ([`CallHeader`]).
    timeout_built_in: bool,
    started: Instant,
    /// Playwright's timeout for this op. `None` is `timeout: 0`: the op waits until the host
    /// drops it at the run's deadline.
    timeout: Option<Duration>,
    /// A std mutex: lines are pushed between awaits, never across one.
    log: Arc<Mutex<CallLog>>,
    /// The page this op acts on, admitted once.
    page: OnceLock<AdmittedPage>,
    objects: ObjectGroup,
    /// Facade-owned facts survive runs. Each observation still captures its own native target.
    crashes: Option<CrashTracking<'env>>,
    /// Live person-only tab URLs observed by the watcher; consulted on `recheck` / `send_effect`.
    refused_tabs: Option<&'env RefusedTabs>,
    /// Which person-only page kinds this op may still proceed on.
    refused_allowance: RefusedAllowance,
    /// The facade's init-script removals in flight, by tab: [`OpScope::admit`] waits out its
    /// tab's, and every script this op registers fences its tab when it is removed.
    removals: Option<&'env Arc<RemovalFences>>,
    renderer: OnceLock<RendererAdmission>,
    /// Ordering may be skipped only for a remembered refusal before this scope sent anything.
    /// The host remains delivery's authority; these facts only control the listener fence.
    crash_refused: AtomicBool,
    sent: AtomicBool,
    /// Set by the one handler that takes the event wait inside itself, once that wait returned
    /// (`snapshot_op.rs`, `order_events_inside`): `Playwright::invoke` then skips the generic
    /// wait after the handler, so the op is held once. A handler that fails before it leaves this
    /// unset, and the generic rule applies.
    ordered_inside: AtomicBool,
    /// Set once the op passed its `MainWorld` gateway: every effect it sends from then on is
    /// the gateway's main-world script, so `send_effect` reports it to the host.
    main_world: AtomicBool,
}

#[derive(Clone, Copy)]
struct CrashTracking<'a> {
    crashes: &'a TargetCrashes,
    browser: &'a BrowserSession,
}

/// The session that may report a crash against this operation's native-target ticket.
/// A child OOPIF uses another session; its error must never poison this parent admission.
struct RendererAdmission {
    ticket: TargetTicket,
    session: SessionId,
}

/// One request's crash authority, captured before dispatch and held until its reply. Long
/// operations renew between requests; replies already in flight retain their old document.
pub(crate) struct ProtocolRequest<'a> {
    tracking: Option<CrashTracking<'a>>,
    ticket: Option<TargetTicket>,
}

impl ProtocolRequest<'_> {
    pub(crate) fn record(&self, error: &CoreError) {
        if ErrorCode::from_core(error) == ErrorCode::TargetCrashed
            && let (Some(tracking), Some(ticket)) = (self.tracking, &self.ticket)
        {
            tracking.crashes.reply_after_events(
                ticket,
                tracking.browser.connection().connection_epoch(),
                EventFence(tracking.browser.cdp_events_broadcast()),
            );
        }
    }
}

/// Core owns policy and calls this hook with fresh facts before and after attachment. The
/// side channel distinguishes our refusal from a Core failure without widening `CoreError`.
struct CrashAdmission<'a> {
    tracking: Option<CrashTracking<'a>>,
    ticket: Mutex<Option<TargetTicket>>,
    refused: AtomicBool,
}

impl PageAdmission for CrashAdmission<'_> {
    fn admit(&self, fresh: &PageInfo) -> Result<(), CoreError> {
        if let Some(tracking) = self.tracking {
            let ticket = tracking.crashes.ticket(
                &fresh.target_id,
                tracking.browser.connection().connection_epoch(),
            );
            if tracking.crashes.refuses(&ticket) {
                self.refused.store(true, Ordering::Relaxed);
                return Err(CoreError::Message(TARGET_CRASH_MESSAGE.to_owned()));
            }
            *self.ticket.lock().unwrap_or_else(PoisonError::into_inner) = Some(ticket);
        }
        Ok(())
    }
}

/// A page admitted for one op through the run's view: the profile and window scope check ran
/// once, and the op's calls go to this session.
#[derive(Debug)]
pub(crate) struct AdmittedPage {
    pub(crate) tab: TabId,
    /// Core cache identity: private to this admission and never serialized.
    pub(crate) core_page: PageId,
    pub(crate) session: PageSession,
}

/// The op's own wait ended: its Playwright timeout passed, or the script aborted it through
/// `signal`. The leaf turns it into its timed-out code with [`OpScope::timed_out`], which
/// reports an abort instead when there was one, so every leaf's timeout path is its abort path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Expired;

impl<'env> OpScope<'env> {
    /// Opens the scope for `op` with the header the prelude sent. Its clock starts now.
    pub(crate) fn new(env: &'env dyn OpEnv, op: Op, call: CallHeader) -> Self {
        Self::of_spec(env, op.spec(), call)
    }

    /// Opens a scope for an operation that is not in the script-facing op table: a host's own
    /// call into the crate, such as the private entry (`private_entry/entry_op.rs`), which no
    /// script may reach. It is policed exactly as a table op with the same spec.
    pub(crate) fn of_spec(env: &'env dyn OpEnv, spec: OpSpec, call: CallHeader) -> Self {
        Self {
            env,
            spec,
            api: call.api.unwrap_or_else(|| spec.name.to_owned()),
            conformance: call.conformance,
            timeout_built_in: call.timeout_built_in,
            started: Instant::now(),
            timeout: call
                .timeout_ms
                .filter(|millis| *millis > 0)
                .map(Duration::from_millis),
            log: Arc::default(),
            page: OnceLock::new(),
            objects: ObjectGroup::new(),
            crashes: None,
            refused_tabs: None,
            refused_allowance: RefusedAllowance::None,
            removals: None,
            renderer: OnceLock::new(),
            crash_refused: AtomicBool::new(false),
            sent: AtomicBool::new(false),
            ordered_inside: AtomicBool::new(false),
            main_world: AtomicBool::new(false),
        }
    }

    /// Binds foreground operations, including host entry points, to facade-lifetime facts.
    pub(crate) fn tracking(
        mut self,
        crashes: &'env TargetCrashes,
        browser: &'env BrowserSession,
        removals: &'env Arc<RemovalFences>,
    ) -> Self {
        self.crashes = Some(CrashTracking { crashes, browser });
        self.removals = Some(removals);
        self
    }

    /// Binds live person-only page refusal checks for this op's recheck and send boundary.
    pub(crate) fn refusing_tabs(
        mut self,
        refused_tabs: &'env RefusedTabs,
        allowance: RefusedAllowance,
    ) -> Self {
        self.refused_tabs = Some(refused_tabs);
        self.refused_allowance = allowance;
        self
    }

    /// Batch observations need independent admission tickets. They share the operation's
    /// policy, deadline and log, but an error from one tab cannot stamp another tab's ticket.
    pub(crate) fn observation(&self) -> Self {
        let mut scope = Self::of_spec(self.env, self.spec, CallHeader::default());
        scope.api.clone_from(&self.api);
        scope.started = self.started;
        scope.timeout = self.timeout;
        scope.conformance = self.conformance;
        scope.crashes = self.crashes;
        scope.refused_tabs = self.refused_tabs;
        scope.refused_allowance = self.refused_allowance;
        scope.removals = self.removals;
        scope.log = Arc::clone(&self.log);
        scope
    }

    /// The object group for remote objects this op asks `session` for. Naming it registers
    /// the session, so the group is released there when the op ends.
    pub(crate) fn object_group(&self, session: &ProtocolSession) -> &str {
        self.objects.on(session)
    }

    /// Releases the op's remote objects now, keeping its group for later ones
    /// ([`ObjectGroup::release_now`]). Only for a leaf whose tries share no remote object.
    pub(crate) async fn release_objects(&self) {
        self.objects.release_now().await;
    }

    /// The op's Playwright timeout; `None` waits until the host drops the op.
    pub(crate) fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// Whether every probe diagnostic in this operation must preserve upstream bytes.
    pub(crate) fn conformance(&self) -> bool {
        self.conformance
    }

    /// Conformance clicks must preserve upstream's exact protocol sequence and timing.
    pub(crate) fn draws_cursor(&self) -> bool {
        !self.conformance() && self.env.draws_cursor()
    }

    pub(crate) fn overlay_session(&self) -> Option<&ProtocolSession> {
        self.env.overlay_session()
    }

    /// Whether nobody chose this op's timeout: only Neo's own prelude found none on the call,
    /// the page or the context ([`CallHeader`]'s stamp). Covered-click B stops early only then.
    pub(crate) fn timeout_built_in(&self) -> bool {
        self.timeout_built_in
    }

    /// The tab this op admitted, once it has.
    pub(crate) fn admitted_tab(&self) -> Option<TabId> {
        self.page.get().map(|admitted| admitted.tab)
    }

    /// The page target the op admitted, once it did: the tab it acted on.
    pub(crate) fn admitted_target(&self) -> Option<TargetId> {
        self.page
            .get()
            .map(|admitted| admitted.session.target_id.clone())
    }

    /// The run's admitted view, for what core does on the run's behalf: listing, opening and
    /// closing tabs, captures. A page this op acts on is still admitted once with
    /// [`OpScope::admit`], and a write through the view still follows [`OpScope::send_effect`].
    pub(crate) fn view(&self) -> &BrowserView {
        self.env.view()
    }

    /// Bind an input or script endpoint to the current run's native capabilities.
    /// Frame caches and recovered workers may outlive that run, so only the owned
    /// handle (and any releases it owes) carries the operation's popup policy.
    #[must_use]
    pub(crate) fn agent_session(&self, session: ProtocolSession) -> ProtocolSession {
        session.with_agent_popup_policy(self.view().native())
    }

    /// This run's Playwright state, which the host drops with the run.
    pub(crate) fn run_state(&self) -> &Arc<RunState> {
        self.env.run_state()
    }

    /// Whether `tab` is one this run may not see (`OpEnv::hides_tab`). Ask after
    /// [`OpScope::tabs_settled`] for any tab a listing or an event named.
    pub(crate) fn hides_tab(&self, tab: TabId) -> bool {
        self.env.hides_tab(tab)
    }

    /// Waits until the host's answer for the tabs in `listed` (a fresh listing a script is about
    /// to be shown; empty for an event) is settled (`OpEnv::tabs_settled`).
    pub(crate) async fn tabs_settled(&self, listed: &[PageInfo]) {
        let listed: Vec<(TabId, &str)> = listed
            .iter()
            .map(|page| (page.tab_id, page.url.as_str()))
            .collect();
        self.env.tabs_settled(&listed).await;
    }

    /// This op opened `tab`, which the browser just named (`OpEnv::opened_tab`).
    pub(crate) fn opened_tab(&self, tab: TabId) {
        self.env.opened_tab(tab);
    }

    /// The browser announced `popup` as opened by `opener` (`OpEnv::popup_opened`).
    pub(crate) fn popup_opened(&self, popup: TabId, opener: TabId) {
        self.env.popup_opened(popup, opener);
    }

    /// The browser's startup mode, supplied by the host for this operation.
    pub(crate) fn hosted_mode(&self) -> bool {
        self.env.hosted_mode()
    }

    /// Checks the live read policy before a gateway stats or reads a script-supplied path.
    /// Only legacy standalone hosts may omit the policy; SDK constructors require one.
    pub(crate) async fn read_path(&self, path: &Path) -> Result<ReadPath, PlaywrightError> {
        match self.env.file_access() {
            Some(access) => access
                .read(path)
                .await
                .map_err(|error| self.fail(ErrorCode::InvalidInput, &error.to_string())),
            None => Ok(ReadPath::unchecked(path).await),
        }
    }

    /// Checks protected destinations before delivery is marked or parent folders are made.
    pub(crate) async fn write_path(&self, path: &Path) -> Result<WritePath, PlaywrightError> {
        match self.env.file_access() {
            Some(access) => access
                .write(path)
                .await
                .map_err(|error| self.fail(ErrorCode::InvalidInput, &error.to_string())),
            None => Ok(WritePath::unchecked(path)),
        }
    }

    /// Carries delivered-close evidence to the host before the operation returns its value.
    pub(crate) fn report_close(&self, tab: TabId, target: &TargetId, seq: u64) {
        self.run_state().frames.forget(tab);
        self.env.report_close(tab, target, seq);
    }

    /// Carries a page event's possible URL change to hosts that keep synchronous page facts.
    pub(crate) fn report_navigation(&self, tab: TabId) {
        self.env.report_navigation(tab);
    }

    /// Waits out the tab's init-script removals ([`OpScope::removals_settled`]), then resolves a
    /// native tab in core's cache, listing once only on a miss, and performs the existing view
    /// admission. Core's id lives only in this operation's admitted handle.
    pub(crate) async fn admit(
        &self,
        browser: &BrowserSession,
        tab: TabId,
    ) -> Result<&AdmittedPage, PlaywrightError> {
        if self.page.get().is_none() {
            self.removals_settled(tab).await?;
        }
        self.admit_past_removals(browser, tab).await
    }

    /// [`OpScope::admit`] without waiting out the tab's init-script removals, for the answer to a
    /// JavaScript dialog alone. An open dialog blocks its renderer, so a removal sent to that tab
    /// answers only after the dialog is answered: an answer that waited for the removal would
    /// wait out its own deadline (or the 60 s CDP timeout), holding the dialog open. The answer
    /// runs nothing in the main world and loads no document itself; the removal already queued in
    /// the renderer runs before any document the resumed page then navigates to (inferred from
    /// Chromium's task order, not measured).
    pub(crate) async fn admit_past_removals(
        &self,
        browser: &BrowserSession,
        tab: TabId,
    ) -> Result<&AdmittedPage, PlaywrightError> {
        if self.page.get().is_none() {
            let admitted = self
                .observe_page(browser, tab)
                .await?
                .ok_or_else(|| self.fail(ErrorCode::TargetClosed, "the tab was closed"))?;
            // A write may load a document, so the run's context init scripts reach the tab
            // first (page/init_script.rs). A read loads none and adds nothing.
            if self.spec.effect == Effect::Write {
                self.run_state()
                    .init_scripts
                    .add_context_scripts(self, browser, &admitted)
                    .await?;
            }
            let _ = self.page.set(admitted);
        }
        match self.page.get() {
            Some(admitted) if admitted.tab == tab => {
                // Navigation and frame-tree reads admit directly, without OpPage. Report at
                // this common boundary so every payload names its actual source binding.
                self.env.report_target(tab, &admitted.session.target_id);
                Ok(admitted)
            }
            _ => Err(self.fail(ErrorCode::Internal, "one operation acts on one tab")),
        }
    }

    /// Waits until no init-script or binding removal is in flight on `tab` ([`RemovalFences`]),
    /// within the op's timeout and the script's abort, with no timer of its own. The run that
    /// registered them answered without waiting for them, so this wait, by the next op on that
    /// tab alone, is what keeps a later run from loading an earlier run's init script or calling
    /// its binding: without it, a run started right after the reply could do either. A busy
    /// renderer that holds the removal would hold this op's own commands too.
    ///
    /// Only here, at the single-tab admission. The event pump's batch observations
    /// (`observe_page`, a chooser's adoption) never wait: a pump held on one tab's fence would
    /// hold every other tab's events, and they load no document and run nothing in the main
    /// world. Nor does [`OpScope::admit_target`], whose ops the browser carries out alone, nor a
    /// dialog's answer ([`OpScope::admit_past_removals`]), which a held removal may be waiting on.
    ///
    /// Only an op that could meet the leftover waits: a write, which may load a document, or an
    /// op that runs script in the main world. A read that does neither, a listener's subscription
    /// above all, goes on: a `dialog` listener held here while the page opens a dialog would leave
    /// Neo to dismiss it as unheard, and the removal it waits for may be the one that dialog holds.
    async fn removals_settled(&self, tab: TabId) -> Result<(), PlaywrightError> {
        if self.spec.effect != Effect::Write && !self.spec.uses(Capability::MainWorld) {
            return Ok(());
        }
        let Some(fences) = self.removals.filter(|fences| fences.holds(tab)) else {
            return Ok(());
        };
        if self.within(fences.settled(tab)).await.is_ok() {
            return Ok(());
        }
        self.log("waiting for the tab to finish removing an earlier run's init scripts".to_owned());
        Err(self.timed_out(ErrorCode::WaitTimeout))
    }

    /// Where a script this op registers on `admitted`'s tab fences the tab once it is removed
    /// (`page/init_script.rs`). `None` for a scope without the facade's facts, a unit test's.
    pub(crate) fn removal_fence(&self, admitted: &AdmittedPage) -> Option<TabFence> {
        self.removals
            .map(|fences| TabFence::new(fences, admitted.tab, admitted.session.target_id.clone()))
    }

    /// View admission for one record in a batch read. Unlike `admit`, this does not select
    /// the operation's action target or report a single payload source to the host: an event
    /// pump can observe several tabs. Writes still need the separate single-tab admission.
    pub(crate) async fn observe_page(
        &self,
        browser: &BrowserSession,
        tab: TabId,
    ) -> Result<Option<AdmittedPage>, PlaywrightError> {
        let Some(info) = self.known_tab(browser, tab).await? else {
            return Ok(None);
        };
        self.check_cached_crash(&info)?;
        let admission = CrashAdmission {
            tracking: self.crashes,
            ticket: Mutex::default(),
            refused: AtomicBool::new(false),
        };
        let session = self
            .view()
            .page_session_admitted(info.page_id.clone(), &admission)
            .await
            .map_err(|error| {
                if admission.refused.load(Ordering::Relaxed) {
                    self.cached_crash()
                } else {
                    self.core_error(&error)
                }
            })?;
        if let Some(ticket) = admission
            .ticket
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
        {
            let _ = self.renderer.set(RendererAdmission {
                ticket,
                session: session.session_id.clone(),
            });
        }
        // Raw SDK calls bypass core's operation leases. Recover an interrupted earlier
        // resize here, before any page read can observe its rejected metrics. This path
        // takes no lease when the viewport is already applied and leaves dialogs usable.
        self.view()
            .repair_viewport(&info.page_id, &session)
            .await
            .map_err(|error| self.core_error(&error))?;
        self.run_state()
            .events
            .remember_page(&session.target_id, tab);
        Ok(Some(AdmittedPage {
            tab,
            core_page: info.page_id,
            session,
        }))
    }

    /// Admits `tab` for an op the browser carries out on the tab itself, never asking its page:
    /// closing it, naming its opener. The view decides as it does for [`OpScope::admit`]'s page
    /// session, minus the attach: a bound view checks profile and window scope on the browser's
    /// fresh tab facts, and an unbound one (every Neo run's) takes core's entry, as
    /// `PageManager::get_session` does. The host learns the target as it does there. Nothing
    /// attaches, enables a domain, repairs a viewport or adds the run's context scripts, because
    /// each of those waits on the page's renderer: while a committed page's navigation is in
    /// flight, Chromium answers no page command from any session until it commits or fails
    /// (measured on BrowserOS; the class #3317 met for reads), so an attach would hold such an
    /// op to the CDP request timeout. Returns the tab's page target as the view knows it; unlike
    /// `admit`, nothing is kept, since these ops send nothing to the page afterwards.
    pub(crate) async fn admit_target(
        &self,
        browser: &BrowserSession,
        tab: TabId,
    ) -> Result<TargetId, PlaywrightError> {
        let core = |error: CoreError| self.core_error(&error);
        let info = self
            .known_tab(browser, tab)
            .await?
            .ok_or_else(|| self.fail(ErrorCode::TargetClosed, "the tab was closed"))?;
        let bound = self
            .view()
            .scope()
            .map_err(|error| core(error.into()))?
            .is_some();
        let info = if bound {
            self.view().page(info.page_id).await.map_err(core)?
        } else {
            info
        };
        self.run_state().events.remember_page(&info.target_id, tab);
        self.env.report_target(tab, &info.target_id);
        Ok(info.target_id)
    }

    /// Core's cached entry for a native tab, listing the browser's tabs once on a miss: a tab
    /// opened outside this process (by the owner, or before a restart) is unknown until then.
    async fn known_tab(
        &self,
        browser: &BrowserSession,
        tab: TabId,
    ) -> Result<Option<PageInfo>, PlaywrightError> {
        if let Some(info) = browser.pages.get_info_by_tab(tab).await {
            return Ok(Some(info));
        }
        self.view()
            .resolve_tab_ids(&[tab])
            .await
            .map_err(|error| self.core_error(&error))?;
        Ok(browser.pages.get_info_by_tab(tab).await)
    }

    /// The gateway check: refuses, as `neo / internal` with nothing sent, an op whose spec does
    /// not declare `capability`. Each capability's gateway calls it before anything else. A
    /// host holds and polices ops by their declarations, so an op routed to a gateway without
    /// its declaration would otherwise be served unpoliced; here it fails on first use instead.
    ///
    /// Passing the `MainWorld` gateway arms the op's main-world report, which its next
    /// `send_effect` makes. Not here: the gateway runs before the op's input is checked, its
    /// page admitted and its element found, and a script that never went out (a refused script,
    /// a closed tab, an element that never appeared, the owner's takeover) ran nowhere.
    pub(crate) fn require(&self, capability: Capability) -> Result<(), PlaywrightError> {
        if self.spec.uses(capability) {
            if capability == Capability::MainWorld {
                self.main_world.store(true, Ordering::Relaxed);
            }
            Ok(())
        } else {
            Err(self.fail(
                ErrorCode::Internal,
                &format!(
                    "the op reached Capability::{capability:?}, which its OpSpec does not declare"
                ),
            ))
        }
    }

    pub(crate) async fn prepare_close(
        &self,
        target: &TargetId,
        unload: Option<&SessionId>,
    ) -> Result<bool, PlaywrightError> {
        self.env
            .prepare_close(target, unload)
            .await
            .map_err(PlaywrightError::from)
    }

    /// Re-runs the host's attempt-stage policies on the op's tab without marking the op sent:
    /// for a write's preparation that changes no document the page has now, a context init
    /// script added at the op's admission. The op's own effect still goes through
    /// [`OpScope::send_effect`].
    pub(crate) fn recheck(&self) -> Result<(), PlaywrightError> {
        self.env.recheck().map_err(PlaywrightError::from)?;
        self.check_renderer()
    }

    /// Host policy goes first; a known crash or person-only page then refuses renderer work
    /// before `mark_sent`.
    pub(crate) fn check_renderer(&self) -> Result<(), PlaywrightError> {
        if let (Some(tracking), Some(renderer)) = (self.crashes, self.renderer.get())
            && tracking.crashes.refuses(&renderer.ticket)
        {
            return Err(self.cached_crash());
        }
        if let (Some(refused_tabs), Some(admitted)) = (self.refused_tabs, self.page.get())
            && let Some(kind) = refused_tabs
                .of_target(&admitted.session.target_id)
                .or_else(|| refused_tabs.of_tab(admitted.tab))
            && !self.refused_allowance.allows(kind)
        {
            return Err(self.refused_page(kind));
        }
        Ok(())
    }

    /// Refusal for an op whose tab is showing (or moved onto) a `file:` or cockpit document.
    pub(crate) fn refused_page(&self, kind: RefusedPage) -> PlaywrightError {
        self.fail(
            ErrorCode::InvalidInput,
            &kind.refusal_message("Neo does not act on this tab"),
        )
    }

    fn cached_crash(&self) -> PlaywrightError {
        self.crash_refused.store(true, Ordering::Relaxed);
        self.fail(ErrorCode::TargetCrashed, TARGET_CRASH_MESSAGE)
    }

    /// Refuses only remembered native-target crashes, without refreshing browser facts.
    pub(crate) fn check_cached_crash(&self, info: &PageInfo) -> Result<(), PlaywrightError> {
        // Native tab refresh can stop answering after a crash. An unbound run can refuse
        // its visible cached target before that await. Bound or invalid captures still go
        // through Core first, so profile, window and epoch authority keeps its precedence.
        // Core's admission hook remains responsible for replacement races and checks
        // healthy targets again on both sides of attachment.
        // Verified fresh-document recovery clears this same registry. Until that proof or
        // a reconciled replacement target arrives, the cached target stays conservative.
        if let Some(tracking) = self.crashes
            && tracking.crashes.is_crashed(&info.target_id)
            && !self.hides_tab(info.tab_id)
            && matches!(self.view().scope(), Ok(None))
        {
            return Err(self.cached_crash());
        }
        Ok(())
    }

    /// An initial crash reply can follow events produced by sent work. Only a refusal that
    /// sent nothing has no such events to order before its reply.
    pub(crate) fn refused_crash_before_sending(&self) -> bool {
        self.crash_refused.load(Ordering::Relaxed) && !self.sent.load(Ordering::Relaxed)
    }

    /// The handler took the event wait inside itself, and it returned (`snapshot_op.rs`,
    /// `order_events_inside`, its only caller): the generic wait after the handler is skipped.
    pub(crate) fn mark_ordered_inside(&self) {
        self.ordered_inside.store(true, Ordering::Relaxed);
    }

    /// Whether the handler already took the event wait ([`OpScope::mark_ordered_inside`]).
    pub(crate) fn ordered_inside(&self) -> bool {
        self.ordered_inside.load(Ordering::Relaxed)
    }

    /// Tells the host this op is about to send script into a page's main world
    /// (`OpEnv::main_world`). Call it right before the send, once whatever guards the send
    /// passed (its recheck, a binding name's claim), so a send that never goes out reports
    /// nothing. A `MainWorld` gateway's [`OpScope::send_effect`] calls it; a send an op makes
    /// without that gateway's effect calls it itself, as a write's admission does when it adds
    /// the run's context scripts and bindings to its tab (`page/init_script.rs`): that is how a
    /// `goto` or a click that carries `context.exposeBinding`'s stub into its tab is seen,
    /// though its spec declares no `MainWorld`.
    pub(crate) fn sending_main_world(&self) {
        self.env.main_world();
    }

    /// Tells the host this op's frame-tree read is not whole (`OpEnv::frames_incomplete`).
    pub(crate) fn frames_incomplete(&self) {
        self.env.frames_incomplete();
    }

    /// Re-runs the host's attempt-stage policies, then marks the op sent, and returns the
    /// proof every effect takes. Call it right before each attempt's effect: an action that
    /// retries its input re-checks before every attempt, because the owner can take over
    /// between a missed attempt and its retry. A refusal passes through with the policy's
    /// owner and code, and nothing is marked. A main-world send runs the rules on the op's own
    /// tab only, as every other effect does, though its script can reach the tab's opener and
    /// popups.
    pub(crate) fn send_effect(&self) -> Result<Sent<'_>, PlaywrightError> {
        match self.spec.effect {
            // `OpSpec` promises hosts that a read never marks itself sent.
            Effect::Read => Err(self.fail(
                ErrorCode::Internal,
                "a read operation cannot change the page",
            )),
            Effect::Write => {
                let sent = Sent::after_recheck(self)?;
                if self.main_world.load(Ordering::Relaxed) {
                    self.sending_main_world();
                }
                Ok(sent)
            }
        }
    }

    /// Records one call-log line, as Playwright's server logs it (leading spaces nest it under
    /// the line before), and mirrors it to the trace unless it repeats the line before.
    pub(crate) fn log(&self, line: String) {
        let changed = self.lock_log().push(&line);
        // The host is called outside the lock.
        if changed {
            self.env.note(line);
        }
    }

    /// Starts the error's call log over, for the actions upstream's client runs as two calls
    /// (`_withElement`: a selector wait, then the handle's own call): once the element is found,
    /// the wait's lines belong to a call that succeeded, and the error shows the handle's
    /// alone. The trace keeps every line it was already given.
    pub(crate) fn restart_log(&self) {
        self.lock_log().clear();
    }

    /// Sleeps on Rust's clock, never the page's, so a background tab's throttled timers cannot
    /// stall a retry. `Err` once the op's timeout passes or the script aborts it, either of
    /// which may cut the sleep short.
    pub(crate) async fn sleep(&self, wait: Duration) -> Result<(), Expired> {
        let deadline = self.deadline();
        self.unless_aborted(Box::pin(async move {
            let Some(deadline) = deadline else {
                time::sleep(wait).await;
                return Ok(());
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if wait < remaining {
                time::sleep(wait).await;
                Ok(())
            } else {
                time::sleep(remaining).await;
                Err(Expired)
            }
        }))
        .await
    }

    /// Asks the host to bring `tab` forward before the op sends it input or captures it
    /// ([`OpEnv::bring_forward`]), within the op's timeout. Whatever happens, the op goes on: a
    /// tab left behind is slower, not wrong, and a timeout that passed here is the op's own
    /// timeout, which its next wait reports.
    pub(crate) async fn bring_forward(&self, tab: TabId) {
        let _whatever_happened = self.within(self.env.bring_forward(tab)).await;
    }

    /// Runs `future` until the op's timeout or the script's abort; `Err` if either comes first,
    /// dropping it.
    pub(crate) async fn within<F: Future>(&self, future: F) -> Result<F::Output, Expired> {
        let deadline = self.deadline();
        self.unless_aborted(Box::pin(async move {
            match deadline {
                Some(deadline) => time::timeout_at(deadline, future)
                    .await
                    .map_err(|_elapsed| Expired),
                None => Ok(future.await),
            }
        }))
        .await
    }

    /// `wait`'s own answer, unless the script aborts the op first. An abort already made wins
    /// at once, so a leaf that retries never starts another attempt after it. `wait` is boxed:
    /// the leaf's future stays on the heap, so racing it adds no copy of it to the future of
    /// every leaf that waits (clippy's `large_futures`).
    async fn unless_aborted<T>(
        &self,
        wait: Pin<Box<impl Future<Output = Result<T, Expired>>>>,
    ) -> Result<T, Expired> {
        if self.env.abort_reason().is_some() {
            return Err(Expired);
        }
        match future::select(self.env.aborted(), wait).await {
            Either::Left(((), _)) => Err(Expired),
            Either::Right((waited, _)) => waited,
        }
    }

    /// Playwright's timeout error for `code`, one of the table's timed-out codes:
    /// `locator.click: Timeout 5000ms exceeded.` and the call log. When the wait ended because
    /// the script aborted the op, the abort's error instead ([`OpScope::aborted_error`]).
    pub(crate) fn timed_out(&self, code: ErrorCode) -> PlaywrightError {
        if let Some(aborted) = self.aborted_error() {
            return aborted;
        }
        let millis = self.timeout.map_or(0, |timeout| timeout.as_millis());
        self.fail(code, &format!("Timeout {millis}ms exceeded."))
    }

    /// The op's answer, unless the script aborted it while it ran. Upstream's progress race
    /// rejects an aborted call even when its work would have finished, and a leaf's last steps
    /// do not all wait through this scope (for example, a snapshot's frame stitching), so an op that answered after the abort reports the abort instead. A failure
    /// stands: it is what the op met first.
    pub(crate) fn settle(
        &self,
        answered: Result<Value, PlaywrightError>,
    ) -> Result<Value, PlaywrightError> {
        match answered {
            Ok(value) => self.aborted_error().map_or(Ok(value), Err),
            Err(error) => Err(error),
        }
    }

    /// Upstream's abort of an op (`Progress.abort` and the client's `AbortError`): the call log
    /// gains `operation was aborted: <reason>`, and the error reads `<api>: <reason>` with it.
    /// `None` while the script has not aborted the op. A leaf with a timeout message of its own
    /// asks this first.
    pub(crate) fn aborted_error(&self) -> Option<PlaywrightError> {
        let reason = self.env.abort_reason()?;
        self.log(format!("operation was aborted: {reason}"));
        Some(self.fail(ErrorCode::Aborted, &reason))
    }

    /// `<api>: <message>` and the call log, as Playwright prints a failed call.
    pub(crate) fn fail(&self, code: ErrorCode, message: &str) -> PlaywrightError {
        let log = self.lock_log().render();
        PlaywrightError::new(code, format!("{}: {message}{log}", self.api))
    }

    /// `head` and the call log, for a failed `expect` matcher: Playwright prints those as
    /// `expect(locator).toBeVisible() failed` and their own lines, not as `<api>: <message>`.
    pub(crate) fn fail_matcher(&self, code: ErrorCode, head: &str) -> PlaywrightError {
        let log = self.lock_log().render();
        PlaywrightError::new(code, format!("{head}{log}"))
    }

    /// The call log's lines as recorded, for a failed matcher's `matcherResult.log`.
    pub(crate) fn log_lines(&self) -> Vec<String> {
        self.lock_log().raw_lines()
    }

    /// A core or CDP failure the leaf could not recover from, as one of the crate's codes.
    pub(crate) fn core_error(&self, error: &CoreError) -> PlaywrightError {
        let code = ErrorCode::from_core(error);
        match (code, error) {
            (ErrorCode::TargetCrashed, _) => self.fail(code, TARGET_CRASH_MESSAGE),
            (_, CoreError::Target(target)) => {
                self.fail(code, &playwright_error::format_target_error(target))
            }
            (ErrorCode::TargetClosed, _) => {
                self.fail(code, "Target page, context or browser has been closed")
            }
            _ => self.fail(code, &error.to_string()),
        }
    }

    /// Only the admitted root session can stamp this native target. The request's fresh
    /// revision is captured before any await, so a later poll follows a replacement document
    /// without letting an earlier request's delayed error poison it.
    pub(crate) fn begin_protocol(&self, source: &ProtocolSession) -> ProtocolRequest<'env> {
        let ticket = self.crashes.and_then(|tracking| {
            let renderer = self.renderer.get()?;
            (source.session_id() == Some(&renderer.session))
                .then(|| {
                    tracking.crashes.request(
                        &renderer.ticket,
                        tracking.browser.connection().connection_epoch(),
                    )
                })
                .flatten()
        });
        ProtocolRequest {
            tracking: self.crashes,
            ticket,
        }
    }

    /// Source-known helpers use the same pre-dispatch capture without changing their error
    /// type. Opaque helpers retain stateless classification rather than guessing a target.
    pub(crate) async fn protocol_request<T>(
        &self,
        source: &ProtocolSession,
        request: impl Future<Output = Result<T, CoreError>>,
    ) -> Result<T, CoreError> {
        let authority = self.begin_protocol(source);
        request.await.inspect_err(|error| authority.record(error))
    }

    pub(crate) fn protocol_error(
        &self,
        request: &ProtocolRequest<'_>,
        error: &CoreError,
    ) -> PlaywrightError {
        request.record(error);
        self.core_error(error)
    }

    /// `neo / internal`: this op's leaf is not built yet.
    pub(crate) fn not_built(&self) -> PlaywrightError {
        self.fail(ErrorCode::Internal, "not built yet")
    }

    /// When the op's timeout passes. `None` without a timeout, and for one too far away to
    /// name, which a script can ask for and must not crash the op.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.timeout
            .and_then(|timeout| self.started.checked_add(timeout))
    }

    fn lock_log(&self) -> MutexGuard<'_, CallLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Kept in its own module so that nothing outside it can build a [`Sent`]: its field is private
/// to this module, and its one constructor is visible only to `op_scope.rs`, whose only call is
/// in `OpScope::send_effect` (a unit test below checks that). The constructor itself runs
/// `recheck`, then `mark_sent`, so even a second caller could not skip either.
mod sent {
    use std::marker::PhantomData;
    use std::sync::atomic::Ordering;

    use super::OpScope;
    use crate::PlaywrightError;

    /// Proof that the host re-ran its attempt-stage policies on the op's tab and marked this op
    /// sent. Every function that dispatches input, navigates, edits an element or runs
    /// main-world script takes `&Sent`. Zero-sized; it borrows its `OpScope`, so it cannot
    /// outlive the op.
    #[derive(Debug)]
    pub(crate) struct Sent<'scope> {
        _scope: PhantomData<&'scope ()>,
    }

    impl<'scope> Sent<'scope> {
        /// `recheck`, then `mark_sent`, in the order STYLE P6 requires: a refusal returns before
        /// anything is marked.
        pub(super) fn after_recheck(scope: &'scope OpScope<'_>) -> Result<Self, PlaywrightError> {
            scope.recheck()?;
            scope.env.mark_sent();
            scope.sent.store(true, Ordering::Relaxed);
            Ok(Self {
                _scope: PhantomData,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::future::pending;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use browseros_core::{BrowserView, CdpConnection, ProtocolSession, SessionId, TabId};
    use futures_util::future::BoxFuture;
    use neo_trace::ErrorOwner;
    use serde_json::{Value, json};
    use tokio::sync::{broadcast, mpsc};
    use tokio::task;
    use tokio::time::{self, Instant};

    use super::{Expired, OpScope};
    use crate::op::Op;
    use crate::op_spec::Capability;
    use crate::target::CallHeader;
    use crate::test_env::{self, EnvCall, TestEnv};
    use crate::{Answer, ErrorCode, Refusal, TimedOut};

    fn op(name: &str) -> Result<Op, Box<dyn Error>> {
        Ok(Op::from_name(name).ok_or(format!("{name} is an op"))?)
    }

    fn header(api: Option<&str>, timeout_ms: Option<u64>) -> CallHeader {
        CallHeader {
            api: api.map(str::to_owned),
            timeout_ms,
            conformance: false,
            timeout_built_in: false,
        }
    }

    #[tokio::test]
    async fn output_policy_is_captured_from_the_common_header() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let mut call = CallHeader::default();
        let private = OpScope::new(&env, op("locator.count")?, call.clone());
        call.conformance = true;
        let upstream = OpScope::new(&env, op("locator.count")?, call);
        assert!(!private.conformance());
        assert!(upstream.conformance());
        assert!(
            !private.conformance(),
            "another operation cannot change this scope's policy"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_send_effect_rechecks_before_it_marks_the_op_sent()
    -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        let _first = scope.send_effect()?;
        let _retry = scope.send_effect()?;
        assert_eq!(
            env.calls(),
            [
                EnvCall::Recheck,
                EnvCall::MarkSent,
                EnvCall::Recheck,
                EnvCall::MarkSent
            ],
            "every attempt re-runs the policies, each time right before it is marked"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_refusal_marks_nothing_and_passes_through() -> Result<(), Box<dyn Error>> {
        let refusal = Refusal {
            owner: ErrorOwner::Host,
            code: "owner_has_control".to_owned(),
            message: "The owner is using this tab.".to_owned(),
            host_code: None,
        };
        let env = TestEnv::refusing(refusal.clone());
        let scope = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        let error = scope
            .send_effect()
            .err()
            .ok_or("a refused recheck must fail")?;
        assert_eq!(
            env.calls(),
            [EnvCall::Recheck],
            "nothing is marked sent after a refusal"
        );
        assert_eq!(
            (error.owner(), error.code(), error.message()),
            (
                ErrorOwner::Host,
                "owner_has_control",
                "The owner is using this tab."
            ),
            "the policy's owner, code and message reach the script unchanged"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_read_op_cannot_send() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.textContent")?, CallHeader::default());
        let error = scope
            .send_effect()
            .err()
            .ok_or("a read must not get a Sent")?;
        assert!(
            env.calls().is_empty(),
            "a read neither rechecks nor marks itself sent"
        );
        assert_eq!(error.error_code(), Some(ErrorCode::Internal));
        assert_eq!(
            error.message(),
            "locator.textContent: a read operation cannot change the page"
        );
        Ok(())
    }

    /// A gateway lets an op through only for the capability it declares: one declared
    /// capability does not stand in for another, and a refusal reaches nothing on the host.
    #[tokio::test]
    async fn tests_that_require_passes_only_the_declared_capability() -> Result<(), Box<dyn Error>>
    {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.setInputFiles")?, CallHeader::default());
        scope.require(Capability::HostFiles)?;
        let error = scope
            .require(Capability::MainWorld)
            .err()
            .ok_or("locator.setInputFiles declares HostFiles, not MainWorld")?;
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Neo, "internal"),
            "a missing declaration is Neo's bug: {error}"
        );
        assert!(
            error.message().starts_with("locator.setInputFiles: ")
                && error.message().contains("MainWorld"),
            "the refusal names the method and the capability: {error}"
        );
        assert!(
            env.calls().is_empty(),
            "a refused gateway rechecks, marks and notes nothing"
        );
        Ok(())
    }

    /// The `Sent` module's guarantee, checked on this file's source: the constructor is called
    /// once outside the module that defines it, and that call is in `send_effect`.
    #[test]
    fn tests_that_only_send_effect_mints_sent() {
        let source = include_str!("op_scope.rs");
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        let outside_module = code.split("mod sent {").next().unwrap_or_default();
        let call = concat!("Sent::", "after_recheck(");
        assert_eq!(
            outside_module.matches(call).count(),
            1,
            "one call site mints Sent"
        );
        let send_effect = outside_module
            .split("fn send_effect(")
            .nth(1)
            .and_then(|body| body.split("\n    pub(crate) fn ").next())
            .unwrap_or_default();
        assert!(
            send_effect.contains(call),
            "the one call site is send_effect"
        );
        assert!(
            code.contains("pub(super) fn after_recheck(") && code.contains("_scope: PhantomData<"),
            "the constructor and the field stay private to the module"
        );
    }

    #[tokio::test]
    async fn tests_that_the_log_mirrors_each_change_to_the_trace() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, header(Some("page.click"), None));
        scope.log("waiting for getByRole('button')".to_owned());
        scope.log("  element is not visible".to_owned());
        scope.log("  element is not visible".to_owned());
        assert_eq!(
            env.calls(),
            [
                EnvCall::Note("waiting for getByRole('button')".to_owned()),
                EnvCall::Note("  element is not visible".to_owned()),
            ],
            "a repeated line is kept in the log but noted once"
        );
        let error = scope.fail(ErrorCode::NotActionable, "Timeout 5000ms exceeded.");
        assert_eq!(
            error.message(),
            "page.click: Timeout 5000ms exceeded.\nCall log:\n  - waiting for getByRole('button')\n    2 × element is not visible\n"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_sleep_stops_at_the_op_timeout() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, header(None, Some(100)));
        let started = Instant::now();
        assert_eq!(scope.sleep(Duration::from_millis(30)).await, Ok(()));
        assert_eq!(scope.sleep(Duration::from_millis(500)).await, Err(Expired));
        assert_eq!(
            started.elapsed(),
            Duration::from_millis(100),
            "cut short at the timeout"
        );
        assert_eq!(
            scope.sleep(Duration::ZERO).await,
            Err(Expired),
            "and expired after it"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_no_timeout_never_expires() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, header(None, Some(0)));
        assert_eq!(
            scope.timeout(),
            None,
            "timeout: 0 is no timeout, as in Playwright"
        );
        assert_eq!(scope.sleep(Duration::from_secs(3600)).await, Ok(()));
        assert_eq!(scope.within(async { 7 }).await, Ok(7));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_within_drops_a_future_at_the_timeout() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("page.goto")?, header(None, Some(30_000)));
        let fast = scope.within(time::sleep(Duration::from_secs(1))).await;
        assert_eq!(fast, Ok(()));
        let slow = scope.within(time::sleep(Duration::from_secs(60))).await;
        assert_eq!(slow, Err(Expired));
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_timeout_reads_as_playwrights() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, header(None, Some(5000)));
        scope.log("waiting for locator('aria-ref=e7')".to_owned());
        let error = scope.timed_out(ErrorCode::NoMatch);
        assert_eq!(
            error.message(),
            "locator.click: Timeout 5000ms exceeded.\nCall log:\n  - waiting for locator('aria-ref=e7')\n",
            "the shape real Playwright printed in the eval"
        );
        assert_eq!(
            (error.owner(), error.timed_out(), error.answer()),
            (ErrorOwner::Script, TimedOut::Yes, Answer::Ambiguous)
        );
        Ok(())
    }

    /// Paused: core waits out its own attach timeout before it gives up on the page.
    #[tokio::test(start_paused = true)]
    async fn tests_that_admitting_a_page_without_a_browser_names_the_cause()
    -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        let error = scope
            .admit(&test_env::offline_session(), TabId(7))
            .await
            .err()
            .ok_or("no browser, no page")?;
        assert_eq!(
            error.error_code(),
            Some(ErrorCode::BrowserDisconnected),
            "an unreachable browser is Neo's, not the script's"
        );
        assert_eq!(error.message(), "locator.click: CDP not connected");
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_a_handler_that_is_not_built_says_so() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(
            &env,
            op("locator.click")?,
            header(Some("frame.click"), None),
        );
        let error = scope.not_built();
        assert_eq!(
            error.message(),
            "frame.click: not built yet",
            "messages start with the method the script called"
        );
        assert_eq!((error.owner(), error.code()), (ErrorOwner::Neo, "internal"));
        Ok(())
    }

    /// Records every CDP send and answers each with `{}`.
    #[derive(Default)]
    struct Recording {
        sent: Mutex<Vec<(String, Value, Option<SessionId>)>>,
        targeted: TargetedEvents,
    }

    impl CdpConnection for Recording {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            self.sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((method.to_owned(), params, session.cloned()));
            Box::pin(async { Ok(json!({})) })
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            if expected_epoch != self.connection_epoch() {
                return Box::pin(async {
                    Err(CdpError::Transport("fixture epoch changed".into()))
                });
            }
            self.send(method, params, session)
        }

        fn send_raw_json<'a>(
            &'a self,
            _method: &'a str,
            _params_json: &'a str,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async { Ok("{}".to_owned()) })
        }

        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            broadcast::channel(1).1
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

    #[tokio::test]
    async fn tests_that_dropping_the_scope_releases_its_object_group_on_every_session()
    -> Result<(), Box<dyn Error>> {
        let recording = Arc::new(Recording::default());
        let connection: Arc<dyn CdpConnection> = Arc::clone(&recording) as Arc<dyn CdpConnection>;
        let first = ProtocolSession::for_session(Arc::clone(&connection), SessionId::from("A"));
        let second = ProtocolSession::for_session(connection, SessionId::from("B"));
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        let group = scope.object_group(&first).to_owned();
        assert_eq!(scope.object_group(&first), group, "one group per op");
        assert_eq!(scope.object_group(&second), group);
        let other = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        assert_ne!(
            other.object_group(&first),
            group,
            "another op's release must not free this op's objects"
        );
        drop(other);
        drop(scope);
        for _ in 0..10 {
            task::yield_now().await;
        }
        let released: Vec<(String, Option<SessionId>)> = recording
            .sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(method, params, _)| {
                method == "Runtime.releaseObjectGroup" && params["objectGroup"] == group.as_str()
            })
            .map(|(_, params, session)| (params["objectGroup"].to_string(), session.clone()))
            .collect();
        assert_eq!(
            released
                .iter()
                .map(|(_, session)| session.clone())
                .collect::<Vec<_>>(),
            [Some(SessionId::from("A")), Some(SessionId::from("B"))],
            "released once on each session that holds one of the op's objects"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_releasing_the_objects_frees_the_group_now_and_keeps_it()
    -> Result<(), Box<dyn Error>> {
        let recording = Arc::new(Recording::default());
        let connection: Arc<dyn CdpConnection> = Arc::clone(&recording) as Arc<dyn CdpConnection>;
        let session = ProtocolSession::for_session(connection, SessionId::from("A"));
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.waitForFunction")?, CallHeader::default());
        let group = scope.object_group(&session).to_owned();
        let releases = || {
            recording
                .sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|(method, params, session)| {
                    method == "Runtime.releaseObjectGroup"
                        && params["objectGroup"] == group.as_str()
                        && *session == Some(SessionId::from("A"))
                })
                .count()
        };
        scope.release_objects().await;
        assert_eq!(releases(), 1, "released at once, before the op ends");
        assert_eq!(
            scope.object_group(&session),
            group,
            "the next try's objects join the same group"
        );
        drop(scope);
        for _ in 0..10 {
            task::yield_now().await;
        }
        assert_eq!(releases(), 2, "and the op's end releases them too");
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_tab_lists_once_and_sends_nothing() -> Result<(), Box<dyn Error>> {
        use browseros_core::testing::TestConnection;
        use browseros_core::{BrowserSession, BrowserSessionHooks};
        let connection =
            TestConnection::new([("Browser.getTabs", serde_json::json!({ "tabs": [] }))]);
        let browser = BrowserSession::new(
            Arc::clone(&connection) as Arc<dyn CdpConnection>,
            BrowserSessionHooks::default(),
        );
        let env = TestEnv::over(BrowserView::unbound(Arc::clone(&browser), None));
        let scope = OpScope::new(&env, op("locator.click")?, CallHeader::default());
        let error = scope
            .admit(&browser, TabId(999))
            .await
            .err()
            .ok_or("unknown tab must fail")?;
        assert_eq!(error.error_code(), Some(ErrorCode::TargetClosed));
        assert_eq!(connection.calls()?.len(), 1, "one listing on a cache miss");
        assert!(
            !env.calls().contains(&EnvCall::MarkSent),
            "no input before admission"
        );
        Ok(())
    }

    /// Upstream's `Progress.abort`: the wait in flight ends, and the op's timeout path reports
    /// the abort, with the reason and an `operation was aborted` line under the call log.
    #[tokio::test(start_paused = true)]
    async fn tests_that_an_abort_ends_the_wait_in_flight_as_the_ops_abort()
    -> Result<(), Box<dyn Error>> {
        let host = TestEnv::new();
        let scope = OpScope::new(&host, op("locator.click")?, header(None, None));
        scope.log("waiting for locator('button')".to_owned());
        let (waited, ()) = tokio::join!(scope.within(pending::<()>()), async {
            time::sleep(Duration::from_millis(500)).await;
            host.abort("foo bar");
        });
        assert_eq!(waited, Err(Expired), "an op with no timeout still ends");
        let error = scope.timed_out(ErrorCode::NotActionable);
        assert_eq!(error.error_code(), Some(ErrorCode::Aborted));
        assert_eq!(
            (error.owner(), error.timed_out(), error.answer()),
            (ErrorOwner::Script, TimedOut::No, Answer::Ambiguous),
            "the script chose to stop it, and input it sent may have landed"
        );
        assert_eq!(
            error.message(),
            "locator.click: foo bar\nCall log:\n  - waiting for locator('button')\n  - \
             operation was aborted: foo bar\n"
        );
        Ok(())
    }

    /// An op aborted between attempts never sleeps or waits again.
    #[tokio::test(start_paused = true)]
    async fn tests_that_an_aborted_op_waits_no_more() -> Result<(), Box<dyn Error>> {
        let host = TestEnv::new();
        let scope = OpScope::new(&host, op("locator.click")?, header(None, Some(5_000)));
        host.abort("already");
        let started = Instant::now();
        assert_eq!(scope.sleep(Duration::from_secs(1)).await, Err(Expired));
        assert_eq!(scope.within(async {}).await, Err(Expired));
        assert_eq!(Instant::now(), started, "neither waited");
        Ok(())
    }

    /// An op whose last step finished after the abort reports the abort, not its value.
    #[tokio::test]
    async fn tests_that_an_answer_after_the_abort_settles_as_the_abort()
    -> Result<(), Box<dyn Error>> {
        let host = TestEnv::new();
        let scope = OpScope::new(&host, op("locator.ariaSnapshot")?, header(None, None));
        assert_eq!(scope.settle(Ok(json!("before")))?, json!("before"));
        host.abort("stop");
        let error = scope
            .settle(Ok(json!("after")))
            .err()
            .ok_or("an answer after the abort must fail")?;
        assert_eq!(error.error_code(), Some(ErrorCode::Aborted));
        assert!(error.message().starts_with("locator.ariaSnapshot: stop"));
        let failed = scope.fail(ErrorCode::NoMatch, "gone");
        let settled = scope
            .settle(Err(failed))
            .err()
            .ok_or("a failure stays a failure")?;
        assert_eq!(
            settled.error_code(),
            Some(ErrorCode::NoMatch),
            "a failure stands"
        );
        Ok(())
    }

    /// Without an abort the timeout path reads as before, and the default host never aborts.
    #[tokio::test(start_paused = true)]
    async fn tests_that_a_timeout_stays_a_timeout_without_an_abort() -> Result<(), Box<dyn Error>> {
        let env = TestEnv::new();
        let scope = OpScope::new(&env, op("locator.click")?, header(None, Some(100)));
        assert_eq!(scope.within(pending::<()>()).await, Err(Expired));
        let error = scope.timed_out(ErrorCode::NotActionable);
        assert_eq!(error.error_code(), Some(ErrorCode::NotActionable));
        assert_eq!(error.message(), "locator.click: Timeout 100ms exceeded.");
        Ok(())
    }
}
