use crate::{
    AppState, VERSION,
    api::mcp::{
        dispatch::{ToolCall, ToolIdentity, dispatch_tool_call, linked_cancel_token},
        effects::tab_groups::apply_agent_tab_group_title_in_scope,
        hosted,
        naming::session_group_title,
        page_naming::{self, NamedPage},
        prompt::mcp_instructions,
        session_handle, tab_grouping,
    },
    config::{ServerMode, TabGrouping},
    error::AppResult,
    identity::{ClientIdentity, ClientInfo, ProfileView},
    ids::SessionId,
    services::{
        agent_settings::HumanHelp,
        help::{HelpEntry, HelpOpenParams},
        neo::methods::Gate,
        sessions::{ClawTargetStore, RetirementCause, Session},
        skills::{
            CreateSkill, SkillDetailView, SkillOrigin, SuppliedSections, has_playwright_marker,
        },
    },
};
use browseros_core::target::BrowserView;
use browseros_mcp::{OutputFileAccess, TargetStore, ToolDef};
use claw_api::models::HelpRequestKind;
use rmcp::{
    ErrorData as McpError, RoleServer,
    handler::server::ServerHandler,
    model::{
        CacheScope, CallToolRequestMethod, CallToolRequestParams, CallToolResponse, CallToolResult,
        Implementation, InitializeRequestParams, InitializeResult, JsonObject, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, SubscriptionFilter, Tool,
    },
    service::{NotificationContext, Peer, RequestContext, SubscriptionContext},
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::warn;
use ulid::Ulid;

const SERVER_NAME: &str = "browseros-neo";
const SERVER_TITLE: &str = "BrowserOS neo";
const SUMMARY_MAX_LEN: usize = 200;
const AGENT_NAME_ARG: &str = "agentName";
const HOSTED_AGENT_NAME_TASK_SENTENCE: &str = "Put your task name in taskName, not here.";
mod playwright;
mod pursue;
mod task_description;
mod ultrafast;

pub(super) use crate::services::neo::methods::{
    AWAIT_HELP_TOOL_NAME, MARK_SKILL_RUN_TOOL_NAME, NAME_SESSION_TOOL_NAME, PURSUE_TOOL_NAME,
    REQUEST_HELP_TOOL_NAME, RUN_SKILL_TOOL_NAME, SAVE_SKILL_TOOL_NAME,
};
const HUMAN_HELP_OFF_MESSAGE: &str = "Human help is turned off in BrowserOS neo settings. Do not wait for a human here: stop and tell the user in your chat what you need.";
/// How long each wait call blocks before returning a `waiting` status. Short enough to stay under
/// any reasonable client tool-call timeout so an agent that cannot hold a long call just re-calls.
const HELP_WAIT_CHUNK: std::time::Duration = std::time::Duration::from_secs(75);

/// Whether a handle-less modern call opens a task or runs ephemerally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandlelessStart {
    /// A genuine opener may mint a persisted task session.
    OpenTask,
    /// A pure-utility probe runs without ever surfacing as a task.
    Ephemeral,
}

/// Read-only hosted probes should not create standalone tasks in the cockpit.
/// The first action on a reused handle promotes its ephemeral session.
/// `tabs` is split by its action: `list` and `active` only read, so they stay ephemeral,
/// but `new` and `close` mutate browser state and must leave a task record rather than run
/// unrecorded. The action is read from the call arguments, defaulting to the tool's own
/// `list` default when absent.
fn handleless_start_for(tool: &str, raw_args: &Value) -> HandlelessStart {
    match tool {
        "tabs" => match raw_args.get("action").and_then(Value::as_str) {
            Some("new") | Some("close") => HandlelessStart::OpenTask,
            _ => HandlelessStart::Ephemeral,
        },
        "browser_target" => HandlelessStart::Ephemeral,
        _ => HandlelessStart::OpenTask,
    }
}

/// Owns one MCP transport lifetime. Drop best-effort schedules removal of a started
/// server session, which records its end and begins retained-group handling.
pub struct ClawMcpService {
    state: AppState,
    catalog: Arc<Vec<ToolDef>>,
    /// The connection uses the same tool family for discovery, admission and dispatch.
    playwright: Option<playwright::Playwright>,
    output_files: OutputFileAccess,
    lifecycle: Arc<Mutex<ServiceLifecycle>>,
    fallback_session_id: SessionId,
    closed: AtomicBool,
}

#[derive(Default)]
struct ServiceLifecycle {
    client_info: Option<ClientInfo>,
    session_id: Option<SessionId>,
    /// The legacy transport session this service serves, kept apart from `session_id`,
    /// which moves to a successor task when the first one ends.
    transport: Option<SessionId>,
    started: bool,
    /// Whether this connection has already been told its session went away.
    ///
    /// A legacy connection is identified by its transport session, so unlike a stateless
    /// caller it has no handle it can drop. Refusing it once honours the user's Stop and
    /// gives the agent something to report; refusing it forever wedges the connection until
    /// the client reconnects, which is not a recovery path any agent knows to take.
    stop_reported: bool,
}

#[derive(Clone)]
struct StartedSession {
    session: Arc<Session>,
    agent_label: String,
}

/// The two names have different owners: the declared identity keeps existing
/// profile/conversation attribution, while protocol metadata describes the client
/// product. Resolve them once when minting so later calls cannot relabel a session.
struct SessionClient {
    identity: ClientInfo,
    reported: ClientInfo,
    declared_product: Option<&'static str>,
}

impl SessionClient {
    fn resolve(reported: Option<ClientInfo>, declared: Option<ClientInfo>) -> Self {
        let declared_product = declared
            .as_ref()
            .and_then(|client| crate::identity::client_product_prefix(&client.name));
        let identity = declared
            .or_else(|| reported.clone())
            .unwrap_or_else(default_agent_client_info);
        let reported = reported.unwrap_or_else(|| identity.clone());
        Self {
            identity,
            reported,
            declared_product,
        }
    }
}

/// Captures one call's browser view: the task's saved binding, under what the plan withholds.
/// Every path that runs browser work for an agent admits through here, so a Free computer stays
/// in the original Default profile and a task bound to another profile stops there, with
/// `plan_feature_unavailable`, instead of acting in that account.
pub(in crate::api::mcp) async fn capture_view(
    state: &AppState,
    browser: Arc<browseros_core::BrowserSession>,
    binding: Option<browseros_core::target::TargetBinding>,
    manages_target: bool,
) -> BrowserView {
    BrowserView::capture_withholding(
        browser,
        binding,
        None,
        manages_target,
        state.withheld_features(),
    )
    .await
}

/// Both help lines in a tools/list response must see the same setting.
struct HostGates {
    native: browseros_core::NativeCapabilities,
    ultrafast: bool,
    help: bool,
    pursue: bool,
}

impl HostGates {
    fn read(state: &AppState) -> Self {
        Self {
            native: state
                .config
                .native
                .capabilities
                .withholding(state.withheld_features()),
            ultrafast: state.ultrafast_enabled(),
            help: state.agent_settings.human_help().is_enabled(),
            pursue: state.ultrafast_enabled() && state.decisions.url().is_some(),
        }
    }

    fn enabled(&self, gate: Gate) -> bool {
        match gate {
            Gate::Native(feature) => self.native.supports(feature),
            Gate::Ultrafast => self.ultrafast,
            Gate::HumanHelp => self.help,
            Gate::Pursue => self.pursue,
        }
    }
}

/// Where a nested action gets its profile target: top-level MCP calls read the session's
/// saved binding, while nested flows and handoffs stay frozen to their active outer run.
#[derive(Clone, Default)]
enum ExecutionTarget {
    #[default]
    LiveSession,
    Frozen(Option<browseros_core::target::TargetBinding>),
}

/// An SDK run can retain its host resources without retaining the MCP connection,
/// its session resolver or the hosted tool catalog.
#[derive(Clone)]
struct PageActions {
    sdk_task: Option<crate::services::neo::TaskKey>,
    execution_target: ExecutionTarget,
    state: AppState,
    output_files: OutputFileAccess,
}

impl PageActions {
    async fn resolve_target(
        &self,
        session_id: &SessionId,
    ) -> AppResult<Option<browseros_core::target::TargetBinding>> {
        match &self.execution_target {
            ExecutionTarget::LiveSession => {
                self.state.targets.binding_for_execution(session_id).await
            }
            ExecutionTarget::Frozen(binding) => Ok(binding.clone()),
        }
    }

    fn with_frozen_target(&self, binding: Option<browseros_core::target::TargetBinding>) -> Self {
        Self {
            execution_target: ExecutionTarget::Frozen(binding),
            ..self.clone()
        }
    }

    async fn open_help(
        &self,
        started: &StartedSession,
        raw_args: &Value,
        before_write: impl FnOnce() -> AppResult<()>,
    ) -> Result<Arc<HelpEntry>, String> {
        let Some(reason) = raw_args
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Err(
                "neo.requestHelp: \"reason\" is required (a short line saying what you need a human to do).".to_string());
        };
        let string_arg = |key: &str| {
            raw_args
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let named = page_naming::help_page(&self.state, raw_args).await?;
        let (browser_tab_id, url, title) =
            self.resolve_help_page(started.session.id(), &named).await?;
        let params = HelpOpenParams {
            request_id: format!("help-{}", Ulid::new()),
            reason: reason.to_string(),
            details: string_arg("details"),
            resume_hint: string_arg("resumeHint"),
            kind: raw_args
                .get("kind")
                .and_then(Value::as_str)
                .and_then(help_kind_from_str),
            browser_tab_id: Some(browser_tab_id),
            url: Some(url),
            title: Some(title),
        };
        let entry = self
            .state
            .help
            .open_live_checked(
                started.session.id(),
                &started.session.child_token(),
                params,
                before_write,
            )
            .await
            .map_err(|error| error.to_string())?;
        // The extension's takeover bar owns the page while the person helps.
        self.state.page_hold.quiet(&named.page).await;
        Ok(entry)
    }

    /// The tab, url and title of the page the agent named for its help request, so takeover brings the
    /// exact page the agent is blocked on to the front rather than whatever tab was touched most
    /// recently. Errors when the page cannot be resolved (browser not connected, page already gone):
    /// the caller refuses the request rather than opening it with empty fields the cockpit would fill
    /// from an unrelated tab.
    async fn resolve_help_page(
        &self,
        session_id: &SessionId,
        named: &NamedPage,
    ) -> Result<(i64, String, String), String> {
        let page_id = named.said;
        let Some(browser) = self.state.browser.session().await else {
            return Err(format!(
                "neo.requestHelp: the browser is not connected, so page {page_id} could not be brought to the front. Start BrowserOS neo, then ask again."
            ));
        };
        let binding = self
            .state
            .targets
            .binding_for_execution(session_id)
            .await
            .map_err(|error| {
                format!("neo.requestHelp: could not resolve page {page_id}: {error}")
            })?;
        let view = capture_view(&self.state, browser, binding, false).await;
        match view.page(named.page.clone()).await {
            Ok(info) => Ok((info.tab_id.0, info.url, info.title)),
            Err(_) => Err(format!(
                "neo.requestHelp: page {page_id} is not one of your open pages. Pass an open Page from context.pages() in run."
            )),
        }
    }
}

impl ClawMcpService {
    #[must_use]
    pub fn new(state: AppState) -> Self {
        Self {
            catalog: if state.config.mode.is_hosted() {
                Arc::new(hosted::catalog())
            } else {
                Arc::default()
            },
            playwright: playwright::Playwright::for_state(&state),
            state,
            output_files: browseros_mcp::output_file::create_browser_output_file_access(),
            lifecycle: Arc::new(Mutex::new(ServiceLifecycle::default())),
            fallback_session_id: SessionId::new(format!("stdio-{}", Ulid::new())),
            closed: AtomicBool::new(false),
        }
    }

    /// The connected browser as agents see it: what it implements, less what the plan
    /// withholds. Discovery, tool descriptions and the instructions all read this, so a Free
    /// computer neither lists nor teaches profile choice.
    fn native(&self) -> browseros_core::NativeCapabilities {
        self.state
            .config
            .native
            .capabilities
            .withholding(self.state.withheld_features())
    }

    fn mode(&self) -> ServerMode {
        self.state.config.mode
    }

    fn tab_grouping(&self) -> TabGrouping {
        self.state.config.behavior.tab_grouping
    }

    /// Human help as this server offers it: the setting on desktop, always off when hosted,
    /// where the remote agent's own harness decides when to involve a person.
    fn human_help(&self) -> HumanHelp {
        if self.mode().is_hosted() {
            HumanHelp::Off
        } else {
            self.state.agent_settings.human_help()
        }
    }

    fn page_actions(&self) -> PageActions {
        PageActions {
            sdk_task: None,
            execution_target: ExecutionTarget::LiveSession,
            state: self.state.clone(),
            output_files: self.output_files.clone(),
        }
    }

    fn find_tool_index(&self, name: &str) -> Option<usize> {
        self.catalog.iter().position(|tool| tool.name == name)
    }

    /// Whether the tool's definition promises structured results through an outputSchema.
    fn declares_output_schema(&self, name: &str) -> bool {
        self.get_tool(name)
            .is_some_and(|tool| tool.output_schema.is_some())
    }

    /// `declare_agent_name` gates the optional `agentName` fallback to clients on
    /// 2026-07-28 or later. Older peers negotiated `initialize`, still carry their
    /// identity in the handshake, and must keep receiving the schema unchanged.
    fn listed_tools(&self, declare_agent_name: bool) -> Vec<Tool> {
        if let Some(playwright) = &self.playwright {
            return playwright.listed_tools(self, declare_agent_name);
        }
        let tab_grouping = self.tab_grouping();
        let decorate = |tool: Tool| {
            let mut tool = hosted::with_viewport_sdk_note(hosted::with_task_name_arg(
                session_handle::offer(tool),
            ));
            if declare_agent_name {
                tool = with_agent_name_arg(tool, HOSTED_AGENT_NAME_TASK_SENTENCE);
            }
            // Last, so it also sees the descriptions the decorators above add.
            tab_grouping::tool(tool, tab_grouping)
        };
        // Tools whose native feature the connected browser lacks are not offered. The list is
        // fixed for the process (the identity is), and execute_tool refuses cached callers.
        let native = self.native();
        let mut tools = self
            .catalog
            .iter()
            .filter(|tool| tool.available(native))
            .map(|tool| {
                browseros_mcp::tools::run::with_policy(
                    tool.to_mcp_tool(native),
                    self.state.config.behavior.run_policy,
                )
            })
            .map(&decorate)
            .collect::<Vec<_>>();
        if self.state.captcha.is_some() {
            tools.push(decorate(super::captcha::solve_captcha_tool()));
        }
        tools
    }

    /// Renames the session from a call's `taskName` before its tool runs, so a first
    /// `tabs new` already opens the group under the new title. Repeating the current label
    /// costs nothing, so agents may send it on every call.
    async fn apply_task_name(&self, started: &StartedSession, label: String) {
        if started.session.label().await == label {
            return;
        }
        let title = session_group_title(started.session.as_ref(), &label);
        started.session.rename(label).await;
        let browser = self.state.browser.session().await;
        let binding = self.state.targets.get(started.session.id()).await;
        apply_agent_tab_group_title_in_scope(
            browser.as_ref(),
            &self.state.sessions.ownership(),
            started.session.convo_id(),
            title,
            binding.as_ref(),
            self.state.withheld_features(),
            started.session.child_token(),
        )
        .await;
    }

    async fn set_client_info(&self, request: &InitializeRequestParams) {
        let mut lifecycle = self.lifecycle.lock().await;
        lifecycle.client_info = Some(client_info_from_implementation(&request.client_info));
    }

    async fn start_session_in_store(
        &self,
        session_id: SessionId,
        client: SessionClient,
        persist: bool,
    ) -> Result<StartedSession, McpError> {
        let session = if let Some(session) = self.state.sessions.lookup(&session_id).await {
            session
        } else {
            let profiles = self.state.profiles.list_profiles().await.map_err(|error| {
                McpError::internal_error(format!("agent profile lookup failed: {error}"), None)
            })?;
            let profiles = profiles.iter().map(ProfileView::from).collect::<Vec<_>>();
            let agent = ClientIdentity::resolve(&client.identity, &profiles);
            let session = self
                .state
                .sessions
                .mint_with_id(
                    session_id.clone(),
                    agent,
                    client.reported.clone(),
                    client.declared_product,
                    persist,
                )
                .await
                .map_err(|error| {
                    McpError::internal_error(format!("mcp session start failed: {error}"), None)
                })?;
            tracing::info!(
                session_id = %session.id(),
                agent = %session.convo_id(),
                "mcp session initialized"
            );
            session
        };
        Ok(started_session_from(session, &client.identity))
    }

    /// Legacy and stdio path. Caches the session id and start flag in
    /// `self.lifecycle`, which the transport-close `Drop` uses to reap the session.
    async fn ensure_session_started(
        &self,
        session_id: SessionId,
    ) -> Result<StartedSession, McpError> {
        let mut lifecycle = self.lifecycle.lock().await;
        if lifecycle.session_id.is_none() {
            lifecycle.session_id = Some(session_id.clone());
        }
        let session_id = lifecycle
            .session_id
            .clone()
            .unwrap_or_else(|| session_id.clone());
        let client = lifecycle.client_info.clone().unwrap_or_else(|| ClientInfo {
            name: "agent".to_string(),
            version: "unknown".to_string(),
            title: None,
        });

        if lifecycle.started {
            if let Some(session) = self.state.sessions.lookup(&session_id).await
                && !self.state.targets.is_stopped(&session_id).await
            {
                return Ok(started_session_from(session, &client));
            }
            let stopped = self.state.targets.is_stopped(&session_id).await
                || self.state.sessions.retirement_of(&session_id).await
                    == Some(RetirementCause::Cancelled);
            if !stopped {
                // An idle/transport successor is still the same task. Inherit before
                // admission, even if native restart will make its saved handle stale.
                let (started, replacement) = self
                    .succeed_retired_session(
                        &session_id,
                        SessionClient::resolve(Some(client), None),
                    )
                    .await?;
                lifecycle.session_id = Some(replacement);
                return Ok(started);
            }
            // The session this connection was working in was stopped. Say so once,
            // so the stop is honoured and the agent has something to
            // tell the user, then let the next call start a new session on the same
            // connection. Refusing every time leaves the agent with nowhere to go, since the
            // handle it would otherwise drop is the transport session itself.
            if !lifecycle.stop_reported {
                lifecycle.stop_reported = true;
                return Err(McpError::invalid_request(
                    format!(
                        "BrowserOS neo session {session_id} was stopped and will not resume. \
                         Call again and a new session will start."
                    ),
                    None,
                ));
            }
            // A new session rather than the old id revived, so the work the user stopped
            // stays stopped and closed in the audit instead of gaining a second life.
            let (started, replacement) = self
                .mint_session(SessionClient::resolve(Some(client), None))
                .await?;
            lifecycle.session_id = Some(replacement);
            lifecycle.stop_reported = false;
            return Ok(started);
        }

        if self.state.targets.is_stopped(&session_id).await {
            // The transport handle survived a Claw restart but the task was stopped.
            // Report Stop once, then permit a separately minted, uncorrelated task.
            lifecycle.started = true;
            lifecycle.stop_reported = true;
            return Err(session_was_stopped());
        }

        let started = self
            .start_session_in_store(session_id, SessionClient::resolve(Some(client), None), true)
            .await?;
        lifecycle.started = true;
        Ok(started)
    }

    /// Modern stateless path. Reuses a live server-minted handle or resolves its
    /// canonical successor. Unrecognized handles get server-generated successors,
    /// so a caller cannot choose or seed a session id and concurrent calls
    /// never mint the same id. Does not touch `self.lifecycle`, so the per-request
    /// service `Drop` never reaps it; idle sweeping owns cleanup.
    ///
    /// A handle has three fates, not two, and conflating the last two is what produced
    /// bursts of one-call sessions after a cockpit Stop. A live handle is reused. A handle
    /// the user stopped refuses, because the right answer to "stop" is not to quietly
    /// start again elsewhere. A handle that ended on its own redirects to a single
    /// remembered successor, because nobody asked for it to end and failing would be
    /// hostile. Persistent intent/aliases survive expiration of live session history;
    /// only an uncorrelated task starts unbound.
    ///
    /// The redirect exists because the fix cannot rely on the agent adopting the handle it
    /// is handed back: the server already returns a fresh handle on every call, and agents
    /// have been observed resending the dead one anyway.
    #[cfg(test)]
    async fn resolve_modern_session(
        &self,
        provided: Option<SessionId>,
        declared: Option<ClientInfo>,
        client: Option<ClientInfo>,
    ) -> Result<(StartedSession, SessionId), McpError> {
        self.resolve_modern_session_with_intent(
            provided,
            declared,
            client,
            HandlelessStart::OpenTask,
        )
        .await
    }

    /// Promotes a reused ephemeral session once real work begins. A probe's session echoes a
    /// handle so a following `browser_target` selection or navigation can continue in it; when
    /// that following call is a task opener, the session becomes a real task and its start is
    /// recorded, so the now-unskipped dispatch surfaces it. A reused probe stays ephemeral.
    async fn promote_reused_session(
        &self,
        session: &Arc<Session>,
        start: HandlelessStart,
    ) -> Result<(), McpError> {
        if start != HandlelessStart::OpenTask || !session.promote() {
            return Ok(());
        }
        self.state
            .audit_log
            .record_session_start(
                session.id().as_str(),
                session.convo_id().as_str(),
                session.agent().slug(),
                session.agent().label(),
                session.client_name(),
                session.client_version(),
            )
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("promoting an ephemeral session failed: {error}"),
                    None,
                )
            })?;
        // The ephemeral mint skipped the start analytics, so the promotion emits it now. Its
        // teardown emits the matching end analytics once the session is no longer ephemeral,
        // keeping the start/end analytics paired.
        self.state.analytics.capture(
            crate::analytics::events::AGENT_SESSION_STARTED,
            json!({ "client_name": session.client_name() }),
        );
        Ok(())
    }

    async fn resolve_modern_session_with_intent(
        &self,
        provided: Option<SessionId>,
        declared: Option<ClientInfo>,
        client: Option<ClientInfo>,
        start: HandlelessStart,
    ) -> Result<(StartedSession, SessionId), McpError> {
        let client = SessionClient::resolve(client, declared);
        if let Some(handle) = &provided {
            if self.state.targets.is_stopped(handle).await {
                return Err(session_was_stopped());
            }
            // Persisted aliases remain authoritative after the in-memory retirement
            // table expires. A rebind through a successor is visible to old handles.
            if let Some(current) = self.state.targets.current_session(handle).await
                && let Some(session) = self.state.sessions.lookup(&current).await
            {
                self.promote_reused_session(&session, start).await?;
                let agent_label = session.agent().label().to_string();
                return Ok((
                    StartedSession {
                        session,
                        agent_label,
                    },
                    current,
                ));
            }
        }
        if let Some(handle) = provided.clone()
            && let Some(session) = self.state.sessions.lookup(&handle).await
        {
            // A reused session keeps the identity it was minted with. This request's
            // inline clientInfo is optional and may be absent or differ, so relabeling
            // from it would flip the same session's audit attribution between the real
            // client and "agent" across dispatches; take the label from the session.
            self.promote_reused_session(&session, start).await?;
            let agent_label = session.agent().label().to_string();
            return Ok((
                StartedSession {
                    session,
                    agent_label,
                },
                handle,
            ));
        }
        let Some(handle) = provided else {
            // No handle at all is a request to start something new, and the only honest
            // reading of it. Nothing here guesses which session a caller "meant". A
            // pure-utility probe does not start a task, so it runs in an ephemeral session
            // that never lands a task row; a genuine opener mints a real task session.
            return match start {
                HandlelessStart::Ephemeral => self.mint_ephemeral_session(client).await,
                HandlelessStart::OpenTask => self.mint_session(client).await,
            };
        };
        if matches!(
            self.state.sessions.retirement_of(&handle).await,
            Some(RetirementCause::Cancelled)
        ) {
            return Err(session_was_stopped());
        }
        // Everything else resolves to one stable substitute: a handle whose session ended
        // on its own, and equally a handle this server has no memory of. The second case is
        // the common one and used to be the worst: live maps are in memory, so a restart
        // removes every handle its agents are holding from those maps, and an agent that
        // keeps presenting one gets a new session, and a new tab, on every call.
        self.succeed_retired_session(&handle, client).await
    }

    /// Resolves a handle that does not name a live session to one substitute, shared by
    /// every later call that still presents that handle.
    ///
    /// Mints first and agrees second. Choosing an id and minting it afterwards makes only
    /// the *choice* atomic: concurrent callers settle on one id, all find it absent, and
    /// each then builds a session of its own under it. One insert wins the map and the
    /// rest are orphans, live in their caller's hands, claiming tabs under a conversation
    /// id nothing will ever tear down, each with its own session-start row and no end.
    /// Minting first means every caller owns a real, reapable session before any of them
    /// agree on which one survives, so the loser has something it can cleanly discard.
    async fn succeed_retired_session(
        &self,
        retired: &SessionId,
        client: SessionClient,
    ) -> Result<(StartedSession, SessionId), McpError> {
        // Settled already: take the successor without minting one to throw away. The race
        // happens at most once per dead handle; every resend after it lands here.
        if let Some(existing) = self.state.sessions.replacement_of(retired).await
            && let Some(session) = self.state.sessions.lookup(&existing).await
        {
            self.continue_task(retired, &session).await?;
            let agent_label = session.agent().label().to_string();
            return Ok((
                StartedSession {
                    session,
                    agent_label,
                },
                existing,
            ));
        }
        let (mine, mine_handle) = self.mint_session(client).await?;
        let winner = self
            .state
            .sessions
            .adopt_replacement(retired, mine_handle.clone())
            .await;
        if winner == mine_handle {
            self.continue_task(retired, &mine.session).await?;
            return Ok((mine, mine_handle));
        }
        // The winner inserted its session before it adopted, and adoption is serialized, so
        // a winner that is still live is visible here. One that is not was torn down in the
        // gap; keep mine rather than chase a chain of tombstones.
        let Some(session) = self.state.sessions.lookup(&winner).await else {
            self.continue_task(retired, &mine.session).await?;
            return Ok((mine, mine_handle));
        };
        if let Err(error) = self
            .state
            .sessions
            .remove(&mine_handle, "closed", Some("superseded"))
            .await
        {
            warn!(error = %error, "discarding a superseded replacement session failed");
        }
        let agent_label = session.agent().label().to_string();
        self.continue_task(retired, &session).await?;
        Ok((
            StartedSession {
                session,
                agent_label,
            },
            winner,
        ))
    }

    /// The successor carries on the retired task: its browser target, and through
    /// `Sessions::hand_over` its tab group, open tabs and name.
    async fn continue_task(
        &self,
        retired: &SessionId,
        successor: &Session,
    ) -> Result<(), McpError> {
        // The handle presented can be any earlier one in this task's line: agents resend old
        // handles. What a successor takes over sits with the latest task of the line, which
        // the persisted task record names, not with the task the handle was minted for.
        let latest = self
            .state
            .targets
            .current_session(retired)
            .await
            .filter(|latest| latest != successor.id())
            .unwrap_or_else(|| retired.clone());
        self.inherit_target(retired, successor.id()).await?;
        self.state.sessions.hand_over(&latest, successor).await;
        Ok(())
    }

    async fn inherit_target(&self, from: &SessionId, to: &SessionId) -> Result<(), McpError> {
        self.state
            .targets
            .inherit(from, to)
            .await
            .map_err(|error| {
                McpError::invalid_request(format!("task target recovery failed: {error}"), None)
            })?;
        Ok(())
    }

    async fn mint_session(
        &self,
        client: SessionClient,
    ) -> Result<(StartedSession, SessionId), McpError> {
        self.mint_session_from(client, true, session_handle::candidate)
            .await
    }

    /// Mints a session that is never recorded as a task. A handle-less pure-utility probe
    /// runs here so it stops minting a standalone task row on every stray call.
    async fn mint_ephemeral_session(
        &self,
        client: SessionClient,
    ) -> Result<(StartedSession, SessionId), McpError> {
        self.mint_session_from(client, false, session_handle::candidate)
            .await
    }

    /// Randomness is the only injected boundary. A live-map check alone cannot reserve
    /// a short id across async minting or restart, so durable reservation precedes both
    /// the audit start and publication. A failed/cancelled mint leaves its id reserved.
    async fn mint_session_from(
        &self,
        client: SessionClient,
        persist: bool,
        mut next: impl FnMut() -> SessionId,
    ) -> Result<(StartedSession, SessionId), McpError> {
        for _ in 0..session_handle::MAX_MINT_ATTEMPTS {
            let handle = next();
            if self.state.sessions.contains(&handle).await
                || self.state.sessions.retirement_of(&handle).await.is_some()
            {
                continue;
            }
            if !self
                .state
                .targets
                .reserve_handle(&handle)
                .await
                .map_err(|error| {
                    McpError::internal_error(
                        format!("mcp session reservation failed: {error}"),
                        None,
                    )
                })?
            {
                continue;
            }
            let started = self
                .start_session_in_store(handle.clone(), client, persist)
                .await?;
            return Ok((started, handle));
        }
        Err(McpError::internal_error(
            "could not allocate a unique mcp session handle",
            None,
        ))
    }

    async fn learn_session_from_request(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> Result<StartedSession, McpError> {
        let transport = session_id_from_extensions(&context.extensions);
        self.remember_transport(transport.as_ref()).await;
        let session_id = transport.unwrap_or_else(|| self.fallback_session_id.clone());
        self.ensure_session_started(session_id).await
    }

    async fn remember_transport(&self, transport: Option<&SessionId>) {
        if let Some(transport) = transport {
            self.lifecycle
                .lock()
                .await
                .transport
                .get_or_insert_with(|| transport.clone());
        }
    }

    async fn learn_session_from_notification(&self, context: &NotificationContext<RoleServer>) {
        // Only a connection that actually has a transport session gets one here.
        //
        // This used to fall back to `fallback_session_id`, a fresh `stdio-{Ulid}` minted
        // per service instance. A stateless client sending `notifications/initialized`
        // therefore created a brand-new agent session on every connection, and since
        // such clients often connect several times to list tools and then leave, the
        // audit and the cockpit filled with sessions that never dispatched anything.
        // The observed case was one client producing six empty sessions in a second.
        //
        // A handshake without a transport session is not a unit of work. If such a
        // client goes on to call a tool, `call_tool` mints the session then, which is
        // the first moment there is anything to record.
        let Some(session_id) = session_id_from_extensions(&context.extensions) else {
            return;
        };
        self.remember_transport(Some(&session_id)).await;
        if let Err(error) = self.ensure_session_started(session_id).await {
            warn!(error = %error, "mcp session start failed");
        }
    }
}

impl Drop for ClawMcpService {
    fn drop(&mut self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = self.state.clone();
        let lifecycle = self.lifecycle.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            let (transport, session_id) = {
                let lifecycle = lifecycle.lock().await;
                (
                    lifecycle.transport.clone(),
                    lifecycle
                        .started
                        .then(|| lifecycle.session_id.clone())
                        .flatten(),
                )
            };
            if let Some(transport) = transport {
                state.sessions.transports().ended(transport.as_str()).await;
            }
            let Some(session_id) = session_id else {
                return;
            };
            if let Err(error) = state
                .sessions
                .remove(&session_id, "closed", Some("transport closed"))
                .await
            {
                warn!(error = %error, session_id = %session_id, "mcp session close failed");
            }
        });
    }
}

// The server serves the modern stateless revision alongside the legacy revisions,
// so 2026-07-28 clients get the sessionless model while older clients keep the
// session model. rmcp picks per request from what a client negotiates.
const SUPPORTED_PROTOCOL_VERSIONS: &[ProtocolVersion] = &[
    ProtocolVersion::V_2026_07_28,
    ProtocolVersion::V_2025_11_25,
    ProtocolVersion::V_2025_06_18,
    ProtocolVersion::V_2025_03_26,
    ProtocolVersion::V_2024_11_05,
];

/// How often a connection's tool-list watcher checks that the connection is still there.
const TOOL_LIST_WATCH_LIVENESS: std::time::Duration = std::time::Duration::from_secs(60);

impl ClawMcpService {
    /// Tells a connection that negotiated `initialize` when its tool list changes, which happens
    /// when ultrafast skills turn on or off. Ends with the connection.
    fn watch_tool_list(&self, peer: Peer<RoleServer>) {
        if self.mode().is_hosted() {
            return;
        }
        let mut changes = self.state.ultrafast.subscribe();
        tokio::spawn(async move {
            let mut liveness = tokio::time::interval(TOOL_LIST_WATCH_LIVENESS);
            liveness.tick().await;
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err()
                            || peer.is_transport_closed()
                            || peer.notify_tool_list_changed().await.is_err()
                        {
                            return;
                        }
                    }
                    _ = liveness.tick() => {
                        if peer.is_transport_closed() {
                            return;
                        }
                    }
                }
            }
        });
    }
}

impl ServerHandler for ClawMcpService {
    fn get_info(&self) -> InitializeResult {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        let mut implementation = Implementation::new(SERVER_NAME, VERSION);
        implementation.title = Some(SERVER_TITLE.to_string());
        InitializeResult::new(capabilities)
            .with_server_info(implementation)
            .with_instructions(if let Some(playwright) = &self.playwright {
                playwright.instructions(self)
            } else {
                mcp_instructions(self.human_help(), self.native(), self.tab_grouping())
            })
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(SUPPORTED_PROTOCOL_VERSIONS)
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        context.peer.set_peer_info(request.clone());
        self.set_client_info(&request).await;
        self.watch_tool_list(context.peer.clone());
        if let Some(playwright) = &self.playwright {
            playwright.watch_run(&self.state, context.peer.clone());
        }
        let info = self.get_info();
        let Some(session_id) = session_id_from_extensions(&context.extensions) else {
            return Ok(info);
        };
        let _ = self.ensure_session_started(session_id).await?;
        Ok(info)
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        self.learn_session_from_notification(&context).await;
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        // Two things hang off this one revision check. SEP-2549: 2026-07-28 clients
        // require ttlMs + cacheScope on list results, emitted only for that revision so
        // legacy peers keep the old wire shape (mirrors rmcp's #[tool_handler] macro);
        // ttl 0 = do-not-cache, and the tool catalog is identical across users so the
        // scope is public. Separately, 2026-07-28 dropped `initialize`, so only those
        // clients get the optional `agentName` fallback; legacy peers still carry their
        // identity in the handshake and must see the schema unchanged.
        let is_modern_revision = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        async move {
            if let Some(playwright) = &self.playwright {
                playwright.ready(&self.state).await;
            }
            let mut result = ListToolsResult::with_all_items(self.listed_tools(is_modern_revision));
            if is_modern_revision {
                result = result.with_ttl_ms(0).with_cache_scope(CacheScope::Public);
            }
            Ok(result)
        }
    }

    // Accept the 2026-07-28 `subscriptions/listen` stream instead of returning
    // method-not-found. rmcp's default `accepted_subscription_filter` returns None,
    // which becomes JSON-RPC -32601 and an HTTP 404 that kills the transport before
    // tools/list can run. Returning the capability-supported subset opens the stream;
    // the default `listen` holds it until the client cancels or the server shuts down.
    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.supported_by(&self.get_info().capabilities))
    }

    // Ultrafast can change the available tools while a 2026-07-28 stream is open.
    // Playwright clients also need a notice when help or the SDK definition changes.
    async fn listen(&self, context: SubscriptionContext) -> Result<(), McpError> {
        if context.accepted().tools_list_changed != Some(true) {
            context.cancelled().await;
            return Ok(());
        }
        let mut changes = self.state.ultrafast.subscribe();
        let mut run_definition =
            playwright::RunDefinition::watch(self.playwright.as_ref(), &self.state);
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                changed = run_definition.changed() => {
                    if changed.is_err() {
                        context.cancelled().await;
                        return Ok(());
                    }
                    if context.sink().notify_tool_list_changed().await.is_err() {
                        return Ok(());
                    }
                },
                changed = changes.changed() => {
                    if changed.is_err() {
                        context.cancelled().await;
                        return Ok(());
                    }
                    if context.sink().notify_tool_list_changed().await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        if let Some(playwright) = &self.playwright {
            return playwright.get_tool(self, name);
        }
        if name == "solve_captcha" && self.state.captcha.is_some() {
            return Some(session_handle::offer(super::captcha::solve_captcha_tool()));
        }
        // Catalog-wide even for hidden tools: rmcp caches these input schemas by name, and a
        // cached caller should reach execute_tool's explanation, not method-not-found.
        let native = self.native();
        self.find_tool_index(name)
            .map(|index| session_handle::offer(self.catalog[index].to_mcp_tool(native)))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        enum Route {
            Run,
            HostedCaptcha,
            HostedTool(usize),
        }
        // Resolve the route before starting a session, including for cached tool names.
        let route = if let Some(playwright) = &self.playwright {
            if let Some(reply) = playwright.refusal(&request) {
                return Ok(reply.into());
            }
            Route::Run
        } else {
            if let Some(message) = hosted::refusal(self.mode(), &request.name) {
                return Ok(
                    CallToolResult::error(vec![rmcp::model::ContentBlock::text(message)]).into(),
                );
            }
            if request.name == "solve_captcha" && self.state.captcha.is_some() {
                Route::HostedCaptcha
            } else {
                Route::HostedTool(
                    self.find_tool_index(&request.name)
                        .ok_or_else(McpError::method_not_found::<CallToolRequestMethod>)?,
                )
            }
        };
        let mut raw_args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| Value::Object(JsonObject::new()));
        let provided_handle = session_handle::take(&mut raw_args);
        // Stripped on both paths, so no tool ever receives it as an
        // argument even if an agent sends it against a schema that never offered it.
        let declared_agent_name = raw_args
            .get(AGENT_NAME_ARG)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Value::Object(map) = &mut raw_args {
            map.remove(AGENT_NAME_ARG);
        }
        // Accepted in every mode though only hosted advertises it; see `hosted`.
        let task_name = match hosted::take_task_name(&mut raw_args) {
            Ok(task_name) => task_name,
            Err(message) => {
                return Ok(
                    CallToolResult::error(vec![rmcp::model::ContentBlock::text(message)]).into(),
                );
            }
        };
        let presented_handle = provided_handle.clone();
        let wire_structured = structured_opt_in_from_extensions(&context.extensions)
            || self.declares_output_schema(&request.name);
        let modern = protocol_version_from_extensions(&context.extensions)
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
            && session_id_from_extensions(&context.extensions).is_none();
        let (started, modern_handle) = if modern {
            // rmcp extracts wire _meta into RequestContext during decoding;
            // typed request.meta is empty even when the client supplied it.
            let modern_client = context
                .meta
                .client_info()
                .as_ref()
                .map(client_info_from_implementation);
            let declared = declared_agent_name
                .as_deref()
                .map(client_info_from_declared_name);
            let (started, handle) = self
                .resolve_modern_session_with_intent(
                    provided_handle,
                    declared,
                    modern_client,
                    handleless_start_for(&request.name, &raw_args),
                )
                .await?;
            (started, Some(handle))
        } else {
            (self.learn_session_from_request(&context).await?, None)
        };
        if let Some(group) = raw_args
            .get("groupId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|group| !group.is_empty())
            && request.name == "tabs"
            && raw_args.get("action").and_then(Value::as_str) == Some("new")
        {
            // Legacy reconnects already carry groupId. Recover its task intent before
            // capture and mutation; a late grouping effect is too late to route safely.
            // Match the effect's trimming so it cannot adopt a known group only after
            // an uncorrelated, globally routed tab has already been created.
            self.state
                .targets
                .correlate_group(started.session.id(), group)
                .await
                .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        }
        if self.mode().is_hosted()
            && let Some(label) = task_name
        {
            self.apply_task_name(&started, label).await;
        }
        started.session.touch(tokio::time::Instant::now()).await;
        started.session.mark_used();
        let concurrent_used_sessions = self.state.sessions.used_count().await.max(1);
        let tool_started_at = tokio::time::Instant::now();
        let tool_name = request.name.to_string();

        let result = match route {
            Route::Run => Ok(playwright::run::call(
                self,
                &started,
                raw_args.as_object().cloned().unwrap_or_default(),
                context.ct.clone(),
            )
            .await),
            Route::HostedCaptcha => Ok(super::captcha::call_solve_captcha(
                &self.state,
                &started.session,
                &started.agent_label,
                &raw_args,
                context.ct.clone(),
                self.human_help() == HumanHelp::On,
            )
            .await),
            Route::HostedTool(tool_index) => {
                let browser_session = self.state.browser.session().await;
                // Execution requirements come from the registered handler. Reading saved
                // output must not load a profile or depend on the current browser binding.
                let view = if self.catalog[tool_index].requires_browser() {
                    let binding = self
                        .state
                        .targets
                        .binding_for_execution(started.session.id())
                        .await
                        .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
                    let manages_target = self.catalog[tool_index].metadata.manages_target;
                    match &browser_session {
                        Some(browser) => Some(
                            capture_view(&self.state, browser.clone(), binding, manages_target)
                                .await,
                        ),
                        None => None,
                    }
                    .map(|view| hosted::with_viewports(view, self.state.viewports.as_ref()))
                } else {
                    None
                };
                let target_store: Arc<dyn TargetStore> = Arc::new(ClawTargetStore {
                    bindings: self.state.targets.clone(),
                    session: started.session.id().clone(),
                });
                let ownership_key = started.session.convo_id().clone();
                let ownership = self.state.sessions.ownership();
                let default_tab_group_id = match view.as_ref().map(BrowserView::scope) {
                    Some(Ok(Some(scope))) => ownership
                        .group_for_capture(
                            &ownership_key,
                            &scope.binding.intent.browser_profile_id,
                            scope.placement_window,
                            scope.binding.revision,
                        )
                        .await
                        .and_then(|group| group.group_ref),
                    Some(Err(_)) => None,
                    _ => ownership.tab_group_ref(&ownership_key).await,
                };
                let dispatch_cancel = CancellationToken::new();
                let cancel = linked_cancel_token(
                    started.session.child_token(),
                    context.ct.clone(),
                    dispatch_cancel.clone(),
                );
                let identity = ToolIdentity {
                    session: started.session.clone(),
                    agent: started.session.agent().clone(),
                    ownership_key,
                    agent_label: started.agent_label,
                };
                let call = ToolCall::new(
                    self.catalog.clone(),
                    tool_index,
                    raw_args,
                    started.session.id().clone(),
                    Some(identity),
                    browser_session,
                    view,
                    target_store,
                    cancel,
                    context.ct.clone(),
                    dispatch_cancel,
                    default_tab_group_id,
                    self.state.clone(),
                    self.output_files.clone(),
                );
                dispatch_tool_call(call).await
            }
        };

        let finished = finish_tool_call(
            started.session.as_ref(),
            &tool_name,
            tool_started_at,
            concurrent_used_sessions,
            result,
        )
        .await;
        if !self.mode().is_hosted() {
            crate::services::tool_usage::record_tool_call(
                &self.state.tool_calls_daily,
                &self.state.analytics,
                &tool_name,
                started.session.client_name(),
                !matches!(&finished, Ok(result) if !result.is_error.unwrap_or(false)),
                crate::clock::now_epoch_ms(),
            )
            .await;
        }
        // Clients such as Claude Code show the model structuredContent instead of content when
        // both are present. Without an outputSchema that envelope is only metadata, so the page
        // text would never reach the model. Machine clients opt back in with `?structured=1`.
        let finished = finished.map(|mut result| {
            if !wire_structured {
                result.structured_content = None;
            }
            result
        });
        let mut result = session_handle::attach(finished, modern_handle, presented_handle)?;
        // The tip asks the agent to close the group the server made for it, so it has no place
        // where the server makes none.
        if self.tab_grouping().is_automatic()
            && self.state.agent_settings.task_cleanup_tip_enabled()
            && !result.is_error.unwrap_or(false)
        {
            result.content.push(rmcp::model::ContentBlock::text(
                "Tip: When you finish this task, close your task’s tab group.",
            ));
        }
        Ok(result.into())
    }
}

async fn finish_tool_call(
    session: &Session,
    tool_name: &str,
    started_at: tokio::time::Instant,
    concurrent_used_sessions: usize,
    result: Result<CallToolResult, McpError>,
) -> Result<CallToolResult, McpError> {
    session
        .record_tool_usage(tool_name, started_at.elapsed(), concurrent_used_sessions)
        .await;
    result
}

/// Best-effort structural PII scrub for an agent-provided task summary before it is
/// stored and indexed for search: drops any whitespace token that looks like an email,
/// URL, file path, bare domain/filename, or a long digit run (phone / card / account
/// number). Collapses whitespace and caps the length. Free prose and names are kept;
/// the agent is instructed to omit those.
fn scrub_summary(raw: &str) -> String {
    let scrubbed = raw
        .split_whitespace()
        .filter(|token| !is_pii_token(token))
        .collect::<Vec<_>>()
        .join(" ");
    if scrubbed.chars().count() > SUMMARY_MAX_LEN {
        scrubbed
            .chars()
            .take(SUMMARY_MAX_LEN)
            .collect::<String>()
            .trim_end()
            .to_string()
    } else {
        scrubbed
    }
}

fn is_pii_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if token.contains('@')
        || lower.contains("://")
        || lower.starts_with("www.")
        || token.contains('/')
        || token.contains('\\')
    {
        return true;
    }
    if token.chars().filter(|c| c.is_ascii_digit()).count() >= 7 {
        return true;
    }
    // bare domains / filenames: example.com, crm.internal.acme.com, report.pdf
    if let Some((prefix, suffix)) = lower.rsplit_once('.') {
        return !prefix.is_empty()
            && (2..=24).contains(&suffix.len())
            && suffix.chars().all(|c| c.is_ascii_alphabetic());
    }
    false
}

fn help_kind_from_str(value: &str) -> Option<HelpRequestKind> {
    match value {
        "login" => Some(HelpRequestKind::Login),
        "captcha" => Some(HelpRequestKind::Captcha),
        "approval" => Some(HelpRequestKind::Approval),
        "other" => Some(HelpRequestKind::Other),
        _ => None,
    }
}

async fn save_skill(
    state: &AppState,
    session: &SessionId,
    args: &Value,
    before_write: impl FnOnce() -> AppResult<()>,
) -> Result<String, String> {
    let input = parse_save_skill(args, session.as_str().to_owned())?;
    let supplied = supplied_sections(args);
    let detail = state
        .skills
        .upsert_sections(input, supplied, before_write)
        .await
        .map_err(|error| error.to_string())?;
    Ok(pending_rewrite_reply(state, &detail)
        .unwrap_or_else(|| format!("saved skill /{}", detail.view.model.name)))
}

// "saved skill" signals a completed rewrite. A partial update still needs the steps
// before the agent can use an Ultrafast brief.
fn pending_rewrite_reply(state: &AppState, detail: &SkillDetailView) -> Option<String> {
    if !state.config.mode.is_desktop() || has_playwright_marker(&detail.body) {
        return None;
    }
    Some(format!(
        "Updated /{}. The steps were not replaced. Follow the intent of the old steps with Playwright and tell the user the result. Then call neo.saveSkill with the same name, a description and steps that include the calls you actually used.",
        detail.view.model.name
    ))
}

fn supplied_sections(args: &Value) -> SuppliedSections {
    SuppliedSections {
        steps: args.get("steps").is_some_and(Value::is_array),
        learned_notes: args.get("learnedNotes").is_some_and(Value::is_array),
    }
}

async fn mark_skill_run(
    state: &AppState,
    session: &SessionId,
    args: &Value,
    before_write: impl FnOnce() -> AppResult<()>,
) -> Result<String, String> {
    let name = crate::services::skills::neo_prefixed(parse_skill_name(args)?);
    state
        .skill_runs
        .mark_checked(session.as_str(), &name, before_write)
        .await
        .map_err(|error| error.to_string())?;
    Ok(name)
}

fn skill_run_reply(name: &str, nudge: Option<&str>) -> String {
    let mut text = format!("recording this run of /{name}");
    if let Some(nudge) = nudge {
        text.push_str(". ");
        text.push_str(nudge);
    }
    text
}

fn parse_skill_name(raw_args: &Value) -> Result<&str, String> {
    raw_args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "name must be a non-empty string".to_string())
}

fn parse_save_skill(raw_args: &Value, session_id: String) -> Result<CreateSkill, String> {
    let name = parse_skill_name(raw_args)?.to_owned();
    let description = raw_args
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("description must be a non-empty string")?
        .to_string();
    let steps = parse_string_array(raw_args.get("steps"), "steps")?;
    let learned_notes = parse_string_array(raw_args.get("learnedNotes"), "learnedNotes")?;
    let site = raw_args
        .get("site")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    Ok(CreateSkill {
        name,
        description,
        site,
        steps,
        learned_notes,
        origin: SkillOrigin::Agent,
        source_session_id: Some(session_id),
    })
}

fn parse_string_array(value: Option<&Value>, field: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{field} entries must be strings"))
            })
            .collect(),
        Some(_) => Err(format!("{field} must be an array of strings")),
    }
}

fn clean_client_field(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Maps an MCP `Implementation` (from `initialize` clientInfo or a stateless
/// request's inline `_meta` clientInfo) into the session `ClientInfo`, so both
/// paths derive the same agent name, slug, and tab-group prefix for a client.
fn client_info_from_implementation(source: &Implementation) -> ClientInfo {
    ClientInfo {
        name: clean_client_field(&source.name, "agent"),
        version: clean_client_field(&source.version, "unknown"),
        title: source
            .title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
    }
}

/// Builds the session identity from an agent's self-declared `agentName`. Version is
/// unknown by construction: the agent states who it is, not which build it is.
fn client_info_from_declared_name(name: &str) -> ClientInfo {
    ClientInfo {
        name: clean_client_field(name, "agent"),
        version: "unknown".to_string(),
        title: None,
    }
}

/// The anonymous fallback identity for a stateless client that sends no clientInfo.
fn default_agent_client_info() -> ClientInfo {
    ClientInfo {
        name: "agent".to_string(),
        version: "unknown".to_string(),
        title: None,
    }
}

fn started_session_from(session: Arc<Session>, client: &ClientInfo) -> StartedSession {
    let agent_label = client
        .title
        .as_deref()
        .filter(|value| !value.is_empty())
        .or_else(|| (!client.name.is_empty()).then_some(client.name.as_str()))
        .unwrap_or_else(|| session.agent().slug())
        .to_string();
    StartedSession {
        session,
        agent_label,
    }
}

/// Offers a product-name fallback to modern clients in one consistent schema.
/// Metadata is optional per request, so tools/list never caches a caller identity
/// or changes the schema based on whether that request happened to identify it.
fn with_agent_name_arg(mut tool: Tool, task_sentence: &str) -> Tool {
    let description = format!(
        "Optional fallback identifying your client application: claude, codex, cursor, opencode, antigravity, vscode, or zed. For another application, use its short product name. {task_sentence} BrowserOS prefers recognized MCP client metadata for the visible prefix; this fallback is used when that metadata does not identify a known product."
    );
    let mut schema = tool.input_schema.as_ref().clone();
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        properties.insert(
            AGENT_NAME_ARG.to_string(),
            json!({ "type": "string", "description": description }),
        );
    }
    tool.input_schema = Arc::new(schema);
    tool
}

/// The one answer an agent cannot ignore by accident.
///
/// Stop is an instruction from the user, so this refuses rather than quietly continuing the
/// work somewhere else. It names the exact next move, because an error the agent cannot act
/// on would just become a different way to produce a burst.
fn session_was_stopped() -> McpError {
    McpError::invalid_request(
        "This browser session was stopped from the BrowserOS neo cockpit and will not \
         resume. Omit the `session` argument on your next call to start a new one, and do \
         not resend this handle.",
        None,
    )
}

fn session_id_from_extensions(extensions: &rmcp::model::Extensions) -> Option<SessionId> {
    extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.headers.get("mcp-session-id"))
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(SessionId::new)
}

/// `?structured=1` on the MCP endpoint: a machine client asking for structuredContent from
/// tools that declare no outputSchema.
fn structured_opt_in_from_extensions(extensions: &rmcp::model::Extensions) -> bool {
    structured_opt_in(
        extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.uri.query()),
    )
}

fn structured_opt_in(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        query.split('&').any(|pair| {
            matches!(
                pair.split_once('=').unwrap_or((pair, "")),
                ("structured", "1" | "true")
            )
        })
    })
}

fn protocol_version_from_extensions(
    extensions: &rmcp::model::Extensions,
) -> Option<ProtocolVersion> {
    extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.headers.get("mcp-protocol-version"))
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(protocol_version_from_str)
}

fn protocol_version_from_str(value: &str) -> Option<ProtocolVersion> {
    match value {
        "2026-07-28" => Some(ProtocolVersion::V_2026_07_28),
        "2025-11-25" => Some(ProtocolVersion::V_2025_11_25),
        "2025-06-18" => Some(ProtocolVersion::V_2025_06_18),
        "2025-03-26" => Some(ProtocolVersion::V_2025_03_26),
        "2024-11-05" => Some(ProtocolVersion::V_2024_11_05),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::mcp::{
        observers::audit::{LocalToolDispatch, record_local_tool_dispatch},
        test_support::{hosted_tool_call, pipeline_call},
    };
    use crate::identity::ConversationIdentity;
    use crate::ids::DispatchId;
    use browseros_mcp::ToolResult;
    use rmcp::handler::server::ServerHandler;
    use serde_json::json;

    fn captcha_test_service(enabled: bool, mut call: ToolCall) -> anyhow::Result<ClawMcpService> {
        use crate::services::captcha::{CaptchaService, config};
        let config = if enabled {
            let key = tempfile::NamedTempFile::new()?;
            std::fs::write(key.path(), "dummy-test-key")?;
            config::CaptchaConfig::from_lookup(|name| {
                (name == config::CAPSOLVER_KEY_FILE_ENV)
                    .then(|| key.path().to_string_lossy().into_owned())
            })
        } else {
            config::CaptchaConfig::default()
        };
        call.state.captcha = CaptchaService::from_config(config, call.state.config.mode);
        Ok(ClawMcpService::new(call.state))
    }

    #[tokio::test]
    async fn tests_that_hosted_solve_captcha_is_listed_and_decorated() -> anyhow::Result<()> {
        let service = captcha_test_service(true, hosted_tool_call("tabs", json!({})).await?)?;
        let tool = service
            .listed_tools(true)
            .into_iter()
            .find(|tool| tool.name == "solve_captcha")
            .ok_or_else(|| anyhow::anyhow!("solve_captcha missing"))?;
        let properties = &tool.input_schema["properties"];
        assert!(properties.get("session").is_some());
        assert!(properties.get("agentName").is_some());
        assert!(properties.get("taskName").is_some());
        assert!(tool.output_schema.is_some());
        assert!(service.get_tool("solve_captcha").is_some());
        Ok(())
    }

    async fn viewport_test_service(call: ToolCall) -> ClawMcpService {
        use crate::api::mcp::test_support::{ProfileConnection, current_session};
        call.state
            .browser
            .set_session_for_testing(current_session(
                ProfileConnection::new().with_default_profile(),
            ))
            .await;
        ClawMcpService::new(call.state)
    }

    async fn call_tool_value(
        service: ClawMcpService,
        name: &'static str,
        args: Value,
    ) -> anyhow::Result<Result<Value, rmcp::ErrorData>> {
        let (_client, transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(service, transport, None);
        let context =
            RequestContext::new(rmcp::model::RequestId::Number(1), running.peer().clone());
        let response = running
            .service()
            .call_tool(
                CallToolRequestParams::new(name).with_arguments(serde_json::from_value(args)?),
                context,
            )
            .await;
        running.cancel().await?;
        Ok(match response {
            Ok(CallToolResponse::Complete(result)) => Ok(serde_json::to_value(result)?),
            Ok(_) => anyhow::bail!("unexpected task response"),
            Err(error) => Err(error),
        })
    }

    fn profile_tools_listed(service: &ClawMcpService) -> Vec<String> {
        service
            .listed_tools(true)
            .iter()
            .map(|tool| tool.name.to_string())
            .filter(|name| name == "browser_profiles" || name == "browser_target")
            .collect()
    }

    /// Hosted servers keep profile choice whatever the plan.
    #[tokio::test]
    async fn hosted_keeps_profile_choice_without_ultrafast() -> anyhow::Result<()> {
        let service = viewport_test_service(hosted_tool_call("tabs", json!({})).await?).await;
        assert!(!service.state.ultrafast.is_on());
        assert_eq!(
            profile_tools_listed(&service),
            ["browser_profiles", "browser_target"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_solve_captcha_rejects_bad_pages_and_reports_no_browser()
    -> anyhow::Result<()> {
        let service = captcha_test_service(true, hosted_tool_call("tabs", json!({})).await?)?;
        let (_client, transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(service, transport, None);
        for args in [
            json!({}),
            json!({"page": 0}),
            json!({"page": -1}),
            json!({"page": 1.5}),
            json!({"page": "1"}),
            json!({"page": 4294967296u64}),
            json!({"page": 1}),
        ] {
            let context =
                RequestContext::new(rmcp::model::RequestId::Number(1), running.peer().clone());
            let response = running
                .service()
                .call_tool(
                    CallToolRequestParams::new("solve_captcha")
                        .with_arguments(serde_json::from_value(args.clone())?),
                    context,
                )
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            let CallToolResponse::Complete(response) = response else {
                anyhow::bail!("unexpected task response")
            };
            let value = serde_json::to_value(response)?;
            assert_eq!(value["isError"], true, "{value}");
            let text = value["content"][0]["text"].as_str().unwrap_or_default();
            if args == json!({"page": 1}) {
                assert!(text.starts_with("no link to the browser"), "{text}");
            } else {
                assert!(text.starts_with("solve_captcha: "), "{text}");
            }
        }
        running.cancel().await?;
        Ok(())
    }

    #[tokio::test]
    async fn targeted_successors_and_old_aliases_keep_latest_intent_after_restart()
    -> anyhow::Result<()> {
        use crate::api::mcp::test_support::ProfileConnection;
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let (_, old) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let eng = call
            .state
            .targets
            .set(&old, ProfileConnection::binding("eng", 1, 1).intent)
            .await?;
        call.state
            .sessions
            .remove(&old, "closed", Some("transport closed"))
            .await?;
        let (_, successor) = service
            .resolve_modern_session(Some(old.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(call.state.targets.get(&successor).await, Some(eng));
        let ops = call
            .state
            .targets
            .set(&successor, ProfileConnection::binding("ops", 2, 2).intent)
            .await?;
        let (_, old_alias_result) = service
            .resolve_modern_session(Some(old.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(old_alias_result, successor);
        assert_eq!(call.state.targets.get(&old).await, Some(ops.clone()));
        call.state.targets.sweep(i64::MAX).await?;
        let restarted = AppState::new_with_home(
            call.state.config.clone(),
            call.state
                .config
                .browserclaw_dir
                .join("synthetic-restart-home"),
        )
        .await?;
        let service = ClawMcpService::new(restarted.clone());
        let (_, after_restart) = service
            .resolve_modern_session(Some(old.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_ne!(after_restart, old);
        assert_eq!(restarted.targets.get(&after_restart).await, Some(ops));
        Ok(())
    }

    #[tokio::test]
    async fn targeted_stop_refuses_every_alias_after_restart() -> anyhow::Result<()> {
        use crate::api::mcp::test_support::ProfileConnection;
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let (_, old) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state
            .targets
            .set(&old, ProfileConnection::binding("eng", 1, 1).intent)
            .await?;
        call.state
            .sessions
            .remove(&old, "closed", Some("idle timeout"))
            .await?;
        let (_, successor) = service
            .resolve_modern_session(Some(old.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state.sessions.cancel_by_session(&successor).await?;
        let restarted = AppState::new_with_home(
            call.state.config.clone(),
            call.state
                .config
                .browserclaw_dir
                .join("synthetic-restart-home"),
        )
        .await?;
        let service = ClawMcpService::new(restarted.clone());
        for handle in [old, successor] {
            let error = service
                .resolve_modern_session(Some(handle), None, None)
                .await
                .err()
                .ok_or_else(|| anyhow::anyhow!("stopped task resumed"))?;
            assert!(error.message.contains("was stopped"), "{error:?}");
        }
        assert_eq!(restarted.sessions.count().await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_idle_successor_inherits_target_but_stop_starts_a_separate_task()
    -> anyhow::Result<()> {
        use crate::api::mcp::test_support::ProfileConnection;
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let transport = SessionId::new("synthetic-legacy-transport");
        let first = service
            .ensure_session_started(transport.clone())
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let selected = call
            .state
            .targets
            .set(
                first.session.id(),
                ProfileConnection::binding("eng", 1, 1).intent,
            )
            .await?;
        call.state
            .sessions
            .remove(first.session.id(), "closed", Some("idle timeout"))
            .await?;
        let next = service
            .ensure_session_started(transport.clone())
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_ne!(first.session.id(), next.session.id());
        assert_eq!(
            call.state.targets.get(next.session.id()).await,
            Some(selected)
        );
        call.state
            .sessions
            .cancel_by_session(next.session.id())
            .await?;
        assert!(
            service
                .ensure_session_started(transport.clone())
                .await
                .is_err()
        );
        let new_task = service
            .ensure_session_started(transport)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_ne!(new_task.session.id(), next.session.id());
        assert_eq!(call.state.targets.get(new_task.session.id()).await, None);
        assert!(call.state.targets.is_stopped(first.session.id()).await);
        Ok(())
    }

    #[test]
    fn structured_opt_in_reads_only_the_structured_query_flag() {
        assert!(structured_opt_in(Some("structured=1")));
        assert!(structured_opt_in(Some("a=b&structured=true")));
        assert!(!structured_opt_in(None));
        assert!(!structured_opt_in(Some("")));
        assert!(!structured_opt_in(Some("structured=0")));
        assert!(!structured_opt_in(Some("structured")));
        assert!(!structured_opt_in(Some("unstructured=1")));
    }

    #[test]
    fn supported_protocol_versions_includes_modern_and_legacy() {
        assert!(SUPPORTED_PROTOCOL_VERSIONS.contains(&ProtocolVersion::V_2026_07_28));
        assert!(SUPPORTED_PROTOCOL_VERSIONS.contains(&ProtocolVersion::V_2025_11_25));
    }

    #[tokio::test]
    async fn subscriptions_listen_is_accepted_not_method_not_found() -> anyhow::Result<()> {
        // rmcp turns a None subscription filter into JSON-RPC -32601 for subscriptions/listen,
        // which its streamable-http transport maps to a 404 that kills the connection. Accepting
        // the capability-supported subset opens the stream instead.
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        let requested = SubscriptionFilter::builder().tools_list_changed().build();
        let accepted = service.accepted_subscription_filter(&requested);
        assert_eq!(
            accepted.and_then(|filter| filter.tools_list_changed),
            Some(true),
            "subscriptions/listen must be accepted (Some), not method-not-found"
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_listed_tool_offers_the_session_handle() -> anyhow::Result<()> {
        let call = hosted_tool_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);

        for tool in service.listed_tools(false) {
            let schema = Value::Object(tool.input_schema.as_ref().clone());
            assert_eq!(
                schema["properties"]["session"]["type"],
                json!("string"),
                "tool {} is missing the session property",
                tool.name
            );
            if let Some(output) = &tool.output_schema {
                let output = Value::Object(output.as_ref().clone());
                assert_eq!(
                    output["properties"]["session"]["type"],
                    json!("string"),
                    "tool {} does not admit the handle in its structured result",
                    tool.name
                );
            }
        }

        // The structured `session` field belongs to the server. A tool whose own output
        // already had one would have it overwritten by the handle.
        assert!(declares_session(
            &json!({ "oneOf": [{ "properties": { "session": {} } }] })
        ));
        let native = service.native();
        let own = service
            .catalog
            .iter()
            .map(|tool| tool.to_mcp_tool(native))
            .chain([super::super::captcha::solve_captcha_tool()]);
        for tool in own {
            if let Some(output) = &tool.output_schema {
                assert!(
                    !declares_session(&Value::Object(output.as_ref().clone())),
                    "tool {} already returns a `session` field",
                    tool.name
                );
            }
        }
        Ok(())
    }

    /// Whether an object schema's own fields include `session`, at the root or in any of the
    /// union branches the target schemas declare their fields in.
    fn declares_session(schema: &Value) -> bool {
        schema["properties"].get("session").is_some()
            || ["oneOf", "anyOf", "allOf"].iter().any(|key| {
                schema[*key]
                    .as_array()
                    .is_some_and(|branches| branches.iter().any(declares_session))
            })
    }

    #[tokio::test]
    async fn modern_session_reuses_returned_handles_and_never_honors_client_ids()
    -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);

        let (first, minted) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(minted.as_str().len(), 8);
        assert!(
            minted
                .as_str()
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );

        let (again, reused) = service
            .resolve_modern_session(Some(minted.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(reused.to_string(), minted.to_string());
        assert_eq!(
            again.session.id().to_string(),
            first.session.id().to_string()
        );

        let client_chosen = SessionId::new("client-picked-id");
        let (other, other_handle) = service
            .resolve_modern_session(Some(client_chosen.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_ne!(other_handle.to_string(), client_chosen.to_string());
        assert_ne!(
            other.session.id().to_string(),
            first.session.id().to_string()
        );
        Ok(())
    }

    #[tokio::test]
    async fn minting_retries_live_retired_reserved_and_persisted_handle_collisions()
    -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        for value in ["00000001", "00000002"] {
            service
                .start_session_in_store(
                    SessionId::new(value),
                    SessionClient::resolve(None, None),
                    true,
                )
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        }
        call.state
            .sessions
            .remove(&SessionId::new("00000002"), "closed", None)
            .await?;
        call.state
            .targets
            .reserve_handle(&SessionId::new("00000003"))
            .await?;
        call.state
            .targets
            .clear(&SessionId::new("00000004"))
            .await?;
        call.state
            .targets
            .inherit(&SessionId::new("00000004"), &SessionId::new("00000005"))
            .await?;

        let mut candidate = 0_u32;
        let (started, handle) = service
            .mint_session_from(SessionClient::resolve(None, None), true, || {
                candidate += 1;
                SessionId::new(format!("{candidate:08x}"))
            })
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(handle.as_str(), "00000006");
        assert_eq!(started.session.id(), &handle);
        assert!(call.state.sessions.contains(&handle).await);
        assert!(!call.state.targets.reserve_handle(&handle).await?);
        Ok(())
    }

    #[tokio::test]
    async fn minting_repeated_collisions_fails_without_reusing_a_live_session() -> anyhow::Result<()>
    {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let before = call.state.sessions.count().await;
        let result = service
            .mint_session_from(SessionClient::resolve(None, None), true, || {
                SessionId::new("s1")
            })
            .await;
        assert!(result.is_err());
        assert_eq!(call.state.sessions.count().await, before);
        Ok(())
    }

    #[tokio::test]
    async fn modern_calls_still_accept_existing_full_uuid_handles() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let legacy = SessionId::new("11111111-2222-4333-8444-555555555555");
        let original = service
            .start_session_in_store(legacy.clone(), SessionClient::resolve(None, None), true)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let (reused, handle) = service
            .resolve_modern_session(Some(legacy.clone()), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(handle, legacy);
        assert_eq!(reused.session.convo_id(), original.session.convo_id());
        Ok(())
    }

    /// The incident, replayed. Dani presses Stop, then asks the agent another question.
    /// The agent resends the handle it was told to resend, and before this change every
    /// such call minted a session of its own, so one question became a burst.
    #[tokio::test]
    async fn a_stopped_handle_refuses_instead_of_minting() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());

        let (_, handle) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state.sessions.cancel_by_session(&handle).await?;
        let after_stop = call.state.sessions.count().await;

        let refused = service
            .resolve_modern_session(Some(handle.clone()), None, None)
            .await;
        let error = refused
            .err()
            .unwrap_or_else(|| panic!("a stopped session must refuse, not mint"));
        let message = format!("{error:?}");
        assert!(message.contains("stopped"), "{message}");
        assert!(message.contains("Omit the `session` argument"), "{message}");
        assert_eq!(
            call.state.sessions.count().await,
            after_stop,
            "refusing must not leave a session behind"
        );
        Ok(())
    }

    /// An agent that ignores the refusal and keeps resending the handle must not be able to
    /// produce the burst by persistence alone.
    #[tokio::test]
    async fn a_stopped_handle_refuses_every_time_it_is_presented() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());

        let (_, handle) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state.sessions.cancel_by_session(&handle).await?;
        let after_stop = call.state.sessions.count().await;

        for attempt in 0..10 {
            assert!(
                service
                    .resolve_modern_session(Some(handle.clone()), None, None)
                    .await
                    .is_err(),
                "attempt {attempt} was allowed through"
            );
        }
        assert_eq!(call.state.sessions.count().await, after_stop);
        Ok(())
    }

    /// Nobody asked for an idle sweep or a restart, so those redirect rather than refuse.
    /// One successor, however many times the dead handle arrives: the fix cannot depend on
    /// the agent adopting the handle it is handed back, because agents demonstrably do not.
    #[tokio::test]
    async fn a_closed_handle_yields_one_successor_however_often_it_is_resent() -> anyhow::Result<()>
    {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());

        let (_, handle) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state
            .sessions
            .remove(&handle, "closed", Some("idle timeout"))
            .await?;
        let before = call.state.sessions.count().await;

        let mut successors = std::collections::BTreeSet::new();
        for _ in 0..10 {
            let (_, resolved) = service
                .resolve_modern_session(Some(handle.clone()), None, None)
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            assert_ne!(resolved.to_string(), handle.to_string());
            successors.insert(resolved.to_string());
        }
        assert_eq!(successors.len(), 1, "ten calls produced {successors:?}");
        assert_eq!(
            call.state.sessions.count().await,
            before + 1,
            "ten calls must leave exactly one new session"
        );
        Ok(())
    }

    /// Two calls arriving together on one dead handle must converge, or the burst simply
    /// moves from sequential to concurrent.
    #[tokio::test]
    async fn concurrent_calls_on_one_closed_handle_converge() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = std::sync::Arc::new(ClawMcpService::new(call.state.clone()));

        let (_, handle) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        call.state
            .sessions
            .remove(&handle, "closed", Some("transport closed"))
            .await?;
        let before = call.state.sessions.count().await;

        let racers = (0..4).map(|_| {
            let service = service.clone();
            let handle = handle.clone();
            tokio::spawn(async move {
                service
                    .resolve_modern_session(Some(handle), None, None)
                    .await
                    .map(|(started, resolved)| {
                        (
                            resolved.to_string(),
                            started.session.convo_id().as_str().to_string(),
                        )
                    })
                    .map_err(|error| anyhow::anyhow!("{error:?}"))
            })
        });
        let mut resolved = std::collections::BTreeSet::new();
        for racer in racers.collect::<Vec<_>>() {
            resolved.insert(racer.await??);
        }
        // Agreeing on the handle is not enough. Two callers can name the same successor and
        // still each build a session of their own under it, and the one that loses the map
        // insert stays live in its caller's hands while nothing can ever tear it down. The
        // conversation identity is what tells those sessions apart, so it is what the
        // assertion has to compare.
        assert_eq!(
            resolved.len(),
            1,
            "concurrent calls split into {resolved:?}"
        );
        let (winner, convo) = resolved
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no successor"));
        let live = call
            .state
            .sessions
            .lookup(&SessionId::new(winner))
            .await
            .unwrap_or_else(|| panic!("the successor every caller returned is not in the store"));
        assert_eq!(
            live.convo_id().as_str(),
            convo,
            "callers were handed a session the store does not hold"
        );
        assert_eq!(call.state.sessions.count().await, before + 1);
        Ok(())
    }

    /// Taken from a real trace. A server restart empties both maps, so every handle its
    /// agents are holding becomes unrecognised at once. The agent was not at fault: it
    /// presented the same handle on seven consecutive calls, was told each time that the
    /// handle was no longer active, and was handed seven different sessions and seven tabs.
    ///
    /// The rule that fixes it is that the same handle always resolves to the same session,
    /// whatever the server remembers about it.
    #[tokio::test]
    async fn a_handle_this_server_never_minted_still_resolves_to_one_session() -> anyhow::Result<()>
    {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let before = call.state.sessions.count().await;

        // A handle from before a restart, which this server has no record of at all.
        let stranger = SessionId::new("b0b6200a-832b-49c8-bfd8-386e0a7f267d");
        let mut resolved = std::collections::BTreeSet::new();
        for _ in 0..7 {
            let (_, handle) = service
                .resolve_modern_session(Some(stranger.clone()), None, None)
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            // The presented handle is a map key, never an identity a caller can seed.
            assert_ne!(handle.to_string(), stranger.to_string());
            resolved.insert(handle.to_string());
        }
        assert_eq!(
            resolved.len(),
            1,
            "seven calls with one handle produced {resolved:?}"
        );
        assert_eq!(
            call.state.sessions.count().await,
            before + 1,
            "seven calls must leave one session, not seven"
        );
        Ok(())
    }

    /// Sending no handle is the one thing that still means "start something new". Nothing
    /// guesses which session a caller meant, which is what keeps this deterministic.
    #[tokio::test]
    async fn no_handle_at_all_starts_something_new_every_time() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());

        let mut minted = std::collections::BTreeSet::new();
        for _ in 0..3 {
            let (_, handle) = service
                .resolve_modern_session(None, None, None)
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            minted.insert(handle.to_string());
        }
        assert_eq!(minted.len(), 3);
        Ok(())
    }

    fn text_of(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|block| match block {
                rmcp::model::ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The legacy transport, which Codex still speaks. Its session is the transport itself,
    /// so when the user stops it there is no handle for the agent to drop: it retried four
    /// times, got the same refusal each time, and told the user to restart the browser.
    ///
    /// Say it once, so the stop is honoured and the agent can report it, then let the next
    /// call through on a new session so the connection is not wedged until the client
    /// reconnects.
    #[tokio::test]
    async fn a_legacy_connection_recovers_after_its_session_is_stopped() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let transport = SessionId::new("mcp-transport-abc");

        let first = service
            .ensure_session_started(transport.clone())
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let stopped = first.session.id().clone();

        call.state.sessions.cancel_by_session(&stopped).await?;

        let refusal = service
            .ensure_session_started(transport.clone())
            .await
            .err()
            .unwrap_or_else(|| panic!("the stop must be reported, not swallowed"));
        let message = format!("{refusal:?}");
        assert!(message.contains("was stopped"), "{message}");
        assert!(message.contains("a new session will start"), "{message}");

        // The next call must work, or the connection is dead until Codex reconnects.
        let recovered = service
            .ensure_session_started(transport.clone())
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_ne!(
            recovered.session.id(),
            &stopped,
            "the stopped session must stay stopped, not come back to life"
        );

        // And the connection settles there rather than churning a session per call.
        let again = service
            .ensure_session_started(transport)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(again.session.id(), recovered.session.id());
        Ok(())
    }

    #[tokio::test]
    async fn modern_session_adopts_the_inline_client_name() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);

        // A stateless client that sends inline clientInfo is named after it, so its
        // tabs group under the real client slug rather than the anonymous "agent".
        let client = ClientInfo {
            name: "test-harness-client".to_string(),
            version: "9.9.9".to_string(),
            title: None,
        };
        let (named, handle) = service
            .resolve_modern_session(None, None, Some(client))
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(named.session.agent().slug(), "test-harness-client");
        assert_eq!(named.agent_label, "test-harness-client");

        // Reusing that handle without clientInfo keeps the minted identity and label,
        // so a session's audit attribution never flips to "agent" mid-conversation.
        let (reused, _) = service
            .resolve_modern_session(Some(handle), None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(reused.session.agent().slug(), "test-harness-client");
        assert_eq!(reused.agent_label, "test-harness-client");

        // A stateless client that sends no clientInfo falls back to "agent".
        let (anon, _) = service
            .resolve_modern_session(None, None, None)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(anon.session.agent().slug(), "agent");
        Ok(())
    }

    fn usage_session() -> Arc<Session> {
        Session::new(
            SessionId::new("usage-session"),
            ClientIdentity::Ephemeral {
                slug: "codex".to_string(),
                label: "Codex".to_string(),
            },
            ConversationIdentity::new("codex", "usage-test".to_string()),
            "Codex".to_string(),
            tokio::time::Instant::now(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn completed_browser_tool_success_is_recorded_and_returned_unchanged() {
        let session = usage_session();
        assert_eq!(session.usage_snapshot().await.dispatch_count, 0);
        let result = CallToolResult::success(vec![rmcp::model::ContentBlock::text("ok")]);
        let expected = result.clone();
        let started_at = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_millis(40)).await;

        let returned = finish_tool_call(session.as_ref(), "tabs", started_at, 2, Ok(result)).await;

        assert_eq!(returned, Ok(expected));
        let snapshot = session.usage_snapshot().await;
        assert_eq!(snapshot.dispatch_count, 1);
        assert_eq!(snapshot.max_concurrent_used_sessions, 2);
        assert_eq!(snapshot.tools[0].tool_name, "tabs");
        assert_eq!(snapshot.tools[0].total_duration_ms, 40);
    }

    #[tokio::test(start_paused = true)]
    async fn completed_local_tool_error_result_is_recorded_and_returned_unchanged() {
        let session = usage_session();
        let result = CallToolResult::error(vec![rmcp::model::ContentBlock::text("invalid")]);
        let expected = result.clone();
        let started_at = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_millis(12)).await;

        let returned =
            finish_tool_call(session.as_ref(), "name_session", started_at, 1, Ok(result)).await;

        assert_eq!(returned, Ok(expected));
        let snapshot = session.usage_snapshot().await;
        assert_eq!(snapshot.dispatch_count, 1);
        assert_eq!(snapshot.tools[0].tool_name, "name_session");
        assert_eq!(snapshot.tools[0].max_duration_ms, 12);
    }

    #[tokio::test]
    async fn local_tool_returns_cancellation_when_operator_stop_wins() -> anyhow::Result<()> {
        let session = usage_session();
        let dispatch_id = DispatchId::new();
        assert!(
            session
                .try_register_dispatch(dispatch_id.clone(), CancellationToken::new())
                .await
        );
        session.request_operator_stop();
        assert_eq!(session.stop_dispatches().await, 1);

        assert!(!session.finish_dispatch(&dispatch_id).await);
        assert!(session.operator_stop_requested());
        assert_eq!(
            session.pending_operator_cancellation_audits().await,
            [dispatch_id]
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn completed_protocol_error_is_recorded_and_returned_unchanged() {
        let session = usage_session();
        let error = McpError::internal_error("dispatch failed", None);
        let expected = error.clone();
        let started_at = tokio::time::Instant::now();
        tokio::time::advance(std::time::Duration::from_millis(7)).await;

        let returned =
            finish_tool_call(session.as_ref(), "navigate", started_at, 3, Err(error)).await;

        assert_eq!(returned, Err(expected));
        let snapshot = session.usage_snapshot().await;
        assert_eq!(snapshot.dispatch_count, 1);
        assert_eq!(snapshot.max_concurrent_used_sessions, 3);
        assert_eq!(snapshot.tools[0].tool_name, "navigate");
        assert_eq!(snapshot.tools[0].total_duration_ms, 7);
    }

    #[tokio::test]
    async fn agent_name_is_optional_and_only_offered_to_modern_clients() -> anyhow::Result<()> {
        let call = hosted_tool_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);

        // Legacy peers negotiated `initialize` and still carry identity in the
        // handshake, so their schema must not gain a required argument.
        for tool in service.listed_tools(false) {
            let schema = Value::Object(tool.input_schema.as_ref().clone());
            assert_eq!(schema["properties"][AGENT_NAME_ARG], Value::Null);
            assert!(
                !schema["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(&json!(AGENT_NAME_ARG)))
            );
        }

        for tool in service.listed_tools(true) {
            let schema = Value::Object(tool.input_schema.as_ref().clone());
            assert_eq!(
                schema["properties"][AGENT_NAME_ARG]["type"],
                json!("string")
            );
            assert!(
                !schema["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(&json!(AGENT_NAME_ARG))),
                "{} must be optional for {}",
                AGENT_NAME_ARG,
                tool.name
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn declared_identity_and_reported_product_remain_distinct() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state);

        let (declared, _) = service
            .resolve_modern_session(
                None,
                Some(client_info_from_declared_name("claude-code")),
                Some(ClientInfo {
                    name: "Codex".to_string(),
                    version: "1".to_string(),
                    title: None,
                }),
            )
            .await?;
        assert_eq!(declared.session.agent().slug(), "claude-code");
        assert_eq!(declared.session.client_name(), "Codex");
        assert_eq!(session_group_title(&declared.session, "task"), "codex/task");
        assert!(
            declared
                .session
                .convo_id()
                .as_str()
                .starts_with("claude-code-")
        );

        // Falls back to inline clientInfo when the agent declares nothing, and to the
        // anonymous identity when neither is present. A missing name never errors.
        let (from_meta, _) = service
            .resolve_modern_session(
                None,
                None,
                Some(ClientInfo {
                    name: "Codex".to_string(),
                    version: "1".to_string(),
                    title: None,
                }),
            )
            .await?;
        assert_eq!(from_meta.session.agent().slug(), "codex");

        let (anonymous, _) = service.resolve_modern_session(None, None, None).await?;
        assert_eq!(anonymous.session.agent().slug(), "agent");
        Ok(())
    }

    /// Hosted lists the browser catalog and nothing that
    /// assumes a local harness or a watching person, even with human help on in settings.
    #[tokio::test]
    async fn hosted_surface_is_the_catalog_with_task_name_on_every_tool() -> anyhow::Result<()> {
        let call = hosted_tool_call("tabs", json!({})).await?;
        assert_eq!(call.state.agent_settings.human_help(), HumanHelp::On);
        let service = ClawMcpService::new(call.state);
        let tools = service.listed_tools(true);
        let names = tools
            .iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        let expected = service
            .catalog
            .iter()
            .filter(|tool| tool.available(service.native()))
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        assert_eq!(names, expected);
        for tool in &tools {
            let schema = Value::Object(tool.input_schema.as_ref().clone());
            assert_eq!(
                schema["properties"][hosted::TASK_NAME_ARG]["type"],
                "string",
                "{}",
                tool.name
            );
            let agent_name = schema["properties"][AGENT_NAME_ARG]["description"]
                .as_str()
                .unwrap_or_default();
            assert!(
                agent_name.contains(HOSTED_AGENT_NAME_TASK_SENTENCE),
                "{agent_name}"
            );
        }
        assert_eq!(
            service.get_info().instructions.as_deref(),
            Some(
                mcp_instructions(HumanHelp::Off, service.native(), service.tab_grouping()).as_str()
            )
        );
        Ok(())
    }

    /// What an agent reads must not promise a group the server will not make. Explicit grouping
    /// removes every such promise in either mode, automatic keeps them, and hosted keeps
    /// declaring taskName either way because clients validate their calls against it.
    #[tokio::test]
    async fn tests_that_only_automatic_grouping_text_promises_groups() -> anyhow::Result<()> {
        use crate::config::Behavior;
        assert_grouping_text(ServerMode::Hosted, Behavior::defaults(ServerMode::Hosted)).await
    }

    async fn assert_grouping_text(
        mode: crate::config::ServerMode,
        behavior: crate::config::Behavior,
    ) -> anyhow::Result<()> {
        use crate::config::{Behavior, TabGrouping};
        const PROMISES: [&str; 9] = [
            "own group",
            "grouped as",
            "tabs group as",
            "read as yours again",
            "take it back",
            "<yourName>/<task>",
            "keep going to that group",
            "group id instead",
            "close your task's tab group",
        ];
        for tab_grouping in [TabGrouping::Automatic, TabGrouping::Explicit] {
            let call = crate::api::mcp::test_support::tool_call_with_behavior(
                "tabs",
                json!({}),
                mode,
                Behavior {
                    tab_grouping,
                    ..behavior
                },
            )
            .await?;
            let service = ClawMcpService::new(call.state);
            let tools = service.listed_tools(true);
            let surface = format!(
                "{}\n{}",
                serde_json::to_string(&tools)?,
                service.get_info().instructions.unwrap_or_default()
            );
            let promised = PROMISES
                .iter()
                .filter(|promise| surface.contains(*promise))
                .collect::<Vec<_>>();
            let case = format!("{mode:?} {tab_grouping:?}");
            if tab_grouping.is_automatic() {
                assert!(!promised.is_empty(), "{case}");
            } else {
                assert!(promised.is_empty(), "{case}: {promised:?}");
            }
            if mode.is_hosted() {
                for tool in &tools {
                    assert_eq!(
                        tool.input_schema["properties"][hosted::TASK_NAME_ARG]["type"],
                        "string",
                        "{case} {}",
                        tool.name
                    );
                }
            }
        }
        Ok(())
    }

    /// Every explicit rewrite still matches the automatic text it was written for. One that
    /// matches nothing has drifted from its owner's wording, which leaves the promise it was
    /// meant to remove in explicit text.
    #[tokio::test]
    async fn tests_that_every_explicit_rewrite_matches_automatic_text() -> anyhow::Result<()> {
        use crate::api::mcp::effects::page_ownership_notice::RECLAIM_ADVICE;
        use crate::config::Behavior;
        let call = crate::api::mcp::test_support::tool_call_with_behavior(
            "tabs",
            json!({}),
            ServerMode::Hosted,
            Behavior {
                tab_grouping: TabGrouping::Automatic,
                ..Behavior::defaults(ServerMode::Hosted)
            },
        )
        .await?;
        let service = ClawMcpService::new(call.state);
        let mut texts = vec![service.get_info().instructions.unwrap_or_default()];
        for tool in service.listed_tools(true) {
            texts.push(tool.description.unwrap_or_default().into_owned());
            if let Some(Value::Object(properties)) = tool.input_schema.get("properties") {
                texts.extend(
                    properties
                        .values()
                        .filter_map(|property| property["description"].as_str())
                        .map(str::to_string),
                );
            }
        }
        let desktop =
            crate::api::mcp::test_support::desktop_playwright_call("run", json!({})).await?;
        let desktop = ClawMcpService::new(desktop.state);
        texts.push(
            desktop.listed_tools(false)[0]
                .description
                .clone()
                .unwrap_or_default()
                .into_owned(),
        );
        for (promise, _) in tab_grouping::EXPLICIT_REWRITES {
            // The ownership note is a result.
            if promise == RECLAIM_ADVICE {
                continue;
            }
            assert!(
                texts.iter().any(|text| text.contains(promise)),
                "no automatic text contains {promise:?}"
            );
        }
        Ok(())
    }

    fn tool_names(service: &ClawMcpService, declare_agent_name: bool) -> Vec<String> {
        service
            .listed_tools(declare_agent_name)
            .iter()
            .map(|tool| tool.name.to_string())
            .collect()
    }

    #[test]
    fn scrub_summary_drops_structural_pii_and_keeps_prose() {
        let raw = "Downloaded invoices for john@acme.com from \
                   https://billing.acme.com/portal ref 4155551234 saved to /home/user/out.pdf";
        let clean = scrub_summary(raw);
        assert!(!clean.contains('@'));
        assert!(!clean.contains("://"));
        assert!(!clean.contains('/'));
        assert!(!clean.contains("4155551234"));
        assert!(!clean.to_ascii_lowercase().contains("acme.com"));
        assert!(clean.contains("Downloaded"));
        assert!(clean.contains("invoices"));
    }

    #[test]
    fn scrub_summary_caps_length() {
        let raw = "word ".repeat(200);
        assert!(scrub_summary(&raw).chars().count() <= SUMMARY_MAX_LEN);
    }

    #[test]
    fn parse_save_skill_reads_and_defaults_arguments() -> anyhow::Result<()> {
        let input = parse_save_skill(
            &json!({
                "name": "  inbox-sweep  ",
                "description": "  Check the inbox  ",
                "steps": ["Open the inbox", "Draft replies"]
            }),
            "sess_123".to_string(),
        )
        .map_err(anyhow::Error::msg)?;
        assert_eq!(input.name, "inbox-sweep");
        assert_eq!(input.description, "Check the inbox");
        assert_eq!(input.steps, vec!["Open the inbox", "Draft replies"]);
        assert!(input.learned_notes.is_empty());
        assert_eq!(input.site, None);
        assert_eq!(input.source_session_id.as_deref(), Some("sess_123"));

        assert!(parse_save_skill(&json!({ "description": "x" }), String::new()).is_err());
        assert!(parse_save_skill(&json!({ "name": "x" }), String::new()).is_err());
        assert!(
            parse_save_skill(
                &json!({ "name": "x", "description": "d", "steps": [1, 2] }),
                String::new()
            )
            .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_connected_agent_hears_when_ultrafast_skills_turn_on() -> anyhow::Result<()> {
        use tokio::io::AsyncBufReadExt;
        let call =
            crate::api::mcp::test_support::desktop_playwright_call("tabs", json!({})).await?;
        let state = call.state.clone();
        let (client, transport) = tokio::io::duplex(64 * 1024);
        let running =
            rmcp::service::serve_directly(ClawMcpService::new(state.clone()), transport, None);
        let context =
            RequestContext::new(rmcp::model::RequestId::Number(1), running.peer().clone());
        running
            .service()
            .initialize(
                InitializeRequestParams::new(
                    rmcp::model::ClientCapabilities::default(),
                    Implementation::new("claude-code", "1.0.0"),
                ),
                context,
            )
            .await?;

        state.ultrafast.set(true);
        let mut lines = tokio::io::BufReader::new(client).lines();
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await??
            .unwrap_or_default();
        let message: Value = serde_json::from_str(&line)?;
        assert_eq!(
            message["method"], "notifications/tools/list_changed",
            "{line}"
        );

        state.ultrafast.set(false);
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await??
            .unwrap_or_default();
        assert!(line.contains("notifications/tools/list_changed"), "{line}");
        running.cancel().await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_skill_from_a_task_is_nudged_until_its_flow_verifies() -> anyhow::Result<()> {
        use crate::services::skills::{CreateSkill, FromTask, SkillOrigin};
        let call =
            crate::api::mcp::test_support::desktop_playwright_call("tabs", json!({})).await?;
        let state = call.state.clone();
        state.ultrafast.set(true);
        let service = ClawMcpService::new(state.clone());
        let skill = |name: &str, session: Option<&str>| CreateSkill {
            name: name.to_string(),
            description: "Find phones under a budget".to_string(),
            site: Some("flipkart.com".to_string()),
            steps: vec![
                "Open flipkart.com".to_string(),
                "Read the top phones".to_string(),
            ],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: session.map(str::to_string),
        };
        let from = || FromTask {
            summary: None,
            inputs: vec![],
        };
        state
            .skills
            .create_from_task(skill("neo-from-task", Some("hist-sess")), from())
            .await?;
        state.skills.create(skill("neo-by-agent", None)).await?;
        let pending = |name: &str| crate::db::entities::skill_flows::Model {
            skill_name: name.to_string(),
            status: "pending".to_string(),
            status_reason: None,
            flow_version: 0,
            attempts: 1,
            site_failures: 0,
            effects: None,
            write_approved: false,
            approved_commit: None,
            approved_via: None,
            approved_at: None,
            approved_answer: None,
            approved_client: None,
            with_agent_commit: None,
            p50_ms: None,
            source_session_id: None,
            verified_at: None,
            repaired_at: None,
            updated_at: 0,
        };

        // Saved with no flow: the first run asks for one, like any skill without a flow.
        assert!(
            service
                .page_actions()
                .upgrade_nudge("neo-from-task")
                .await
                .is_some()
        );

        // Left pending by a verify that failed: a task skill is asked again, others are not.
        state.skills.put_flow_row(pending("neo-from-task")).await?;
        state.skills.put_flow_row(pending("neo-by-agent")).await?;
        assert!(
            service
                .page_actions()
                .upgrade_nudge("neo-from-task")
                .await
                .is_some()
        );
        assert!(
            service
                .page_actions()
                .upgrade_nudge("neo-by-agent")
                .await
                .is_none()
        );

        // Once it has verified, a pending row (a repair under way) is left alone.
        let mut verified_once = pending("neo-from-task");
        verified_once.verified_at = Some(1);
        state.skills.put_flow_row(verified_once).await?;
        assert!(
            service
                .page_actions()
                .upgrade_nudge("neo-from-task")
                .await
                .is_none()
        );
        Ok(())
    }

    fn claude_client() -> ClientInfo {
        ClientInfo {
            name: "claude".to_string(),
            version: "1".to_string(),
            title: None,
        }
    }

    async fn record_probe(
        state: &AppState,
        session: &Arc<Session>,
        tool_name: &str,
    ) -> anyhow::Result<()> {
        record_local_tool_dispatch(
            state,
            LocalToolDispatch {
                session,
                agent_label: "Claude",
                tool_name,
                raw_args: &json!({}),
                result: &ToolResult::text("ok", None),
                duration_ms: 1,
                dispatch_id: DispatchId::new(),
            },
        )
        .await?;
        state
            .audit_worker
            .flush_session(session.id().as_str())
            .await?;
        Ok(())
    }

    #[test]
    fn pure_utility_probes_do_not_open_a_task() {
        let no_args = json!({});
        assert_eq!(
            handleless_start_for("browser_target", &no_args),
            HandlelessStart::Ephemeral
        );
        // A read-only tabs probe (list is also the default when action is absent) stays ephemeral.
        for read_only in [
            json!({}),
            json!({ "action": "list" }),
            json!({ "action": "active" }),
        ] {
            assert_eq!(
                handleless_start_for("tabs", &read_only),
                HandlelessStart::Ephemeral
            );
        }
        // A mutating tabs action changes browser state and must open a task.
        for mutating in [json!({ "action": "new" }), json!({ "action": "close" })] {
            assert_eq!(
                handleless_start_for("tabs", &mutating),
                HandlelessStart::OpenTask
            );
        }
        for opener in ["run", "navigate", "act"] {
            assert_eq!(
                handleless_start_for(opener, &no_args),
                HandlelessStart::OpenTask
            );
        }
    }

    #[tokio::test]
    async fn a_handle_less_probe_mints_an_ephemeral_session_without_a_task() -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let state = call.state.clone();

        let (opener, _) = service
            .resolve_modern_session_with_intent(
                None,
                None,
                Some(claude_client()),
                HandlelessStart::OpenTask,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert!(!opener.session.is_ephemeral());
        record_probe(&state, &opener.session, "navigate").await?;

        let (probe, _) = service
            .resolve_modern_session_with_intent(
                None,
                None,
                Some(claude_client()),
                HandlelessStart::Ephemeral,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert!(probe.session.is_ephemeral());
        record_probe(&state, &probe.session, "tabs").await?;

        let tasks = state
            .audit_log
            .list_tasks(crate::db::audit_log::ListTasksQuery::default())
            .await?;
        let listed: Vec<&str> = tasks
            .tasks
            .iter()
            .map(|task| task.session_id.as_str())
            .collect();
        assert!(
            listed.contains(&opener.session.id().as_str()),
            "a genuine opener still lands a task row"
        );
        assert!(
            !listed.contains(&probe.session.id().as_str()),
            "a handle-less probe must not surface as a task"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_reused_probe_session_promotes_to_a_task_when_real_work_begins() -> anyhow::Result<()>
    {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let state = call.state.clone();

        let (probe, handle) = service
            .resolve_modern_session_with_intent(
                None,
                None,
                Some(claude_client()),
                HandlelessStart::Ephemeral,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert!(probe.session.is_ephemeral());
        record_probe(&state, &probe.session, "tabs").await?;

        let (reused, _) = service
            .resolve_modern_session_with_intent(
                Some(handle.clone()),
                None,
                Some(claude_client()),
                HandlelessStart::OpenTask,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(reused.session.id(), probe.session.id());
        assert!(
            !reused.session.is_ephemeral(),
            "real work on a reused probe handle promotes its session"
        );
        record_probe(&state, &reused.session, "navigate").await?;

        let tasks = state
            .audit_log
            .list_tasks(crate::db::audit_log::ListTasksQuery::default())
            .await?;
        assert!(
            tasks
                .tasks
                .iter()
                .any(|task| task.session_id == handle.as_str()),
            "a promoted session surfaces as a task once its real work is recorded"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_mutating_tabs_call_opens_a_task_while_a_read_only_probe_does_not()
    -> anyhow::Result<()> {
        let call = pipeline_call("tabs", json!({})).await?;
        let service = ClawMcpService::new(call.state.clone());
        let state = call.state.clone();

        // A read-only tabs probe runs ephemerally and lands no task row.
        let (probe, _) = service
            .resolve_modern_session_with_intent(
                None,
                None,
                Some(claude_client()),
                handleless_start_for("tabs", &json!({ "action": "list" })),
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert!(probe.session.is_ephemeral());
        record_probe(&state, &probe.session, "tabs").await?;

        // A mutating tabs action opens a real task that is recorded.
        let (mutating, _) = service
            .resolve_modern_session_with_intent(
                None,
                None,
                Some(claude_client()),
                handleless_start_for("tabs", &json!({ "action": "new" })),
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert!(!mutating.session.is_ephemeral());
        record_probe(&state, &mutating.session, "tabs").await?;

        let tasks = state
            .audit_log
            .list_tasks(crate::db::audit_log::ListTasksQuery::default())
            .await?;
        let listed: Vec<&str> = tasks
            .tasks
            .iter()
            .map(|task| task.session_id.as_str())
            .collect();
        assert!(
            listed.contains(&mutating.session.id().as_str()),
            "a mutating tabs call must leave a task record"
        );
        assert!(
            !listed.contains(&probe.session.id().as_str()),
            "a read-only tabs probe must not surface as a task"
        );
        Ok(())
    }

    #[tokio::test]
    async fn catalog_start_and_shutdown_leave_engine_disabled_and_send_no_notice()
    -> anyhow::Result<()> {
        use crate::services::neo::{EngineLaunch, EngineState};
        use tokio::io::AsyncBufReadExt;

        let call = hosted_tool_call("tabs", json!({})).await?;
        let state = call.state;
        let (client, transport) = tokio::io::duplex(64 * 1024);
        let running =
            rmcp::service::serve_directly(ClawMcpService::new(state.clone()), transport, None);
        let context =
            RequestContext::new(rmcp::model::RequestId::Number(1), running.peer().clone());
        running
            .service()
            .initialize(
                InitializeRequestParams::new(
                    rmcp::model::ClientCapabilities::default(),
                    Implementation::new("claude-code", "1.0.0"),
                ),
                context,
            )
            .await?;

        let engine_states = state.neo.watch();
        let launch = EngineLaunch::from_config(&state.config, std::path::Path::new("unused.json"));
        assert!(launch.is_none());
        state.start_neo(launch).await;
        assert!(matches!(state.neo.state(), EngineState::Disabled(_)));
        state.neo.shutdown().await;
        assert!(matches!(state.neo.state(), EngineState::Disabled(_)));
        assert!(!engine_states.has_changed()?);

        let mut lines = tokio::io::BufReader::new(client).lines();
        let reply =
            tokio::time::timeout(std::time::Duration::from_millis(100), lines.next_line()).await;
        assert!(reply.is_err(), "unexpected MCP output: {reply:?}");
        running.cancel().await?;
        Ok(())
    }

    fn catalog_surface(service: &ClawMcpService) -> anyhow::Result<String> {
        let mut text = String::new();
        for tool in service.listed_tools(false) {
            text.push_str(&format!(
                "## {}\n{}\n{}\n\n",
                tool.name,
                tool.description.as_deref().unwrap_or_default(),
                serde_json::to_string(&tool.input_schema)?
            ));
        }
        let instructions = service.get_info().instructions.unwrap_or_default();
        Ok(format!("{text}=== instructions\n{instructions}\n"))
    }

    mod desktop_only;
    mod hosted_catalog;
    mod playwright;
    mod startup_guide;
}
