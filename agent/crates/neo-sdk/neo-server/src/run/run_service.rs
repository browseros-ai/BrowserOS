//! The orchestration of one run.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::{self, Future};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{io, mem};

#[cfg(any(feature = "hosted-run", test))]
use browseros_core::WithheldFeatures;
use browseros_core::{BrowserView, CoreError, TabId};
use neo_http::Settings;
use neo_playwright::RunState;
use neo_telemetry::{AdmissionResult, RunFacts, RunSpan, Telemetry, TraceContext};
use neo_trace::{
    EpochMillis, RunEnded, RunId, RunOutputs, RunStarted, RunTabsScope, TaskId, TraceSink,
    TraceStore, Values,
};
use tokio::task::JoinSet;
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::memory_governor::{
    ADMISSION_RETRY_AFTER_MS, AdmissionDenial, AdmissionGrant, MemoryGovernor,
};
use super::request_ledger::{Admission, LedgerLimits, RunTicket};
use super::snapshot_tips::SnapshotTips;
use super::{HostData, RequestLedger, RunHandle, RunMeta, RunReply, RunRequest, RunStage};
#[cfg(any(feature = "hosted-run", test))]
use crate::browser::RunTarget;
use crate::browser::{
    BrowserLink, NeoTab, PageRef, RunScope, RunView, Sight, TabRegistry, TabsScope, TaskPage,
};
use crate::builtins;
use crate::config::{Defaults, MemoryConfig, ReplayBudgetConfig};
#[cfg(feature = "hosted-run")]
use crate::dispatch::FrameVersion;
use crate::dispatch::{
    Dispatcher, ErrorCode, OperationError, PageFact, PageFacts, RunCtx, RunStart, StopReason,
    telemetry_verdict,
};
use crate::host::TabHolders;
use crate::runtime::{RealmPool, Script, ScriptEnd, ScriptOutcome, run_script_with_pool};

/// Runs `run` calls. One per process, shared by every request. There is no concurrency limit
/// (design D6): every admitted run executes at once, and a waiting run costs about 0.3 MB and
/// no thread.
pub(crate) struct RunService {
    dispatcher: Arc<Dispatcher>,
    /// Fresh realms whose fixed setup was evaluated before a run asks for one.
    realms: RealmPool,
    browser: Arc<BrowserLink>,
    tabs: Arc<TabRegistry>,
    store: TraceStore,
    trace: TraceSink,
    settings: Settings,
    ledger: Arc<RequestLedger>,
    // A caller can leave before its run finishes recording the cancellation.
    executions: TaskTracker,
    /// Cancelled on SIGTERM: every run stops as `neo / shutting_down` and records its end.
    shutdown: CancellationToken,
    /// How long a run with a `requestId` outlives its last caller.
    orphan_grace: Duration,
    /// How many delta tips each task was given (`snapshot_tips.rs`).
    snapshot_tips: SnapshotTips,
    /// Neo's blank tab, left out of a run's initial pages; `None` in the Node embedding.
    blank_tab: Option<Arc<NeoTab>>,
    /// Which task held which tab before a restart of Neo's server; a run starts once the book
    /// took them back. `None` in the Node embedding, which keeps no file and never waits.
    holders: Option<Arc<TabHolders>>,
    /// The process's telemetry: each admitted run starts its `RunSpan` here, which its
    /// `RunGuard` then owns; a call refused before it became a run is counted here too.
    telemetry: Telemetry,
    /// Process-wide memory budget and admission queue (`P0-1`).
    governor: Arc<MemoryGovernor>,
    /// Makes the next run's task panic right after its start record, so tests can watch the
    /// panic boundary hold.
    #[cfg(test)]
    crash_next_run: AtomicBool,
}

/// What the run service is built from. A plain data bag.
pub(crate) struct RunServiceParts {
    /// The one door.
    pub(crate) dispatcher: Arc<Dispatcher>,
    /// The browser, for each run's view.
    pub(crate) browser: Arc<BrowserLink>,
    /// Each task's last tab, for the `page` default.
    pub(crate) tabs: Arc<TabRegistry>,
    /// The trace store: `requestId` lookups.
    pub(crate) store: TraceStore,
    /// The trace writer.
    pub(crate) trace: TraceSink,
    /// The live policy, read once when the run writes its result blobs.
    pub(crate) settings: Settings,
    /// Fires on SIGTERM.
    pub(crate) shutdown: CancellationToken,
    /// `Defaults::ORPHAN_GRACE` in the app.
    pub(crate) orphan_grace: Duration,
    /// Neo's blank tab (`NeoTab`), which the sidecar keeps; `None` in the Node embedding.
    pub(crate) blank_tab: Option<Arc<NeoTab>>,
    /// The persistent task book. Node keeps none.
    pub(crate) holders: Option<Arc<TabHolders>>,
    /// The process's one telemetry handle (`Telemetry::noop` in the hosted embedding).
    pub(crate) telemetry: Telemetry,
}

/// Result of the pre-start budget phase before a run enters the trace.
enum Prestart {
    Ready(Box<RunView>, Option<PageRef>),
    Refused(OperationError),
    Stopped(StopReason),
}

impl RunService {
    #[cfg(feature = "hosted-run")]
    pub(crate) async fn drain_executions(&self) {
        self.executions.close();
        self.executions.wait().await;
    }

    /// The other JS host uses precisely the product's initial tab listing, with the host
    /// observation that orders it against later replies.
    #[cfg(feature = "hosted-run")]
    pub(crate) async fn hosted_open_pages(&self, run: &RunCtx) -> PageFacts {
        self.open_pages(run).await
    }

    /// The frame-tree versions a hosted run's init carries (`RunInit` `frames`), of the tabs it
    /// lists, past the read rules ([`Dispatcher::listed_frame_versions`]).
    #[cfg(feature = "hosted-run")]
    pub(crate) fn frame_versions_of(&self, run: &RunCtx, pages: &[PageFact]) -> Vec<FrameVersion> {
        self.dispatcher.listed_frame_versions(run, pages)
    }

    /// The unbound tab census a host reads after a run: every tab an unbound script would see,
    /// with the task holding it now. This is the same listing and ownership `open_pages` puts in
    /// a fresh run's init (`context.pages()`), without building a realm or running a script for
    /// an internal read.
    #[cfg(any(feature = "hosted-run", test))]
    pub(crate) async fn hosted_tab_census(
        &self,
    ) -> Result<Vec<(TabId, Option<TaskId>)>, OperationError> {
        let view = self
            .browser
            .capture_view(&RunTarget::Unbound, WithheldFeatures::none())
            .await
            .ok_or_else(|| {
                OperationError::neo(
                    ErrorCode::BROWSER_UNAVAILABLE,
                    "the browser is not connected yet; retry in a few seconds",
                )
            })?;
        if let Some(holders) = &self.holders {
            holders.ready().await;
        }
        let listing = match view.view.list_pages().await {
            Ok(listing) => listing,
            Err(error) => {
                tracing::debug!(%error, "could not list the tabs for the census");
                return Ok(Vec::new());
            }
        };
        if let Some(blank_tab) = &self.blank_tab {
            let listed: Vec<(TabId, &str)> = listing
                .pages
                .iter()
                .map(|page| (page.tab_id, page.url.as_str()))
                .collect();
            blank_tab.settle(&listed).await;
        }
        self.tabs.wait_host_reserves().await;
        let scope = RunScope::decide(self.settings.tabs_scope(), None);
        let held = listing
            .pages
            .iter()
            .map(PageRef::from)
            .filter(|page| self.tabs.sight(&scope, page.tab) == Sight::Shown)
            .map(|page| (page.tab, self.tabs.owner(page.tab)))
            .collect();
        Ok(held)
    }

    /// Starts building pre-warmed realms in the background. Hosts call this when the service
    /// starts so the first request does not pay realm setup; without it every run builds its
    /// own realm inline.
    pub(crate) fn warm_realms(&self) {
        self.realms.warm();
    }

    /// The service, with the default memory policy (`observe`) and replay bounds.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(parts: RunServiceParts) -> Arc<Self> {
        Self::new_with_config(
            parts,
            MemoryConfig::default(),
            ReplayBudgetConfig::default(),
        )
    }

    /// The service with process-wide memory and replay-budget configuration.
    #[must_use]
    pub(crate) fn new_with_config(
        parts: RunServiceParts,
        memory: MemoryConfig,
        replay: ReplayBudgetConfig,
    ) -> Arc<Self> {
        let RunServiceParts {
            dispatcher,
            browser,
            tabs,
            store,
            trace,
            settings,
            shutdown,
            orphan_grace,
            blank_tab,
            holders,
            telemetry,
        } = parts;
        let realms = RealmPool::new_with_config(&memory);
        let governor = MemoryGovernor::new(memory);
        {
            let realms = realms.clone();
            let telemetry = telemetry.clone();
            let enforces = governor.budget().enforces();
            governor.on_pressure(move |transition| {
                tracing::info!(
                    from = transition.from.as_str(),
                    to = transition.to.as_str(),
                    "memory pressure state changed"
                );
                telemetry.pressure_transition(transition.from, transition.to);
                if enforces {
                    realms.set_pressure(transition.to);
                }
            });
        }
        let ledger = RequestLedger::new_with_budget(
            store.clone(),
            trace.clone(),
            LedgerLimits::default(),
            replay,
        );
        Arc::new(Self {
            executions: TaskTracker::new(),
            ledger,
            dispatcher,
            realms,
            browser,
            tabs,
            store,
            trace,
            settings,
            shutdown,
            orphan_grace,
            snapshot_tips: SnapshotTips::default(),
            blank_tab,
            holders,
            telemetry,
            governor,
            #[cfg(test)]
            crash_next_run: AtomicBool::new(false),
        })
    }

    /// The process-wide memory governor, for the sampler and host integration.
    #[must_use]
    pub(crate) fn governor(&self) -> Arc<MemoryGovernor> {
        Arc::clone(&self.governor)
    }

    /// The realm pool, for gauges and tests.
    #[must_use]
    pub(crate) fn realms(&self) -> &RealmPool {
        &self.realms
    }

    /// The request ledger, for the sampler and housekeeping prune.
    #[must_use]
    pub(crate) fn ledger(&self) -> &Arc<RequestLedger> {
        &self.ledger
    }

    /// Runs one call to its reply. Awaiting this is waiting for the run; dropping the future is
    /// leaving it, which is how the MCP layer reports that the client went away (stateless
    /// rmcp has no other cancel). The run itself lives in its own task: it is the panic
    /// boundary, and it outlives this future for a `requestId`'s orphan grace.
    pub(crate) async fn run(self: &Arc<Self>, request: RunRequest) -> Arc<RunReply> {
        self.run_as(RunId::new(), request).await
    }

    pub(crate) async fn run_as(self: &Arc<Self>, id: RunId, request: RunRequest) -> Arc<RunReply> {
        let grace = if request.meta.request_id.is_some() {
            self.orphan_grace
        } else {
            Duration::ZERO
        };
        let handle = RunHandle::new(id, grace, request.meta.access);
        let waiter = handle.waiter();
        // Read once, here: the same setting decides what this call may repeat and, if it runs,
        // which tabs it sees. A change answered later applies to the next call, never this one.
        let setting = self.settings.tabs_scope();
        let would_be = RunScope::would_be(setting, request.meta.task_id.as_ref());
        handle.set_tabs_scope(would_be);
        match self.ledger.admit(&request.meta, &handle, setting).await {
            Admission::Fresh(ticket) => {
                // No await between the claim and the spawn, so a caller that leaves now still
                // leaves a run that publishes through its ticket. The spawned task waits for a
                // memory permit before preparing or leasing any realm.
                self.executions.spawn(
                    Arc::clone(self).admit_and_execute(request, handle, ticket, setting, would_be),
                );
                waiter.reply().await
            }
            Admission::Join(first) => first.reply().await,
            Admission::Replay(reply) => reply,
            Admission::Duplicate(first) => {
                let reply = RunReply::duplicate(handle.id(), first).with_tabs_scope(would_be);
                self.record_refused(request.code, request.meta, reply)
            }
            Admission::Unavailable(error) => self.refuse_as(
                handle.id(),
                request.code,
                request.meta,
                &error,
                would_be,
                RunStage::Admission,
            ),
        }
    }

    /// A call refused before it became a run (bad arguments or `_meta`, from the MCP layer).
    pub(crate) fn refuse(
        &self,
        code: String,
        meta: RunMeta,
        error: &OperationError,
    ) -> Arc<RunReply> {
        let would_be = RunScope::would_be(self.settings.tabs_scope(), meta.task_id.as_ref());
        self.refuse_as(RunId::new(), code, meta, error, would_be, RunStage::Request)
    }

    /// Refuses a call as run `id`, recorded, saying the tabs it would have seen (`scope`).
    fn refuse_as(
        &self,
        id: RunId,
        code: String,
        meta: RunMeta,
        error: &OperationError,
        scope: RunTabsScope,
        stage: RunStage,
    ) -> Arc<RunReply> {
        let mut reply = RunReply::refused(id, error)
            .with_tabs_scope(scope)
            .with_stage(stage);
        // Busy/resource-exhausted refusals are transient: repeating later is safe, so carry
        // the same retry hint as governor admission refusals.
        if matches!(
            error.code(),
            ErrorCode::BUSY | ErrorCode::RESOURCE_EXHAUSTED
        ) && let Some(error) = &mut reply.error
        {
            error.retryable = true;
            error.retry_after_ms = Some(ADMISSION_RETRY_AFTER_MS);
        }
        self.record_refused(code, meta, reply)
    }

    /// Records a refused call as a run that ended at once, so the reply's `id` resolves in the
    /// trace. Without the request id, though: nothing ran, and a recorded request id would
    /// make the store refuse that request's retry as a duplicate for good. Its code and host
    /// data are stored all the same. Every refusal passes here, so it is where telemetry counts
    /// them, as `/v1/runs` lists them: a failed run with its error, with no span, in-flight or
    /// duration, so a Neo whose browser is down still shows the calls it turned away.
    fn record_refused(&self, code: String, meta: RunMeta, reply: RunReply) -> Arc<RunReply> {
        // This is a new refused call, never a joined/replayed reply: retain its validated
        // metadata without overlaying a retry's access on the original run's answer.
        let reply = reply.with_access(meta.access);
        let id = reply.id;
        if let Some(error) = &reply.error {
            tracing::debug!(
                run = %id,
                stage = error.stage.map(RunStage::as_str),
                code = %error.code,
                retryable = error.retryable,
                retry_after_ms = error.retry_after_ms,
                request_id = meta.request_id.as_ref().map(|id| id.as_str()),
                task_id = meta.task_id.as_ref().map(|id| id.as_str()),
                "run refused"
            );
        }
        self.trace.run_started(RunStarted {
            id,
            code,
            request_id: None,
            task_id: meta.task_id,
            host_data: meta.host_data.map(HostData::into_value),
            tabs_scope: reply.tabs_scope,
            access: reply.access,
            at: EpochMillis::now(),
        });
        let end = reply.trace_end(None);
        // A refused reply always carries its error; read it as the record gets it.
        if let Some(error) = telemetry_verdict(&end).error {
            self.telemetry.run_refused(error);
        }
        self.trace.run_ended(RunEnded {
            id,
            status: end.status,
            error: end.error,
            result: end.result,
            replay: end.replay,
            at: EpochMillis::now(),
        });
        Arc::new(reply)
    }

    /// Waits for a memory-governor permit, then runs the call. No realm is leased or built and
    /// no `RunCtx` starts while the call is queued. A caller that leaves while queued and does
    /// not return within the orphan grace gives up its place and frees its `requestId` so a
    /// retry can run cleanly.
    async fn admit_and_execute(
        self: Arc<Self>,
        request: RunRequest,
        handle: Arc<RunHandle>,
        ticket: RunTicket,
        setting: TabsScope,
        would_be: RunTabsScope,
    ) {
        let timeout = self.governor.config().queue_timeout;
        let acquired = tokio::select! {
            biased;
            result = self.governor.acquire(timeout) => result,
            () = handle.orphaned() => {
                let reply = RunReply::stopped_before_start(handle.id(), StopReason::CallerLeft)
                    .with_tabs_scope(would_be)
                    .with_stage(RunStage::Admission);
                ticket.release(self.record_refused(
                    request.code,
                    request.meta,
                    reply,
                ));
                return;
            }
        };
        let grant = match acquired {
            Ok(grant) => {
                self.telemetry.run_admitted(if grant.queued {
                    AdmissionResult::Queued
                } else {
                    AdmissionResult::Admitted
                });
                if let Some(waited) = grant.waited {
                    self.telemetry.run_queue_wait(waited);
                }
                grant
            }
            Err(denial) => {
                self.telemetry.run_admitted(denial.result());
                let reply = self.refuse_admission(
                    handle.id(),
                    request.code,
                    request.meta,
                    denial,
                    would_be,
                );
                ticket.release(Arc::clone(&reply));
                return;
            }
        };
        self.execute(request, handle, ticket, setting, grant).await;
    }

    /// A typed retryable refusal for a call that could not get a memory permit in time.
    fn refuse_admission(
        &self,
        id: RunId,
        code: String,
        meta: RunMeta,
        denial: AdmissionDenial,
        scope: RunTabsScope,
    ) -> Arc<RunReply> {
        let (error_code, message) = match denial {
            AdmissionDenial::Busy => (
                ErrorCode::BUSY,
                "Neo's run admission queue stayed full past its timeout; repeat the call after retryAfterMs",
            ),
            AdmissionDenial::ResourceExhausted => (
                ErrorCode::RESOURCE_EXHAUSTED,
                "Neo refused the run because process memory was critical; repeat the call after retryAfterMs",
            ),
        };
        let error = OperationError::neo(error_code, message);
        let mut reply = RunReply::refused(id, &error)
            .with_tabs_scope(scope)
            .with_stage(RunStage::Admission);
        if let Some(error) = &mut reply.error {
            error.retryable = true;
            error.retry_after_ms = Some(ADMISSION_RETRY_AFTER_MS);
        }
        self.record_refused(code, meta, reply)
    }

    /// The run task's body. Every return publishes through the ticket, and a panic anywhere
    /// in it unwinds through the guard (`run_ended` as a crash) and the ticket (a crashed
    /// reply for every waiter), so a caller always gets an answer; no `catch_unwind` (G16).
    async fn execute(
        self: Arc<Self>,
        request: RunRequest,
        handle: Arc<RunHandle>,
        ticket: RunTicket,
        setting: TabsScope,
        grant: AdmissionGrant,
    ) {
        // Held for the run's whole life; dropping it (normal end, refusal or panic) releases
        // the concurrency slot and wakes the head of the admission queue.
        let _permit = grant.permit;
        let RunRequest {
            #[cfg(feature = "hosted-run")]
            host,
            code,
            timeout,
            meta,
        } = request;
        // Start one budget before profile capture and task inventory so slow CDP reads cannot
        // stretch the run past `timeout` or issue writes after the deadline.
        let deadline = Instant::now() + timeout.get();
        let (view, page) = match self.prepare(deadline, &handle, &meta).await {
            Prestart::Ready(view, page) => (*view, page),
            Prestart::Refused(error) => {
                let would_be = RunScope::would_be(setting, meta.task_id.as_ref());
                ticket.release(self.refuse_as(
                    handle.id(),
                    code,
                    meta,
                    &error,
                    would_be,
                    RunStage::Prepare,
                ));
                return;
            }
            Prestart::Stopped(reason) => {
                let would_be = RunScope::would_be(setting, meta.task_id.as_ref());
                let reply =
                    RunReply::stopped_before_start(handle.id(), reason).with_tabs_scope(would_be);
                ticket.release(self.record_refused(code, meta, reply));
                return;
            }
        };
        let telemetry =
            self.start_telemetry(handle.id(), meta.task_id.as_ref(), meta.trace.as_ref());
        let (run, guard) = RunCtx::start(
            &self.dispatcher,
            RunStart {
                id: handle.id(),
                code: code.clone(),
                request_id: meta.request_id.clone(),
                task_id: meta.task_id,
                host_data: meta.host_data.map(HostData::into_value),
                view,
                deadline,
                default_page: page.clone(),
                tabs_scope: setting,
                access: meta.access,
                telemetry,
            },
        );
        #[cfg(feature = "hosted-run")]
        if let Some(host) = host {
            host.install(&run);
        }
        #[cfg(test)]
        self.crash_if_asked();
        let script = async {
            let facts = self.open_pages(&run).await;
            run_script_with_pool(
                &self.realms,
                &run,
                &self.dispatcher,
                Script {
                    code,
                    page,
                    pages: facts.pages,
                    observed: facts.observed,
                },
            )
            .await
        };
        let end = tokio::select! {
            end = script => end,
            never = self.stop_when_due(&run, &handle) => match never {},
        };
        // Ops still running end through the door as the script's (`script / not_awaited`),
        // with their page facts, and a background pull (the event pump) ends quietly; stragglers
        // past the grace are aborted and settle in their guards. Their records precede the
        // run's end.
        run.stop(StopReason::ScriptReturned);
        let mut ops = run.close_ops();
        if time::timeout(Defaults::TEARDOWN_GRACE, drain(&mut ops))
            .await
            .is_err()
        {
            ops.shutdown().await;
        }
        let end = self.prepare_outputs(&run, end).await;
        // A run's init scripts end with it. Their removals start here, before the reply, and the
        // reply waits for none of them: awaiting them held a run whose last op was on a healthy
        // tab up to the grace whenever another tab it registered on had a busy renderer, so one
        // busy tab added up to 2 s to the reply of every run that registered there. Each removal
        // fences its own tab instead, and the next op on that tab, in any run, waits for it.
        builtins::remove_init_scripts(&run);
        // The run's end record is built from its reply, so the trace and a `requestId` replay keep
        // exactly what the caller got.
        let reply = self.build_reply(&run, end).await;
        guard.finish(reply.trace_end(meta.request_id.as_ref()));
        ticket.finish(reply);
    }

    /// Captures the run's view, waits for restored task holders, and picks its default page,
    /// all under the single run deadline before the trace records `run_started`.
    async fn prepare(&self, deadline: Instant, handle: &RunHandle, meta: &RunMeta) -> Prestart {
        let view = match self
            .race_prestart(
                deadline,
                handle,
                self.browser.capture_view(&meta.target, meta.withheld),
            )
            .await
        {
            Ok(Some(view)) => view,
            Ok(None) => {
                return Prestart::Refused(OperationError::neo(
                    ErrorCode::BROWSER_UNAVAILABLE,
                    "the browser is not connected yet; retry in a few seconds",
                ));
            }
            Err(reason) => return Prestart::Stopped(reason),
        };
        // The book must hold what it held before a restart of Neo's server before a task's page
        // is chosen: otherwise the task's first run after it would open a fresh tab beside its
        // own. Bounded by the run budget and the restore's listing budget.
        if let Some(holders) = &self.holders
            && let Err(reason) = self.race_prestart(deadline, handle, holders.ready()).await
        {
            return Prestart::Stopped(reason);
        }
        let page = match self
            .race_prestart(
                deadline,
                handle,
                self.default_page_in_view(meta.task_id.as_ref(), &view.view),
            )
            .await
        {
            Ok(Ok(page)) => page,
            Ok(Err(error)) => {
                let op_error = match error {
                    CoreError::Target(target) => OperationError::neo(
                        ErrorCode::UNSUPPORTED,
                        neo_playwright::format_target_error(&target),
                    ),
                    other => OperationError::neo(ErrorCode::CDP_ERROR, other),
                };
                return Prestart::Refused(op_error);
            }
            Err(reason) => return Prestart::Stopped(reason),
        };
        if let Some(page) = &page {
            // In use from now on, so the idle-tab janitor leaves it. Starting on a tab is no act:
            // the task's page is already this tab.
            let seen = self.tabs.seen();
            if self.browser.page(page.tab).await.is_some() {
                self.tabs.touched(page, seen);
            }
        }
        Prestart::Ready(Box::new(view), page)
    }

    /// Builds the caller's final reply and settles the run's snapshot baselines and delta tips
    /// before the end record drops Playwright's per-run state.
    async fn build_reply(&self, run: &RunCtx, end: ScriptEnd) -> Arc<RunReply> {
        let mut reply = RunReply::build(run, end);
        reply.tasks = self.dispatcher.task_notes(run).await;
        // Both read the run's Playwright state, before the end record drops it. A snapshot's
        // text becomes its tab's delta baseline only now, with the reply in hand: when the run
        // ended ok and what the call returned is in what the caller gets.
        let playwright = run.slot::<RunState>();
        playwright.settle_snapshot_baselines(reply.error.is_none(), &|returned: &str| {
            reply.shows(returned)
        });
        let task = run.task_id().cloned().or_else(|| run.current_task());
        reply.tips = self.snapshot_tips.decide(
            reply.error.is_some(),
            task.as_ref(),
            &playwright.full_snapshot_repeats(),
            &self.tabs,
        );
        if let Some(error) = &reply.error {
            tracing::debug!(
                run = %run.id(),
                stage = error.stage.map(RunStage::as_str),
                code = %error.code,
                retryable = error.retryable,
                retry_after_ms = error.retry_after_ms,
                task_id = run.task_id().map(|id| id.as_str()),
                "run ended with an error"
            );
        }
        Arc::new(reply)
    }

    /// The listener needs files before it replies. A private host takes its
    /// blobs directly from the reply and leaves downloads with the browser.
    async fn prepare_outputs(&self, run: &RunCtx, end: ScriptEnd) -> ScriptEnd {
        if self.trace.metadata_only() {
            return end;
        }
        let outputs = self.store.outputs();
        builtins::keep_downloads(run, outputs).await;
        keep_blobs(run.id(), end, outputs, self.settings.trace_policy().values).await
    }

    /// The run's telemetry: in flight from now until its `RunGuard` ends it with the verdict
    /// the trace records.
    fn start_telemetry(
        &self,
        id: RunId,
        task: Option<&TaskId>,
        trace: Option<&TraceContext>,
    ) -> RunSpan {
        self.telemetry.start_run(RunFacts {
            run_id: &id,
            task_id: task.map(TaskId::as_str),
            parent: trace,
        })
    }

    /// Every tab open as the run starts, for its init (decision 25, PB input 4): Playwright's
    /// `context.pages()` is synchronous, so the prelude can list a tab only once something named
    /// it, and this names them all before the script's first op. The facts are a reply's, the
    /// realm's other entry. A listing that fails leaves the list empty, and replies then name the
    /// tabs the script touches. Raced with the run's stop, inside the race with its deadline.
    async fn open_pages(&self, run: &RunCtx) -> PageFacts {
        let listing = tokio::select! {
            biased;
            () = run.cancel_token().cancelled() => return PageFacts { pages: Vec::new(), observed: None },
            listing = run.view().list_pages() => listing,
        };
        match listing {
            Ok(listing) => {
                // Only the tabs the run may reach: never Neo's blank tab, since the prelude listens
                // on every page it names and no script sees that tab (`NeoTab`), and for a run
                // bound to its task, only its family's tabs. One the owner browsed in is handed
                // back first, so the run starts with their page.
                if let Some(blank_tab) = &self.blank_tab {
                    let listed: Vec<(TabId, &str)> = listing
                        .pages
                        .iter()
                        .map(|page| (page.tab_id, page.url.as_str()))
                        .collect();
                    blank_tab.settle(&listed).await;
                }
                self.tabs.wait_host_reserves().await;
                let pages: Vec<PageRef> = listing
                    .pages
                    .iter()
                    .map(PageRef::from)
                    .filter(|page| run.sight(page.tab) == Sight::Shown)
                    .collect();
                if pages.is_empty() {
                    return PageFacts {
                        pages: Vec::new(),
                        observed: None,
                    };
                }
                let tabs: Vec<_> = pages.iter().map(|page| page.tab).collect();
                let observation = self
                    .dispatcher
                    .observer()
                    .observe(&self.browser, &self.tabs, &tabs, &HashMap::new(), None)
                    .await;
                let pages = pages
                    .iter()
                    .zip(observation.infos)
                    .zip(observation.workers)
                    .map(|((page, info), workers)| {
                        let mut fact = PageFact::in_view(page, info, run.view());
                        fact.task_id = self.tabs.owner(page.tab).map(|id| id.to_string());
                        fact.workers = workers;
                        fact
                    })
                    .collect();
                PageFacts {
                    pages,
                    observed: Some(observation.observed),
                }
            }
            Err(error) => {
                tracing::debug!(%error, "could not list the tabs for the run's init; context.pages() starts empty");
                PageFacts {
                    pages: Vec::new(),
                    observed: None,
                }
            }
        }
    }

    /// Races pre-start capture or inventory against the run's deadline, shutdown, and caller drop.
    async fn race_prestart<F, T>(
        &self,
        deadline: Instant,
        handle: &RunHandle,
        work: F,
    ) -> Result<T, StopReason>
    where
        F: Future<Output = T>,
    {
        tokio::select! {
            biased;
            () = time::sleep_until(deadline) => Err(StopReason::Deadline),
            () = self.shutdown.cancelled() => Err(StopReason::Shutdown),
            () = handle.orphaned() => Err(StopReason::CallerLeft),
            value = work => Ok(value),
        }
    }

    /// Stops the run on the first of its deadline, shutdown and its callers leaving, then
    /// never resolves: the script's end ends the race.
    async fn stop_when_due(&self, run: &RunCtx, handle: &RunHandle) -> Infallible {
        let reason = tokio::select! {
            () = time::sleep_until(run.deadline()) => Some(StopReason::Deadline),
            () = self.shutdown.cancelled() => Some(StopReason::Shutdown),
            () = handle.orphaned() => Some(StopReason::CallerLeft),
            // Stopped already, by the interrupt handler's own deadline check.
            () = run.cancel_token().cancelled() => None,
        };
        if let Some(reason) = reason {
            run.stop(reason);
        }
        future::pending().await
    }

    /// `page` at the start of a run. With a `taskId`, the task's own tab: one it opened or was
    /// given (a popup of its tab, a `neo.task` pick's open), the open one its own script last
    /// acted on, else its newest. Never another task's tab, a task-less tab or the browser's
    /// New Tab, even one the task's script reached through `context.pages()`, and never moved by
    /// Neo's own operations ([`TabRegistry::acted_on`]). A task with no open tab gets `None`, and
    /// the run opens a new tab for it on first use, so parallel tasks never share one.
    ///
    /// Memory decides alone. After a restart of Neo's server the book already took back each
    /// task's saved tabs that the browser still has ([`TabHolders`]), with the one that was its
    /// page; a task it does not know has no tab. Without a `taskId`, a fresh tab opens on first
    /// use.
    fn default_page(&self, task: Option<&TaskId>) -> Option<PageRef> {
        match self.tabs.task_page(task?) {
            TaskPage::Tab(page) => Some(page),
            TaskPage::NoTab | TaskPage::Unknown => None,
        }
    }

    /// Resolves the task's built-in `page` within `view`: unbound views keep the memory-only fast
    /// path, while profile-scoped views skip tabs outside the captured profile and propagate live
    /// inventory errors instead of treating a failed listing as an absent task tab.
    async fn default_page_in_view(
        &self,
        task: Option<&TaskId>,
        view: &BrowserView,
    ) -> Result<Option<PageRef>, CoreError> {
        let Some(task) = task else {
            return Ok(None);
        };
        match view.scope() {
            Ok(None) => Ok(self.default_page(Some(task))),
            // Failed admission still allows profile management methods to recover; browser ops
            // refuse through the view's own admission error with nothing sent.
            Err(_) => Ok(None),
            Ok(Some(_)) => {
                // Skip the CDP listing when the task holds no open tab at all.
                if !matches!(self.tabs.task_page(task), TaskPage::Tab(_)) {
                    return Ok(None);
                }
                let admitted: HashSet<TabId> = view
                    .list_pages()
                    .await?
                    .pages
                    .into_iter()
                    .map(|page| page.tab_id)
                    .collect();
                Ok(
                    match self
                        .tabs
                        .task_page_matching(task, |tab| admitted.contains(&tab))
                    {
                        TaskPage::Tab(page) => Some(page),
                        TaskPage::NoTab | TaskPage::Unknown => None,
                    },
                )
            }
        }
    }

    /// Asks the next run to panic in its own task (tests only).
    #[cfg(test)]
    pub(crate) fn crash_next_run(&self) {
        self.crash_next_run.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn crash_if_asked(&self) {
        assert!(
            !self.crash_next_run.swap(false, Ordering::SeqCst),
            "a test asked this run's task to panic"
        );
    }
}

/// Writes the blobs `end`'s value names beside the trace (`outputs/<run>/blobs/<id>`), where the
/// host reads them once it has the reply. One that cannot be written fails the run as Neo's, and
/// the blobs already written go with it: a reply must never name bytes the host cannot read, and
/// a failed one names none.
async fn keep_blobs(
    run: RunId,
    mut end: ScriptEnd,
    outputs: &RunOutputs,
    values: Values,
) -> ScriptEnd {
    let blobs = mem::take(&mut end.blobs);
    let kept = async {
        // Read once by the caller: a concurrent settings change cannot give one reply's
        // blobs different lifetimes. Write expiry first, before any bytes can outlive a crash.
        if !blobs.is_empty() && values == Values::Off {
            let window = i64::try_from(Defaults::REPLAY_WINDOW.as_millis()).unwrap_or(i64::MAX);
            outputs
                .keep_blobs_until(run, EpochMillis::now().plus_millis(window))
                .await?;
        }
        for blob in &blobs {
            outputs.keep_blob(run, blob.id, &blob.bytes).await?;
        }
        Ok::<(), io::Error>(())
    }
    .await;
    if let Err(error) = kept {
        tracing::warn!(%error, %run, "could not keep result blobs");
        end.outcome = ScriptOutcome::Failed(OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            format_args!("Neo could not keep the result's bytes for the host: {error}"),
        ));
        if let Err(error) = outputs.forget_blobs(run).await {
            tracing::warn!(%error, %run, "the failed reply's blobs remain for a later cleanup");
        }
    }
    end
}

/// Waits for every op. A panicked op already answered and settled through its own guard.
async fn drain(ops: &mut JoinSet<()>) {
    while let Some(joined) = ops.join_next().await {
        if let Err(error) = joined
            && error.is_panic()
        {
            tracing::error!(%error, "an operation's task panicked; its guard settled it");
        }
    }
}

#[cfg(test)]
mod observation_tests {
    use crate::browser::TabsScope;
    use crate::test_rig::{TestError, TestRig, on_neo_runtime, within};
    use neo_trace::TaskId;
    use serde_json::Value;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time;

    #[test]
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the test pauses observations while the separate core task prunes the tab"
    )]
    fn init_facts_recheck_a_tab_pruned_after_listing() -> Result<(), TestError> {
        on_neo_runtime(async {
            let rig = TestRig::new().await?;
            // Hold creation events too. Otherwise the tab watcher can refresh the URL
            // before open_pages lists the tabs, letting the test close one too early.
            rig.fake.hold_events();
            let page = rig.owner_tab("https://closing.example/").await?;
            let live = rig.owner_tab("https://live.example/?token=7Qx").await?;
            let service = rig.run_service(Duration::ZERO);
            let (run, _guard) = rig.run(Duration::from_secs(30), None)?;
            let held = service.dispatcher.observer().hold().await;
            let listed_url = "https://live.example/?token=7Qx&snapshot=ready";
            assert!(rig.fake.navigate_tab(live.tab, listed_url, "Live"));
            let pending_service = Arc::clone(&service);
            let pending = tokio::spawn(async move { pending_service.open_pages(&run).await });
            within(Duration::from_secs(2), async {
                while rig
                    .link
                    .page(live.tab)
                    .await
                    .is_none_or(|page| page.url != listed_url)
                {
                    time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await?;
            assert!(
                !pending.is_finished(),
                "the observation waits behind the held serial"
            );
            assert!(rig.fake.close_tab(page.tab));
            rig.fake.release_events();
            within(Duration::from_secs(2), async {
                while rig.link.page(page.tab).await.is_some() {
                    time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await?;
            drop(held);
            let facts = pending.await?;
            assert!(facts.observed.is_some());
            assert_eq!(facts.pages.len(), 2, "the listing had named both tabs");
            let closed = facts
                .pages
                .iter()
                .find(|fact| fact.tab == page.tab)
                .ok_or("closed tab fact")?;
            assert!(
                closed.closed,
                "observation rechecked the cache after pruning"
            );
            let live = facts
                .pages
                .iter()
                .find(|fact| fact.tab == live.tab)
                .ok_or("live tab fact")?;
            assert_eq!(
                live.url.as_deref(),
                Some(listed_url),
                "the init carries the URL the observation read"
            );
            Ok(())
        })
    }
    #[test]
    fn initial_facts_include_task_ownership_and_null_for_user_tabs() -> Result<(), TestError> {
        on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let owned = rig.owner_tab("https://task.example/").await?;
            let user = rig.owner_tab("https://user.example/").await?;
            let task = rig.tabs.create_task(None)?;
            rig.tabs.touched(&owned, rig.tabs.seen());
            rig.tabs.own(&owned, &task.id)?;
            let service = rig.run_service(Duration::ZERO);
            let (run, _guard) = rig.run(Duration::from_secs(30), None)?;
            let facts = service.open_pages(&run).await;
            let owned = facts
                .pages
                .iter()
                .find(|fact| fact.tab == owned.tab)
                .ok_or("owned fact")?;
            let user = facts
                .pages
                .iter()
                .find(|fact| fact.tab == user.tab)
                .ok_or("user fact")?;
            assert_eq!(owned.task_id.as_deref(), Some(task.id.as_str()));
            let wire = serde_json::to_value(user)?;
            assert_eq!(
                wire.get("taskId"),
                Some(&Value::Null),
                "null must be serialized, not omitted"
            );
            Ok(())
        })
    }

    #[test]
    fn hosted_tab_census_matches_the_unbound_run_init() -> Result<(), TestError> {
        on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let owned = rig.owner_tab("https://census-task.example/").await?;
            let user = rig.owner_tab("https://census-user.example/").await?;
            let task = rig.tabs.create_task(None)?;
            rig.tabs.touched(&owned, rig.tabs.seen());
            rig.tabs.own(&owned, &task.id)?;
            let service = rig.run_service(Duration::ZERO);
            let (run, _guard) = rig.run(Duration::from_secs(30), None)?;
            let facts = service.open_pages(&run).await;
            let census = service.hosted_tab_census().await?;
            let expected: Vec<_> = facts
                .pages
                .iter()
                .map(|fact| (fact.tab, fact.task_id.clone()))
                .collect();
            let actual: Vec<_> = census
                .into_iter()
                .map(|(tab, holder)| (tab, holder.map(|id| id.to_string())))
                .collect();
            assert_eq!(actual, expected);
            assert!(actual.iter().any(|(tab, holder)| {
                *tab == owned.tab && holder.as_deref() == Some(task.id.as_str())
            }));
            assert!(
                actual
                    .iter()
                    .any(|(tab, holder)| *tab == user.tab && holder.is_none())
            );
            Ok(())
        })
    }

    #[test]
    fn a_bound_runs_init_lists_only_its_familys_tabs() -> Result<(), TestError> {
        on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let mine = rig.owner_tab("https://mine.example/").await?;
            let theirs = rig.owner_tab("https://theirs.example/").await?;
            let free = rig.owner_tab("https://free.example/").await?;
            let host = TaskId::parse("host-s")?;
            let other = TaskId::parse("host-r")?;
            for (page, task) in [(&mine, &host), (&theirs, &other)] {
                rig.tabs.ensure_task(task)?;
                rig.tabs.touched(page, rig.tabs.seen());
                rig.tabs.own(page, task)?;
            }
            let service = rig.run_service(Duration::ZERO);
            let (bound, _bound_guard) =
                rig.run_in(Duration::from_secs(30), TabsScope::Task, Some(host))?;
            let listed: Vec<_> = service
                .open_pages(&bound)
                .await
                .pages
                .iter()
                .map(|fact| fact.tab)
                .collect();
            assert_eq!(listed, vec![mine.tab], "only its family's tab");
            let (taskless, _taskless_guard) =
                rig.run_in(Duration::from_secs(30), TabsScope::Task, None)?;
            let listed: Vec<_> = service
                .open_pages(&taskless)
                .await
                .pages
                .iter()
                .map(|fact| fact.tab)
                .collect();
            for page in [&mine, &theirs, &free] {
                assert!(
                    listed.contains(&page.tab),
                    "a run with no task lists every tab, as before task scope"
                );
            }
            Ok(())
        })
    }
}
