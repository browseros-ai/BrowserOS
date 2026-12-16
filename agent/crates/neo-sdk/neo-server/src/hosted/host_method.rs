//! Embedded script methods. Registration belongs to the engine, authority to one run.

use std::sync::{Arc, OnceLock};

use browseros_core::TabId;
use futures_util::future::BoxFuture;
use neo_trace::{Effect, OperationId, OperationKind, TaskId};
use serde::Deserialize;
use serde_json::Value;

use super::{HostedError, WriteBarrier};
use crate::browser::{RunScope, Sight};
use crate::builtins::PageClaims;
use crate::dispatch::{
    ErrorCode, LeafError, Method, MethodSpec, OpCtx, OperationError, PageTarget, RegistryBuilder,
    RunCtx,
};

/// One script method registered at engine startup. The embedder advertises it when available.
#[derive(Clone, Copy, Debug)]
pub struct HostMethod {
    /// Fully qualified script name, e.g. `neo.requestHelp`.
    pub name: &'static str,
    /// A write is subject to the takeover lock and holds its target while the host works.
    pub writes: bool,
    /// The required Page property of the argument, or `None` for a method without a page.
    pub page_field: Option<&'static str>,
}

/// The embedding application's handler, bound to the authenticated caller for one run.
/// Dropping the returned future must stop the work. No callback or credential enters the realm.
pub trait HostHandler: Send + Sync + 'static {
    /// The immutable root task id of the session, independent of any script task selection.
    fn task_family(&self) -> &str;

    /// Optional write barrier for this invocation only. Install a fresh one per run.
    fn write_barrier(&self) -> Option<Arc<WriteBarrier>> {
        None
    }

    /// Restrict the registered methods available to this script, for example a nested run.
    fn allows_method(&self, _name: &'static str) -> bool {
        true
    }

    /// A new task was picked. Reset task-local host state before the script resumes.
    fn task_created(&self) {}

    /// Receives the registered name, the JSON argument without its page, the resolved tab and
    /// the operation id for audit correlation. An omitted argument arrives as null.
    /// A nested run needs the task selected now, before the outer run reports its touches.
    fn call(
        &self,
        name: &'static str,
        input: Value,
        tab: Option<TabId>,
        operation_id: OperationId,
        task: Option<TaskId>,
    ) -> BoxFuture<'_, Result<Value, String>>;
}

/// The callback never crosses the MCP or trace boundary. Only its run can find it.
pub(crate) struct HostBinding {
    pub(crate) methods: Arc<[HostMethod]>,
    pub(crate) handler: Arc<dyn HostHandler>,
    pub(crate) scope: RunScope,
}

impl HostBinding {
    pub(crate) fn task_created(run: &RunCtx) {
        if let Some(host) = run.slot::<OnceLock<Self>>().get() {
            host.handler.task_created();
        }
    }

    pub(crate) fn install(self, run: &RunCtx) {
        if let Some(barrier) = self.handler.write_barrier() {
            run.install_write_barrier(barrier);
        }
        let _ = run.slot::<OnceLock<Self>>().set(self);
    }

    pub(crate) fn methods(run: &RunCtx) -> Option<Vec<(&'static str, Option<&'static str>)>> {
        let binding = run.slot::<OnceLock<Self>>();
        let host = binding.get()?;
        Some(
            host.methods
                .iter()
                .filter(|m| host.handler.allows_method(m.name))
                .map(|m| (m.name, m.page_field))
                .collect(),
        )
    }
}

impl HostMethod {
    pub(super) fn register(
        self,
        registry: &mut RegistryBuilder,
        claims: &Arc<PageClaims>,
    ) -> Result<(), HostedError> {
        let valid = self.name.strip_prefix("neo.").is_some_and(|member| {
            member.starts_with(|c: char| c.is_ascii_alphabetic())
                && member
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if !valid {
            return Err(HostedError(format!(
                "invalid embedded method name: {}",
                self.name
            )));
        }
        registry
            .define(Callback {
                method: self,
                claims: Arc::clone(claims),
            })
            .map_err(HostedError::from_error)
    }
}

struct Callback {
    method: HostMethod,
    claims: Arc<PageClaims>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Argument {
    page: Option<PageTarget>,
    input: Value,
}

impl Method for Callback {
    type Input = Argument;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        let effect = if self.method.writes {
            Effect::Write
        } else {
            Effect::Read
        };
        MethodSpec {
            record: OperationKind::HostCall,
            ..MethodSpec::new(self.method.name, effect)
        }
    }

    fn target(input: &Argument) -> Option<&PageTarget> {
        input.page.as_ref()
    }

    async fn call(&self, op: &OpCtx<Self>, arg: Argument) -> Result<Value, LeafError> {
        let binding = op.run().slot::<OnceLock<HostBinding>>();
        let host = binding.get().ok_or_else(|| {
            LeafError::definite(OperationError::host(
                ErrorCode::METHOD_UNAVAILABLE,
                "this run has no host handler",
            ))
        })?;
        if !host.handler.allows_method(self.method.name) {
            return Err(LeafError::definite(OperationError::host(
                ErrorCode::METHOD_UNAVAILABLE,
                "this run does not offer that host method",
            )));
        }
        if self.method.page_field.is_some() != arg.page.is_some() {
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::INVALID_INPUT,
                "the host method requires its declared Page argument",
            )));
        }
        let tab = if arg.page.is_some() {
            let tab = op.page()?.tab;
            // The embedder can permit browser-wide Playwright inspection while delegating
            // control only on pages of the task it supplied, including the task's children.
            if op.tabs().sight(&host.scope, tab) != Sight::Shown {
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::PAGE_NOT_IN_TASK,
                    "this tab is not one of your task's tabs",
                )));
            }
            Some(tab)
        } else {
            None
        };
        let _claim = if self.method.writes {
            let claim = tab
                .map(|tab| self.claims.claim_host(tab, op.id(), self.method.name))
                .transpose()
                .map_err(LeafError::definite)?;
            op.recheck()?;
            op.mark_sent();
            claim
        } else {
            None
        };
        host.handler
            .call(
                self.method.name,
                arg.input,
                tab,
                op.id(),
                op.run().current_task(),
            )
            .await
            .map_err(|message| {
                LeafError::definite(OperationError::host(ErrorCode::HOST_ERROR, message))
            })
    }
}
