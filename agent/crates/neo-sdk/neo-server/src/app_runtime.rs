//! The SDK runtime, trace recovery and background tasks shared by the standalone server
//! and the listener-free embedding. Neither starting an executor nor opening the trace binds
//! a socket or installs a process signal handler.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use neo_http::Settings;
use neo_telemetry::TelemetryError;
use neo_trace::{
    EpochMillis, OutputBudgetMode, RetentionPolicy, RunOutputs, TraceError, TraceSink, TraceStore,
};
use tokio::runtime::{Builder, Runtime};
use tokio::time::MissedTickBehavior;
use tokio::{fs, time};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, warn};

use crate::browser::{BrowserLink, NeoTab, OpenIntent, TabRegistry};
use crate::builtins::{PlaywrightFacade, TabJanitor};
use crate::config::{Defaults, ReplayBudgetConfig, ReplayBudgetMode};
use crate::host::{HolderFeed, TabHolders};

/// Why Neo could not start or keep serving. `main` maps `PortInUse` to exit 2 and everything
/// else to exit 1.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// Another process holds the agent port. Chromium reads exit 2 as "relaunch on the next
    /// port", so only this failure may produce it.
    #[error("the agent port {0} is in use")]
    PortInUse(SocketAddr),
    /// The built-in SDK methods did not register because a name was duplicated:
    /// a programming error, which the first test that starts the app catches.
    #[error("the SDK method set: {0}")]
    Methods(String),
    /// The trace store could not be opened, even fresh.
    #[error("trace store: {0}")]
    Trace(#[from] TraceError),
    /// A usable host token is configured, but its socket could not be bound.
    #[error("host socket: {0}")]
    HostSocket(String),
    /// Telemetry could not be built from its startup config (`EnvConfig::telemetry`).
    #[error("telemetry: {0}")]
    Telemetry(#[from] TelemetryError),
    /// Binding, serving or installing the signal handler failed.
    #[error("{0}")]
    Io(#[from] io::Error),
}

pub(crate) fn app_runtime() -> io::Result<Runtime> {
    runtime_builder().build()
}

fn runtime_builder() -> Builder {
    let mut builder = Builder::new_multi_thread();
    builder
        .enable_all()
        .thread_stack_size(Defaults::WORKER_STACK_BYTES);
    builder
}

#[cfg(feature = "hosted-run")]
pub(crate) fn embedded_runtime() -> io::Result<Runtime> {
    use std::thread;

    // A synchronous QuickJS loop can occupy a worker. Keep another available for
    // other sessions even when the host sets TOKIO_WORKER_THREADS to one.
    let workers = thread::available_parallelism()
        .map_or(2, usize::from)
        .max(2);
    runtime_builder().worker_threads(workers).build()
}

pub(crate) struct HolderTracking {
    pub(crate) holders: Arc<TabHolders>,
    pub(crate) feed: Arc<HolderFeed>,
}

/// Start restoring the task book. Wait for `holders.ready()` before choosing a tab.
pub(crate) async fn track_holders(
    directory: &Path,
    browser: &Arc<BrowserLink>,
    tabs: &Arc<TabRegistry>,
) -> HolderTracking {
    let holders = TabHolders::open(directory).await;
    let (feed, holder_notes) = HolderFeed::channel();
    tabs.set_book_sink(Arc::clone(&feed) as _);
    tokio::spawn(Arc::clone(&holders).keep(Arc::clone(browser), Arc::clone(tabs), holder_notes));
    HolderTracking { holders, feed }
}

/// Neo's blank tab (`NeoTab`), kept open for the process's life: every close first makes sure of
/// it (`PlaywrightFacade::keep`), and a task follows the link's watch starts and its closes. The
/// Node add-on manages its own browser and does not need this keeper.
pub(crate) fn keep_blank_tab(
    browser: &Arc<BrowserLink>,
    tabs: &Arc<TabRegistry>,
    store: &TraceStore,
    playwright: &Arc<PlaywrightFacade>,
    holders: &Arc<TabHolders>,
    shutdown: &CancellationToken,
    attach: OpenIntent,
) -> Arc<NeoTab> {
    let blank_tab = NeoTab::new(Arc::clone(browser), Arc::clone(tabs), store.clone());
    blank_tab.set_attach_intent(attach);
    playwright.keep(Arc::clone(&blank_tab));
    let follower = Arc::clone(&blank_tab);
    let holders = Arc::clone(holders);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        // Not before the task book took back its saved tabs: until then the registry cannot
        // tell a task's blank tab from a free one, and Neo's tab would adopt it. The follow
        // starts from a fresh listing, so nothing it missed meanwhile is lost.
        holders.ready().await;
        follower.follow(shutdown).await;
    });
    blank_tab
}

/// Neo's periodic upkeep, one task until `shutdown`: every [`Defaults::HOUSEKEEPING_EVERY`] the
/// janitor closes idle agent tabs; every
/// [`Defaults::TRACE_SWEEP_EVERY`] the trace writer deletes records past retention.
///
/// Both intervals fire once at start, so a Neo that restarts often still sweeps. A step that
/// fails is logged and tried again on its next tick: none of them may take the process down,
/// and none blocks a run. A sweep in progress at SIGTERM is dropped with the runtime; the
/// store marks its run `interrupted` at the next start. Each step reads the host's settings as
/// it starts (`tabs.idleCloseSeconds`, `trace.retentionSeconds`), so a change applies at its
/// next tick, with no restart.
pub(crate) async fn housekeeping(
    janitor: TabJanitor,
    trace: TraceSink,
    outputs: RunOutputs,
    settings: Settings,
    ledger: Option<Arc<crate::run::RequestLedger>>,
    shutdown: CancellationToken,
) {
    let mut upkeep = time::interval(Defaults::HOUSEKEEPING_EVERY);
    let mut retention = time::interval(Defaults::TRACE_SWEEP_EVERY);
    // A tick missed while a sweep waited on the browser is not worth catching up on.
    upkeep.set_missed_tick_behavior(MissedTickBehavior::Delay);
    retention.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = upkeep.tick() => {
                if let Err(error) = outputs.expire_blobs(EpochMillis::now()).await {
                    warn!(%error, "expired result blobs could not be removed; retrying next minute");
                }
                let now = time::Instant::now();
                janitor.reconcile(now);
                if let Some(ledger) = &ledger {
                    let stats = ledger.prune_idle();
                    debug!(
                        entries = stats.entries,
                        confirm_pending = stats.confirm_pending,
                        "request ledger pruned"
                    );
                }
                if let Some(run) = janitor.sweep(now).await {
                    debug!(%run, "idle-tab sweep recorded");
                }
            }
            _ = retention.tick() => {
                let policy = RetentionPolicy {
                    max_age: settings.trace_retention(),
                    ..RetentionPolicy::default()
                };
                match trace.sweep(policy, EpochMillis::now()).await {
                    Ok(swept) => debug!(?swept, "trace retention sweep"),
                    Err(error) => warn!(%error, "the trace retention sweep failed; retrying on the next tick"),
                }
            }
        }
    }
}

/// Opens the trace store in `trace_dir` (`EnvConfig::trace_dir`), or, when the file does not open (a schema this build does not know, a corrupt
/// file), moves it aside and opens a fresh one: Neo must not crash-loop on its own records. The
/// old file is kept beside the new one for a human to look at.
///
/// A fresh store loses request history: a host retrying a `requestId` from before the
/// replacement runs it again. Log that boundary for the operator before moving the old store.
pub(crate) async fn open_trace(
    trace_dir: &Path,
    replay: &ReplayBudgetConfig,
) -> Result<TraceStore, StartError> {
    let path = trace_dir.join("trace.db");
    let pool_max = replay.trace_sqlite_pool_max;
    let store = match TraceStore::open_with_pool_max(&path, pool_max).await {
        Ok(store) => store,
        Err(error) => {
            let aside = PathBuf::from(format!(
                "{}.broken-{}",
                path.display(),
                EpochMillis::now().millis()
            ));
            error!(%error, path = %path.display(), aside = %aside.display(), "the trace store does not open; starting a fresh one. Its request ids are lost, so a requestId retried from before this start runs again");
            fs::rename(&path, &aside).await?;
            for suffix in ["-wal", "-shm"] {
                let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
                // Absent when SQLite never wrote one.
                let _ = fs::remove_file(sidecar).await;
            }
            TraceStore::open_with_pool_max(&path, pool_max).await?
        }
    };
    let mode = match replay.mode {
        ReplayBudgetMode::Off => OutputBudgetMode::Off,
        ReplayBudgetMode::Observe => OutputBudgetMode::Observe,
        ReplayBudgetMode::Enforce => OutputBudgetMode::Enforce,
    };
    store
        .outputs()
        .configure_kept_budget(replay.kept_output_bytes, mode)
        .await;
    // Output recovery must not pass through the database replacement path: a failed file
    // cleanup is not a corrupt trace and must never discard request history.
    store
        .outputs()
        .restore_blob_expiries(EpochMillis::now())
        .await?;
    Ok(store)
}
