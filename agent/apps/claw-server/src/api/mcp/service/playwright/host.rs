//! A callback belongs to one admitted run. Only the SDK can supply its resolved tab.
//! The script cannot select a session, register a dispatch or supply audit metadata.

use std::{collections::BTreeMap, sync::Mutex};

use browseros_core::TabId;
use futures_util::future::BoxFuture;
use neo_server::hosted::HostHandler;
use neo_trace::OperationId;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::super::{
    ClawMcpService, HELP_WAIT_CHUNK, HUMAN_HELP_OFF_MESSAGE, HostGates, PageActions,
    StartedSession, help_wait_result, pursue,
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
}

impl RunHost {
    pub(super) fn new(
        service: &ClawMcpService,
        started: &StartedSession,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            actions: service.page_actions(),
            started: started.clone(),
            family: TaskKey::for_session(started.session.convo_id()),
            cancel,
            steps: Mutex::default(),
        }
    }

    async fn invoke(
        &self,
        method: &Method,
        mut input: Value,
        tabs: &[TabId],
    ) -> Result<Value, String> {
        let tab = tabs.first().copied();
        let state = &self.actions.state;
        let session = &self.started.session;
        if let Some(gate) = method.gate
            && !HostGates::read(state).enabled(gate)
        {
            return Err(match gate {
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

        if let Some(TabId(id)) = tab
            && !matches!(method.handler, Handler::Browser(_))
        {
            input
                .as_object_mut()
                .ok_or("Expected an options object")?
                .insert("page".into(), json!(id));
        }
        let entry = match method.handler {
            Handler::Browser(action) => {
                return super::browser::invoke(state, session, method, action, input, tabs).await;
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

impl HostHandler for RunHost {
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
        tabs: Vec<TabId>,
        operation_id: OperationId,
    ) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let method = methods::by_name(name).ok_or("Unknown host method")?;
            let id = operation_id.to_string();
            let step = RunOperation::host(id.clone(), method.tool, tabs.first().copied());
            self.steps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), step);
            let result = self.invoke(method, input, &tabs).await;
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
    async fn browser_calls_keep_the_plan_gate_and_reject_extra_native_arguments()
    -> anyhow::Result<()> {
        let call = test_support::tool_call("run", json!({})).await?;
        let peer = ProfileConnection::new();
        call.state
            .browser
            .set_session_for_testing(current_session(peer.clone()))
            .await;
        let service = ClawMcpService::new(call.state);
        let started = service
            .ensure_session_started(SessionId::new("desktop"))
            .await?;
        let host = RunHost::new(&service, &started, CancellationToken::new());
        let operation = || OperationId::new(RunId::new(), 1);
        service.state.ultrafast.set(false);
        let refusal = host
            .call("neo.listProfiles", Value::Null, vec![], operation())
            .await;
        assert!(refusal.is_err_and(|message| message.contains("plan_feature_unavailable")));
        service.state.ultrafast.set(true);
        let reply = host
            .call("neo.listProfiles", Value::Null, vec![], operation())
            .await
            .map_err(anyhow::Error::msg)?;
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
            let error = host.call(name, input, tabs, operation()).await;
            assert!(
                error.is_err_and(|message| message.starts_with("Invalid arguments")),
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
        let service = ClawMcpService::new(call.state);
        let started = service
            .ensure_session_started(SessionId::new("own-session"))
            .await?;
        let run = || RunHost::new(&service, &started, CancellationToken::new());
        let first = run();
        started.session.mark_pursue_handed_back();
        first.task_created();
        assert!(!started.session.pursue_handed_back());
        let operation = || OperationId::new(RunId::new(), 1);
        let input = json!({"reason":"sign in", "session":"other-session"});
        tokio::time::pause();
        let before = tokio::time::Instant::now();
        let reply = first
            .call("neo.requestHelp", input, vec![TabId(104)], operation())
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
            ("neo.requestHelp", vec![TabId(104)]),
            ("neo.awaitHelp", vec![]),
        ] {
            assert_eq!(
                second.call(name, Value::Null, page, operation()).await,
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
            .call("neo.awaitHelp", Value::Null, vec![], operation())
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
