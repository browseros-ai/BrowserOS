//! A callback belongs to one admitted run. Only the SDK can supply its resolved tab.
//! The script cannot select a session, register a dispatch or supply audit metadata.

mod annotated_screenshot;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use browseros_core::TabId;
use futures_util::future::BoxFuture;
use neo_server::hosted::{HostError, HostHandler, HostOperation, WriteBarrier};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::super::{
    HELP_WAIT_CHUNK, HUMAN_HELP_OFF_MESSAGE, HostGates, PageActions, StartedSession,
    mark_skill_run, pursue, save_skill, skill_run_reply, task_description,
};
use super::events::RunEvents;
use crate::{
    error::{AppError, AppResult},
    services::{
        flow::compose::Mode,
        help::HelpWaitOutcome,
        neo::{
            RunCall, RunOperation, RunOutputs, RunStatus, TaskKey,
            methods::{self, Gate, Handler, Method},
        },
    },
};

pub(super) struct FlowRun {
    confirm: bool,
    barrier: Arc<WriteBarrier>,
    replay: Option<OnceLock<TabId>>,
    confirm_tabs: Option<Mutex<BTreeSet<TabId>>>,
    // Only a live replay saves the agent a page read. Join concurrent results
    // to redacted SDK rows by operation ID, independent of completion order.
    reads: Option<Mutex<BTreeMap<String, usize>>>,
}

impl FlowRun {
    pub(super) fn new(mode: Mode, barrier: Arc<WriteBarrier>) -> Self {
        Self {
            barrier,
            confirm: mode == Mode::Confirm,
            replay: (mode == Mode::Triage).then(OnceLock::new),
            confirm_tabs: (mode == Mode::Confirm).then(Mutex::default),
            reads: (mode == Mode::Live).then(Mutex::default),
        }
    }
}

pub(super) struct RunHost {
    actions: PageActions,
    started: StartedSession,
    family: TaskKey,
    pub(super) events: RunEvents,
    pub(super) outputs: RunOutputs,
    cancel: CancellationToken,
    steps: Mutex<BTreeMap<String, RunOperation>>,
    sensitive: AtomicBool,
    barrier: Arc<WriteBarrier>,
    flow: Option<FlowRun>,
}

impl RunHost {
    pub(super) fn new(
        actions: PageActions,
        started: &StartedSession,
        cancel: CancellationToken,
        flow: Option<FlowRun>,
        started_at: i64,
    ) -> Self {
        let barrier = flow
            .as_ref()
            .map_or_else(Arc::default, |flow| flow.barrier.clone());
        Self {
            events: RunEvents::new(actions.clone(), started.clone(), started_at),
            outputs: RunOutputs::new(actions.output_files.begin_call()),
            actions,
            started: started.clone(),
            family: TaskKey::for_session(started.session.convo_id()),
            cancel,
            steps: Mutex::default(),
            sensitive: AtomicBool::new(false),
            barrier,
            flow,
        }
    }

    pub(super) fn sensitive(&self) -> bool {
        self.sensitive.load(Ordering::Acquire)
    }

    async fn handoff(
        &self,
        method: &Method,
        mut input: Value,
        tabs: &[TabId],
        task: Option<TaskKey>,
        before_write: impl FnOnce() -> AppResult<()>,
    ) -> Result<Value, String> {
        let tab = tabs.first().copied();
        let for_task = || PageActions {
            sdk_task: task,
            ..self.actions.clone()
        };
        let state = &self.actions.state;
        let session = &self.started.session;
        if let Some(gate) = method.gate
            && !HostGates::read(state).enabled(gate)
        {
            return Err(match gate {
                Gate::Native(_) => format!("{} is unavailable in this browser", method.name),
                Gate::Ultrafast => {
                    "Ultrafast skills are off. Use neo.markSkillRun and follow the steps."
                        .to_owned()
                }
                Gate::HumanHelp => HUMAN_HELP_OFF_MESSAGE.to_owned(),
                Gate::Pursue => {
                    let why = if state.ultrafast_enabled() {
                        "fast browsing is not available right now"
                    } else {
                        "fast browsing is not on this plan"
                    };
                    pursue::not_started_message(tab.ok_or("Pursue needs a Page")?.0, why)
                }
                Gate::Connectors => {
                    "Connectors are not set up yet. Save a provider key on the Connectors page first."
                        .to_owned()
                }
            });
        }

        if let Some(TabId(id)) = tab {
            input
                .as_object_mut()
                .ok_or("Expected an options object")?
                .insert("page".into(), json!(id));
        }
        let entry = match method.handler {
            Handler::Saved(_)
            | Handler::Browser(_)
            | Handler::AnnotatedScreenshot
            | Handler::Connector(_) => {
                return Err("Expected a handoff method".into());
            }
            Handler::DescribeTask => {
                let description = task_description::Description::parse(&input)?;
                before_write().map_err(|error| error.to_string())?;
                description.record(state, session).await.map_err(|error| {
                    tracing::warn!(%error, "failed to store task summary");
                    "Could not store the task summary".to_owned()
                })?;
                return Ok(Value::Bool(true));
            }
            Handler::ReadOutput => return self.outputs.read(input).await,
            Handler::RunSkill => {
                let result = for_task()
                    .run_skill(
                        &self.started,
                        &input,
                        self.cancel.child_token(),
                        before_write,
                    )
                    .await;
                return match result.structured_content {
                    Some(value) => Ok(value),
                    None => Err(skill_text(&result)),
                };
            }
            Handler::SaveSkill if state.ultrafast_enabled() => {
                let result = for_task()
                    .save_skill_ultrafast(
                        &self.started,
                        &input,
                        self.cancel.child_token(),
                        before_write,
                    )
                    .await;
                let text = skill_text(&result);
                return if result.is_error {
                    Err(text)
                } else {
                    Ok(Value::String(text))
                };
            }
            Handler::SaveSkill => {
                return save_skill(state, session.id(), &input, before_write)
                    .await
                    .map(Value::String);
            }
            Handler::MarkSkillRun => {
                let name = mark_skill_run(state, session.id(), &input, before_write).await?;
                let resave = state
                    .skills
                    .needs_playwright_resave(&name)
                    .await
                    .map_err(|error| error.to_string())?;
                if resave {
                    // The ask says what done looks like, so an agent can check its own
                    // rewrite. Steps come before any flow: a flow saved first can verify and
                    // still leave the old steps, and this ask, in place.
                    let instruction = if state.ultrafast_enabled() {
                        "This skill was saved for the earlier tools and needs one rewrite. Follow the intent of the old steps with Playwright and tell the user the result. Then save this skill again with neo.saveSkill using the same name, a description and steps that include the calls you actually used; the steps are rewritten when that reply starts \"saved skill\". Steps come first: write the flow second, from the brief that save returns."
                    } else {
                        "This skill was saved for the earlier tools and needs one rewrite. Follow the intent of the old steps with Playwright. Then save this skill again with neo.saveSkill using the same name and the calls you actually used. The rewrite is done when that reply starts \"saved skill\"."
                    };
                    return Ok(Value::String(skill_run_reply(&name, Some(instruction))));
                }
                let upgrade = self.actions.upgrade_nudge(&name).await;
                return Ok(Value::String(skill_run_reply(&name, upgrade.as_deref())));
            }
            Handler::Pursue => {
                let cancel = self.cancel.child_token();
                // The SDK drops the callback on timeout or interruption. Cancel any page
                // dispatch still in flight, even if the parent session remains live.
                let _guard = cancel.clone().drop_guard();
                let result = self
                    .actions
                    .pursue(&self.started, &input, cancel, before_write)
                    .await;
                return result.structured_content.ok_or_else(|| {
                    result
                        .content
                        .first()
                        .and_then(|block| block.as_text())
                        .map_or_else(|| "Pursue failed".into(), |text| text.text.clone())
                });
            }
            Handler::RequestHelp => {
                self.actions
                    .open_help(&self.started, &input, before_write)
                    .await?
            }
            Handler::AwaitHelp => {
                if !input.is_null() && !input.is_string() {
                    return Err("neo.awaitHelp expects an optional requestId string".into());
                }
                let Some(entry) = state.help.get(session.id()).await else {
                    return Ok(json!({"status": "timed_out", "requestId": input}));
                };
                if input.as_str().is_some_and(|id| id != entry.request_id()) {
                    return Err("This requestId does not match the session's open request".into());
                }
                entry
            }
        };
        // The outer run already owns a dispatch. Cancelling just this call leaves the
        // request open for the person and the next run, without an orphan dispatch.
        let outcome = state
            .help
            .wait_chunk(
                session.id(),
                &entry,
                HELP_WAIT_CHUNK,
                &session.child_token(),
                &self.cancel,
            )
            .await;
        let (status, note) = match outcome {
            HelpWaitOutcome::Resolved { note } => ("resolved", note),
            HelpWaitOutcome::Waiting { .. } | HelpWaitOutcome::Interrupted => ("waiting", None),
            HelpWaitOutcome::Cancelled => ("cancelled", None),
            HelpWaitOutcome::TimedOut => ("timed_out", None),
        };
        let mut reply = json!({"requestId": entry.request_id(), "status": status});
        if let Some(note) = note {
            reply["note"] = Value::String(note);
        }
        Ok(reply)
    }

    fn reads(&self) -> Option<&Mutex<BTreeMap<String, usize>>> {
        self.flow.as_ref()?.reads.as_ref()
    }

    /// A stopped run may never return an SDK trace id. Keep every entered callback,
    /// joining it to the normal trace by operation id when the trace is available.
    pub(super) fn collect(&self, operations: &mut Vec<RunOperation>) {
        let mut steps = std::mem::take(
            &mut *self
                .steps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let mut reads = self.reads().map(|reads| {
            reads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        for operation in operations.iter_mut() {
            if let Some(reads) = &mut reads {
                operation.page_tokens = reads.remove(&operation.id);
            }
            if let Some(step) = steps.remove(&operation.id) {
                operation.host_meta = step.host_meta;
            }
        }
        operations.extend(steps.into_values());
    }
}

fn skill_text(result: &browseros_mcp::ToolResult) -> String {
    result
        .content
        .first()
        .and_then(|block| block.as_text())
        .map_or_else(|| "No skill reply".to_string(), |text| text.text.clone())
}

impl Drop for RunHost {
    fn drop(&mut self) {
        let Some(flow) = self.flow.take() else {
            return;
        };
        let mut tabs = flow
            .replay
            .and_then(OnceLock::into_inner)
            .into_iter()
            .collect::<BTreeSet<_>>();
        if let Some(confirmed) = flow.confirm_tabs {
            tabs.extend(
                confirmed
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
        if tabs.is_empty() {
            return;
        }
        let tabs = tabs.into_iter().collect::<Vec<_>>();
        let state = &self.actions.state;
        let neo = state.neo.clone();
        let session = self.started.session.clone();
        let mut changes = state.help.subscribe();
        let task = self
            .actions
            .sdk_task
            .clone()
            .unwrap_or_else(|| neo.current_task(self.started.session.convo_id()));
        // A cancelled script cannot run finally, and a read-only one cannot close
        // a tab. Use a fresh SDK call after this run releases its operations.
        // The dispatcher checks ownership again if a new hold races the close.
        tokio::spawn(async move {
            for tab in tabs {
                while neo.owner_has_control(tab) {
                    // An expiring SDK lease can end without a help notification.
                    if let Ok(Err(_)) =
                        tokio::time::timeout(Duration::from_secs(1), changes.changed()).await
                    {
                        return;
                    }
                }
                let code = format!(
                    "const p = context.pages().find(p => p.tabId === {});
                     if (!p) return true;
                     if (p.taskId !== {}) return false;
                     await p.close();
                     return true",
                    tab.0,
                    json!(task),
                );
                let result = neo
                    .run(RunCall {
                        host: None,
                        args: [
                            ("code".into(), Value::String(code)),
                            ("timeout".into(), json!(4000)),
                        ]
                        .into_iter()
                        .collect(),
                        task: Some(task.clone()),
                        host_data: Value::Null,
                        withheld: browseros_core::WithheldFeatures::none(),
                        target: neo_server::hosted::RunTarget::Unbound,
                    })
                    .await;
                if result.is_ok_and(|outcome| {
                    outcome.status == RunStatus::Ok
                        && outcome
                            .reply
                            .structured_content
                            .is_some_and(|reply| reply["value"] == true)
                }) {
                    session.replay_tab_closed(tab).await;
                } else {
                    tracing::warn!("Could not close a temporary flow tab");
                }
            }
        });
    }
}

impl HostHandler for RunHost {
    fn method_submitted(&self, name: &str) {
        if matches!(
            methods::by_name(name).map(|m| m.handler),
            Some(Handler::Saved(_))
        ) {
            self.sensitive.store(true, Ordering::Release);
        }
    }

    fn measures_read(&self, method: &str) -> bool {
        self.reads().is_some() && RunOperation::is_page_read(method)
    }

    fn read_completed(&self, operation: neo_trace::OperationId, bytes: usize) {
        if let Some(reads) = self.reads() {
            let tokens = browseros_mcp::token_estimate::estimate_text_tokens_from_bytes(bytes);
            reads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(operation.to_string(), tokens);
        }
    }

    fn tab_opened(&self, tab: TabId) {
        // The triage prelude opens exactly one scratch page before any step
        // executes. Never close a later tab opened by a step or supplied by JS.
        if let Some(replay) = self.flow.as_ref().and_then(|flow| flow.replay.as_ref())
            && replay.set(tab).is_ok()
        {
            self.started
                .session
                .remember_script_tab(tab, crate::services::sessions::ScriptTab::Replay);
            return;
        }
        if let Some(confirm_tabs) = self
            .flow
            .as_ref()
            .and_then(|flow| flow.confirm_tabs.as_ref())
        {
            confirm_tabs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(tab);
            self.started
                .session
                .remember_script_tab(tab, crate::services::sessions::ScriptTab::Replay);
            return;
        }
        self.events.opened(&self.started.session, tab);
    }

    fn read_only(&self) -> bool {
        self.flow.as_ref().is_some_and(|flow| flow.confirm)
    }

    fn write_barrier(&self) -> Option<Arc<WriteBarrier>> {
        Some(self.barrier.clone())
    }

    fn allows_method(&self, name: &'static str) -> bool {
        // Flows get only the SDK built-ins and `neo.beginReadOnly`: they cannot
        // recursively invoke/publish skills or call connector methods through the host.
        // Ordinary runs get all desktop host methods plus `neo.beginReadOnly`.
        if self.flow.is_some() {
            name == methods::BEGIN_READ_ONLY
        } else {
            true
        }
    }

    fn task_created_with_name(&self, name: Option<&str>) {
        self.started.session.reset_pursue_handoff();
        if let Some(name) = name {
            self.events.named(&self.started.session, name);
        }
    }

    fn task_family(&self) -> &str {
        self.family.as_str()
    }

    fn call<'a>(
        &'a self,
        name: &'static str,
        input: Value,
        tabs: Vec<TabId>,
        operation: HostOperation<'a>,
    ) -> BoxFuture<'a, Result<Value, HostError>> {
        Box::pin(async move {
            if name == methods::BEGIN_READ_ONLY {
                self.barrier.close();
                return Ok(Value::Null);
            }
            if self.flow.is_some() {
                return Err(HostError::unavailable(
                    "this run does not offer that host method".into(),
                ));
            }
            let method = methods::by_name(name).ok_or("Unknown host method")?;
            let id = operation.id().to_string();
            let step = RunOperation::host(id.clone(), method, tabs.first().copied());
            self.steps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), step);
            let result = match method.handler {
                Handler::AnnotatedScreenshot => tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => Err(HostError::from("Run cancelled")),
                    reply = annotated_screenshot::capture(name, input, &tabs, operation) => reply,
                },
                Handler::Saved(action) => {
                    super::saved::invoke(
                        &self.actions.state,
                        method,
                        action,
                        input,
                        &tabs,
                        operation,
                    )
                    .await
                }
                Handler::Browser(action) => {
                    super::browser::invoke(
                        &self.actions.state,
                        &self.started.session,
                        method,
                        action,
                        input,
                        &tabs,
                        operation,
                    )
                    .await
                }
                Handler::Connector(action) => {
                    super::connectors::invoke(
                        &self.actions.state,
                        &self.started,
                        &self.cancel,
                        &self.steps,
                        &id,
                        method,
                        action,
                        input,
                        operation,
                    )
                    .await
                }
                _ => {
                    let task = operation.task().map(TaskKey::from);
                    let reserved = operation.reserve(&[])?;
                    // Shared handlers return text or ToolResult. Preserve the SDK's
                    // typed refusal if revalidation fails at the first write.
                    let mut refusal = None;
                    let before_write = || {
                        reserved.mark_sent().map_err(|error| {
                            let denied = AppError::forbidden(error.to_string());
                            refusal = Some(error);
                            denied
                        })
                    };
                    // Stop or takeover wins even when a nested reply is ready.
                    // Dropping the SDK waiter prevents triage or the next example.
                    let runs_flow = matches!(method.handler, Handler::RunSkill)
                        || matches!(method.handler, Handler::SaveSkill)
                            && (input.get("flow").is_some() || input.get("patch").is_some());
                    let reply = tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => Err(HostError::ambiguous("Run cancelled".into())),
                        () = self.actions.state.help.wait_for_takeover(self.started.session.id()), if runs_flow =>
                            Err(HostError::ambiguous("A person has control. Wait for hand-back before continuing. Check the page before repeating any write.".into())),
                        reply = self.handoff(method, input, &tabs, task, before_write) => reply.map_err(HostError::from),
                    };
                    refusal.map_or(reply, Err)
                }
            };
            if !matches!(method.handler, Handler::Connector(_))
                && let Some(step) = self
                    .steps
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_mut(&id)
            {
                // Native refusals retain the catalog's structured error in JS.
                step.finish_host(result.as_ref().ok().filter(|data| {
                    !matches!(method.handler, Handler::Saved(_)) || data["status"] != "error"
                }));
            }
            result
        })
    }
}

#[cfg(test)]
mod describe_task;
#[cfg(test)]
mod help;

#[cfg(test)]
mod tests {
    use super::super::browser;
    use super::*;
    use crate::{
        api::mcp::test_support::{self, ProfileConnection, current_session},
        config::Behavior,
        ids::SessionId,
        services::agent_settings::HumanHelp,
    };
    use browseros_core::BrowserView;

    fn method(name: &str) -> anyhow::Result<&'static Method> {
        methods::by_name(name).ok_or_else(|| anyhow::anyhow!("unknown host method {name}"))
    }

    #[tokio::test]
    async fn browser_calls_keep_the_plan_gate_and_reject_extra_native_arguments()
    -> anyhow::Result<()> {
        let call = test_support::desktop_playwright_call("run", json!({})).await?;
        let peer = ProfileConnection::new();
        let view = || {
            BrowserView::unbound(current_session(peer.clone()), None)
                .withholding(call.state.withheld_features())
        };
        let prepare = |name, input, tabs: &[TabId]| -> anyhow::Result<_> {
            let Handler::Browser(action) = method(name)?.handler else {
                anyhow::bail!("expected browser method");
            };
            Ok(browser::prepare(&view(), name, action, input, tabs)?)
        };
        call.state.ultrafast.set(false);
        let refusal = prepare("neo.listProfiles", Value::Null, &[]);
        assert!(refusal.is_err_and(|error| error.to_string().contains("plan_feature_unavailable")));
        call.state.ultrafast.set(true);
        let (command, params) = prepare("neo.listProfiles", Value::Null, &[])?;
        let reply = view().cdp(command, params, None).await?;
        assert_eq!(reply["profiles"][0]["browserProfileId"], "eng");

        for (name, input, tabs) in [
            (
                "neo.createTabGroup",
                json!({"title":"test","tabIds":[102]}),
                vec![TabId(101)],
            ),
            (
                "neo.updateTabGroup",
                json!(["group", {"groupId":"override"}]),
                vec![],
            ),
            (
                "neo.recentHistory",
                json!({"browserContextId":"other"}),
                vec![],
            ),
        ] {
            let error = prepare(name, input, &tabs);
            assert!(
                error.is_err_and(|message| message.to_string().contains("Invalid arguments")),
                "{name}"
            );
        }
        let calls = peer
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            calls
                .iter()
                .filter(|(method, _)| method == "Browser.getProfiles")
                .count(),
            1
        );
        assert!(!calls.iter().any(|(method, _)| matches!(
            method.as_str(),
            "Browser.createTabGroup" | "Browser.updateTabGroup" | "History.getRecent"
        )));
        Ok(())
    }

    #[tokio::test]
    async fn one_chunk_then_a_later_run_waits_only_for_its_session() -> anyhow::Result<()> {
        wait_across_runs(None).await?;
        wait_across_runs(Some("use the second tab")).await
    }

    async fn wait_across_runs(note: Option<&str>) -> anyhow::Result<()> {
        let call =
            test_support::tool_call_with_behavior("run", json!({}), Behavior::default()).await?;
        call.state
            .browser
            .set_session_for_testing(current_session(
                ProfileConnection::new().with_default_profile(),
            ))
            .await;
        let service = super::super::super::ClawMcpService::new(call.state);
        let started = service
            .ensure_session_started(SessionId::new("own-session"))
            .await?;
        let run = || {
            RunHost::new(
                service.page_actions(),
                &started,
                CancellationToken::new(),
                None,
                crate::clock::now_epoch_ms(),
            )
        };
        let first = run();
        started.session.mark_pursue_handed_back();
        first.task_created_with_name(None);
        assert!(!started.session.pursue_handed_back());
        let input = json!({"reason":"sign in", "session":"other-session"});
        let stopped = || Err(AppError::forbidden("control changed"));
        assert_eq!(
            first
                .handoff(
                    method("neo.requestHelp")?,
                    input.clone(),
                    &[TabId(104)],
                    None,
                    stopped
                )
                .await,
            Err("control changed".to_string()),
            "the last ownership check must reach the caller"
        );
        assert!(
            service.state.help.get(started.session.id()).await.is_none(),
            "a failed ownership check must leave no request open"
        );
        tokio::time::pause();
        let before = tokio::time::Instant::now();
        let reply = first
            .handoff(
                method("neo.requestHelp")?,
                input,
                &[TabId(104)],
                None,
                || Ok(()),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        assert!(before.elapsed() >= HELP_WAIT_CHUNK);
        tokio::time::resume();
        assert_eq!(reply["status"], "waiting");
        assert!(reply.get("note").is_none());
        assert!(reply["requestId"].is_string());
        assert!(
            service
                .state
                .help
                .get(&SessionId::new("other-session"))
                .await
                .is_none()
        );

        let second = run();
        service
            .state
            .agent_settings
            .set_human_help(HumanHelp::Off)
            .await?;
        for (name, page) in [
            ("neo.requestHelp", vec![TabId(104)]),
            ("neo.awaitHelp", vec![]),
        ] {
            assert_eq!(
                second
                    .handoff(method(name)?, Value::Null, &page, None, stopped)
                    .await,
                Err(HUMAN_HELP_OFF_MESSAGE.to_string()),
                "disabled help must refuse before delivery"
            );
        }
        service
            .state
            .agent_settings
            .set_human_help(HumanHelp::On)
            .await?;
        assert!(
            service
                .state
                .help
                .resolve(started.session.id(), note.map(str::to_owned))
                .await
        );
        assert!(
            second
                .handoff(
                    method("neo.awaitHelp")?,
                    json!("stale-id"),
                    &[],
                    None,
                    stopped
                )
                .await
                .is_err()
        );
        let resolved = second
            .handoff(method("neo.awaitHelp")?, Value::Null, &[], None, stopped)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(resolved["requestId"], reply["requestId"]);
        assert_eq!(resolved["status"], "resolved");
        assert!(resolved.get("note") == note.map(|text| json!(text)).as_ref());
        assert!(service.state.help.get(started.session.id()).await.is_none());
        assert_eq!(started.session.active_dispatch_count().await, 0);
        Ok(())
    }
}
