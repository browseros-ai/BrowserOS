//! The SDK tool family for one MCP connection. Session admission and completion stay in the host.

mod after_run;
mod before_run;
mod browser;
mod coverage;
mod dialect;
mod events;
mod host;
mod journal;
mod ledger;
mod prompt;
pub(super) mod run;
mod saved;
#[cfg(test)]
pub(super) mod surface;

use super::{
    AGENT_NAME_ARG, AGENT_NAME_ARG_DESCRIPTION, AGENT_NAME_TASK_SENTENCE, ClawMcpService,
    HostGates, TOOL_LIST_WATCH_LIVENESS, session_handle, tab_grouping,
};
use crate::services::{agent_settings::HumanHelp, neo::methods::METHODS};
use crate::{
    AppState,
    services::neo::{EngineState, NeoEngine, RunTool},
};
use rmcp::{
    model::{CallToolRequestParams, CallToolResult, ContentBlock, Tool},
    service::{Peer, RoleServer},
};
use serde_json::json;
use std::{future::pending, sync::Arc};
use tokio::sync::watch;

const SESSION_DESCRIPTION: &str = "Opaque logical task handle. When a client has no transport session, the server returns it in every result. Pass it as session on later calls to keep the same SDK task. Find its pages with context.pages() and page.taskId. Omit it on the first call or to start a separate task after Stop; a stopped handle stays stopped.";
const AGENT_NAME_TASK_SENTENCE_PLAYWRIGHT: &str =
    "Name your task with neo.createTask(name) in run.";

pub(super) struct Playwright;

impl Playwright {
    pub(super) fn for_state(state: &AppState) -> Option<Self> {
        state.config.serves_playwright_run().then_some(Self)
    }

    /// Discovery can wait briefly for the definition while initialize stays independent of startup.
    pub(super) async fn ready(&self, state: &AppState) {
        let _ = state.neo.tool().await;
    }

    pub(super) fn listed_tools(
        &self,
        host: &ClawMcpService,
        declare_agent_name: bool,
    ) -> Vec<Tool> {
        let mut tool = self.run_tool(host);
        if declare_agent_name {
            let description = AGENT_NAME_ARG_DESCRIPTION.replace(
                AGENT_NAME_TASK_SENTENCE,
                AGENT_NAME_TASK_SENTENCE_PLAYWRIGHT,
            );
            Arc::make_mut(&mut tool.input_schema)["properties"][AGENT_NAME_ARG] =
                json!({ "type": "string", "description": description });
        }
        vec![tab_grouping::tool(tool, host.tab_grouping())]
    }

    pub(super) fn get_tool(&self, host: &ClawMcpService, name: &str) -> Option<Tool> {
        (name == "run").then(|| tab_grouping::tool(self.run_tool(host), host.tab_grouping()))
    }

    fn run_tool(&self, host: &ClawMcpService) -> Tool {
        let mut snapshot = host.state.neo.tool_snapshot();
        let gates = HostGates::read(&host.state);
        for method in METHODS
            .iter()
            .filter(|method| method.gate.is_none_or(|gate| gates.enabled(gate)))
        {
            snapshot.description.push_str("\n- ");
            snapshot.description.push_str(method.name);
            snapshot.description.push_str(method.description);
        }
        let run = Tool::new("run", snapshot.description, snapshot.input_schema);
        session_handle::offer_described(run, SESSION_DESCRIPTION)
    }

    /// Cached callers must learn the replacement before resolving any session or task.
    pub(super) fn refusal(&self, request: &CallToolRequestParams) -> Option<CallToolResult> {
        if request.name == "run" {
            return None;
        }
        let hint = coverage::refusal(&request.name, request.arguments.as_ref());
        Some(CallToolResult::error(vec![ContentBlock::text(hint)]))
    }

    pub(super) fn watch_run(&self, state: &AppState, peer: Peer<RoleServer>) {
        let mut definition = RunDefinition::watch(Some(self), state);
        tokio::spawn(async move {
            let mut liveness = tokio::time::interval(TOOL_LIST_WATCH_LIVENESS);
            liveness.tick().await;
            loop {
                tokio::select! {
                    changed = definition.changed() => {
                        if changed.is_err()
                            || peer.is_transport_closed()
                            || peer.notify_tool_list_changed().await.is_err()
                        {
                            return;
                        }
                    }
                    _ = liveness.tick() => {
                        if peer.is_transport_closed() {
                            return;
                        }
                    }
                }
            }
        });
    }
}

/// Advertise definition changes on both MCP transports. Readiness changes alone need no notice.
pub(super) struct RunDefinition(Option<WatchedDefinition>);

struct WatchedDefinition {
    engine: NeoEngine,
    state: watch::Receiver<EngineState>,
    tool: RunTool,
    help: watch::Receiver<HumanHelp>,
}

impl RunDefinition {
    pub(super) fn watch(playwright: Option<&Playwright>, state: &AppState) -> Self {
        Self(playwright.map(|_| WatchedDefinition {
            engine: state.neo.clone(),
            state: state.neo.watch(),
            tool: state.neo.tool_snapshot(),
            help: state.agent_settings.watch_human_help(),
        }))
    }

    pub(super) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        let Some(watched) = &mut self.0 else {
            // Catalog subscriptions can wait for ultrafast without subscribing to the engine.
            return pending().await;
        };
        loop {
            tokio::select! {
                changed = watched.help.changed() => return changed,
                changed = watched.state.changed() => changed?,
            }
            let current = watched.engine.tool_snapshot();
            if current.description != watched.tool.description
                || current.input_schema != watched.tool.input_schema
            {
                watched.tool = current;
                return Ok(());
            }
        }
    }
}
