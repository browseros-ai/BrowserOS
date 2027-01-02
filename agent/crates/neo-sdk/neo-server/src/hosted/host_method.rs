//! Embedded script methods. Registration belongs to the engine, authority to one run.

use std::fmt;
use std::sync::{Arc, OnceLock};

use browseros_cdp::CdpError;
use browseros_core::{BrowserProfileId, BrowserView, CoreError, LoadProfileOutcome, TabId};
use futures_util::future::BoxFuture;
use neo_playwright::url_scheme;
use neo_trace::{Effect, OperationId, OperationKind, TaskId};
use serde::Deserialize;
use serde_json::Value;

use super::{ClosePermit, DesktopClose, HostArgs, HostedError, WriteBarrier};
use crate::browser::{PageRef, RunScope, Seen, Sight};
use crate::builtins::{PageClaim, PageClaims};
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

    /// Restrict this invocation to SDK reads and opening, navigating over HTTP(S) and
    /// closing its own new tabs. Selected by the embedder before the script starts.
    fn read_only(&self) -> bool {
        false
    }

    /// Optional write barrier for this invocation only. Install a fresh one per run.
    fn write_barrier(&self) -> Option<Arc<WriteBarrier>> {
        None
    }

    /// Observe a method name before admission. Even a dynamically selected
    /// method that fails page resolution can have private input in the script.
    fn method_submitted(&self, _method: &str) {}

    /// Opt into measuring selected script reads for this invocation.
    fn measures_read(&self, _method: &str) -> bool {
        false
    }

    /// The size of a successful read's compact JSON, without the page content.
    fn read_completed(&self, _operation: OperationId, _bytes: usize) {}

    /// Restrict the registered methods available to this script, for example a nested run.
    fn allows_method(&self, _name: &'static str) -> bool {
        true
    }

    /// Reset task-local host state before the script resumes.
    fn task_created(&self) {}

    /// The new task's trimmed name, or none for an unnamed task. Hosts that
    /// only need the creation signal continue to receive it once.
    fn task_created_with_name(&self, _name: Option<&str>) {
        self.task_created();
    }

    /// The browser has identified a tab created by this run's own open operation.
    /// The operation can still be interrupted before the script receives its page.
    fn tab_opened(&self, _tab: TabId) {}

    /// Receives the registered name, the JSON argument without its pages, the resolved tabs and
    /// an operation for reservation and delivery. An omitted argument arrives as null.
    fn call<'a>(
        &'a self,
        name: &'static str,
        input: Value,
        tabs: Vec<TabId>,
        operation: HostOperation<'a>,
    ) -> BoxFuture<'a, Result<Value, HostError>>;
}

/// The callback never crosses the MCP or trace boundary. Only its run can find it.
pub(crate) struct HostBinding {
    pub(crate) methods: Arc<[HostMethod]>,
    pub(crate) handler: Arc<dyn HostHandler>,
    pub(crate) scope: RunScope,
}

impl HostBinding {
    pub(crate) fn begin_call(run: &RunCtx, method: &str) -> Option<Arc<dyn HostHandler>> {
        let binding = run.slot::<OnceLock<Self>>();
        let host = binding.get()?;
        host.handler.method_submitted(method);
        host.handler
            .measures_read(method)
            .then(|| Arc::clone(&host.handler))
    }

    pub(crate) fn tab_opened(run: &RunCtx, tab: TabId) {
        if let Some(host) = run.slot::<OnceLock<Self>>().get() {
            host.handler.tab_opened(tab);
        }
    }

    pub(crate) fn task_created(run: &RunCtx, name: Option<&str>) {
        if let Some(host) = run.slot::<OnceLock<Self>>().get() {
            host.handler.task_created_with_name(name);
        }
    }

    pub(crate) fn install(self, run: &RunCtx) {
        let barrier = self.handler.write_barrier();
        if run.access().is_some() {
            // The barrier distinguishes embedded reads from ordinary MCP reads, even
            // when the host does not need to inspect the first refused operation.
            run.install_write_barrier(barrier.unwrap_or_default());
        } else if let Some(barrier) = barrier {
            run.install_write_barrier(barrier);
        }
        let _ = run.slot::<OnceLock<Self>>().set(self);
    }

    pub(crate) fn methods(run: &RunCtx) -> Option<Vec<(&'static str, HostArgs)>> {
        let binding = run.slot::<OnceLock<Self>>();
        let host = binding.get()?;
        Some(
            host.methods
                .iter()
                .filter(|m| host.handler.allows_method(m.name))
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
        close: &Arc<DesktopClose>,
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
                close: Arc::clone(close),
            })
            .map_err(HostedError::from_error)
    }
}

struct Callback {
    method: HostMethod,
    claims: Arc<PageClaims>,
    close: Arc<DesktopClose>,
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
        if op.run().access().is_some() || !host.handler.allows_method(self.method.name) {
            return Err(LeafError::definite(OperationError::host(
                ErrorCode::METHOD_UNAVAILABLE,
                "this run does not offer that host method",
            )));
        }
        let valid = match self.method.args {
            HostArgs::Unavailable => {
                return Err(LeafError::definite(OperationError::host(
                    ErrorCode::METHOD_UNAVAILABLE,
                    "This method is unavailable in this browser. It requires native browser support.",
                )));
            }
            HostArgs::Value | HostArgs::Pair => arg.pages.is_empty(),
            HostArgs::OptionalPageField(_) => arg.pages.len() <= 1,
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
        let direct_tabs = tabs.clone();
        let operation = HostOperation {
            op,
            scope: &host.scope,
            claims: &self.claims,
            close: &self.close,
            method: self.method,
            direct_tabs: direct_tabs.clone(),
            tabs: tabs.clone(),
            task: op.run().current_task(),
        };
        operation.check()?;
        check_direct_pages(op, &direct_tabs, false).await?;
        let value = host
            .handler
            .call(self.method.name, arg.input, tabs, operation)
            .await
            .map_err(|error| error.0)?;
        check_direct_pages(op, &direct_tabs, true).await?;
        Ok(value)
    }
}

/// Checks the fresh browser URL of every direct `Page` target of a host method, refusing `file:`
/// and BrowserOS cockpit/new-tab documents before the handler runs (`after = false`) and
/// withholding any answer if the tab moved onto one while the handler ran (`after = true`).
async fn check_direct_pages(
    op: &OpCtx<Callback>,
    tabs: &[TabId],
    after: bool,
) -> Result<(), LeafError> {
    if tabs.is_empty() {
        return Ok(());
    }
    let view = op.run().view();
    let urls: Vec<String> = if let [tab] = tabs {
        let page = op.core_page()?.clone();
        match op.race_answer(view.page(page)).await? {
            Ok(info) => {
                op.tabs().note_url(*tab, &info.url);
                vec![info.url]
            }
            Err(CoreError::UnknownPage(_) | CoreError::UnknownPageShort(_)) => Vec::new(),
            Err(CoreError::Target(target)) => {
                return Err(LeafError::definite(OperationError::neo(
                    ErrorCode::UNSUPPORTED,
                    neo_playwright::format_target_error(&target),
                )));
            }
            Err(error) => {
                return Err(LeafError::definite(OperationError::neo(
                    ErrorCode::CDP_ERROR,
                    error,
                )));
            }
        }
    } else {
        let resolved = match op.race_answer(view.resolve_tab_ids(tabs)).await? {
            Ok(resolved) => resolved,
            Err(CoreError::Target(target)) => {
                return Err(LeafError::definite(OperationError::neo(
                    ErrorCode::UNSUPPORTED,
                    neo_playwright::format_target_error(&target),
                )));
            }
            Err(error) => {
                return Err(LeafError::definite(OperationError::neo(
                    ErrorCode::CDP_ERROR,
                    error,
                )));
            }
        };
        let mut collected = Vec::with_capacity(tabs.len());
        for tab in tabs {
            if let Some(page) = resolved.get(tab) {
                match op.race_answer(view.page(page.clone())).await? {
                    Ok(info) => {
                        op.tabs().note_url(*tab, &info.url);
                        collected.push(info.url);
                    }
                    Err(CoreError::UnknownPage(_) | CoreError::UnknownPageShort(_)) => {}
                    Err(CoreError::Target(target)) => {
                        return Err(LeafError::definite(OperationError::neo(
                            ErrorCode::UNSUPPORTED,
                            neo_playwright::format_target_error(&target),
                        )));
                    }
                    Err(error) => {
                        return Err(LeafError::definite(OperationError::neo(
                            ErrorCode::CDP_ERROR,
                            error,
                        )));
                    }
                }
            }
        }
        collected
    };
    for url in urls {
        if let Some(kind) = url_scheme::refused_page_kind(&url) {
            let which = if after {
                match kind {
                    url_scheme::RefusedPage::File => {
                        "Neo withholds this call's answer, since its tab moved to a `file:` page while it ran"
                    }
                    url_scheme::RefusedPage::Cockpit => {
                        "Neo withholds this call's answer, since its tab moved to a cockpit page while it ran"
                    }
                }
            } else {
                match kind {
                    url_scheme::RefusedPage::File => {
                        "Neo does not act on this tab, which shows a `file:` page"
                    }
                    url_scheme::RefusedPage::Cockpit => "Neo does not act on this tab",
                }
            };
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::INVALID_INPUT,
                kind.refusal_message(which),
            )));
        }
    }
    Ok(())
}

/// The run's authority for one host callback. Its direct targets come only from
/// SDK page handles. The host supplies any further targets from browser state.
pub struct HostOperation<'a> {
    op: &'a OpCtx<Callback>,
    scope: &'a RunScope,
    claims: &'a Arc<PageClaims>,
    close: &'a DesktopClose,
    method: HostMethod,
    /// Tabs passed directly as `Page` arguments; refused on `file:` and cockpit documents.
    /// Indirect window/group members added through `reserve` are excluded from the cockpit URL
    /// check so a normal window containing a new-tab page stays usable.
    direct_tabs: Vec<TabId>,
    tabs: Vec<TabId>,
    task: Option<TaskId>,
}

impl fmt::Debug for HostOperation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostOperation")
            .field("id", &self.id())
            .field("method", &self.method.name)
            .finish_non_exhaustive()
    }
}

impl<'a> HostOperation<'a> {
    /// The operation id shared by the SDK trace and the host's audit row.
    #[must_use]
    pub fn id(&self) -> OperationId {
        self.op.id()
    }

    /// The task selected when this operation began. A nested run needs it before
    /// the outer script returns its task updates to the host.
    #[must_use]
    pub fn task(&self) -> Option<&TaskId> {
        self.task.as_ref()
    }

    /// The browser view with this run's native capability restrictions.
    #[must_use]
    pub fn view(&self) -> &'a BrowserView {
        self.op.run().view()
    }

    fn check(&self) -> Result<(), LeafError> {
        // Identify a protected window even if it contains a foreign tab first.
        if self.tabs.iter().any(|&tab| self.op.tabs().is_neo(tab)) {
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::UNSUPPORTED,
                "Leave Neo's reserved blank tab and its window open.",
            )));
        }
        for &tab in &self.direct_tabs {
            if let Some(url) = self.op.tabs().tab_url(tab)
                && let Some(kind) = url_scheme::refused_page_kind(&url)
            {
                let which = match kind {
                    url_scheme::RefusedPage::File => {
                        "Neo does not act on this tab, which shows a `file:` page"
                    }
                    url_scheme::RefusedPage::Cockpit => "Neo does not act on this tab",
                };
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::INVALID_INPUT,
                    kind.refusal_message(which),
                )));
            }
        }
        for &tab in &self.tabs {
            if self.op.tabs().sight(self.scope, tab) != Sight::Shown {
                return Err(LeafError::definite(OperationError::script(
                    ErrorCode::PAGE_NOT_IN_TASK,
                    "this tab is not one of your task's tabs",
                )));
            }
            self.op.check_tab(tab).map_err(LeafError::definite)?;
        }
        Ok(())
    }

    /// Reserve all direct and indirect targets at once. The host must discover
    /// indirect members independently of the script and confirm they still match
    /// after any wait, before issuing the operation.
    pub fn reserve(mut self, additional: &[TabId]) -> Result<HostReservation<'a>, HostError> {
        self.tabs.extend_from_slice(additional);
        self.tabs.sort_unstable();
        self.tabs.dedup();
        self.check().map_err(HostError)?;
        let claim = if self.method.writes {
            Some(
                self.claims
                    .claim_host(&self.tabs, self.id(), self.method.name)
                    .map_err(LeafError::definite)
                    .map_err(HostError)?,
            )
        } else {
            None
        };
        Ok(HostReservation {
            seen: self.op.tabs().seen(),
            operation: self,
            _claim: claim,
            closing: None,
        })
    }
}

/// A callback's reservation. Returning or cancelling the callback releases all tabs.
#[must_use]
pub struct HostReservation<'a> {
    operation: HostOperation<'a>,
    seen: Seen,
    _claim: Option<PageClaim>,
    closing: Option<ClosePermit>,
}

impl fmt::Debug for HostReservation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostReservation")
            .field("operation", &self.operation)
            .finish_non_exhaustive()
    }
}

impl HostReservation<'_> {
    /// Resolve a single Page to its admitted core handle. Unlike ordinary
    /// desktop tab operations, private data needs exact task ownership, even
    /// when a sibling task in this family can see the tab.
    pub fn owned_page(&self) -> Result<Option<browseros_core::PageId>, HostError> {
        let operation = &self.operation;
        let [tab] = operation.tabs.as_slice() else {
            if operation.tabs.is_empty() {
                return Ok(None);
            }
            return Err(HostError::invalid("Expected a single Page.".into()));
        };
        if operation.task.is_none() || operation.op.tabs().owner(*tab) != operation.task {
            return Err(HostError(LeafError::definite(OperationError::script(
                ErrorCode::PAGE_NOT_IN_TASK,
                "this tab is not owned by the current task",
            ))));
        }
        operation
            .op
            .core_page()
            .cloned()
            .map(Some)
            .map_err(HostError)
    }

    /// Serialize a destructive window or group operation with page closes.
    /// Acquire after any grouping lock, before the final inventory check.
    pub async fn protect_close(&mut self) -> Result<(), HostError> {
        let permit = self
            .operation
            .close
            .reserve(self.operation.tabs.clone())
            .await
            .map_err(HostError)?;
        permit
            .lease
            .watch_members(self.view())
            .await
            .map_err(|error| {
                tracing::debug!(%error, "could not observe all closing tabs");
                HostError::unavailable("Could not verify the tabs for a pending close.".into())
            })?;
        self.closing = Some(permit);
        Ok(())
    }

    /// Under an active close reservation (`protect_close`), verifies browser-wide that closing
    /// `window_id` leaves at least one non-hidden tab in another normal window. Returns only the
    /// decision and never exposes foreign profile, window, or tab metadata.
    pub async fn check_window_close_survivor(&self, window_id: i64) -> Result<(), HostError> {
        let permit = self.closing.as_ref().ok_or_else(|| {
            HostError::unavailable(
                "Could not verify every affected tab. Refresh the list and retry.".into(),
            )
        })?;
        permit
            .check_bulk_survivor(self.operation.op, &self.operation.tabs, |tab| {
                tab.window_id == Some(window_id)
            })
            .await
            .map_err(HostError)
    }

    /// Under an active close reservation (`protect_close`), verifies browser-wide that closing
    /// `group_id` leaves at least one non-hidden tab in a normal window. Returns only the
    /// decision and never exposes foreign profile, window, or tab metadata.
    pub async fn check_tab_group_close_survivor(&self, group_id: &str) -> Result<(), HostError> {
        let permit = self.closing.as_ref().ok_or_else(|| {
            HostError::unavailable(
                "Could not verify every affected tab. Refresh the list and retry.".into(),
            )
        })?;
        permit
            .check_bulk_survivor(self.operation.op, &self.operation.tabs, |tab| {
                tab.group_id.as_deref() == Some(group_id)
            })
            .await
            .map_err(HostError)
    }

    /// The reservation's view, for the final membership check.
    #[must_use]
    pub fn view(&self) -> &BrowserView {
        self.operation.view()
    }

    /// Revalidate all members after preparation, immediately before the first
    /// side effect. For browser commands, use [`Self::send`] instead.
    pub fn mark_sent(&self) -> Result<(), HostError> {
        let op = self.operation.op;
        self.operation.check().map_err(HostError)?;
        op.recheck().map_err(HostError)?;
        if self.operation.method.writes {
            op.mark_sent();
        }
        Ok(())
    }

    /// Send a command chosen by the host. The outer failure preserves the
    /// dispatcher's delivery classification for cancellation, disconnect and timeout.
    /// The host translates the browser's own answer without disclosing protocol text.
    pub async fn send(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<Result<Value, CoreError>, HostError> {
        let op = self.operation.op;
        let command: BoxFuture<'_, _> = if let Some(permit) = &self.closing {
            let root = permit.root(op).map_err(HostError)?;
            let view = self.view();
            if view.binding().is_some() {
                let prepare = view.prepare_close_command(method, params);
                let send = op.race_classified(prepare).await.map_err(HostError)?;
                match send {
                    Ok(send) => Box::pin(send),
                    Err(error) => return Ok(Err(error)),
                }
            } else {
                view.native()
                    .check_raw(method, &params)
                    .map_err(|error| HostError::unavailable(error.to_string()))?;
                Box::pin(async move { root.send_value(method, params).await })
            }
        } else {
            Box::pin(self.view().cdp(method, params, None))
        };
        let send = async {
            if let Some(permit) = &self.closing {
                permit.lease.sent();
            }
            let mut answer = command.await;
            if let Some(permit) = &self.closing
                && matches!(answer, Err(CoreError::Cdp(CdpError::Protocol { .. })))
            {
                permit.lease.settled();
            }
            // The timeout is rendered directly by the dispatcher. Keep the
            // registered method in its message and the original error class.
            if let Err(CoreError::Cdp(CdpError::Timeout { method: command })) = &mut answer {
                self.operation.method.name.clone_into(command);
            }
            answer
        };
        self.mark_sent()?;
        let loads_default = !self.operation.method.writes
            && method == "History.getRecent"
            && self.view().needs_default_load();
        if loads_default {
            op.mark_side_effect_sent();
        }
        self.operation.op.race_answer(send).await.map_err(HostError)
    }

    /// Validates and loads `id`, marking the operation sent only after final catalog validation
    /// and racing the send with the run's stop so transport failures preserve ambiguity.
    pub async fn load_profile(
        &self,
        id: &BrowserProfileId,
    ) -> Result<Result<LoadProfileOutcome, CoreError>, HostError> {
        let op = self.operation.op;
        let prepare = self.view().prepare_load_profile(id);
        let prepared = op.race_classified(prepare).await.map_err(HostError)?;
        let send = match prepared {
            Ok(send) => send,
            Err(error) => return Ok(Err(error)),
        };
        self.mark_sent()?;
        let method_name = self.operation.method.name;
        let send = async move {
            let mut answer = send.await;
            if let Err(CoreError::Cdp(CdpError::Timeout { method })) = &mut answer {
                method_name.clone_into(method);
            }
            answer
        };
        op.race_answer(send).await.map_err(HostError)
    }

    /// Join a newly created tab to the task selected when the operation began.
    /// Only an id from this operation's trusted creation response proves an open.
    pub fn opened(&self, tab: TabId) -> Result<(), HostError> {
        let op = self.operation.op;
        let Some(task) = &self.operation.task else {
            return Err("No task was selected for the new tab.".into());
        };
        let page = PageRef { tab };
        if !op
            .tabs()
            .opened_for_host(&page, self.seen, task, self.operation.scope)
            .map_err(OperationError::from)
            .map_err(LeafError::definite)
            .map_err(HostError)?
        {
            return Err("The new tab is no longer available to this task.".into());
        }
        op.tabs().used_in_run(tab, op.run().id());
        Ok(())
    }
}

/// An embedded callback failure. It preserves both who can fix the error and
/// whether a write could already have reached the browser.
#[derive(Debug, thiserror::Error)]
#[error("{}", .0.error().message())]
pub struct HostError(LeafError);

impl HostError {
    /// The script supplied an invalid argument.
    #[must_use]
    pub fn invalid(message: String) -> Self {
        Self(LeafError::definite(OperationError::script(
            ErrorCode::INVALID_INPUT,
            message,
        )))
    }

    /// The embedding host or browser does not provide this action.
    #[must_use]
    pub fn unavailable(message: String) -> Self {
        Self(LeafError::definite(OperationError::host(
            ErrorCode::UNSUPPORTED,
            message,
        )))
    }

    /// A transport failure left the operation without a definitive answer.
    #[must_use]
    pub fn ambiguous(message: String) -> Self {
        Self(LeafError::ambiguous(OperationError::host(
            ErrorCode::HOST_ERROR,
            message,
        )))
    }

    /// A trusted upstream boundary confirmed no side effect was sent, even though the host had
    /// already marked the operation sent.
    #[must_use]
    pub fn confirmed_not_sent(message: String) -> Self {
        Self(LeafError::confirmed_not_sent(OperationError::host(
            ErrorCode::HOST_ERROR,
            message,
        )))
    }
}

impl From<String> for HostError {
    fn from(message: String) -> Self {
        Self(LeafError::definite(OperationError::host(
            ErrorCode::HOST_ERROR,
            message,
        )))
    }
}

impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
