#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
#[cfg(windows)]
use std::{fs, io};

use browseros_core::NativeCapabilities;
use browseros_core::capture_holds::CaptureHolds;
#[cfg(windows)]
use clack_private_fs::PrivateDirectory;
use neo_captcha::CaptchaSolver;
use neo_http::{Settings, SettingsDefaults};
use neo_playwright::url_scheme;
use neo_takeover::Locks;
use neo_telemetry::Telemetry;
use neo_trace::{
    RedactionLimits, Redactor, ReplayPictures, Screenshots, TraceSink, TraceStore, WriterConfig,
};
#[cfg(windows)]
use tokio::task;
use tokio::time;
use tokio_util::sync::CancellationToken;

use super::hosted_run::Completion;
use super::{DesktopClose, HostMethod, HostedError, HostedOptions, HostedRun, WorkingOverlay};
use crate::app_runtime::{self, HolderTracking};
use crate::browser::{BrowserLink, TabRegistry};
use crate::builtins::{
    self, BuiltinDeps, PageClaims, PicturePrivacy, PlaywrightFacade, TabJanitor,
};
use crate::config::{AppConfig, Defaults, HostedMode};
use crate::dispatch::{Dispatcher, Observer, RegistryBuilder};
use crate::host::{AgentFront, HolderFeed, HostHolds, TakeoverLock};
use crate::run::{RunService, RunServiceParts};

/// Node owns its browser and waits for a connection. A linked script host keeps a
/// persistent task book and serves discovery while the browser reconnects.
pub(super) enum Host {
    Node(Option<Vec<PathBuf>>),
    Embedded {
        policy: Vec<u8>,
        metadata_only: bool,
        native_holds: Arc<CaptureHolds>,
        methods: Arc<[HostMethod]>,
        overlay: Option<Arc<dyn WorkingOverlay>>,
    },
}

/// The SDK stack without listeners. Only the embedded script host requests pictures.
pub(super) struct HostedStack {
    pub(super) dispatcher: Arc<Dispatcher>,
    pub(super) service: Arc<RunService>,
    pub(super) browser: Arc<BrowserLink>,
    pub(super) locks: Arc<Locks>,
    pub(super) trace: TraceSink,
    pub(super) store: TraceStore,
    pub(super) pictures: ReplayPictures,
    holders: Option<Arc<HolderFeed>>,
    pub(super) settings: Settings,
    pub(super) shutdown: CancellationToken,
    completions: Mutex<Vec<Completion>>,
    /// Off: the embedding has no host API to scrape and no startup environment to configure
    /// push, so its runs, ops and tabs record nothing, and it binds no vocabulary.
    telemetry: Telemetry,
    // Keep the verified directories pinned while SQLite and the holder log are open.
    #[cfg(windows)]
    _trace_dirs: [PrivateDirectory; 3],
}

impl HostedStack {
    pub(super) async fn start(
        options: HostedOptions,
        link: impl FnOnce(NativeCapabilities, Arc<TabRegistry>) -> Arc<BrowserLink>,
    ) -> Result<Arc<Self>, HostedError> {
        let read_dirs = options.read_dirs.clone();
        let config = options.config()?;
        Self::start_with_config(Host::Node(read_dirs), config, link).await
    }

    #[cfg(test)]
    pub(super) async fn start_with_env(
        options: HostedOptions,
        process_env: &dyn Fn(&str) -> Option<String>,
        link: impl FnOnce(NativeCapabilities, Arc<TabRegistry>) -> Arc<BrowserLink>,
    ) -> Result<Arc<Self>, HostedError> {
        let read_dirs = options.read_dirs.clone();
        let config = options.config_over(process_env)?;
        Self::start_with_config(Host::Node(read_dirs), config, link).await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the embedding's composition root: one top-to-bottom startup order, which split helpers would hide"
    )]
    pub(super) async fn start_with_config(
        host: Host,
        config: AppConfig,
        link: impl FnOnce(NativeCapabilities, Arc<TabRegistry>) -> Arc<BrowserLink>,
    ) -> Result<Arc<Self>, HostedError> {
        #[cfg(windows)]
        let trace_dirs = {
            let directory = config.env.trace_dir();
            task::spawn_blocking(move || private_trace_dirs(&directory))
                .await
                .map_err(HostedError::from_error)?
                .map_err(HostedError::from_error)?
        };
        let embedded = matches!(host, Host::Embedded { .. });
        let settings = match &host {
            Host::Embedded { policy, .. } => Settings::snapshot(
                &config.env.settings_file(),
                config.settings_defaults(),
                policy,
            )
            .await
            .map_err(HostedError)?,
            Host::Node(Some(dirs)) => {
                Settings::defaults(SettingsDefaults::new(dirs.clone()).map_err(HostedError)?)
            }
            Host::Node(None) => Settings::defaults(config.settings_defaults()),
        };
        let file_access = config.file_access(settings.clone());
        let store = app_runtime::open_trace(&config.env.trace_dir(), &config.env.replay)
            .await
            .map_err(HostedError::from_error)?;
        let redactor = Redactor::new(RedactionLimits::default());
        let pictures = ReplayPictures::default();
        let (queue, jobs) =
            if embedded && settings.trace_policy().screenshots == Screenshots::PerOperation {
                let (queue, jobs) = neo_trace::screenshot_queue();
                (Some(queue.for_replay(pictures.clone())), Some(jobs))
            } else {
                (None, None)
            };
        let trace = neo_trace::spawn_writer(
            &store,
            redactor,
            WriterConfig {
                metadata_only: matches!(
                    host,
                    Host::Embedded {
                        metadata_only: true,
                        ..
                    }
                ),
                replay_window: Defaults::REPLAY_WINDOW,
                ..WriterConfig::default()
            },
            queue,
        );
        if embedded {
            trace.record_policy(settings.trace_policy());
        }
        let telemetry = Telemetry::noop();
        let tabs = Arc::new(TabRegistry::new_with_telemetry(telemetry.clone()));
        let native =
            NativeCapabilities::from_browseros_version(config.launch.browseros_version.as_deref());
        let browser = link(native, Arc::clone(&tabs));
        let front = match &host {
            Host::Embedded { .. } => AgentFront::Desktop,
            Host::Node(_) => AgentFront::Isolated,
        };
        // Enable replay protection for every embedded host even when screenshots are off, so
        // sensitive-field probing always gates in-memory page metadata withholding.
        let playwright = PlaywrightFacade::start(
            Arc::clone(&browser),
            matches!(&config.env.hosted_mode, HostedMode::On),
            Arc::new(front),
            file_access,
            embedded.then_some(PicturePrivacy::Replay),
        );
        if let (Some(jobs), Host::Embedded { native_holds, .. }) = (jobs, &host) {
            let native_holds = Arc::clone(native_holds);
            let link = Arc::clone(&browser);
            let facade = Arc::clone(&playwright);
            let camera_tabs = Arc::clone(&tabs);
            tokio::spawn(async move {
                let session = link.linked().await;
                let entry = Arc::clone(facade.get().await);
                neo_http::spawn_replay_camera(
                    session,
                    link.viewports(),
                    jobs,
                    native_holds,
                    Arc::new(move |tab| {
                        entry.took_private_text(tab)
                            || entry.withholds_replay(tab)
                            || entry.refused_tab(tab).is_some()
                            || camera_tabs.is_reserved(tab)
                            || camera_tabs
                                .tab_url(tab)
                                .as_deref()
                                .is_some_and(url_scheme::refuses_page)
                    }),
                );
            });
        }
        let jev = config.jev_client();
        let solver = CaptchaSolver::new(config.captcha).map(Arc::new);
        let claims = Arc::new(PageClaims::default());
        let mut methods = RegistryBuilder::default();
        builtins::builtin_set(
            &mut methods,
            BuiltinDeps {
                script_cdp: config.launch.script_cdp,
                solver,
                jev,
                claims: Arc::clone(&claims),
                settings: settings.clone(),
                playwright: Arc::clone(&playwright),
            },
        )
        .map_err(HostedError::from_error)?;
        if let Host::Embedded {
            methods: registered,
            overlay,
            ..
        } = host
        {
            if let Some(overlay) = overlay {
                let _ = playwright.overlay.set(overlay);
            }
            let close = Arc::new(DesktopClose {
                browser: Arc::clone(&browser),
                port: config.launch.cdp_port,
            });
            let _ = playwright.desktop.set(Arc::clone(&close));
            for method in registered.iter() {
                method.register(&mut methods, &claims, &close)?;
            }
        }
        let takeover = Arc::new(TakeoverLock::default());
        let locks = Locks::new(store.clone(), trace.clone());
        let holds = Arc::new(HostHolds::default());
        if embedded {
            takeover.arm(Arc::clone(&locks));
            let claims = Arc::clone(&locks);
            holds.arm(move |tab| claims.hold(tab));
        }
        let dispatcher = Arc::new(Dispatcher::new(
            methods.build(),
            builtins::door_rules(&takeover, &claims),
            trace.clone(),
            Arc::clone(&browser),
            Arc::clone(&tabs),
            Observer::new(Arc::clone(&playwright) as _),
        ));
        let shutdown = CancellationToken::new();
        // Desktop keeps task ownership across restarts, but every tab belongs to the
        // browser or a task. Only the standalone sidecar reserves a permanent blank.
        let (holders, feed) = if embedded {
            let HolderTracking { holders, feed } =
                app_runtime::track_holders(&config.env.trace_dir(), &browser, &tabs).await;
            (Some(holders), Some(feed))
        } else {
            (None, None)
        };
        let service = RunService::new_with_config(
            RunServiceParts {
                dispatcher: Arc::clone(&dispatcher),
                browser: Arc::clone(&browser),
                tabs: Arc::clone(&tabs),
                store: store.clone(),
                settings: settings.clone(),
                trace: trace.clone(),
                shutdown: shutdown.clone(),
                orphan_grace: Defaults::ORPHAN_GRACE,
                blank_tab: None,
                holders,
                telemetry: telemetry.clone(),
            },
            config.env.memory.clone(),
            config.env.replay.clone(),
        );
        let ledger = Arc::clone(service.ledger());
        let _sampler = crate::memory_sampler::start(
            crate::memory_sampler::MemorySamplerParts {
                governor: service.governor(),
                realms: service.realms().clone(),
                ledger: Arc::clone(&ledger),
                tabs: Arc::clone(&tabs),
                holders: feed.as_ref().map(Arc::clone),
                trace_sqlite_pool_connections: u64::from(store.pool_max()),
            },
            &telemetry,
            shutdown.clone(),
        );
        tokio::spawn(app_runtime::housekeeping(
            TabJanitor::new(
                Arc::clone(&dispatcher),
                Arc::clone(&browser),
                Arc::clone(&tabs),
                holds,
                settings.clone(),
            ),
            trace.clone(),
            store.outputs().clone(),
            settings.clone(),
            Some(ledger),
            shutdown.clone(),
        ));
        if !embedded {
            time::timeout(Duration::from_secs(30), async {
                browser.linked().await;
                playwright.get().await;
            })
            .await
            .map_err(|error| HostedError(format!("connecting to BrowserOS: {error}")))?;
        }
        service.warm_realms();
        Ok(Arc::new(Self {
            dispatcher,
            service,
            store,
            pictures,
            holders: feed,
            browser,
            locks,
            trace,
            settings,
            shutdown,
            #[cfg(windows)]
            _trace_dirs: trace_dirs,
            completions: Mutex::default(),
            telemetry,
        }))
    }

    pub(super) async fn open_run(&self, timeout: Duration) -> Result<HostedRun, HostedError> {
        let mut run = {
            // Register before awaiting the initial listing. close cannot miss an opening run.
            let mut completions = self
                .completions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                return Err(HostedError("the hosted runtime is closed".to_owned()));
            }
            completions.retain(|completion| !completion.is_finished());
            let run = HostedRun::start(
                &self.dispatcher,
                &self.browser,
                &self.telemetry,
                self.shutdown.clone(),
                timeout,
                self.settings.tabs_scope(),
            )?;
            completions.push(run.completion());
            run
        };
        run.initialize(&self.service).await;
        Ok(run)
    }

    pub(super) fn stop(&self) {
        self.shutdown.cancel();
    }

    /// The handle every run, op and tab reports to, for tests that check it stays the no-op.
    #[cfg(test)]
    pub(super) fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    /// Behavior fixtures finish their runs before waiting for persistence. Their watchdog
    /// bounds test cleanup; the production close path keeps its one-second shutdown budget.
    #[cfg(test)]
    pub(super) async fn settle_fixture_trace(&self) -> Result<(), HostedError> {
        if self
            .completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|completion| !completion.is_finished())
        {
            return Err(HostedError("fixture still has unfinished runs".to_owned()));
        }
        self.stop();
        self.trace.flush().await.map_err(HostedError::from_error)
    }

    pub(super) async fn close(&self) -> Result<(), HostedError> {
        self.stop();
        let completions = self
            .completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for completion in completions {
            completion.wait().await?;
        }
        if let Some(holders) = &self.holders {
            time::timeout(Defaults::SHUTDOWN_DRAIN, self.service.drain_executions())
                .await
                .map_err(HostedError::from_error)?;
            // The writer waits for the first connection before it can restore or change the book.
            if self.browser.epoch().is_some() {
                time::timeout(Defaults::SHUTDOWN_FLUSH, holders.flush())
                    .await
                    .map_err(HostedError::from_error)?;
            }
        }
        time::timeout(Defaults::SHUTDOWN_FLUSH, self.trace.flush())
            .await
            .map_err(HostedError::from_error)?
            .map_err(HostedError::from_error)
    }
}

/// SQLite creates its own journals. Establish inheritable, current-user-only access before
/// opening the store. An existing file can have its own ACL, independent of its parent.
#[cfg(windows)]
fn private_trace_dirs(directory: &Path) -> io::Result<[PrivateDirectory; 3]> {
    let secure = |path: &Path| {
        clack_private_fs::create_dir_all(path)?;
        clack_private_fs::require_private_directory(path)
    };
    let root = secure(directory)?;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            clack_private_fs::require_private_file(&entry.path())?;
        }
    }
    Ok([
        root,
        secure(&directory.join("outputs"))?,
        secure(&directory.join("screenshots"))?,
    ])
}
