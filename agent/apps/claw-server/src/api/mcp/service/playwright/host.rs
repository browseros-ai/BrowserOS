//! A callback belongs to one admitted run. Only the SDK can supply its resolved tab.
//! The script cannot select a session, register a dispatch or supply audit metadata.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use browseros_core::TabId;
use futures_util::future::BoxFuture;
use neo_server::hosted::{HostHandler, WriteBarrier};
use neo_trace::{OperationId, TaskId};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::super::{
    HELP_WAIT_CHUNK, HUMAN_HELP_OFF_MESSAGE, HostGates, PageActions, StartedSession,
    help_wait_result, mark_skill_run, pursue, save_skill, skill_run_reply,
};
use crate::services::neo::{
    RunOperation, TaskKey,
    methods::{self, Gate, Handler, Method},
};

pub(super) struct RunHost {
    actions: PageActions,
    started: StartedSession,
    family: TaskKey,
    cancel: CancellationToken,
    steps: Mutex<BTreeMap<String, RunOperation>>,
    barrier: Option<Arc<WriteBarrier>>,
}

impl RunHost {
    pub(super) fn new(
        actions: PageActions,
        started: &StartedSession,
        cancel: CancellationToken,
        barrier: Option<Arc<WriteBarrier>>,
    ) -> Self {
        Self {
            actions,
            started: started.clone(),
            family: TaskKey::for_session(started.session.convo_id()),
            cancel,
            steps: Mutex::default(),
            barrier,
        }
    }

    async fn invoke(
        &self,
        method: &Method,
        mut input: Value,
        tab: Option<TabId>,
        task: Option<TaskId>,
    ) -> Result<Value, String> {
        let for_task = || PageActions {
            sdk_task: task.map(TaskKey::from),
            ..self.actions.clone()
        };
        let state = &self.actions.state;
        let session = &self.started.session;
        if let Some(gate) = method.gate
            && !HostGates::read(state).enabled(gate)
        {
            return Err(match gate {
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
            });
        }

        if let Some(TabId(id)) = tab {
            input
                .as_object_mut()
                .ok_or("Expected an options object")?
                .insert("page".into(), json!(id));
        }
        let entry = match method.handler {
            Handler::RunSkill => {
                let result = for_task()
                    .run_skill(&self.started, &input, self.cancel.child_token())
                    .await;
                return match result.structured_content {
                    Some(value) => Ok(value),
                    None => Err(skill_text(&result)),
                };
            }
            Handler::SaveSkill if state.ultrafast_enabled() => {
                let result = for_task()
                    .save_skill_ultrafast(&self.started, &input, self.cancel.child_token())
                    .await;
                let text = skill_text(&result);
                return if result.is_error {
                    Err(text)
                } else {
                    Ok(Value::String(text))
                };
            }
            Handler::SaveSkill => {
                return save_skill(state, session.id(), &input)
                    .await
                    .map(Value::String);
            }
            Handler::MarkSkillRun => {
                let name = mark_skill_run(state, session.id(), &input).await?;
                let resave = state
                    .skills
                    .needs_playwright_resave(&name)
                    .await
                    .map_err(|error| error.to_string())?;
                let nudge = resave.then_some("Follow the intent of the old steps with Playwright. Then save this skill again with neo.saveSkill using the same name and the calls you actually used.");
                let upgrade = self.actions.upgrade_nudge(&name).await;
                return Ok(Value::String(skill_run_reply(
                    &name,
                    upgrade.as_deref().or(nudge),
                )));
            }
            Handler::Pursue => {
                let cancel = self.cancel.child_token();
                // The SDK drops the callback on timeout or interruption. Cancel any page
                // dispatch still in flight, even if the parent session remains live.
                let _guard = cancel.clone().drop_guard();
                let result = self.actions.pursue(&self.started, &input, cancel).await;
                return result.structured_content.ok_or_else(|| {
                    result
                        .content
                        .first()
                        .and_then(|block| block.as_text())
                        .map_or_else(|| "Pursue failed".into(), |text| text.text.clone())
                });
            }
            Handler::RequestHelp => self
                .actions
                .open_help(&self.started, &input)
                .await
                .map_err(|error| error.replace("request_human_help", method.name))?,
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
        let body = help_wait_result(entry.request_id(), outcome)
            .structured_content
            .ok_or("Missing help status")?;
        Ok(json!({"requestId": entry.request_id(), "status": body["status"]}))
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
        for operation in operations.iter_mut() {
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

impl HostHandler for RunHost {
    fn write_barrier(&self) -> Option<Arc<WriteBarrier>> {
        self.barrier.clone()
    }

    fn allows_method(&self, name: &'static str) -> bool {
        // Flows get the SDK built-ins and the single transition. They cannot
        // recursively invoke or publish another skill through the desktop host.
        self.barrier.is_some() == (name == methods::BEGIN_READ_ONLY)
    }

    fn task_created(&self) {
        self.started.session.reset_pursue_handoff();
    }

    fn task_family(&self) -> &str {
        self.family.as_str()
    }

    fn call(
        &self,
        name: &'static str,
        input: Value,
        tab: Option<TabId>,
        operation_id: OperationId,
        task: Option<TaskId>,
    ) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            if let Some(barrier) = &self.barrier {
                barrier.close();
                return Ok(Value::Null);
            }
            let method = methods::by_name(name).ok_or("Unknown host method")?;
            let id = operation_id.to_string();
            let step = RunOperation::host(id.clone(), method.tool, tab);
            self.steps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), step);
            // Only replay and verification drive a nested script. Stop and takeover
            // must win even if its reply is ready. Dropping the invocation cancels
            // the SDK waiter before the flow can start triage or another example.
            let runs_flow = matches!(method.handler, Handler::RunSkill)
                || matches!(method.handler, Handler::SaveSkill)
                    && (input.get("flow").is_some() || input.get("patch").is_some());
            let result = tokio::select! {
                biased;
                () = self.cancel.cancelled() => Err("Run cancelled".into()),
                () = self.actions.state.help.wait_for_takeover(self.started.session.id()), if runs_flow =>
                    Err("A person has control. Wait for hand-back before continuing. Check the page before repeating any write.".into()),
                reply = self.invoke(method, input, tab, task) => reply,
            };
            if let Some(step) = self
                .steps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(&id)
            {
                step.finish_host(result.as_ref().ok());
            }
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::mcp::test_support::{self, ProfileConnection, current_session},
        config::{Behavior, ServerMode},
        ids::SessionId,
        services::agent_settings::HumanHelp,
    };
    use neo_trace::RunId;

    #[tokio::test]
    async fn one_chunk_then_a_later_run_waits_only_for_its_session() -> anyhow::Result<()> {
        let call = test_support::tool_call_with_behavior(
            "run",
            json!({}),
            ServerMode::Desktop,
            Behavior {
                playwright_run: true,
                ..Behavior::default()
            },
        )
        .await?;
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
            )
        };
        let first = run();
        started.session.mark_pursue_handed_back();
        first.task_created();
        assert!(!started.session.pursue_handed_back());
        let operation = || OperationId::new(RunId::new(), 1);
        let input = json!({"reason":"sign in", "session":"other-session"});
        tokio::time::pause();
        let before = tokio::time::Instant::now();
        let reply = first
            .call(
                "neo.requestHelp",
                input,
                Some(TabId(104)),
                operation(),
                None,
            )
            .await
            .map_err(anyhow::Error::msg)?;
        assert!(before.elapsed() >= HELP_WAIT_CHUNK);
        tokio::time::resume();
        assert_eq!(reply["status"], "waiting");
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
            ("neo.requestHelp", Some(TabId(104))),
            ("neo.awaitHelp", None),
        ] {
            assert_eq!(
                second
                    .call(name, Value::Null, page, operation(), None)
                    .await,
                Err(HUMAN_HELP_OFF_MESSAGE.to_string())
            );
        }
        service
            .state
            .agent_settings
            .set_human_help(HumanHelp::On)
            .await?;
        assert!(service.state.help.resolve(started.session.id(), None).await);
        let resolved = second
            .call("neo.awaitHelp", Value::Null, None, operation(), None)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(
            resolved,
            json!({"requestId": reply["requestId"], "status":"resolved"})
        );
        assert!(service.state.help.get(started.session.id()).await.is_none());
        assert_eq!(started.session.active_dispatch_count().await, 0);
        Ok(())
    }
}
