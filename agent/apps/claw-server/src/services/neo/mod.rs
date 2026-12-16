//! Desktop session ownership and discovery for the linked Playwright engine.
//! HTTP starts the SDK after binding its listener. Stdio starts it before serving.

#[cfg(unix)]
mod embedded;
pub(crate) mod methods;
mod operation;
#[cfg(any(unix, test))]
mod outcome;
#[cfg(any(unix, test))]
mod reply;
mod session_tasks;

use futures_util::future::BoxFuture;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(unix)]
use neo_server::hosted::EmbeddedEngine;
use rmcp::model::{CallToolResult, JsonObject};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::{config::Config, ids::ConvoId};

pub use operation::{OperationOutcome, RunOperation};
pub use session_tasks::TaskKey;

#[derive(Clone)]
pub struct NeoEngine {
    inner: Arc<Inner>,
}

struct Inner {
    state: watch::Sender<EngineState>,
    #[cfg(unix)]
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
    browseros_version: Option<String>,
}

impl EngineLaunch {
    /// A launch exists only on a host that will advertise the SDK's tool.
    #[must_use]
    pub fn from_config(config: &Config, config_path: &Path) -> Option<Self> {
        config.serves_playwright_run().then(|| Self {
            state_dir: config.browserclaw_dir.clone(),
            resources_dir: config.resources_dir.clone(),
            config_path: config_path.to_path_buf(),
            cdp_port: config.cdp_port,
            browseros_version: config
                .native
                .capabilities
                .browseros_version()
                .map(|version| version.to_string()),
        })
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
    #[cfg(unix)]
    pub host: Option<Arc<dyn neo_server::hosted::HostHandler>>,
    pub args: JsonObject,
    pub task: Option<TaskKey>,
    pub host_data: Value,
    /// Browser features this computer's plan keeps from the script; the engine refuses them.
    pub withheld: browseros_core::WithheldFeatures,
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
    #[cfg(unix)]
    pub(crate) pictures: Option<neo_trace::ReplayRun>,
}

impl RunOutcome {
    pub(crate) fn take_screenshot(&self, id: &str) -> Option<BoxFuture<'static, Option<Vec<u8>>>> {
        #[cfg(unix)]
        {
            self.pictures.as_ref()?.take(id.parse().ok()?)
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            None
        }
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
            inner: Arc::new(Inner {
                state: watch::channel(EngineState::Disabled(why)).0,
                #[cfg(unix)]
                sdk: std::sync::OnceLock::new(),
                sessions: Mutex::default(),
            }),
        }
    }

    pub async fn start(
        &self,
        launch: Option<EngineLaunch>,
        #[cfg(unix)] overlay: Arc<dyn neo_server::hosted::WorkingOverlay>,
        #[cfg(unix)] attach: impl AsyncFnOnce(&Arc<EmbeddedEngine>),
    ) {
        #[cfg(unix)]
        if let Some(launch) = launch {
            if !self.inner.state.send_if_modified(|state| {
                if !matches!(state, EngineState::Disabled(_)) {
                    return false;
                }
                *state = EngineState::Starting;
                true
            }) {
                return;
            }
            let result = embedded::start(launch, overlay).await.map(Arc::new);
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
        #[cfg(not(unix))]
        {
            debug_assert!(launch.is_none(), "this platform has no Playwright engine");
        }
    }

    /// Browser connectivity can change without changing the tool definition.
    #[must_use]
    pub fn state(&self) -> EngineState {
        let state = self.inner.state.borrow().clone();
        #[cfg(unix)]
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
        #[cfg(unix)]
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

    #[cfg(unix)]
    pub(crate) fn owner_has_control(&self, tab: browseros_core::TabId) -> bool {
        self.inner
            .sdk
            .get()
            .is_some_and(|sdk| sdk.owner_has_control(tab))
    }

    pub async fn run(&self, call: RunCall) -> Result<RunOutcome, EngineUnavailable> {
        #[cfg(unix)]
        if let Some(sdk) = self.inner.sdk.get() {
            let (result, pictures) = sdk
                .run_with_pictures(
                    call.args,
                    call.task.as_ref().map(TaskKey::as_str),
                    call.host_data,
                    call.withheld,
                    call.host,
                )
                .await
                .map_err(|error| EngineUnavailable::new(error.to_string()))?;
            let mut outcome = outcome::outcome(reply::shape(result))?;
            outcome.pictures = Some(pictures);
            embedded::hydrate(sdk, &mut outcome).await;
            return Ok(outcome);
        }
        #[cfg(not(unix))]
        let _ = call;
        Err(EngineUnavailable::new(match self.state() {
            EngineState::Disabled(why) => why.to_owned(),
            EngineState::Unavailable { reason } => reason,
            EngineState::Starting | EngineState::Ready => {
                "the Playwright engine is starting".to_owned()
            }
        }))
    }

    pub async fn operations(&self, run_id: &str) -> Vec<RunOperation> {
        #[cfg(unix)]
        if let Some(sdk) = self.inner.sdk.get()
            && let Ok(id) = run_id.parse()
        {
            match sdk.operations(id).await {
                Ok(rows) => return rows.into_iter().map(RunOperation::from).collect(),
                Err(error) => tracing::warn!(%error, "SDK run metadata projection skipped"),
            }
        }
        #[cfg(not(unix))]
        let _ = run_id;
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
            if matches!(state, EngineState::Disabled(_)) {
                return false;
            }
            *state = EngineState::Unavailable {
                reason: "the Playwright engine was shut down".to_owned(),
            };
            true
        });
        #[cfg(unix)]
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
