//! Desktop session ownership and discovery for the linked Playwright engine.
//! HTTP starts the SDK after binding its listener. Stdio starts it before serving.

mod embedded;
mod gate;
pub(crate) mod methods;
mod operation;
mod outcome;
mod reply;
mod session_tasks;

use futures_util::future::BoxFuture;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use neo_server::hosted::EmbeddedEngine;
use rmcp::model::{CallToolResult, JsonObject};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::{
    config::{Config, TabScope},
    ids::ConvoId,
};

pub(crate) use gate::{GateError, RETRY_AFTER_MS, RunGate, RunGateStats};
pub(crate) use operation::{ConnectorAudit, ConnectorAuditClass, OperationName, ScriptFailure};
pub use operation::{OperationOutcome, RunOperation};
pub(crate) use reply::stored::RunOutputs;
pub use session_tasks::TaskKey;

/// Registered host script method names and their argument layouts, for verification suites.
#[must_use]
pub fn host_method_specs() -> Vec<(&'static str, neo_server::hosted::HostArgs)> {
    methods::METHODS
        .iter()
        .map(|method| (method.name, method.handler.args()))
        .collect()
}

#[cfg(test)]
pub(crate) type TestRun = (RunCall, tokio::sync::oneshot::Sender<RunOutcome>);

#[derive(Clone)]
pub struct NeoEngine {
    inner: Arc<Inner>,
    #[cfg(test)]
    test_runs: Option<tokio::sync::mpsc::UnboundedSender<TestRun>>,
}

struct Inner {
    state: watch::Sender<EngineState>,
    // Disabled covers both a host without run and an HTTP boot task that hasn't
    // started yet. Shutdown must close admission without notifying disabled hosts.
    // Both accesses run under the state writer lock, so relaxed ordering suffices.
    stopped: AtomicBool,
    sdk: std::sync::OnceLock<Arc<EmbeddedEngine>>,
    sessions: Mutex<session_tasks::SessionTasks>,
}

#[derive(Clone, Debug)]
pub enum EngineState {
    Disabled(&'static str),
    Starting,
    Ready,
    Unavailable { reason: String },
}

/// Launch facts from the host. The original file supplies the browser's native
/// identity and profile-protection path without exposing SDK config to callers.
#[derive(Clone)]
pub struct EngineLaunch {
    state_dir: PathBuf,
    resources_dir: PathBuf,
    config_path: PathBuf,
    cdp_port: u16,
    capabilities: browseros_core::NativeCapabilities,
    downloads_dir: Option<PathBuf>,
    tab_scope: TabScope,
}

impl EngineLaunch {
    #[must_use]
    pub fn from_config(config: &Config, config_path: &Path) -> Self {
        Self {
            state_dir: config.browserclaw_dir.clone(),
            resources_dir: config.resources_dir.clone(),
            config_path: config_path.to_path_buf(),
            cdp_port: config.cdp_port,
            capabilities: config.native.capabilities,
            downloads_dir: None,
            tab_scope: config.behavior.tab_scope,
        }
    }

    /// Overrides the engine's default Downloads folder (`files.readDirs[0]`).
    #[must_use]
    pub fn with_downloads_dir(mut self, downloads_dir: PathBuf) -> Self {
        self.downloads_dir = Some(downloads_dir);
        self
    }

    #[must_use]
    pub fn tab_scope(&self) -> TabScope {
        self.tab_scope
    }

    #[must_use]
    pub fn downloads_dir(&self) -> Option<&Path> {
        self.downloads_dir.as_deref()
    }
}

/// The host decorates the SDK schema with session and naming fields.
#[derive(Clone, Debug)]
pub struct RunTool {
    pub description: String,
    pub input_schema: Arc<JsonObject>,
}

impl RunTool {
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            description: "run is unavailable: the Playwright engine has not started.".to_owned(),
            input_schema: Arc::new(
                json!({
                    "type": "object",
                    "properties": {
                        "code": {"type": "string"},
                        "timeout": {"type": "integer", "minimum": 1, "maximum": 900000}
                    },
                    "required": ["code"],
                    "additionalProperties": false
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ),
        }
    }
}

/// Arguments pass through unchanged for the SDK to validate. A host census has
/// no task; an agent call seeds the session's current SDK task.
pub struct RunCall {
    /// Bound by the MCP host for a single agent run. Internal tab censuses have no handler.
    pub host: Option<Arc<dyn neo_server::hosted::HostHandler>>,
    pub args: JsonObject,
    pub task: Option<TaskKey>,
    pub host_data: Value,
    /// Browser features this computer's plan keeps from the script; the engine refuses them.
    pub withheld: browseros_core::WithheldFeatures,
    /// Profile targeting mode for this run's browser view.
    pub target: neo_server::hosted::RunTarget,
}

/// One tab an unbound census reported, with the task holding it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabHolder {
    /// The browser's tab id.
    pub tab_id: i64,
    /// The task holding the tab, if any.
    pub task_id: Option<TaskKey>,
}

/// The agent-visible reply, separated from the engine's run metadata.
pub type AgentReply = CallToolResult;

/// One SDK reply. Task touches include failed runs and
/// exclude the implicit host-seeded task, which remains in SessionTasks.
pub struct RunOutcome {
    pub reply: AgentReply,
    pub run_id: String,
    pub status: RunStatus,
    pub effects: Effects,
    pub tasks: Vec<TaskTouch>,
    pub(crate) pictures: Option<neo_trace::ReplayRun>,
    pub(crate) page_states:
        Arc<std::collections::BTreeMap<neo_trace::OperationId, neo_trace::PageState>>,
}

impl RunOutcome {
    pub(crate) fn take_screenshot(&self, id: &str) -> Option<BoxFuture<'static, Option<Vec<u8>>>> {
        self.pictures.as_ref()?.take(id.parse().ok()?)
    }
}

/// The SDK's terminal run status, from the tool result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Ok,
    Error,
    Cancelled,
    Timeout,
}

/// Whether the SDK confirmed all writes, sent none, or left a write's outcome unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effects {
    None,
    Done,
    Unknown,
}

/// A script's explicit task selection or closure, separate from the host-seeded task.
#[derive(Clone, Debug)]
pub struct TaskTouch {
    pub id: TaskKey,
    pub name: Option<String>,
    pub kind: TaskTouchKind,
    pub tabs: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskTouchKind {
    Created,
    Fetched,
    Closed,
}

#[derive(Debug, thiserror::Error)]
#[error("run is unavailable: {reason}")]
pub struct EngineUnavailable {
    pub reason: String,
}

impl EngineUnavailable {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl NeoEngine {
    #[must_use]
    pub fn disabled(why: &'static str) -> Self {
        Self {
            #[cfg(test)]
            test_runs: None,
            inner: Arc::new(Inner {
                state: watch::channel(EngineState::Disabled(why)).0,
                stopped: AtomicBool::new(false),
                sdk: std::sync::OnceLock::new(),
                sessions: Mutex::default(),
            }),
        }
    }

    pub async fn start(
        &self,
        launch: EngineLaunch,
        overlay: Arc<dyn neo_server::hosted::WorkingOverlay>,
        native_holds: Arc<browseros_core::capture_holds::CaptureHolds>,
        attach: impl AsyncFnOnce(&Arc<EmbeddedEngine>),
    ) {
        if !self.inner.state.send_if_modified(|state| {
            if self.inner.stopped.load(Ordering::Relaxed)
                || !matches!(state, EngineState::Disabled(_))
            {
                return false;
            }
            *state = EngineState::Starting;
            true
        }) {
            return;
        }
        let result = embedded::start(launch, overlay, native_holds)
            .await
            .map(Arc::new);
        if let Ok(sdk) = &result {
            attach(sdk).await;
        }
        // Shutdown may have won while the trace store opened. In that case dropping
        // the unpublished engine releases its executor without advertising it.
        self.inner.state.send_if_modified(|state| {
            if !matches!(state, EngineState::Starting) {
                return false;
            }
            *state = match result {
                Ok(sdk) => {
                    let _ = self.inner.sdk.set(sdk);
                    tracing::info!("started the embedded Playwright engine");
                    EngineState::Ready
                }
                Err(error) => {
                    tracing::warn!(%error, "could not start the Playwright engine");
                    EngineState::Unavailable {
                        reason: error.to_string(),
                    }
                }
            };
            true
        });
    }

    /// Browser connectivity can change without changing the tool definition.
    #[must_use]
    pub fn state(&self) -> EngineState {
        let state = self.inner.state.borrow().clone();
        if matches!(state, EngineState::Ready)
            && let Some(sdk) = self.inner.sdk.get()
            && let Err(error) = sdk.ready()
        {
            return EngineState::Unavailable {
                reason: error.to_string(),
            };
        }
        state
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<EngineState> {
        self.inner.state.subscribe()
    }

    /// Initial discovery waits briefly for the real definition. Other host
    /// endpoints stay responsive, and a slow or failed start still has a fallback.
    pub async fn tool(&self) -> RunTool {
        let mut state = self.watch();
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while matches!(*state.borrow_and_update(), EngineState::Starting) {
                if state.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        self.tool_snapshot()
    }

    /// rmcp's synchronous get_tool hook validates headers and schemas. It cannot
    /// await startup; tools/list uses tool() before reading this same snapshot.
    #[must_use]
    pub fn tool_snapshot(&self) -> RunTool {
        if let Some(sdk) = self.inner.sdk.get() {
            let tool = sdk.tool();
            return RunTool {
                description: tool.description.unwrap_or_default().into_owned(),
                input_schema: tool.input_schema,
            };
        }
        let mut tool = RunTool::fallback();
        match self.state() {
            EngineState::Disabled(why) => {
                tool.description = format!("run is unavailable: {why}.");
            }
            EngineState::Unavailable { reason, .. } => {
                tool.description = format!("run is unavailable: {reason}.");
            }
            EngineState::Starting | EngineState::Ready => {}
        }
        tool
    }

    pub(crate) fn owner_has_control(&self, tab: browseros_core::TabId) -> bool {
        self.inner
            .sdk
            .get()
            .is_some_and(|sdk| sdk.owner_has_control(tab))
    }

    /// Marks an already-open tab as reserved by the host until it closes.
    pub fn reserve_tab(&self, tab: browseros_core::TabId) {
        if let Some(sdk) = self.inner.sdk.get() {
            sdk.reserve_tab(tab);
        }
    }

    /// Opens a blank tab, reserves it before any script can observe it, and navigates to `url`.
    pub async fn open_reserved_tab(
        &self,
        url: &str,
        window_id: Option<i64>,
        activate: bool,
    ) -> Result<(browseros_core::TabId, browseros_core::TargetId), EngineUnavailable> {
        let sdk = self.require_sdk()?;
        sdk.open_reserved_tab(url, window_id, activate)
            .await
            .map_err(|error| EngineUnavailable::new(error.to_string()))
    }

    /// Opens a host-reserved tab in an explicit window and optional live `browserContextId`.
    pub async fn open_reserved_tab_in(
        &self,
        url: &str,
        window_id: i64,
        browser_context_id: Option<&str>,
        activate: bool,
    ) -> Result<(browseros_core::TabId, browseros_core::TargetId), EngineUnavailable> {
        let sdk = self.require_sdk()?;
        sdk.open_reserved_tab_in(url, window_id, browser_context_id, activate)
            .await
            .map_err(|error| EngineUnavailable::new(error.to_string()))
    }

    fn require_sdk(&self) -> Result<&Arc<EmbeddedEngine>, EngineUnavailable> {
        self.inner.sdk.get().ok_or_else(|| {
            EngineUnavailable::new(match self.state() {
                EngineState::Disabled(why) => why.to_owned(),
                EngineState::Unavailable { reason } => reason,
                EngineState::Starting | EngineState::Ready => {
                    "the Playwright engine is starting".to_owned()
                }
            })
        })
    }

    /// Closes a host-reserved tab.
    pub async fn close_reserved_tab(
        &self,
        tab: browseros_core::TabId,
    ) -> Result<(), EngineUnavailable> {
        let Some(sdk) = self.inner.sdk.get() else {
            return Err(EngineUnavailable::new(
                "the Playwright engine is not running",
            ));
        };
        sdk.close_reserved_tab(tab)
            .await
            .map_err(|error| EngineUnavailable::new(error.to_string()))
    }

    /// Live `files.readDirs` roots from the embedded engine (empty while not started).
    #[must_use]
    pub fn read_dirs(&self) -> Vec<PathBuf> {
        self.inner
            .sdk
            .get()
            .map_or_else(Vec::new, |sdk| sdk.read_dirs())
    }

    /// Whether `tab` is currently reserved by the host (directly or via an opener chain).
    #[must_use]
    pub fn is_host_reserved(&self, tab: browseros_core::TabId) -> bool {
        self.inner
            .sdk
            .get()
            .is_some_and(|sdk| sdk.is_host_reserved(tab))
    }

    /// Snapshot of all live host-reserved tabs (including popups of reserved tabs).
    #[must_use]
    pub fn host_reserved_tabs(&self) -> std::collections::HashSet<browseros_core::TabId> {
        self.inner
            .sdk
            .get()
            .map_or_else(std::collections::HashSet::new, |sdk| {
                sdk.host_reserved_tabs()
            })
    }

    /// All currently tracked popups opened (directly or transitively) from `root`.
    #[must_use]
    pub fn host_reserved_descendants(
        &self,
        root: browseros_core::TabId,
    ) -> Vec<browseros_core::TabId> {
        self.inner
            .sdk
            .get()
            .map_or_else(Vec::new, |sdk| sdk.host_reserved_descendants(root))
    }

    /// All non-blank URLs observed on currently open host-reserved tabs and their popups.
    #[must_use]
    pub fn host_reserved_urls(&self) -> std::collections::HashSet<String> {
        self.inner
            .sdk
            .get()
            .map_or_else(std::collections::HashSet::new, |sdk| {
                sdk.host_reserved_urls()
            })
    }

    /// Let a host test drive callbacks and finish SDK calls independently, including
    /// a script whose census never replies. Each fixture owns its own engine.
    #[cfg(test)]
    pub(crate) fn intercept_runs(&mut self) -> tokio::sync::mpsc::UnboundedReceiver<TestRun> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        self.test_runs = Some(sender);
        receiver
    }

    pub async fn run(&self, call: RunCall) -> Result<RunOutcome, EngineUnavailable> {
        self.run_with_store(call, None, || false).await
    }

    /// Only an admitted desktop call has a task store. Internal tab management
    /// scripts never publish agent outputs.
    pub(crate) async fn run_with_store(
        &self,
        call: RunCall,
        store: Option<&RunOutputs>,
        sensitive: impl FnOnce() -> bool,
    ) -> Result<RunOutcome, EngineUnavailable> {
        #[cfg(test)]
        if let Some(runs) = &self.test_runs {
            let (reply, receive) = tokio::sync::oneshot::channel();
            runs.send((call, reply))
                .map_err(|_| EngineUnavailable::new("test engine closed"))?;
            return receive
                .await
                .map_err(|_| EngineUnavailable::new("test call dropped"));
        }
        if let Some(sdk) = self.inner.sdk.get() {
            let task = call.task.as_ref().map(TaskKey::as_str);
            let result = sdk
                .run_with_outputs(
                    call.args,
                    task,
                    call.host_data,
                    call.withheld,
                    call.target,
                    call.host,
                )
                .await
                .map_err(|error| EngineUnavailable::new(error.to_string()))?;
            let reply = match store {
                // Computed native method names can mark the run sensitive while it
                // executes. Consult the host after the script settles and before any I/O.
                Some(store) => {
                    store
                        .present(result.result, &result.blobs, sensitive())
                        .await
                }
                None => reply::present(result.result, &result.blobs),
            };
            let mut outcome = outcome::outcome(reply)?;
            outcome.pictures = Some(result.pictures);
            outcome.page_states = result.page_states;
            return Ok(outcome);
        }
        Err(EngineUnavailable::new(match self.state() {
            EngineState::Disabled(why) => why.to_owned(),
            EngineState::Unavailable { reason } => reason,
            EngineState::Starting | EngineState::Ready => {
                "the Playwright engine is starting".to_owned()
            }
        }))
    }

    /// The current open-tab holders from the engine's unbound census, without building a script
    /// realm. Tests drive the same census through the intercepted run channel they already use.
    pub async fn tab_census(&self) -> Result<Vec<TabHolder>, EngineUnavailable> {
        #[cfg(test)]
        if let Some(runs) = &self.test_runs {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct CensusTab {
                tab_id: i64,
                task_id: Option<TaskKey>,
            }
            let (sender, receive) = tokio::sync::oneshot::channel();
            let call = RunCall {
                host: None,
                args: json!({
                    "code": "return context.pages().map(p => ({ tabId: p.tabId, taskId: p.taskId }))",
                    "timeout": 4_000
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                task: None,
                host_data: Value::Null,
                withheld: browseros_core::WithheldFeatures::none(),
                target: neo_server::hosted::RunTarget::Unbound,
            };
            runs.send((call, sender))
                .map_err(|_| EngineUnavailable::new("test engine closed"))?;
            let outcome = receive
                .await
                .map_err(|_| EngineUnavailable::new("test call dropped"))?;
            if outcome.status != RunStatus::Ok || outcome.reply.is_error.unwrap_or(false) {
                return Err(EngineUnavailable::new("SDK tab census failed"));
            }
            let value = outcome
                .reply
                .structured_content
                .and_then(|mut content| content.get_mut("value").map(Value::take))
                .ok_or_else(|| EngineUnavailable::new("SDK tab census returned no value"))?;
            let tabs: Vec<CensusTab> = serde_json::from_value(value)
                .map_err(|error| EngineUnavailable::new(error.to_string()))?;
            return Ok(tabs
                .into_iter()
                .map(|tab| TabHolder {
                    tab_id: tab.tab_id,
                    task_id: tab.task_id,
                })
                .collect());
        }
        let sdk = self.require_sdk()?;
        let rows = sdk
            .tab_census()
            .await
            .map_err(|error| EngineUnavailable::new(error.to_string()))?;
        rows.into_iter()
            .map(|row| {
                let task_id = match row.task_id {
                    Some(id) => Some(
                        serde_json::from_value(Value::String(id))
                            .map_err(|error| EngineUnavailable::new(error.to_string()))?,
                    ),
                    None => None,
                };
                Ok(TabHolder {
                    tab_id: row.tab_id,
                    task_id,
                })
            })
            .collect()
    }

    pub async fn operations(&self, outcome: &RunOutcome) -> Vec<RunOperation> {
        if let Some(sdk) = self.inner.sdk.get()
            && let Ok(id) = outcome.run_id.parse()
        {
            match sdk.operations(id).await {
                Ok(rows) => {
                    let escaping = outcome.escaping_error();
                    return rows
                        .into_iter()
                        .map(|row| {
                            let page = outcome.page_states.get(&row.id);
                            RunOperation::from_trace(row, page, escaping.as_ref())
                        })
                        .collect();
                }
                Err(error) => tracing::warn!(%error, "SDK run metadata projection skipped"),
            }
        }
        Vec::new()
    }

    #[cfg(any(test, debug_assertions))]
    pub async fn trace_operations_for_test(&self, run_id: &str) -> Vec<neo_trace::OperationRow> {
        if let Some(sdk) = self.inner.sdk.get()
            && let Ok(id) = run_id.parse()
            && let Ok(rows) = sdk.operations(id).await
        {
            return rows;
        }
        Vec::new()
    }

    #[must_use]
    pub fn current_task(&self, convo: &ConvoId) -> TaskKey {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current(convo)
    }

    pub fn observe_tasks(&self, convo: &ConvoId, touches: &[TaskTouch]) {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe(convo, touches);
    }

    #[must_use]
    pub fn session_tasks(&self, convo: &ConvoId) -> Vec<TaskKey> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tasks(convo)
    }

    pub async fn shutdown(&self) {
        self.inner.state.send_if_modified(|state| {
            if self.inner.stopped.swap(true, Ordering::Relaxed)
                || matches!(state, EngineState::Disabled(_))
            {
                return false;
            }
            *state = EngineState::Unavailable {
                reason: "the Playwright engine was shut down".to_owned(),
            };
            true
        });
        if let Some(sdk) = self.inner.sdk.get()
            && let Err(error) = sdk.close().await
        {
            tracing::warn!(%error, "could not flush the Playwright engine");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EngineState, NeoEngine};
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn tool_discovery_is_immediate_when_disabled_and_bounded_while_starting() {
        let engine = NeoEngine::disabled("test engine");
        let began = tokio::time::Instant::now();
        assert!(engine.tool().await.description.contains("test engine"));
        assert_eq!(began.elapsed(), Duration::ZERO);
        engine.inner.state.send_replace(EngineState::Starting);
        let _ = engine.tool().await;
        assert_eq!(began.elapsed(), Duration::from_secs(5));
    }
}
