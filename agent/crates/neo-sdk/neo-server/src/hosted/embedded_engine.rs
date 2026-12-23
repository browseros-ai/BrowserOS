//! The SDK's own JavaScript executor for a Rust host.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::{fmt, mem};

use browseros_core::{NativeCapabilities, TabId, WithheldFeatures};
use neo_trace::{
    BlobId, KeptFile, OperationFilter, OperationId, OperationRow, PageState, ReplayRun, RunAccess,
    RunId, TaskId,
};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use serde_json::Value;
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
