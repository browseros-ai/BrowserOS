//! The SDK's own JavaScript executor for a Rust host.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::{fmt, mem};

use browseros_cdp::browser::CreateTabResult;
use browseros_core::{NativeCapabilities, SessionId, TabId, TargetId, WithheldFeatures};
use neo_trace::{
    BlobId, KeptFile, OperationFilter, OperationId, OperationRow, PageState, ReplayRun, RunAccess,
    RunId, TaskId,
};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::task::AbortOnDropHandle;

use super::hosted_stack::{Host, HostedStack};
use super::{
    EmbeddedOptions, HostBinding, HostHandler, HostLock, HostMethod, HostedError, HostedRuntime,
};
use crate::app_runtime;
use crate::browser::{BrowserLink, RunScope, RunTarget, TabRegistry};
use crate::dispatch::ErrorCode;
use crate::mcp::{self, RunTool};
use crate::run::RunMeta;

/// Runs the SDK's tool on private workers. The host owns discovery and transport.
#[derive(Debug)]
pub struct EmbeddedEngine {
    runtime: HostedRuntime,
    tool: Tool,
    methods: Arc<[HostMethod]>,
}

/// One open tab an unbound census reports: its browser tab id and the task holding it now, if
/// any. A plain data bag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabCensusRow {
    /// The browser's tab id.
    pub tab_id: i64,
    /// The task holding the tab, if any.
    pub task_id: Option<String>,
}

/// The wire reply and its out-of-line values. Each call owns its bytes, even
/// when concurrent scripts receive identical blob identifiers.
pub struct EmbeddedReply {
    /// The same tool result the SDK listener would send.
    pub result: CallToolResult,
    /// Large byte results for a metadata-only host. Never part of the wire payload.
    pub blobs: Arc<BTreeMap<String, Vec<u8>>>,
    /// Per-operation settled page metadata for a metadata-only host, withheld at source for
    /// protected/host calls and sensitive tabs. Never written to `trace.db` or the wire.
    pub page_states: Arc<BTreeMap<OperationId, PageState>>,
    /// Single-use picture readers for this run's operations.
    pub pictures: ReplayRun,
}

impl fmt::Debug for EmbeddedReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddedReply")
            .field("is_error", &self.result.is_error)
            .field("blob_count", &self.blobs.len())
            .field("page_state_count", &self.page_states.len())
            .finish_non_exhaustive()
    }
}

impl EmbeddedEngine {
    /// Start connecting to the browser. Discovery is independent of the first CDP connection.
    pub async fn start(cdp_port: u16, options: EmbeddedOptions) -> Result<Self, HostedError> {
        Self::start_on(cdp_port, options, move |native, tabs| {
            BrowserLink::start(cdp_port, native, tabs)
        })
        .await
    }

    pub(super) async fn start_on(
        cdp_port: u16,
        mut options: EmbeddedOptions,
        link: impl FnOnce(NativeCapabilities, Arc<TabRegistry>) -> Arc<BrowserLink> + Send + 'static,
    ) -> Result<Self, HostedError> {
        let methods: Arc<[HostMethod]> = mem::take(&mut options.host_methods).into();
        let registered = Arc::clone(&methods);
        let runtime = HostedRuntime::launch(app_runtime::embedded_runtime, async move {
            let policy = match &options.settings {
                Value::Null => b"{}".to_vec(),
                settings => serde_json::to_vec(settings).map_err(HostedError::from_error)?,
            };
            let host = Host::Embedded {
                policy,
                metadata_only: options.metadata_only,
                native_holds: Arc::clone(&options.native_holds),
                methods: registered,
                overlay: options.working_overlay.take(),
            };
            let config = options.config(cdp_port)?;
            HostedStack::start_with_config(host, config, link).await
        })
        .await?;
        let tool = RunTool::new(runtime.stack.dispatcher.registry()).tool();
        Ok(Self {
            runtime,
            tool,
            methods,
        })
    }

    /// The same frozen registry, description and schema as the SDK listener.
    #[must_use]
    pub fn tool(&self) -> Tool {
        self.tool.clone()
    }

    /// Live `files.readDirs` roots enforced by the upload gateway (Downloads by default).
    #[must_use]
    pub fn read_dirs(&self) -> Vec<PathBuf> {
        self.runtime.stack.settings.read_dirs()
    }

    fn ensure_running(&self) -> Result<(), HostedError> {
        if self.runtime.stack.shutdown.is_cancelled() {
            return Err(HostedError(
                "the Playwright engine was shut down".to_owned(),
            ));
        }
        Ok(())
    }

    /// The current connection failure, or success when the browser can serve a run.
    pub fn ready(&self) -> Result<(), HostedError> {
        self.ensure_running()?;
        let status = self.runtime.stack.browser.status();
        if !status.connected {
            let reason = status.last_error.as_deref().unwrap_or("waiting for CDP");
            return Err(HostedError(format!("browser is not connected: {reason}")));
        }
        Ok(())
    }

    /// Keep scripts off this tab until the host drops the guard or the 20-minute
    /// takeover limit expires. A write already in flight may still finish.
    pub fn take_over(&self, tab: TabId) -> HostLock {
        let _runtime = self.runtime.handle().enter();
        self.runtime.stack.locks.lock_host(tab)
    }

    /// Recheck the same tab lock before a host callback sends another browser action.
    #[must_use]
    pub fn owner_has_control(&self, tab: TabId) -> bool {
        self.runtime.stack.locks.is_locked(tab)
    }

    /// Marks an already-open tab as reserved by the embedding host until it closes.
    /// Popups opened from it (recursively) inherit the reservation.
    pub fn reserve_tab(&self, tab: TabId) {
        self.runtime.stack.dispatcher.tabs().reserve_for_host(tab);
    }

    /// Opens a blank tab behind the listing settle barrier, reserves it before any script can
    /// observe it, and only then navigates it to `url`.
    pub async fn open_reserved_tab(
        &self,
        url: &str,
        window_id: Option<i64>,
        activate: bool,
    ) -> Result<(TabId, TargetId), HostedError> {
        self.open_reserved_tab_scoped(url, window_id, None, activate)
            .await
    }

    /// Opens a host-reserved tab in an explicit window (and optional live `browserContextId` so
    /// the browser enforces profile agreement and never picks a window in another profile).
    pub async fn open_reserved_tab_in(
        &self,
        url: &str,
        window_id: i64,
        browser_context_id: Option<&str>,
        activate: bool,
    ) -> Result<(TabId, TargetId), HostedError> {
        self.open_reserved_tab_scoped(url, Some(window_id), browser_context_id, activate)
            .await
    }

    async fn open_reserved_tab_scoped(
        &self,
        url: &str,
        window_id: Option<i64>,
        browser_context_id: Option<&str>,
        activate: bool,
    ) -> Result<(TabId, TargetId), HostedError> {
        self.ensure_running()?;
        let stack = Arc::clone(&self.runtime.stack);
        let url = url.to_owned();
        let browser_context_id = browser_context_id.map(str::to_owned);
        let waiter = self.runtime.handle().spawn(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Attached {
                session_id: String,
            }
            let session = stack.browser.linked().await;
            let connection = session.connection();
            let tabs = stack.dispatcher.tabs();
            let mut create_params = json!({
                "url": "about:blank",
                "background": !activate,
            });
            if let Some(map) = create_params.as_object_mut() {
                if let Some(window_id) = window_id {
                    map.insert("windowId".to_owned(), json!(window_id));
                }
                if let Some(context_id) = browser_context_id {
                    map.insert("browserContextId".to_owned(), json!(context_id));
                }
            }
            let (tab, target) = {
                let _guard = tabs.begin_host_reserve();
                let raw = connection
                    .send("Browser.createTab", create_params, None)
                    .await
                    .map_err(HostedError::from_error)?;
                let created: CreateTabResult =
                    serde_json::from_value(raw).map_err(HostedError::from_error)?;
                let tab = TabId(created.tab.tab_id);
                let target = TargetId(created.tab.target_id);
                tabs.reserve_for_host(tab);
                (tab, target)
            };
            if !url.is_empty() && url != "about:blank" {
                tabs.note_url(tab, &url);
                let attached_raw = connection
                    .send(
                        "Target.attachToTarget",
                        json!({ "targetId": target.as_str(), "flatten": true }),
                        None,
                    )
                    .await
                    .map_err(HostedError::from_error)?;
                let attached: Attached =
                    serde_json::from_value(attached_raw).map_err(HostedError::from_error)?;
                let session_id = SessionId::from(attached.session_id);
                let nav = connection
                    .send("Page.navigate", json!({ "url": url }), Some(&session_id))
                    .await;
                let _ = connection
                    .send(
                        "Target.detachFromTarget",
                        json!({ "sessionId": session_id.as_str() }),
                        None,
                    )
                    .await;
                nav.map_err(HostedError::from_error)?;
            }
            Ok((tab, target))
        });
        AbortOnDropHandle::new(waiter)
            .await
            .map_err(HostedError::from_error)?
    }

    /// Closes a host-reserved tab.
    pub async fn close_reserved_tab(&self, tab: TabId) -> Result<(), HostedError> {
        self.ensure_running()?;
        let stack = Arc::clone(&self.runtime.stack);
        let waiter = self.runtime.handle().spawn(async move {
            let session = stack.browser.linked().await;
            session
                .connection()
                .send("Browser.closeTab", json!({ "tabId": tab.0 }), None)
                .await
                .map_err(HostedError::from_error)?;
            Ok(())
        });
        AbortOnDropHandle::new(waiter)
            .await
            .map_err(HostedError::from_error)?
    }

    /// Whether `tab` is currently reserved by the host (directly or via an opener chain).
    #[must_use]
    pub fn is_host_reserved(&self, tab: TabId) -> bool {
        self.runtime.stack.dispatcher.tabs().is_host_reserved(tab)
    }

    /// Snapshot of all live host-reserved tabs (including popups of reserved tabs).
    #[must_use]
    pub fn host_reserved_tabs(&self) -> HashSet<TabId> {
        self.runtime.stack.dispatcher.tabs().host_reserved_tabs()
    }

    /// All currently tracked popups opened (directly or transitively) from `root`.
    #[must_use]
    pub fn host_reserved_descendants(&self, root: TabId) -> Vec<TabId> {
        self.runtime
            .stack
            .dispatcher
            .tabs()
            .host_reserved_descendants(root)
    }

    /// All non-blank URLs observed on currently open host-reserved tabs and their popups.
    #[must_use]
    pub fn host_reserved_urls(&self) -> HashSet<String> {
        self.runtime.stack.dispatcher.tabs().host_reserved_urls()
    }

    /// If the browser is offline before execution, the SDK returns an MCP tool error
    /// with a run ID. After shutdown, the call fails with `HostedError`.
    /// Dropping the call requests cancellation without a replay grace period.
    pub async fn run(
        &self,
        arguments: JsonObject,
        task: Option<&str>,
        host_data: Value,
        withheld: WithheldFeatures,
    ) -> Result<CallToolResult, HostedError> {
        self.run_with_outputs(
            arguments,
            task,
            host_data,
            withheld,
            RunTarget::Unbound,
            None,
        )
        .await
        .map(|reply| reply.result)
    }

    /// Runs with the embedding application's methods, bound to this call alone.
    pub async fn run_with_host(
        &self,
        arguments: JsonObject,
        task: Option<&str>,
        host_data: Value,
        withheld: WithheldFeatures,
        host: Arc<dyn HostHandler>,
    ) -> Result<CallToolResult, HostedError> {
        self.run_with_outputs(
            arguments,
            task,
            host_data,
            withheld,
            RunTarget::Unbound,
            Some(host),
        )
        .await
        .map(|reply| reply.result)
    }

    /// Run with optional host methods and deliver private output bytes to this caller only.
    pub async fn run_with_outputs(
        &self,
        arguments: JsonObject,
        task: Option<&str>,
        host_data: Value,
        withheld: WithheldFeatures,
        target: RunTarget,
        host: Option<Arc<dyn HostHandler>>,
    ) -> Result<EmbeddedReply, HostedError> {
        self.ensure_running()?;
        let mut binding = if let Some(handler) = host {
            let root = TaskId::parse(handler.task_family()).map_err(HostedError::from_error)?;
            Some(HostBinding {
                handler,
                methods: Arc::clone(&self.methods),
                scope: RunScope::Family(root),
            })
        } else {
            None
        };
        let pictures = self.runtime.stack.pictures.start();
        let id = pictures.id();
        let stack = Arc::clone(&self.runtime.stack);
        let mut meta = RunMeta::embedded(task, host_data, withheld, target);
        if let Some(host) = &mut binding
            && host.handler.read_only()
        {
            // Use the same admission and tracing as a read-only MCP call. Never
            // expose application callbacks, including ones labelled as reads.
            host.methods = Arc::from([]);
            if let Ok(meta) = &mut meta {
                meta.access = Some(RunAccess::Read);
            }
        }
        let waiter = self.runtime.handle().spawn(async move {
            let reply =
                mcp::run_tool(&stack.service, Some(arguments), meta, Some((id, binding))).await;
            let mut result = RunTool::result(&reply);
            if let Some(error) = &reply.error
                && error.code == ErrorCode::BROWSER_UNAVAILABLE.as_str()
                && let Some(ContentBlock::Text(text)) = result.content.first_mut()
            {
                text.text.insert_str(0, "run is unavailable: ");
            }
            EmbeddedReply {
                result,
                blobs: Arc::clone(&reply.blobs),
                page_states: Arc::clone(&reply.page_states),
                pictures,
            }
        });
        AbortOnDropHandle::new(waiter)
            .await
            .map_err(HostedError::from_error)
    }

    /// The unbound tab census: every tab an unbound script would see and its current task
    /// holder, without a script run. Same listing and ownership `context.pages()` reports at a
    /// run's start.
    pub async fn tab_census(&self) -> Result<Vec<TabCensusRow>, HostedError> {
        self.ensure_running()?;
        let stack = Arc::clone(&self.runtime.stack);
        let waiter = self.runtime.handle().spawn(async move {
            let rows = stack
                .service
                .hosted_tab_census()
                .await
                .map_err(HostedError::from_error)?;
            Ok::<_, HostedError>(
                rows.into_iter()
                    .map(|(tab, task)| TabCensusRow {
                        tab_id: tab.0,
                        task_id: task.map(|id| id.to_string()),
                    })
                    .collect(),
            )
        });
        AbortOnDropHandle::new(waiter)
            .await
            .map_err(HostedError::from_error)?
    }

    /// The script's operations in start order. Flush the asynchronous writer before
    /// projecting the rows, so the host can claim tabs as soon as the call returns.
    pub async fn operations(&self, id: RunId) -> Result<Vec<OperationRow>, HostedError> {
        let stack = &self.runtime.stack;
        stack.trace.flush().await.map_err(HostedError::from_error)?;
        let mut rows = stack
            .store
            .summary_operations(&[id], OperationFilter::Script)
            .await
            .map_err(HostedError::from_error)?;
        Ok(rows.remove(&id).unwrap_or_default())
    }

    /// Open a large returned value by its run-scoped marker. The host bounds the read.
    pub async fn blob(&self, run: RunId, id: BlobId) -> Result<Option<KeptFile>, HostedError> {
        self.runtime
            .stack
            .store
            .outputs()
            .open_blob(run, id)
            .await
            .map_err(HostedError::from_error)
    }

    /// Cancel runs, flush the task book and trace, and release the executor.
    pub async fn close(&self) -> Result<(), HostedError> {
        self.runtime.close().await
    }
}
