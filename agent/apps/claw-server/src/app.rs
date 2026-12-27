use crate::{
    analytics::{AnalyticsService, AnalyticsSink},
    api::http,
    config::Config,
    db::{
        AuditLog, DATABASE_FILENAME, Database, MigrationOutcome, RecordingIndex, SessionTabLedger,
        SkillsRepository,
    },
    error::{AppError, AppResult},
    runtime::ShutdownHandle,
    services::{
        agent_settings::AgentSettingsStore,
        audit::AuditWorker,
        browser::{BrowserService, TabRegistry},
        capture::{CaptureHub, CdpPortTransport, LiveSessionTabs},
        cockpit::{CockpitQuery, SessionVisualService, TabActivityRecord, TabActivityService},
        connectors::{
            Connectors, Deps as ConnectorDeps, EngineTabs,
            HostedProviderFactory as ConnectorHostedProviderFactory,
            PlanRules as ConnectorPlanRules, RULES as CONNECTOR_RULES,
            ReadDirsFn as ConnectorReadDirsFn, Waits as ConnectorWaits,
            default_hosted_provider_factory,
        },
        harness::HarnessService,
        harness_skills::{ManagedSkills, managed_skills},
        neo::{EngineLaunch, NeoEngine},
        page_hold::{PageHoldService, TakeoverHook},
        profiles::ProfileService,
        recordings::{LiveRecordingBus, RecordingIngestService, RecordingStore},
        replay::ReplayService,
        screenshots::ScreenshotService,
        session_efficiency::SessionEfficiencyService,
        sessions::{SessionStopReason, Sessions, TargetBindings},
        skill_runs::SkillRunService,
        skills::SkillService,
    },
    storage::JsonStore,
};
use axum::{Router, middleware};
use std::{env, ffi::OsString, path::PathBuf, sync::Arc, time::Duration};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub audit_log: Arc<AuditLog>,
    pub audit_worker: Arc<AuditWorker>,
    pub audit_settings: Arc<crate::services::audit_settings::AuditSettingsStore>,
    pub agent_settings: Arc<AgentSettingsStore>,
    pub session_tabs: Arc<SessionTabLedger>,
    pub recordings: Arc<RecordingStore>,
    pub recording_ingest: Arc<RecordingIngestService>,
    pub live_recordings: Arc<LiveRecordingBus>,
    pub replay: Arc<ReplayService>,
    pub screenshots: Arc<ScreenshotService>,
    pub tab_activity: Arc<TabActivityService>,
    pub tab_registry: Arc<TabRegistry>,
    pub harness: Arc<HarnessService>,
    pub skills: Arc<SkillService>,
    pub skill_runs: Arc<SkillRunService>,
    /// Skill drafts written from finished tasks, one per task, shared by every view of it.
    pub skill_drafts: Arc<crate::services::skill_draft::SkillDraftService>,
    pub ultrafast: Arc<crate::services::flow::switch::UltrafastSwitch>,
    /// Single-use answers to the "with your agent or without" question, minted per write flow.
    pub consent_tokens: Arc<crate::services::flow::consent::ConsentTokens>,
    pub(crate) open_skill_writes: Arc<crate::db::open_writes::OpenWrites>,
    pub(crate) pursue_writes: Arc<crate::db::pursue_writes::Store>,
    pub analytics: Arc<AnalyticsService>,
    pub error_reporter: Arc<crate::services::error_reporting::ErrorReporter>,
    pub feedback_cohort: Arc<crate::services::feedback_cohort::FeedbackCohort>,
    pub feedback_invites: Arc<crate::db::feedback_invite::FeedbackInviteRepository>,
    pub tool_calls_daily: Arc<crate::db::tool_calls_daily::ToolCallsDailyRepository>,
    /// What ultrafast did in each task, kept after the task's history is deleted.
    pub ultrafast_ledger: Arc<crate::db::ultrafast_ledger::UltrafastLedger>,
    pub profiles: Arc<ProfileService>,
    pub sessions: Arc<Sessions>,
    /// Saved native-profile intent is separate from agent profiles and live browser state.
    pub targets: Arc<TargetBindings>,
    pub session_efficiency: Arc<SessionEfficiencyService>,
    pub browser: Arc<BrowserService>,
    /// The production entrypoint owns startup. Tests construct a disabled engine.
    pub neo: NeoEngine,
    pub visuals: Arc<SessionVisualService>,
    /// Captures session tabs only while the cockpit watches them on `/api/v1/screencasts`.
    pub capture: Arc<CaptureHub>,
    pub cockpit: Arc<CockpitQuery>,
    pub help: Arc<crate::services::help::HelpRegistry>,
    /// Which tabs show the working overlay, and what the person's take over does.
    pub page_hold: Arc<PageHoldService>,
    pub claude_desktop: Arc<crate::services::claude_desktop::ClaudeDesktop>,
    pub extension_updates: Arc<crate::services::extension_updates::ExtensionUpdates>,
    /// ultrafast. Without a billing gateway in this build it reads as no plan and refuses the rest.
    pub billing: Arc<crate::services::billing::Billing>,
    /// Connectors service (accounts, actions, connect requests, private key custody).
    pub connectors: Arc<Connectors>,
    /// Default Downloads folder derived from the server's configured user home (`<home>/Downloads`),
    /// passed to `EmbeddedEngine` when `EngineLaunch` does not override it so tests never touch
    /// the host user's real Downloads directory.
    default_downloads_dir: PathBuf,
    /// The decisions worker pursue reaches the decision model and the writer through.
    pub decisions: Arc<crate::services::decisions::Decisions>,
    /// Where a release build reads whether ultrafast is on sale; `None` sells without asking.
    pub plan_offer: Option<crate::services::plan_offer::FlagSource>,
    pub shutdown: ShutdownHandle,
    /// How the data this server opened compares to the schema this build knows, published on
    /// `/system/info` so the app can prompt an update when the database is ahead of the server.
    pub migration: MigrationOutcome,
}

impl AppState {
    /// Opens a blank tab, reserves it in both the SDK and recording tab registries before scripts
    /// can observe it, and navigates it to `url`.
    pub async fn open_reserved_tab(
        &self,
        url: &str,
        window_id: Option<i64>,
        activate: bool,
    ) -> Result<
        (browseros_core::TabId, browseros_core::TargetId),
        crate::services::neo::EngineUnavailable,
    > {
        let (tab, target) = self.neo.open_reserved_tab(url, window_id, activate).await?;
        self.tab_registry.reserve_for_host(tab.0).await;
        Ok((tab, target))
    }

    /// Marks an already-open tab as reserved by the host in both the SDK and recording registries.
    pub async fn reserve_host_tab(&self, tab: browseros_core::TabId) {
        self.neo.reserve_tab(tab);
        self.tab_registry.reserve_for_host(tab.0).await;
    }
}

pub use crate::services::billing::ULTRAFAST_FEATURE;

/// Why the ultrafast switch moved, from where the plan stands now.
fn ultrafast_change_reason(
    on: bool,
    status: crate::services::billing::licence::Status,
) -> &'static str {
    use crate::services::billing::licence::Status;
    match (on, status) {
        (true, _) => "plan_added",
        (false, Status::Unpaid) => "unpaid",
        (false, _) => "plan_ended",
    }
}

/// Overall cap on how long a human-help request stays open before it is reaped, so a crashed or
/// non-looping agent never leaves a stale "needs you" request behind.
const HELP_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(20 * 60);

fn register_takeovers(
    sessions: &Sessions,
    help: Arc<crate::services::help::HelpRegistry>,
    connectors: Arc<Connectors>,
) -> TakeoverHook {
    // Compose both stop listeners on the single session stop hook: human help ends on every
    // teardown as before, while connector `asked` requests survive quiet completion and end
    // early only on an explicit stop by the person or a server shutdown (design 7.4).
    sessions.set_stop_hook(Arc::new({
        let help = help.clone();
        let connectors = connectors.clone();
        move |session, reason| {
            let help = help.clone();
            let connectors = connectors.clone();
            Box::pin(async move {
                help.finish_session(&session).await;
                if matches!(
                    reason,
                    SessionStopReason::OperatorStop | SessionStopReason::Shutdown
                ) {
                    connectors.task_stopped(&session).await;
                }
            })
        }
    }));
    Arc::new(move |owner, info| {
        let help = help.clone();
        Box::pin(async move {
            help.open_live(
                owner.id(),
                &owner.child_token(),
                crate::services::help::HelpOpenParams {
                    request_id: format!("help-{}", ulid::Ulid::new()),
                    reason: "You took over this page. Hand it back when you’re done.".to_owned(),
                    details: None,
                    resume_hint: None,
                    kind: None,
                    browser_tab_id: Some(info.tab_id.0),
                    url: Some(info.url),
                    title: Some(info.title),
                },
            )
            .await;
        })
    })
}

impl AppState {
    pub async fn start_neo(&self, mut launch: EngineLaunch) {
        if launch.downloads_dir().is_none() {
            let resolved = std::path::absolute(&self.default_downloads_dir)
                .unwrap_or_else(|_| self.default_downloads_dir.clone());
            launch = launch.with_downloads_dir(resolved);
        }
        self.neo
            .start(
                launch,
                self.page_hold.clone(),
                self.visuals.native_holds.clone(),
                async |sdk| {
                    self.help.attach_engine(sdk).await;
                },
            )
            .await;
    }

    /// The server's state, with the billing gateway this build compiles in.
    pub async fn new(config: Arc<Config>) -> AppResult<Self> {
        let home = resolve_user_home_with(|name| env::var_os(name))?;
        let billing = crate::services::billing::BillingConfig::for_build(config.dev_mode);
        let mut state = Self::new_with_home_and_billing(config, home, billing).await?;
        if state.billing.is_available()
            && crate::services::plan_offer::sells_behind_flag(state.config.dev_mode)
        {
            // Closed until PostHog says otherwise, or the last answer this computer saved.
            let offered =
                crate::services::plan_offer::load_cached(&state.config.browserclaw_dir).await;
            state.billing.set_offered(offered.unwrap_or(false));
            state.plan_offer = crate::services::plan_offer::flag_source(
                state.config.dev_mode,
                state.analytics.remote_config_credentials(),
            );
        }
        Ok(state)
    }

    /// State under another home with no billing gateway, so a test never reaches a real one.
    /// Tests that need a gateway pass a local one to [`Self::new_with_home_and_billing`].
    pub async fn new_with_home(config: Arc<Config>, home_dir: PathBuf) -> AppResult<Self> {
        Self::new_with_home_and_billing(config, home_dir, None).await
    }

    pub async fn new_with_home_and_billing(
        config: Arc<Config>,
        home_dir: PathBuf,
        billing_config: Option<crate::services::billing::BillingConfig>,
    ) -> AppResult<Self> {
        let decisions = Arc::new(crate::services::decisions::Decisions::for_build());
        let hosted_factory = default_hosted_provider_factory(decisions.url());
        Self::new_inner(
            config,
            home_dir,
            billing_config,
            None,
            decisions,
            hosted_factory,
            ConnectorWaits::default(),
            CONNECTOR_RULES,
        )
        .await
    }

    /// Test-only constructor injecting a custom hosted connector factory, billing handle, waits,
    /// and plan rules while preserving identical `EngineTabs`, SQLite database, and stop hooks.
    #[cfg(any(test, debug_assertions))]
    pub async fn new_with_test_connectors(
        config: Arc<Config>,
        home_dir: PathBuf,
        billing: crate::services::billing::Billing,
        hosted_provider_factory: Option<ConnectorHostedProviderFactory>,
        waits: ConnectorWaits,
        rules: ConnectorPlanRules,
    ) -> AppResult<Self> {
        Self::new_inner(
            config,
            home_dir,
            None,
            Some(billing),
            Arc::new(crate::services::decisions::Decisions::for_build()),
            hosted_provider_factory,
            waits,
            rules,
        )
        .await
    }

    /// Test-only constructor wiring custom decisions, billing config, and hosted connector factory
    /// so tests can run against an in-process relay without mutating global environment variables.
    #[cfg(any(test, debug_assertions))]
    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_test_hosted_connectors(
        config: Arc<Config>,
        home_dir: PathBuf,
        billing_config: Option<crate::services::billing::BillingConfig>,
        decisions: Arc<crate::services::decisions::Decisions>,
        hosted_provider_factory: Option<ConnectorHostedProviderFactory>,
        waits: ConnectorWaits,
        rules: ConnectorPlanRules,
    ) -> AppResult<Self> {
        Self::new_inner(
            config,
            home_dir,
            billing_config,
            None,
            decisions,
            hosted_provider_factory,
            waits,
            rules,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn new_inner(
        config: Arc<Config>,
        home_dir: PathBuf,
        billing_config: Option<crate::services::billing::BillingConfig>,
        billing_override: Option<crate::services::billing::Billing>,
        decisions: Arc<crate::services::decisions::Decisions>,
        connector_hosted_factory: Option<ConnectorHostedProviderFactory>,
        connector_waits: ConnectorWaits,
        connector_rules: ConnectorPlanRules,
    ) -> AppResult<Self> {
        tokio::fs::create_dir_all(&config.browserclaw_dir).await?;
        let store = JsonStore::new(config.browserclaw_dir.clone());
        let targets = TargetBindings::load(store.clone()).await?;
        let database = Database::open(config.browserclaw_dir.join(DATABASE_FILENAME)).await?;
        let migration = database.migration_outcome().clone();
        let audit_log = Arc::new(AuditLog::new(database.clone()));
        let audit_settings = Arc::new(
            crate::services::audit_settings::AuditSettingsStore::new(&config.browserclaw_dir).await,
        );
        let agent_settings = Arc::new(AgentSettingsStore::load(store.clone()).await);
        let session_tabs = Arc::new(SessionTabLedger::new(database.clone()));
        let recording_index = Arc::new(RecordingIndex::new(database.clone()));
        session_tabs.release_all_open().await?;
        let recordings = RecordingStore::new(
            config.browserclaw_dir.join("recordings"),
            config.browserclaw_dir.join("replays"),
            recording_index.clone(),
            50,
            Duration::from_secs(30),
        );
        let replay = ReplayService::new(recordings.clone(), recording_index);
        let screenshots = Arc::new(ScreenshotService::new(
            config.browserclaw_dir.join("screenshots"),
            audit_log.clone(),
        ));
        let analytics = Arc::new(
            AnalyticsService::new(&config.browserclaw_dir)
                .await?
                .with_playwright_run(),
        );
        let analytics_sink: Arc<dyn AnalyticsSink> = analytics.clone();
        // Shares the analytics install id, so a failure report and a product event are
        // the same anonymous install and neither adds a new identifier.
        let error_reporter = Arc::new(crate::services::error_reporting::ErrorReporter::from_env(
            crate::db::run_error_budget::RunErrorBudgetRepository::new(database.clone()),
            analytics.get_state().await.distinct_id,
            &config.browserclaw_dir.join("logs"),
        ));
        let feedback_cohort = Arc::new(crate::services::feedback_cohort::FeedbackCohort::new());
        let feedback_invites = Arc::new(crate::db::feedback_invite::FeedbackInviteRepository::new(
            database.clone(),
        ));
        let tool_calls_daily = Arc::new(
            crate::db::tool_calls_daily::ToolCallsDailyRepository::new(database.clone()),
        );
        let open_skill_writes = Arc::new(crate::db::open_writes::OpenWrites::new(database.clone()));
        let pursue_writes = Arc::new(crate::db::pursue_writes::Store::new(database.clone()));
        let ultrafast_ledger = Arc::new(crate::db::ultrafast_ledger::UltrafastLedger::new(
            database.clone(),
        ));
        let ManagedSkills {
            plain: skill,
            ultrafast: ultrafast_skill,
        } = managed_skills(config.behavior.tab_grouping)?;
        let default_downloads_dir = home_dir.join("Downloads");
        let claude_desktop = Arc::new(crate::services::claude_desktop::ClaudeDesktop::new(
            &home_dir,
            config.browserclaw_dir.join("claude-desktop"),
        ));
        let harness = Arc::new(
            HarnessService::new_with_managed_skill(
                config.browserclaw_dir.join("mcp-manager"),
                config.browserclaw_dir.join("harness-integrations"),
                home_dir,
                skill,
                analytics_sink.clone(),
            )
            .with_ultrafast_skill(ultrafast_skill)
            .with_read_only(config.dev_mode),
        );
        let skill_drafts = Arc::new(crate::services::skill_draft::SkillDraftService::new(
            SkillsRepository::new(database.clone()),
        ));
        let skills = Arc::new(
            SkillService::new(
                SkillsRepository::new(database.clone()),
                harness.clone(),
                config.browserclaw_dir.join("skills"),
            )
            .with_analytics(analytics_sink.clone()),
        );
        if let Err(error) = skills.sync_run_instructions().await {
            tracing::warn!(%error, "could not sync skill run instructions");
        }
        let skill_runs = Arc::new(SkillRunService::new_with_analytics(
            SkillsRepository::new(database.clone()),
            audit_log.clone(),
            analytics_sink.clone(),
        ));
        let profiles = Arc::new(ProfileService::new(store.clone()));
        let session_efficiency = Arc::new(SessionEfficiencyService::new_with_analytics(
            database.clone(),
            analytics_sink.clone(),
        ));
        let sessions = Sessions::new_with_analytics(
            audit_log.clone(),
            session_tabs.clone(),
            config.session_idle,
            config.session_complete_idle,
            config.session_retention,
            config.session_sweep_interval,
            analytics_sink,
        );
        sessions.set_target_bindings(targets.clone());
        let tab_registry = TabRegistry::new(session_tabs.clone(), sessions.ownership());
        let browser = BrowserService::new(
            config.cdp_port,
            sessions.ownership(),
            tab_registry.clone(),
            config.native.capabilities,
        );
        let live_recordings = LiveRecordingBus::new();
        let recording_ingest = RecordingIngestService::new(
            recordings.clone(),
            browser.clone(),
            tab_registry.clone(),
            live_recordings.clone(),
        );
        let tab_activity = Arc::new(TabActivityService::default());
        let visuals = SessionVisualService::new(
            sessions.clone(),
            session_tabs.clone(),
            browser.clone(),
            tab_activity.clone(),
            Arc::new(
                browseros_core::capture_holds::CaptureHolds::open(&config.browserclaw_dir).await,
            ),
        );
        let shutdown = ShutdownHandle::new();
        let capture = CaptureHub::new(
            Arc::new(LiveSessionTabs::new(
                sessions.clone(),
                audit_log.clone(),
                visuals.clone(),
            )),
            Arc::new(CdpPortTransport::new(config.cdp_port)),
            shutdown.child_token(),
        );
        let audit_worker = AuditWorker::new(audit_log.clone());
        sessions.set_audit_flush_hook(Arc::new({
            let audit_worker = Arc::downgrade(&audit_worker);
            move |session_id| {
                let audit_worker = audit_worker.clone();
                Box::pin(async move {
                    let audit_worker = audit_worker.upgrade().ok_or_else(|| {
                        AppError::Internal(
                            "audit worker unavailable during session flush".to_string(),
                        )
                    })?;
                    audit_worker.flush_session(&session_id).await
                })
            }
        }));
        let cockpit = Arc::new(CockpitQuery::new(
            sessions.clone(),
            profiles.clone(),
            audit_log.clone(),
            session_tabs.clone(),
            browser.clone(),
            tab_activity.clone(),
        ));
        let neo = NeoEngine::disabled("the Playwright engine has not been started");
        let billing = Arc::new(match billing_override {
            Some(billing) => billing,
            None => {
                crate::services::billing::Billing::open(
                    billing_config,
                    config.browserclaw_dir.clone(),
                    shutdown.child_token(),
                )
                .await
            }
        });
        let connector_tabs = Arc::new(EngineTabs::new(
            browser.clone(),
            tab_registry.clone(),
            neo.clone(),
        ));
        let neo_for_dirs = neo.clone();
        let fallback_downloads = std::path::absolute(&default_downloads_dir)
            .unwrap_or_else(|_| default_downloads_dir.clone());
        let read_dirs: ConnectorReadDirsFn = Arc::new(move || {
            let dirs = neo_for_dirs.read_dirs();
            if !dirs.is_empty() {
                return dirs;
            }
            if matches!(
                neo_for_dirs.state(),
                crate::services::neo::EngineState::Ready
            ) {
                return Vec::new();
            }
            vec![fallback_downloads.clone()]
        });
        let connectors = Arc::new(Connectors::new(ConnectorDeps {
            db: database,
            tabs: connector_tabs,
            billing: (*billing).clone(),
            rules: connector_rules,
            waits: connector_waits,
            hosted_provider_factory: connector_hosted_factory,
            cancel: shutdown.child_token(),
            read_dirs,
        }));
        let help = Arc::new(crate::services::help::HelpRegistry::new(HELP_MAX_WAIT));
        let takeovers = register_takeovers(&sessions, help.clone(), connectors.clone());
        let page_hold = PageHoldService::new(
            config.behavior.working_overlay,
            takeovers,
            agent_settings.clone(),
            sessions.clone(),
            browser.clone(),
            analytics.clone(),
        );
        page_hold.spawn(shutdown.child_token());
        sessions.set_completion_hook(Arc::new({
            let session_efficiency = session_efficiency.clone();
            let skill_runs = skill_runs.clone();
            let page_hold = page_hold.clone();
            move |session_id| {
                skill_runs.spawn_finalize(session_id.clone());
                let page_hold = page_hold.clone();
                let owner = crate::ids::SessionId::new(session_id.clone());
                tokio::spawn(async move { page_hold.finish_session(&owner).await });
                let _ = session_efficiency.queue_finalize(session_id);
            }
        }));
        Ok(Self {
            config,
            audit_log,
            audit_worker,
            audit_settings,
            agent_settings,
            session_tabs,
            recordings,
            recording_ingest,
            live_recordings,
            replay,
            screenshots,
            tab_activity,
            tab_registry,
            harness,
            skills,
            skill_runs,
            skill_drafts,
            ultrafast: Arc::default(),
            consent_tokens: Arc::default(),
            open_skill_writes,
            pursue_writes,
            analytics,
            error_reporter,
            feedback_cohort,
            feedback_invites,
            tool_calls_daily,
            ultrafast_ledger,
            profiles,
            sessions,
            targets,
            session_efficiency,
            browser,
            neo,
            visuals,
            capture,
            cockpit,
            help,
            page_hold,
            claude_desktop,
            extension_updates: Arc::default(),
            billing,
            connectors,
            default_downloads_dir,
            decisions,
            plan_offer: None,
            shutdown,
            migration,
        })
    }

    /// Whether saved skills compile into ultrafast flows. Off by default, so skills save and run
    /// the regular way.
    #[must_use]
    pub fn ultrafast_enabled(&self) -> bool {
        self.ultrafast.is_on()
    }

    /// Native features the plan keeps from agents on this computer. Choosing a browser profile
    /// comes with ultrafast for regular users, so without it every task stays in the original
    /// Default profile. A plan change takes effect on the next call. Connected agents hear
    /// about it through the same tool-list change that ultrafast sends.
    #[must_use]
    pub fn withheld_features(&self) -> browseros_core::WithheldFeatures {
        if self.ultrafast_enabled() {
            browseros_core::WithheldFeatures::none()
        } else {
            browseros_core::WithheldFeatures::none()
                .with(browseros_core::NativeFeature::ProfileTargeting)
        }
    }

    /// Follows the plan: ultrafast is on while it includes it. When that changes, SKILL.md files
    /// and the guide installed in connected agents follow, and those agents hear about it through
    /// their tool list. Returns whether it changed.
    pub async fn sync_ultrafast_with_plan(&self) -> bool {
        let plan = self.billing.plan().await;
        let on = plan
            .features
            .iter()
            .any(|enabled| enabled == ULTRAFAST_FEATURE);
        self.connectors.sync_with_plan().await;
        let changed = self.ultrafast.set(on);
        // Outside the change check: a switch pinned on at startup never reports a change, and the
        // guide only re-installs when its own state moves.
        if let Err(error) = self
            .harness
            .set_ultrafast_skill(self.ultrafast_enabled())
            .await
        {
            tracing::warn!(error = %error, "agent guide sync failed");
        }
        // Outside the change check too, so a switch already on at startup still gets its date.
        if let Err(error) = self.record_ultrafast_start().await {
            tracing::warn!(error = %error, "ultrafast start date not saved");
        }
        if !changed {
            return false;
        }
        let mut properties = serde_json::json!({
            "on": on,
            "reason": ultrafast_change_reason(on, plan.status),
        });
        if let Some(trial) = plan.trial {
            properties["trial"] = serde_json::json!(trial);
        }
        self.analytics.capture(
            crate::analytics::events::ULTRAFAST_STATE_CHANGED,
            properties,
        );
        if let Err(error) = self.skills.sync_skill_md(self.ultrafast_enabled()).await {
            tracing::warn!(error = %error, "skill file sync failed");
        }
        true
    }

    /// Saves the day this computer got ultrafast, the first time the switch is on: the earlier of
    /// now and the first ultrafast run, so a computer that used it before keeps those savings.
    async fn record_ultrafast_start(&self) -> AppResult<()> {
        if !self.ultrafast_enabled() {
            return Ok(());
        }
        let store = JsonStore::new(self.config.browserclaw_dir.clone());
        if crate::services::ultrafast_meter::saved_since(&store)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let history = self.audit_log.all_ultrafast_sessions().await?;
        let kept = self.ultrafast_ledger.all().await?;
        let first_run = history
            .iter()
            .map(|session| session.first_run_at)
            .chain(kept.iter().map(|record| record.first_run_at))
            .min();
        crate::services::ultrafast_meter::since(
            &store,
            true,
            first_run,
            crate::clock::now_epoch_ms(),
        )
        .await?;
        Ok(())
    }

    pub async fn live_tab_activity(&self) -> Vec<TabActivityRecord> {
        let session = self.browser.session().await;
        self.tab_activity.snapshot(session.as_deref()).await
    }

    /// Reports one-time startup conditions worth seeing remotely. Right now that is the database
    /// having been migrated by a newer BrowserOS neo (read-forward), which the server survives but
    /// which signals a version skew the user should resolve by updating. Consent-gated and drawn
    /// from the shared daily budget, so it cannot exceed the cap or report without consent.
    pub async fn report_startup_state(&self) {
        let MigrationOutcome::DatabaseAhead { unknown } = &self.migration else {
            return;
        };
        let consent = self.analytics.get_state().await.consent;
        self.error_reporter
            .report_error(
                consent,
                "startup",
                "database_ahead".to_string(),
                Some(unknown.join(",")),
                crate::clock::now_epoch_ms(),
            )
            .await;
    }
}

fn resolve_user_home_with(mut lookup: impl FnMut(&str) -> Option<OsString>) -> AppResult<PathBuf> {
    for variable in ["HOME", "USERPROFILE"] {
        if let Some(value) = lookup(variable).filter(|value| !value.is_empty()) {
            return Ok(PathBuf::from(value));
        }
    }
    Err(AppError::Internal(
        "Cannot resolve the user home directory because neither HOME nor USERPROFILE is set"
            .to_string(),
    ))
}

pub fn build_router(state: AppState) -> Router {
    http::router(state.clone())
        .with_state(state)
        .layer(middleware::from_fn(http::request_context))
}

#[cfg(test)]
mod tests {
    use super::{AppState, resolve_user_home_with, ultrafast_change_reason};
    use crate::{config::Config, db::DATABASE_FILENAME, services::billing::licence::Status};
    use std::{collections::BTreeMap, ffi::OsString, sync::Arc, time::Duration};
    use tempfile::tempdir;

    #[test]
    fn ultrafast_changes_say_why_from_the_plan() {
        assert_eq!(ultrafast_change_reason(true, Status::Active), "plan_added");
        assert_eq!(ultrafast_change_reason(false, Status::None), "plan_ended");
        assert_eq!(ultrafast_change_reason(false, Status::Unpaid), "unpaid");
    }

    #[tokio::test]
    async fn new_with_home_uses_browserclaw_database_without_touching_old_file()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let browserclaw_dir = dir.path().join("browserclaw");
        tokio::fs::create_dir_all(&browserclaw_dir).await?;
        let old_database = browserclaw_dir.join("audit.sqlite");
        let old_contents = b"old database stays untouched";
        tokio::fs::write(&old_database, old_contents).await?;
        let config = Arc::new(Config {
            server_port: 9200,
            cdp_port: 49337,
            proxy_port: None,
            resources_dir: dir.path().join("resources"),
            browserclaw_dir: browserclaw_dir.clone(),
            session_idle: Duration::from_secs(300),
            session_complete_idle: Duration::from_secs(300),
            mcp_transport_idle: Duration::from_secs(300),
            session_retention: Duration::from_secs(7_200),
            session_sweep_interval: Duration::from_secs(60),
            replay_retention_days: 7,
            dev_mode: false,
            native: Default::default(),
            behavior: Default::default(),
            behavior_ignored: Vec::new(),
        });

        AppState::new_with_home(config, dir.path().join("home")).await?;

        assert_eq!(DATABASE_FILENAME, "browserclaw.sqlite");
        assert!(browserclaw_dir.join(DATABASE_FILENAME).is_file());
        assert_eq!(tokio::fs::read(old_database).await?, old_contents);
        Ok(())
    }

    #[tokio::test]
    async fn a_test_app_has_no_billing_gateway_in_any_build() -> anyhow::Result<()> {
        for dev_mode in [false, true] {
            let dir = tempdir()?;
            let config = Arc::new(Config {
                server_port: 9200,
                cdp_port: 49337,
                proxy_port: None,
                resources_dir: dir.path().join("resources"),
                browserclaw_dir: dir.path().join("browserclaw"),
                session_idle: Duration::from_secs(300),
                session_complete_idle: Duration::from_secs(300),
                mcp_transport_idle: Duration::from_secs(300),
                session_retention: Duration::from_secs(7_200),
                session_sweep_interval: Duration::from_secs(60),
                replay_retention_days: 7,
                dev_mode,
                native: Default::default(),
                behavior: Default::default(),
                behavior_ignored: Vec::new(),
            });
            let state = AppState::new_with_home(config, dir.path().join("home")).await?;
            assert!(!state.billing.is_available(), "dev_mode {dev_mode}");
        }
        Ok(())
    }

    #[test]
    fn harness_skills_home_resolution_prefers_home_then_userprofile()
    -> Result<(), Box<dyn std::error::Error>> {
        let unix = BTreeMap::from([
            ("HOME", OsString::from("/users/unix")),
            ("USERPROFILE", OsString::from("C:\\Users\\windows")),
        ]);
        assert_eq!(
            resolve_user_home_with(|name| unix.get(name).cloned())?,
            std::path::PathBuf::from("/users/unix")
        );

        let windows = BTreeMap::from([("USERPROFILE", OsString::from("C:\\Users\\windows"))]);
        assert_eq!(
            resolve_user_home_with(|name| windows.get(name).cloned())?,
            std::path::PathBuf::from("C:\\Users\\windows")
        );
        Ok(())
    }

    #[test]
    fn harness_skills_home_resolution_rejects_missing_or_empty_variables() {
        let error = resolve_user_home_with(|name| match name {
            "HOME" => Some(OsString::new()),
            _ => None,
        })
        .err()
        .map(|error| error.to_string());
        assert_eq!(
            error.as_deref(),
            Some(
                "Cannot resolve the user home directory because neither HOME nor USERPROFILE is set"
            )
        );
    }

    #[tokio::test]
    async fn stop_hook_composes_human_help_and_connectors_by_reason() -> anyhow::Result<()> {
        use super::{
            AuditLog, Connectors, Database, SessionTabLedger, Sessions, register_takeovers,
        };
        use crate::identity::{ClientIdentity, ClientInfo};
        use crate::services::billing::Billing;
        use crate::services::connectors::provider::synthetic::Synthetic;
        use crate::services::connectors::{
            Access, Confirm, ConnectAsk, ConnectState, Deps, FakePersonTabs, RULES, RequestId,
            Waits,
        };
        use crate::services::help::HelpOpenParams;
        use browseros_core::TabId;
        use claw_api::models::ConnectorRequestStatus;
        use tokio_util::sync::CancellationToken;

        let dir = tempdir()?;
        let browserclaw_dir = dir.path().join("browserclaw");
        tokio::fs::create_dir_all(&browserclaw_dir).await?;
        let db = Database::open(browserclaw_dir.join(DATABASE_FILENAME)).await?;
        let audit_log = Arc::new(AuditLog::new(db.clone()));
        let session_tabs = Arc::new(SessionTabLedger::new(db.clone()));
        let sessions = Sessions::new(
            audit_log,
            session_tabs,
            Duration::from_secs(300),
            Duration::from_secs(300),
            Duration::from_secs(300),
            Duration::from_secs(60),
        );
        let help = Arc::new(crate::services::help::HelpRegistry::new(
            Duration::from_secs(60),
        ));

        let synth = Synthetic::with_default_fixture();
        let tabs = Arc::new(FakePersonTabs::empty());
        let cockpit_tab = TabId(900);
        tabs.add_window(1, "live-profile-1", true);
        tabs.add_cockpit_tab(cockpit_tab, 1, Some("live-profile-1".to_string()));
        let connectors = Arc::new(Connectors::new(Deps {
            db,
            tabs,
            billing: Billing::for_test(true),
            rules: RULES,
            waits: Waits::default(),
            hosted_provider_factory: Some(synth.hosted_factory()),
            cancel: CancellationToken::new(),
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        }));

        // Install the exact production stop-hook composition from `app.rs`.
        let _ = register_takeovers(&sessions, help.clone(), connectors.clone());

        let client_info = ClientInfo {
            name: "claude-code".to_string(),
            version: "1.0.0".to_string(),
            title: None,
        };
        let agent = ClientIdentity::resolve(&client_info, &[]);

        // 1. Quiet completion: human help ends, connector `asked` request survives.
        let quiet_sess = sessions.mint(agent.clone(), client_info.clone()).await?;
        help.open(
            quiet_sess.id(),
            HelpOpenParams {
                request_id: "hq1".to_string(),
                reason: "Need login".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(1),
                url: None,
                title: None,
            },
        )
        .await;
        let quiet_ask = connectors
            .connect(
                ConnectAsk::ByAgent {
                    connector: "gmail".to_string(),
                    label: "quiet".to_string(),
                    reason: None,
                    asked_by: Some("Claude Code".to_string()),
                    session: quiet_sess.id().clone(),
                },
                Duration::ZERO,
            )
            .await?;
        let quiet_req_id = match quiet_ask {
            ConnectState::Waiting(r) => RequestId::new(r.id),
            other => panic!("expected Waiting, got {other:?}"),
        };
        sessions
            .remove(quiet_sess.id(), "closed", Some("completed"))
            .await?;
        assert!(
            help.get(quiet_sess.id()).await.is_none(),
            "human help must still end on quiet completion"
        );
        assert_eq!(
            connectors
                .overview(None)
                .await?
                .request
                .as_ref()
                .map(|r| r.id.as_str()),
            Some(quiet_req_id.as_str()),
            "asked connect request must survive quiet completion"
        );
        connectors.cancel(&quiet_req_id).await?;

        // 2. Operator stop while `asked`: both human help and `asked` request end.
        let stop_sess = sessions.mint(agent.clone(), client_info.clone()).await?;
        help.open(
            stop_sess.id(),
            HelpOpenParams {
                request_id: "hs1".to_string(),
                reason: "Need login".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(1),
                url: None,
                title: None,
            },
        )
        .await;
        let stop_ask = connectors
            .connect(
                ConnectAsk::ByAgent {
                    connector: "gmail".to_string(),
                    label: "stopped".to_string(),
                    reason: None,
                    asked_by: Some("Claude Code".to_string()),
                    session: stop_sess.id().clone(),
                },
                Duration::ZERO,
            )
            .await?;
        assert!(matches!(stop_ask, ConnectState::Waiting(_)));
        sessions.cancel_by_session(stop_sess.id()).await?;
        assert!(help.get(stop_sess.id()).await.is_none());
        assert!(
            connectors.overview(None).await?.request.is_none(),
            "operator stop must drop the session's asked request"
        );

        // 3. Operator stop while `authorizing`: human help ends, `authorizing` request stays open.
        let auth_sess = sessions.mint(agent.clone(), client_info.clone()).await?;
        help.open(
            auth_sess.id(),
            HelpOpenParams {
                request_id: "ha1".to_string(),
                reason: "Need login".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(1),
                url: None,
                title: None,
            },
        )
        .await;
        let auth_ask = connectors
            .connect(
                ConnectAsk::ByAgent {
                    connector: "gmail".to_string(),
                    label: "authorizing-label".to_string(),
                    reason: None,
                    asked_by: Some("Claude Code".to_string()),
                    session: auth_sess.id().clone(),
                },
                Duration::ZERO,
            )
            .await?;
        let auth_req_id = match auth_ask {
            ConnectState::Waiting(r) => RequestId::new(r.id),
            other => panic!("expected Waiting, got {other:?}"),
        };
        connectors
            .confirm(
                &auth_req_id,
                Confirm::Continue {
                    access: Access::Read,
                    from: Some(cockpit_tab),
                },
            )
            .await?;
        sessions.cancel_by_session(auth_sess.id()).await?;
        assert!(help.get(auth_sess.id()).await.is_none());
        assert_eq!(
            connectors
                .overview(None)
                .await?
                .request
                .as_ref()
                .map(|r| r.status),
            Some(ConnectorRequestStatus::Authorizing),
            "operator stop must leave an authorizing request alone"
        );
        connectors.cancel(&auth_req_id).await?;

        // 4. Shutdown while `asked`: both human help and `asked` request end.
        let shut_sess = sessions.mint(agent, client_info).await?;
        help.open(
            shut_sess.id(),
            HelpOpenParams {
                request_id: "hsh1".to_string(),
                reason: "Need login".to_string(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(1),
                url: None,
                title: None,
            },
        )
        .await;
        let shut_ask = connectors
            .connect(
                ConnectAsk::ByAgent {
                    connector: "gmail".to_string(),
                    label: "shutdown-label".to_string(),
                    reason: None,
                    asked_by: Some("Claude Code".to_string()),
                    session: shut_sess.id().clone(),
                },
                Duration::ZERO,
            )
            .await?;
        assert!(matches!(shut_ask, ConnectState::Waiting(_)));
        sessions.shutdown().await?;
        assert!(help.get(shut_sess.id()).await.is_none());
        assert!(
            connectors.overview(None).await?.request.is_none(),
            "shutdown must drop open asked requests"
        );

        Ok(())
    }
}
