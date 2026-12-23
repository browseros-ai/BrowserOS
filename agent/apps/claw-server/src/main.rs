use anyhow::Context;
use axum::Router;
use claw_server::{
    AppRuntime, AppState, ShutdownHandle, StartupReporter, VERSION,
    analytics::{AnalyticsSink, events},
    api::mcp::browser_mcp_service,
    build_router,
    config::{Cli, CliAction},
    services::neo::EngineLaunch,
};
use rmcp::{serve_server, transport::stdio};
use serde_json::json;
use std::{
    future::Future,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

const VERSION_MARKER: &str = concat!(
    "browseros-claw-server-version=",
    env!("CARGO_PKG_VERSION"),
    ";"
);
const POSTHOG_KEY_MARKER: Option<&str> = option_env!("CLAW_POSTHOG_KEY_MARKER");
const PLAYWRIGHT_RUN_MARKER: &str = env!("CLAW_PLAYWRIGHT_RUN_MARKER");
/// Signals "the port is taken" to the supervising browser, which responds by
/// relaunching on another port. Any other non-zero exit is read as a failed
/// launch, so this must not be folded into the generic error path.
const EXIT_PORT_CONFLICT: i32 = 2;

/// Carried as an error rather than exiting where it is detected, so the runtime
/// still tears down and the exit code is decided in one place.
#[derive(Debug, thiserror::Error)]
#[error("claw-server singleton is already running on 127.0.0.1:{port}")]
struct PortConflict {
    port: u16,
}

/// Stack for each tokio worker thread. A `run` call nests QuickJS, the SDK bridge and a whole
/// tool (act, then check, then its click) on one worker. In a debug build that chain needs
/// close to the default 2 MiB, and on Linux it overflowed, which aborts the whole process.
/// The size is reserved address space; pages are committed only as the stack grows.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// `#[tokio::main]` with a larger worker stack, which the attribute cannot set.
fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()?
        .block_on(async_main())
}

async fn async_main() -> anyhow::Result<()> {
    std::hint::black_box(VERSION_MARKER);
    std::hint::black_box(POSTHOG_KEY_MARKER);
    std::hint::black_box(PLAYWRIGHT_RUN_MARKER);
    let (config_path, stdio_mode) = match Cli::parse_action() {
        CliAction::Version => {
            writeln!(io::stdout().lock(), "{VERSION}")?;
            return Ok(());
        }
        CliAction::Run { config, stdio } => (config, stdio),
    };
    let config = Arc::new(claw_server::config::Config::load(&config_path)?);
    // Process-wide and fixed from here on; every page script reads it as it runs.
    browseros_core::page_js::set_isolated_world_enabled(config.behavior.isolated_world);
    browseros_core::overlay::set_enabled(config.behavior.working_overlay);
    let _guard = init_tracing(config.clone())?;
    log_native_identity(&config);
    // A boot that fails before the server binds used to leave no reason in the log: the error went
    // to stderr (which the supervising browser does not capture) and the buffered file appender
    // never flushed it. Capture panics synchronously and record the startup outcome so the failure
    // is always diagnosable from the log directory.
    let logs_dir = config.browserclaw_dir.join("logs");
    // Reports fatal boot failures and panics to Sentry independently of the database, which the
    // runtime reporter needs but a boot crash may not have. Built before anything that can fail.
    let startup_reporter = StartupReporter::from_dir(&config.browserclaw_dir).await;
    install_panic_hook(logs_dir.clone(), startup_reporter.clone());
    record_startup(&logs_dir, "starting", None);
    let state = match AppState::new(config.clone()).await {
        Ok(state) => state,
        Err(error) => {
            let detail = error.to_string();
            error!(error = %error, "startup failed before the server could bind");
            record_startup(&logs_dir, "failed", Some(detail.as_str()));
            // A fixed label only: the error text can carry a path or other user data.
            startup_reporter.report("startup", "init_failed", None);
            return Err(error.into());
        }
    };
    record_startup(&logs_dir, "initialized", None);
    // Debug builds only, so the MCP conformance suite can drive compiled flows end to end.
    if cfg!(debug_assertions) && std::env::var_os("CLAW_SERVER_ULTRAFAST").is_some() {
        state.ultrafast.pin_on();
    }
    // Report one-time startup conditions worth seeing remotely, such as a database migrated by a
    // newer BrowserOS neo (read-forward). Consent-gated and drawn from the shared daily budget.
    state.report_startup_state().await;
    let engine = state.neo.clone();
    let launch = EngineLaunch::from_config(&config, &config_path);
    let mut runtime = AppRuntime::start(state);
    let run_result = run(&mut runtime, config, stdio_mode, launch).await;
    engine.shutdown().await;
    let shutdown_result = runtime.shutdown().await;
    let outcome = match (run_result, shutdown_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(run_error), Err(shutdown_error)) => {
            error!(error = %shutdown_error, "application teardown failed after server error");
            Err(run_error)
        }
    };
    if let Err(error) = &outcome {
        let detail = error.to_string();
        record_startup(&logs_dir, "failed", Some(detail.as_str()));
        // Decided here, after teardown, and only for this one cause: the supervising
        // browser relaunches on another port for this code and stops supervising for
        // the rest of its session for any other non-zero exit.
        if let Some(conflict) = error.downcast_ref::<PortConflict>() {
            error!(port = conflict.port, "{conflict}");
            std::process::exit(EXIT_PORT_CONFLICT);
        }
        // A genuine post-init failure, not the expected port handoff above, is worth seeing
        // remotely. Fixed label only, for the same reason as the init path.
        startup_reporter.report("startup", "run_failed", None);
    }
    outcome
}

/// Records which native features this process will offer, and why. An asserted version is a
/// developer's claim about an unstamped build, not the browser's own report.
fn log_native_identity(config: &claw_server::config::Config) {
    let native = config.native.capabilities;
    if config.native.asserted {
        warn!(
            %native,
            env = claw_server::config::NATIVE_VERSION_ENV,
            "native BrowserOS version asserted by environment"
        );
    } else {
        info!(%native, "native BrowserOS identity from launch config");
    }
    info!(
        mode = config.mode.as_str(),
        env = claw_server::config::HOSTED_MODE_ENV,
        playwright_run = config.serves_playwright_run(),
        "server mode"
    );
    if let Some(reason) = config.playwright_run_unavailable_reason() {
        warn!(
            env = claw_server::config::PLAYWRIGHT_RUN_ENV,
            reason, "Playwright run requested but unavailable"
        );
    }
    // The effective values, so a deployment can confirm its behaviour file took hold.
    info!(
        tab_grouping = config.behavior.tab_grouping.as_str(),
        tab_close_after = ?config.behavior.tab_close_after,
        session_complete_idle = ?config.session_complete_idle,
        session_idle = ?config.session_idle,
        mcp_transport_idle = ?config.mcp_transport_idle,
        isolated_world = config.behavior.isolated_world,
        working_overlay = config.behavior.working_overlay,
        run_wall_timeout_seconds = config.behavior.run_policy.wall_timeout().as_secs(),
        file_env = claw_server::config::BEHAVIOR_FILE_ENV,
        "server behaviour"
    );
    // The file may come from a newer or older server than this one; what it says that this
    // build does not know kept its default instead of stopping startup.
    for ignored in &config.behavior_ignored {
        warn!(
            key = %ignored.key,
            reason = %ignored.reason,
            file_env = claw_server::config::BEHAVIOR_FILE_ENV,
            "behaviour file entry ignored"
        );
    }
}

async fn run(
    runtime: &mut AppRuntime,
    config: Arc<claw_server::config::Config>,
    stdio_mode: bool,
    launch: Option<EngineLaunch>,
) -> anyhow::Result<()> {
    let state = runtime.state();
    state.browser.wait_for_initial_attempt().await;
    let initial_browser = state.browser.state();
    if initial_browser.connected && !state.tab_registry.is_ready(initial_browser.epoch) {
        // Deliberately not fatal. Exiting here reads to the supervisor as a failed
        // launch, which stops the sidecar for the rest of the browser session over
        // what the reattach loop reseeds on its next epoch.
        warn!(
            epoch = initial_browser.epoch,
            "tab target identities were not seeded before startup; continuing and reseeding on reconnect"
        );
    }
    if stdio_mode {
        state.start_neo(launch).await;
        return serve_stdio(state).await;
    }
    serve(runtime, config, launch).await
}

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Appends panics to a dedicated file synchronously and reports them to Sentry before the process
/// exits. The non-blocking log appender drops its buffer when the process exits on a panic, so
/// without this a crash leaves no trace.
fn install_panic_hook(logs_dir: PathBuf, reporter: StartupReporter) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let line = format!(
            "{} v{VERSION} pid={} PANIC: {info}\n",
            epoch_ms(),
            std::process::id()
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("claw-server-panics.log"))
        {
            let _ = file.write_all(line.as_bytes());
        }
        let detail = info.to_string();
        record_startup(&logs_dir, "panicked", Some(detail.as_str()));
        // Report the source location only, never the payload, which can hold user data, then flush.
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()));
        reporter.report("startup", "panic", location.as_deref());
        default_hook(info);
    }));
}

/// Overwrites the latest startup outcome so a failed boot is diagnosable from the log directory
/// without live instrumentation. Outcomes: starting, initialized, failed, panicked.
fn record_startup(logs_dir: &Path, outcome: &str, detail: Option<&str>) {
    let record = json!({
        "version": VERSION,
        "pid": std::process::id(),
        "atMs": epoch_ms(),
        "outcome": outcome,
        "detail": detail,
    });
    if let Err(error) = std::fs::write(logs_dir.join("startup.json"), record.to_string()) {
        warn!(error = %error, "failed to write the startup record");
    }
}

fn init_tracing(config: Arc<claw_server::config::Config>) -> anyhow::Result<WorkerGuard> {
    std::fs::create_dir_all(config.browserclaw_dir.join("logs")).with_context(|| {
        format!(
            "failed to create log directory {}",
            config.browserclaw_dir.join("logs").display()
        )
    })?;
    let file_appender =
        tracing_appender::rolling::daily(config.browserclaw_dir.join("logs"), "claw-server.log");
    let (file_writer, guard) = tracing_appender::non_blocking(file_appender);
    let env_filter = EnvFilter::try_from_env("CLAW_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().with_writer(io::stderr))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file_writer),
        )
        .try_init()
        .context("failed to initialize tracing subscriber")?;
    Ok(guard)
}

async fn serve(
    runtime: &mut AppRuntime,
    config: Arc<claw_server::config::Config>,
    launch: Option<EngineLaunch>,
) -> anyhow::Result<()> {
    let state = runtime.state();
    let heal_state = state.clone();
    let analytics = state.analytics.clone();
    serve_with_boot_task(
        runtime,
        build_router(state),
        config,
        analytics,
        async move {
            // This task is spawned only after the singleton listener is bound.
            // SDK startup failure stays local to run and never fails host startup.
            heal_state.start_neo(launch).await;
            // Only the HTTP process that acquired the listener owns provisioning.
            // Keep repair off request handling and stop it with this runtime.
            heal_state
                .harness
                .maintain_integrations(
                    &heal_state.config.public_mcp_url(),
                    heal_state.shutdown.requested(),
                )
                .await;
        },
    )
    .await
}

/// Binds the HTTP listener before starting non-critical boot work in the background.
async fn serve_with_boot_task(
    runtime: &mut AppRuntime,
    app: Router,
    config: Arc<claw_server::config::Config>,
    analytics: Arc<dyn AnalyticsSink>,
    boot_task: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], config.server_port));
    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            return Err(PortConflict {
                port: config.server_port,
            }
            .into());
        }
        Err(err) => return Err(err).context("failed to bind claw-server listener"),
    };
    // Deliberately after the bind and before serving, and only on this path. Closing the
    // sessions of a process that is gone means closing every session with no end row, and
    // that query cannot tell one of those from a session running right now. It is only
    // unambiguous while this process holds the port and has not yet served a request, so
    // nothing can have minted a session. Run any earlier and a second instance, including
    // one about to fail with "singleton is already running", would close the live sessions
    // of the instance that owns the port. The stdio transport deliberately does not do this:
    // it has no port, so it has no claim to exclusivity.
    if let Err(error) = runtime
        .state()
        .audit_log
        .close_sessions_open_from_previous_run()
        .await
    {
        // Tidying past runs must never stop this one from serving.
        warn!(error = %error, "closing sessions from a previous run failed");
    }
    analytics.capture(events::SERVER_STARTED, json!({}));
    // Use the ACTUAL bound address, not the requested port, so an OS-assigned
    // or dev port (config port 0) is still published correctly.
    let bound = listener.local_addr().unwrap_or(addr);
    info!(%bound, "claw-server listening");
    // Publish the canonical MCP URL for external discovery (the Codex and Claude
    // Desktop plugins). This is the proxy port (the source of truth), falling
    // back to the direct server port in dev where the proxy is unavailable, so
    // runtime.json matches what the cockpit and connected agents advertise.
    // Fire-and-forget: a best-effort disk write must never gate the listener
    // from accepting connections, since a stalled FUSE / network /
    // container-mounted browserclaw_dir could otherwise leave the socket bound
    // but never served. Mirrors the archived TS server, which deliberately did
    // not await writeRuntimeFile for the same reason.
    let runtime_dir = config.browserclaw_dir.clone();
    // The proxy port is the advertised endpoint. Without a proxy (dev) publish
    // the ACTUAL bound port, which stays correct even when the config requested
    // an OS-assigned port (server_port == 0) that public_base_url would render
    // as an unreachable `:0`.
    let runtime_url = match config.proxy_port {
        Some(proxy) => format!("http://127.0.0.1:{proxy}"),
        None => format!("http://{bound}"),
    };
    runtime.spawn_task("runtime file publication", async move {
        claw_server::services::runtime_file::write(&runtime_dir, &runtime_url).await;
    });
    let shutdown = runtime.state().shutdown;
    let engine = runtime.state().neo;
    runtime.spawn_task("harness integration reconciliation", boot_task);
    axum::serve(listener, app.into_make_service())
        .with_graceful_shutdown(async move {
            wait_for_shutdown(shutdown).await;
            // Stop SDK work before waiting for HTTP response streams to drain.
            engine.shutdown().await;
        })
        .await
        .context("claw-server listener failed")
}

async fn serve_stdio(state: AppState) -> anyhow::Result<()> {
    let running = ready_after(
        state.analytics.clone(),
        serve_server(browser_mcp_service(state.clone()), stdio()),
    )
    .await
    .context("failed to start stdio MCP server")?;
    running.waiting().await.context("stdio MCP server failed")?;
    Ok(())
}

/// Marks stdio ready only after transport construction returns a live handle.
async fn ready_after<T, E>(
    analytics: Arc<dyn AnalyticsSink>,
    start: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let running = start.await?;
    analytics.capture(events::SERVER_STARTED, json!({}));
    Ok(running)
}

async fn wait_for_shutdown(shutdown: ShutdownHandle) {
    tokio::select! {
        () = shutdown.requested() => {}
        () = wait_for_shutdown_signal() => shutdown.request(),
    }
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let ctrl_c = tokio::signal::ctrl_c();
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = terminate.recv() => {}
            }
        }
        Err(err) => {
            error!(error = %err, "failed to install SIGTERM handler");
            let _ = ctrl_c.await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::{EngineLaunch, PortConflict, ready_after, serve_with_boot_task};
    use axum::Router;
    use claw_server::{
        AppRuntime, AppState,
        analytics::{AnalyticsSink, events},
        config::Config,
        services::neo::EngineState,
    };
    use serde_json::Value;
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tempfile::tempdir;
    use tokio::{net::TcpStream, sync::oneshot};

    #[derive(Default)]
    struct RecordingAnalytics {
        events: Mutex<Vec<events::EventDefinition>>,
    }

    impl AnalyticsSink for RecordingAnalytics {
        fn capture(&self, event: events::EventDefinition, _properties: Value) {
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(event);
        }
    }

    impl RecordingAnalytics {
        fn snapshot(&self) -> Vec<events::EventDefinition> {
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    async fn desktop_state(root: &tempfile::TempDir, port: u16) -> anyhow::Result<AppState> {
        let config = Arc::new(Config {
            server_port: port,
            // Neither the host nor the embedded SDK should reach a developer's browser.
            cdp_port: 0,
            proxy_port: None,
            resources_dir: root.path().join("resources"),
            browserclaw_dir: root.path().to_path_buf(),
            session_idle: Duration::from_secs(300),
            session_complete_idle: Duration::from_secs(300),
            mcp_transport_idle: Duration::from_secs(300),
            session_retention: Duration::from_secs(7_200),
            session_sweep_interval: Duration::from_secs(60),
            replay_retention_days: 7,
            dev_mode: false,
            native: Default::default(),
            mode: Default::default(),
            behavior: Default::default(),
            behavior_ignored: Vec::new(),
        });
        Ok(AppState::new_with_home(config, root.path().join("home")).await?)
    }

    #[tokio::test]
    async fn listener_can_shut_down_before_engine_boot() -> anyhow::Result<()> {
        let root = tempdir()?;
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = probe.local_addr()?.port();
        let state = desktop_state(&root, port).await?;
        // A late startup would try to read this missing file, even without a browser.
        let launch = EngineLaunch::from_config(&state.config, &root.path().join("missing.json"));
        assert!(launch.is_some());
        let shutdown = state.shutdown.clone();
        let mut runtime = AppRuntime::start(state.clone());
        let analytics = Arc::new(RecordingAnalytics::default());
        let (boot_started_tx, boot_started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let (boot_done_tx, boot_done_rx) = oneshot::channel();
        let client = async move {
            boot_started_rx.await?;
            let stream = TcpStream::connect(("127.0.0.1", port)).await?;
            drop(stream);
            shutdown.request();
            anyhow::Ok(())
        };

        drop(probe);
        let server = serve_with_boot_task(
            &mut runtime,
            Router::new(),
            state.config.clone(),
            analytics.clone(),
            async move {
                let _ = boot_started_tx.send(());
                if release_rx.await.is_ok() {
                    state.start_neo(launch).await;
                    let _ = boot_done_tx.send(());
                }
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        assert_eq!(analytics.snapshot(), vec![events::SERVER_STARTED]);

        // Match async_main: HTTP has drained and stopped the engine once, then
        // the outer shutdown runs before the runtime joins the pending boot task.
        let engine = runtime.state().neo;
        engine.shutdown().await;
        let states = engine.watch();
        assert!(
            release_tx.send(()).is_ok(),
            "boot task stopped before launch"
        );
        tokio::time::timeout(Duration::from_secs(5), boot_done_rx).await??;
        runtime.shutdown().await?;
        assert!(!states.has_changed()?, "late startup: {:?}", engine.state());
        Ok(())
    }

    fn desktop_launch(state: &AppState) -> anyhow::Result<EngineLaunch> {
        let path = state.config.browserclaw_dir.join("config.json");
        std::fs::write(&path, "{}")?;
        EngineLaunch::from_config(&state.config, &path)
            .ok_or_else(|| anyhow::anyhow!("desktop fixture must enable run"))
    }

    #[tokio::test]
    async fn shutdown_before_start_rejects_a_valid_launch_without_attaching() -> anyhow::Result<()>
    {
        let root = tempdir()?;
        let state = desktop_state(&root, 0).await?;
        let launch = desktop_launch(&state)?;
        state.neo.shutdown().await;
        let states = state.neo.watch();
        state
            .neo
            .start(
                Some(launch),
                state.page_hold.clone(),
                Arc::default(),
                async |_| {
                    panic!("attached an SDK after shutdown");
                },
            )
            .await;
        assert!(!states.has_changed()?);
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_during_engine_attachment_prevents_publication() -> anyhow::Result<()> {
        let root = tempdir()?;
        let state = desktop_state(&root, 0).await?;
        let engine = &state.neo;
        // Stop after the SDK opens but before the host can publish Ready.
        engine
            .start(
                Some(desktop_launch(&state)?),
                state.page_hold.clone(),
                Arc::default(),
                async |_| {
                    assert!(matches!(engine.state(), EngineState::Starting));
                    engine.shutdown().await;
                },
            )
            .await;
        assert!(
            matches!(engine.state(), EngineState::Unavailable { reason } if reason.contains("shut down"))
        );
        assert!(engine.tool_snapshot().description.contains("shut down"));
        Ok(())
    }

    #[tokio::test]
    async fn desktop_engine_starts_and_shuts_down_once() -> anyhow::Result<()> {
        let root = tempdir()?;
        let state = desktop_state(&root, 0).await?;
        state.start_neo(Some(desktop_launch(&state)?)).await;
        // The watch reports SDK publication independently of live CDP connectivity.
        let mut states = state.neo.watch();
        assert!(matches!(*states.borrow(), EngineState::Ready));
        state.neo.shutdown().await;
        assert!(matches!(
            *states.borrow_and_update(),
            EngineState::Unavailable { .. }
        ));
        state.neo.shutdown().await;
        assert!(!states.has_changed()?);
        Ok(())
    }

    #[tokio::test]
    async fn listener_bind_failure_emits_no_server_started_event() -> anyhow::Result<()> {
        let root = tempdir()?;
        let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let state = desktop_state(&root, occupied.local_addr()?.port()).await?;
        let config = state.config.clone();
        let mut runtime = AppRuntime::start(state);
        let analytics = Arc::new(RecordingAnalytics::default());

        let result = serve_with_boot_task(
            &mut runtime,
            Router::new(),
            config,
            analytics.clone(),
            async {},
        )
        .await;
        let Err(error) = result else {
            panic!("binding an occupied port cannot succeed");
        };
        // The supervising browser only relaunches on another port for the
        // port-conflict exit code, so the cause has to stay distinguishable here
        // rather than collapsing into a generic startup failure.
        assert!(
            error.downcast_ref::<PortConflict>().is_some(),
            "a taken port must surface as a port conflict, got: {error}"
        );
        assert!(analytics.snapshot().is_empty());
        runtime.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn stdio_readiness_emits_only_after_transport_start_succeeds() {
        let analytics = Arc::new(RecordingAnalytics::default());
        let running = ready_after(analytics.clone(), async { Ok::<_, &str>("running") }).await;
        assert_eq!(running, Ok("running"));
        assert_eq!(analytics.snapshot(), vec![events::SERVER_STARTED]);

        let failed = ready_after(analytics.clone(), async { Err::<(), _>("failed") }).await;
        assert_eq!(failed, Err("failed"));
        assert_eq!(analytics.snapshot(), vec![events::SERVER_STARTED]);
    }
}
