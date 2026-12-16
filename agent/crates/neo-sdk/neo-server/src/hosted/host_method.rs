//! Embedded script methods. Registration belongs to the engine, authority to one run.

use std::sync::{Arc, OnceLock};

use browseros_core::TabId;
use futures_util::future::BoxFuture;
use neo_trace::{Effect, OperationId, OperationKind};
use serde::Deserialize;
use serde_json::Value;

use super::{HostArgs, HostedError};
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
    /// The argument layout the script supplies.
    pub args: HostArgs,
}

/// The embedding application's handler, bound to the authenticated caller for one run.
/// Dropping the returned future must stop the work. No callback or credential enters the realm.
pub trait HostHandler: Send + Sync + 'static {
    /// The immutable root task id of the session, independent of any script task selection.
    fn task_family(&self) -> &str;

    /// A new task was picked. Reset task-local host state before the script resumes.
    fn task_created(&self) {}

    /// Receives the registered name, the JSON argument without its pages, the resolved tabs and
    /// the operation id for audit correlation. An omitted argument arrives as null.
    fn call(
        &self,
        name: &'static str,
        input: Value,
        tabs: Vec<TabId>,
        operation_id: OperationId,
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
        let _ = run.slot::<OnceLock<Self>>().set(self);
    }

    pub(crate) fn methods(run: &RunCtx) -> Option<Vec<(&'static str, HostArgs)>> {
        let binding = run.slot::<OnceLock<Self>>();
        Some(
            binding
                .get()?
                .methods
                .iter()
                .map(|m| (m.name, m.args))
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
    pages: Vec<PageTarget>,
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
        // Only the door can open the lazy run page and bind it in the reply.
        input
            .pages
            .iter()
            .find(|page| page.is_run_default())
            .or_else(|| input.pages.first())
    }

    async fn call(&self, op: &OpCtx<Self>, arg: Argument) -> Result<Value, LeafError> {
        let binding = op.run().slot::<OnceLock<HostBinding>>();
        let host = binding.get().ok_or_else(|| {
            LeafError::definite(OperationError::host(
                ErrorCode::METHOD_UNAVAILABLE,
                "this run has no host handler",
            ))
        })?;
        let valid = match self.method.args {
            HostArgs::Value | HostArgs::Pair => arg.pages.is_empty(),
            HostArgs::Page | HostArgs::PageField(_) => arg.pages.len() == 1,
            HostArgs::Pages | HostArgs::PagesField(_) | HostArgs::ValuePages => {
                !arg.pages.is_empty()
            }
        };
        if !valid {
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::INVALID_INPUT,
                "the host method requires its declared Page arguments",
            )));
        }
        let mut tabs = Vec::with_capacity(arg.pages.len());
        for page in &arg.pages {
            tabs.push(op.resolve_member(page).await?);
        }
        // A host may allow browser-wide inspection but delegate control only over
        // pages of its own task family. Check every page before reserving any.
        for &tab in &tabs {
            if op.tabs().sight(&host.scope, tab) != Sight::Shown {
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::PAGE_NOT_IN_TASK,
                    "this tab is not one of your task's tabs",
                )));
            }
            op.check_tab(tab).map_err(LeafError::definite)?;
        }
        let _claim = if self.method.writes {
            let claim = self
                .claims
                .claim_host(&tabs, op.id(), self.method.name)
                .map_err(LeafError::definite)?;
            op.recheck()?;
            op.mark_sent();
            Some(claim)
        } else {
            None
        };
        host.handler
            .call(self.method.name, arg.input, tabs, op.id())
            .await
            .map_err(|message| {
                LeafError::definite(OperationError::host(ErrorCode::HOST_ERROR, message))
            })
    }
}
