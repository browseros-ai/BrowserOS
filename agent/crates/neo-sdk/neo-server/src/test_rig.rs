//! What one run needs, on the fake browser with a real trace store in a temp dir: the rig
//! runtime/'s and run/'s tests share. The dispatcher's own tests keep their harness
//! (dispatch/tests/harness.rs), which exercises the door one rule at a time.

use std::error::Error;
use std::future::{self, Future};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, mpsc as std_mpsc};
use std::time::Duration;
use std::{panic, process};

use browseros_core::NativeCapabilities;
use browseros_core::pages::NewPageOptions;
use neo_http::{Settings, SettingsDefaults};
use neo_playwright::FileAccess;
use neo_telemetry::Telemetry;
use neo_trace::{
    DiagnosticCode, Effect, RedactionLimits, Redactor, RunId, TaskId, TraceSink, TraceStore,
    WriterConfig, spawn_writer,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::runtime::Handle;
use tokio::sync::Barrier;
use tokio::task::{self, JoinHandle};
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

use crate::app::App;
use crate::browser::{BrowserLink, PageRef, TabRegistry, TabsScope};
use crate::builtins;
use crate::dispatch::{
    Dispatcher, ErrorCode, LeafError, Lifetime, Method, MethodSpec, Observer, OpCtx, OpMetrics,
    OperationError, PageChange, PageTarget, RegistryBuilder, RegistryError, RunCtx, RunGuard,
    RunStart,
};
use crate::host::{HolderFeed, TabHolders};
use crate::run::{RunService, RunServiceParts};
use crate::test_support::FakeCdp;

/// A test's error. `Send`, so a test body can run as a task on Neo's runtime.
pub(crate) type TestError = Box<dyn Error + Send + Sync>;

/// Keeps Tokio deadlines fixed while the real SQLite worker settles. In pinned Tokio 1.52.3,
/// scheduling a blocking task inhibits auto-advance synchronously, before its thread starts.
#[must_use = "retain the guard while test deadlines must remain frozen"]
pub(crate) struct ManualClock {
    // Dropping the sender also releases the worker if the test panics.
    _release: std_mpsc::Sender<()>,
    _worker: JoinHandle<()>,
}

impl ManualClock {
    pub(crate) fn pause() -> Self {
        let (release, held) = std_mpsc::channel();
        let worker = task::spawn_blocking(move || {
            // Frozen Tokio time also freezes its hang guards. A blocking-task panic would
            // not reach the waiting test, so use a wall-clock watchdog and fail the binary.
            if let Err(std_mpsc::RecvTimeoutError::Timeout) =
                held.recv_timeout(Duration::from_secs(120))
            {
                let _ = io::stderr()
                    .lock()
                    .write_all(b"test stalled for 120 seconds with the manual clock frozen\n");
                process::abort();
            }
        });
        time::pause();
        Self {
            _release: release,
            _worker: worker,
        }
    }
}

impl Drop for ManualClock {
    fn drop(&mut self) {
        // Shutdown may flush a writer with its ordinary batching timer.
        time::resume();
    }
}

/// The parts of one Neo process, minus HTTP. A plain data bag.
pub(crate) struct TestRig {
    pub(crate) fake: Arc<FakeCdp>,
    pub(crate) link: Arc<BrowserLink>,
    pub(crate) tabs: Arc<TabRegistry>,
    pub(crate) store: TraceStore,
    pub(crate) sink: TraceSink,
    pub(crate) settings: Settings,
    /// Where `test.gate` waits for the test, so the test acts between two of a script's ops.
    pub(crate) gate: Arc<Barrier>,
    pub(crate) dispatcher: Arc<Dispatcher>,
    /// What SIGTERM would cancel.
    pub(crate) shutdown: CancellationToken,
    /// The task book's changes on their way to the tab-holders file beside the trace, as the
    /// sidecar saves them, so a restart (`restarted_service`) gives each task its tabs back.
    pub(crate) holders: Mutex<Arc<HolderFeed>>,
    /// The writer of the book in use now; a restart stops it, as the old process's ends.
    holder_writer: Arc<Mutex<Option<JoinHandle<()>>>>,
    /// Holds the store's file for the rig's life.
    pub(crate) dir: TempDir,
}

/// Runs `test` as a task on Neo's own runtime (worker threads with 8 MiB stacks, as `main`
/// builds it), so QuickJS and the SDK call chain get the stacks they get in production instead
/// of the 2 MiB test thread. A panic in the test is resumed, so it fails as a test panic.
pub(crate) fn on_neo_runtime<F>(test: F) -> Result<(), TestError>
where
    F: Future<Output = Result<(), TestError>> + Send + 'static,
{
    let runtime = App::runtime()?;
    runtime.block_on(async {
        match tokio::spawn(test).await {
            Ok(result) => result,
            Err(error) if error.is_panic() => panic::resume_unwind(error.into_panic()),
            Err(error) => Err(error.into()),
        }
    })
}

/// `work`, or an error once `limit` passes: a hang fails the test instead of stalling it.
pub(crate) async fn within<T>(
    limit: Duration,
    work: impl Future<Output = T>,
) -> Result<T, TestError> {
    time::timeout(limit, work)
        .await
        .map_err(|error| format!("not within {limit:?}: {error}").into())
}

impl TestRig {
    /// The production builtin registry over this rig's browser and trace, for permission pins.
    /// Ordinary lifecycle tests retain their synthetic methods and deterministic synchronization.
    pub(crate) fn builtin_dispatcher(&self) -> Result<Arc<Dispatcher>, RegistryError> {
        let file_access = Arc::new(FileAccess::new(Vec::new, Vec::new()));
        let playwright = builtins::PlaywrightFacade::start(
            Arc::clone(&self.link),
            false,
            Arc::default(),
            file_access,
            None,
        );
        let mut registry = RegistryBuilder::default();
        builtins::builtin_set(
            &mut registry,
            builtins::BuiltinDeps {
                solver: None,
                jev: None,
                claims: Arc::default(),
                settings: self.settings.clone(),
                playwright: Arc::clone(&playwright),
                script_cdp: false,
            },
        )?;
        Ok(Arc::new(Dispatcher::new(
            registry.build(),
            Vec::new(),
            self.sink.clone(),
            Arc::clone(&self.link),
            Arc::clone(&self.tabs),
            Observer::new(playwright as _),
        )))
    }

    /// A linked browser with target discovery on, a fresh store, and the test methods.
    pub(crate) async fn new() -> Result<Self, TestError> {
        Self::with_writer(WriterConfig::default()).await
    }

    /// As [`TestRig::new`], with the trace writer configured, e.g. a replay window that has
    /// already passed.
    pub(crate) async fn with_writer(writer: WriterConfig) -> Result<Self, TestError> {
        let fake = FakeCdp::new();
        let tabs = Arc::new(TabRegistry::new());
        let connect = Arc::clone(&fake);
        let link = BrowserLink::start_with(
            NativeCapabilities::default(),
            Arc::clone(&tabs),
            move || future::ready(connect.connect()),
        );
        within(Duration::from_secs(5), async {
            while !link.is_ready() || fake.count("Target.setDiscoverTargets") == 0 {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let dir = tempfile::tempdir()?;
        let store = open_store(dir.path().join("trace.db")).await?;
        let redactor = Redactor::new(RedactionLimits::default());
        let sink = spawn_writer(&store, redactor, writer, None);
        let settings = Settings::defaults(SettingsDefaults::default());
        settings.watch({
            let sink = sink.clone();
            move |settings| sink.record_policy(settings.trace_policy())
        });
        let gate = Arc::new(Barrier::new(2));
        let dispatcher = dispatcher(&link, &tabs, &sink, &gate)?;
        let (holders, holder_writer) = save_book(&link, &tabs, &dir).await;
        Ok(Self {
            fake,
            link,
            tabs,
            store,
            sink,
            settings,
            gate,
            dispatcher,
            shutdown: CancellationToken::new(),
            holders: Mutex::new(holders),
            holder_writer: Arc::new(Mutex::new(Some(holder_writer))),
            dir,
        })
    }

    /// The run service over this rig.
    pub(crate) fn run_service(&self, orphan_grace: Duration) -> Arc<RunService> {
        self.service_over(
            Arc::clone(&self.dispatcher),
            Arc::clone(&self.tabs),
            orphan_grace,
        )
    }

    /// The run service over this rig with explicit memory and replay configuration.
    pub(crate) fn run_service_with_config(
        &self,
        orphan_grace: Duration,
        memory: crate::config::MemoryConfig,
        replay: crate::config::ReplayBudgetConfig,
    ) -> Arc<RunService> {
        RunService::new_with_config(
            self.service_parts(
                Arc::clone(&self.dispatcher),
                Arc::clone(&self.tabs),
                orphan_grace,
            ),
            memory,
            replay,
        )
    }

    /// The run service over this rig, reporting its runs and their ops to `telemetry` (a test's
    /// in-memory pipeline) instead of the no-op.
    pub(crate) fn run_service_reporting(
        &self,
        orphan_grace: Duration,
        telemetry: Telemetry,
    ) -> Arc<RunService> {
        let mut parts = self.service_parts(
            Arc::clone(&self.dispatcher),
            Arc::clone(&self.tabs),
            orphan_grace,
        );
        parts.telemetry = telemetry;
        RunService::new(parts)
    }

    /// A run service as Neo has it after a restart of its server, the browser kept: no memory of
    /// requests, and a task book restored from the tab-holders file, over the same browser and
    /// the same trace. (The link's close hook and tab watch still feed the rig's first registry.)
    pub(crate) async fn restarted_service(
        &self,
        orphan_grace: Duration,
    ) -> Result<Arc<RunService>, TestError> {
        let (service, restore) = self.restart(orphan_grace).await?;
        restore.begin();
        Ok(service)
    }

    /// As [`TestRig::restarted_service`], with the book's restore not begun: the service's runs
    /// wait at their start until [`PendingRestore::begin`]. Every change of the old book is
    /// written first, and its writer stops, as the old process's would.
    pub(crate) async fn restart(
        &self,
        orphan_grace: Duration,
    ) -> Result<(Arc<RunService>, PendingRestore), TestError> {
        let old = Arc::clone(&*self.holders.lock().unwrap_or_else(PoisonError::into_inner));
        old.flush().await;
        if let Some(writer) = self
            .holder_writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            writer.abort();
        }
        let tabs = Arc::new(TabRegistry::new());
        let holders = TabHolders::open(self.dir.path()).await;
        let (feed, notes) = HolderFeed::channel();
        tabs.set_book_sink(Arc::clone(&feed) as _);
        *self.holders.lock().unwrap_or_else(PoisonError::into_inner) = feed;
        let dispatcher = dispatcher(&self.link, &tabs, &self.sink, &self.gate)?;
        let mut parts = self.service_parts(dispatcher, Arc::clone(&tabs), orphan_grace);
        parts.holders = Some(Arc::clone(&holders));
        let restore = PendingRestore {
            holders,
            link: Arc::clone(&self.link),
            tabs,
            notes,
            writer: Arc::clone(&self.holder_writer),
        };
        Ok((RunService::new(parts), restore))
    }

    fn service_over(
        &self,
        dispatcher: Arc<Dispatcher>,
        tabs: Arc<TabRegistry>,
        orphan_grace: Duration,
    ) -> Arc<RunService> {
        RunService::new(self.service_parts(dispatcher, tabs, orphan_grace))
    }

    fn service_parts(
        &self,
        dispatcher: Arc<Dispatcher>,
        tabs: Arc<TabRegistry>,
        orphan_grace: Duration,
    ) -> RunServiceParts {
        RunServiceParts {
            settings: self.settings.clone(),
            dispatcher,
            browser: Arc::clone(&self.link),
            tabs,
            store: self.store.clone(),
            trace: self.sink.clone(),
            shutdown: self.shutdown.clone(),
            orphan_grace,
            blank_tab: None,
            holders: None,
            telemetry: Telemetry::noop(),
        }
    }

    /// A tab the owner opened, as core names it.
    pub(crate) async fn owner_tab(&self, url: &str) -> Result<PageRef, TestError> {
        self.owner_tab_titled(url, "Owner").await
    }

    /// A tab the owner opened whose document is titled `title`, as core names it.
    pub(crate) async fn owner_tab_titled(
        &self,
        url: &str,
        title: &str,
    ) -> Result<PageRef, TestError> {
        let tab = self.fake.open_tab(url, title);
        let run = self.link.view().ok_or("the link is up")?;
        let listing = run.view.list_pages().await?;
        let info = listing
            .pages
            .iter()
            .find(|page| page.tab_id == tab)
            .ok_or("core lists the fake's tab")?;
        Ok(PageRef::from(info))
    }

    /// A recorded run with `budget` left and no default page yet.
    pub(crate) fn run(
        &self,
        budget: Duration,
        task_id: Option<TaskId>,
    ) -> Result<(Arc<RunCtx>, RunGuard), TestError> {
        self.run_in(budget, TabsScope::Browser, task_id)
    }

    /// As [`TestRig::run`], for a run that read `scope` at its start.
    pub(crate) fn run_in(
        &self,
        budget: Duration,
        scope: TabsScope,
        task_id: Option<TaskId>,
    ) -> Result<(Arc<RunCtx>, RunGuard), TestError> {
        let view = self.link.view().ok_or("the link is up")?;
        let start = RunStart {
            id: RunId::new(),
            code: "test".to_owned(),
            request_id: None,
            task_id,
            host_data: None,
            view,
            deadline: Instant::now() + budget,
            default_page: None,
            tabs_scope: scope,
            access: None,
            telemetry: Telemetry::noop().internal_run(),
        };
        Ok(RunCtx::start(&self.dispatcher, start))
    }
}

/// A restarted service's book, not restored yet ([`TestRig::restart`]).
pub(crate) struct PendingRestore {
    holders: Arc<TabHolders>,
    link: Arc<BrowserLink>,
    tabs: Arc<TabRegistry>,
    notes: crate::host::HolderNotes,
    writer: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl PendingRestore {
    /// Starts the book's writer, which restores the book first, as the sidecar's does once its
    /// link connects.
    pub(crate) fn begin(self) {
        let writer = tokio::spawn(self.holders.keep(self.link, self.tabs, self.notes));
        *self.writer.lock().unwrap_or_else(PoisonError::into_inner) = Some(writer);
    }
}

/// Saves `tabs`' task book to the tab-holders file in `dir` from now on, as the sidecar does: the
/// feed, and its writer's task.
async fn save_book(
    link: &Arc<BrowserLink>,
    tabs: &Arc<TabRegistry>,
    dir: &TempDir,
) -> (Arc<HolderFeed>, JoinHandle<()>) {
    let holders = TabHolders::open(dir.path()).await;
    let (feed, notes) = HolderFeed::channel();
    tabs.set_book_sink(Arc::clone(&feed) as _);
    let writer = tokio::spawn(holders.keep(Arc::clone(link), Arc::clone(tabs), notes));
    (feed, writer)
}

/// Opens the store on a blocking thread. `TraceStore::open` runs sqlx transactions whose futures
/// the compiler cannot prove `Send` inside a spawned test body, though they are; `main` opens it
/// under `block_on`, which needs no `Send`, and this does the same off the test's task.
pub(crate) async fn open_store(path: PathBuf) -> Result<TraceStore, TestError> {
    let runtime = Handle::current();
    let opened = task::spawn_blocking(move || runtime.block_on(TraceStore::open(&path))).await?;
    Ok(opened?)
}

fn dispatcher(
    link: &Arc<BrowserLink>,
    tabs: &Arc<TabRegistry>,
    sink: &TraceSink,
    gate: &Arc<Barrier>,
) -> Result<Arc<Dispatcher>, RegistryError> {
    let mut registry = RegistryBuilder::default();
    test_methods(&mut registry, gate)?;
    builtins::register_tasks(&mut registry)?;
    Ok(Arc::new(Dispatcher::new(
        registry.build(),
        Vec::new(),
        sink.clone(),
        Arc::clone(link),
        Arc::clone(tabs),
        Observer::unrecorded(),
    )))
}

/// The methods the rig's runs can call, each written the way a built-in would be.
fn test_methods(registry: &mut RegistryBuilder, gate: &Arc<Barrier>) -> Result<(), RegistryError> {
    registry.define(Echo)?;
    registry.define(Title)?;
    registry.define(Gate(Arc::clone(gate)))?;
    registry.define(Fail)?;
    registry.define(Crashed)?;
    registry.define(SlowAnswer)?;
    registry.define(Hang)?;
    registry.define(Abortable)?;
    registry.define(Pull)?;
    registry.define(Touch)?;
    registry.define(NewPage)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnPage {
    page: PageTarget,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// `test.echo`: hands its input back. A `pumped` count orders the answer after that many
/// event-pump replies (`OpCtx::answer_after_pump`), and `"fail": true` answers an error instead.
struct Echo;

impl Method for Echo {
    type Input = Value;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.echo", Effect::Read)
    }

    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        op: &OpCtx<Self>,
        input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        if let Some(note) = input.get("note").and_then(Value::as_str) {
            op.note(note.to_owned());
        }
        if let Some(pumped) = input.get("pumped").and_then(Value::as_u64) {
            op.answer_after_pump(pumped);
        }
        if input.get("fail") == Some(&Value::Bool(true)) {
            return future::ready(Err(LeafError::definite(OperationError::website(
                ErrorCode::CDP_ERROR,
                "the echo failed",
            ))));
        }
        future::ready(Ok(input))
    }
}

/// `test.title`: its page's title, read from the browser, as `page.title()` reads the document's.
struct Title;

impl Method for Title {
    type Input = OnPage;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.title", Effect::Read)
    }

    fn target(input: &OnPage) -> Option<&PageTarget> {
        Some(&input.page)
    }

    async fn call(&self, op: &OpCtx<Self>, _input: OnPage) -> Result<Value, LeafError> {
        let page = op.page()?.clone();
        let listing = op.race(Box::pin(op.run().view().list_pages())).await?;
        let title = listing
            .pages
            .into_iter()
            .find(|info| info.tab_id == page.tab)
            .map(|info| info.title);
        Ok(json!(title))
    }
}

/// `test.gate`: waits until the test meets it at the rig's barrier. Its input is any JSON, kept
/// only by its record, so a test can read a running op's start row.
pub(crate) struct Gate(pub(crate) Arc<Barrier>);

impl Method for Gate {
    type Input = Value;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.gate", Effect::Read)
    }

    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, _op: &OpCtx<Self>, _input: Value) -> Result<Value, LeafError> {
        self.0.wait().await;
        Ok(Value::Null)
    }
}

/// `test.fail`: the page's definite refusal.
struct Fail;

impl Method for Fail {
    type Input = Nothing;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.fail", Effect::Read)
    }

    fn target(_input: &Nothing) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: Nothing,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready(Err(LeafError::definite(OperationError::website(
            ErrorCode::CDP_ERROR,
            "the page said no",
        ))))
    }
}

/// A crash diagnostic passing through the real dispatcher and runtime. The inputs exercise
/// existing delivery rules independently of classification, including uncertain sent input.
struct Crashed;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CrashInput {
    #[serde(default)]
    sent: bool,
    #[serde(default)]
    uncertain: bool,
    #[serde(default)]
    page: Option<PageTarget>,
}

impl Method for Crashed {
    type Input = CrashInput;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.crashed", Effect::Write)
    }

    fn target(input: &CrashInput) -> Option<&PageTarget> {
        input.page.as_ref()
    }

    fn call(
        &self,
        op: &OpCtx<Self>,
        input: CrashInput,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        if input.sent {
            if let Err(failure) = op.recheck() {
                return future::ready(Err(failure));
            }
            op.mark_sent();
        }
        let error = OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            "The tab's page crashed. Close it with page.close() and open a new page with context.newPage().",
        )
        .with_diagnostic(Some(DiagnosticCode::TargetCrashed));
        future::ready(Err(if input.uncertain {
            LeafError::ambiguous(error)
        } else {
            LeafError::definite(error)
        }))
    }
}

/// `test.slowAnswer`: a browser call that timed out, which scripts see as a `TimeoutError`.
struct SlowAnswer;

impl Method for SlowAnswer {
    type Input = Nothing;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.slowAnswer", Effect::Read)
    }

    fn target(_input: &Nothing) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: Nothing,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready(Err(LeafError::definite(
            OperationError::neo(ErrorCode::CDP_TIMEOUT, "the browser did not answer in time")
                .timed_out(),
        )))
    }
}

/// `test.hang`: a write that is sent and never answers, until its run stops.
struct Hang;

impl Method for Hang {
    type Input = Nothing;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.hang", Effect::Write)
    }

    fn target(_input: &Nothing) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, _input: Nothing) -> Result<Value, LeafError> {
        op.recheck()?;
        op.mark_sent();
        future::pending().await
    }
}

/// `test.abortable`: waits until the script aborts it (Playwright's `signal`), then fails as a
/// Playwright op's timeout path reports an abort: code `aborted`, the reason as its message.
struct Abortable;

impl Method for Abortable {
    type Input = Nothing;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.abortable", Effect::Read)
    }

    fn target(_input: &Nothing) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, _input: Nothing) -> Result<Value, LeafError> {
        op.aborted().await;
        let reason = op.abort_reason().unwrap_or_default();
        Err(LeafError::ambiguous(OperationError::script(
            ErrorCode::ABORTED,
            reason,
        )))
    }
}

/// `test.pull`: a background pull, as neo-playwright's event pump is, and Neo's housekeeping as
/// it is. It answers only when something happens, and here nothing does, so the run's end is
/// what ends it.
struct Pull;

impl Method for Pull {
    type Input = Nothing;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec {
            lifetime: Lifetime::Background,
            metrics: OpMetrics::Housekeeping,
            ..MethodSpec::new("test.pull", Effect::Read)
        }
    }

    fn target(_input: &Nothing) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, _op: &OpCtx<Self>, _input: Nothing) -> Result<Value, LeafError> {
        future::pending().await
    }
}

/// `test.touch`: reads its page's tab id, so the run's task remembers that tab.
struct Touch;

impl Method for Touch {
    type Input = OnPage;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("test.touch", Effect::Read)
    }

    fn target(input: &OnPage) -> Option<&PageTarget> {
        Some(&input.page)
    }

    fn call(
        &self,
        op: &OpCtx<Self>,
        _input: OnPage,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready(op.page().map(|page| json!({ "tab": page.tab.0 })))
    }
}

/// `context.newPage`, as neo-playwright's op opens one: a background tab, reported
/// opened, returned as Playwright's page entry `{ page, url }`. The prelude sends its call
/// header; the door calls it with `{}` to open a run's lazy default page.
struct NewPage;

/// `context.newPage`'s input: the prelude's call header, which this double does not read.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPageInput {
    #[serde(default, rename = "call")]
    _call: Option<Value>,
}

impl Method for NewPage {
    type Input = NewPageInput;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        MethodSpec::new("context.newPage", Effect::Write)
    }

    fn target(_input: &NewPageInput) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, _input: NewPageInput) -> Result<Value, LeafError> {
        op.recheck()?;
        op.mark_sent();
        let options = NewPageOptions {
            background: Some(true),
            ..NewPageOptions::default()
        };
        // Boxed: core's page open is a large future.
        let info = op
            .race(Box::pin(op.run().view().new_page("about:blank", options)))
            .await?;
        let page = PageRef::from(&info);
        op.report_page(&page, PageChange::Opened);
        Ok(json!({ "page": page, "url": info.url }))
    }
}
