//! Discovery and admission for the SDK run tool. Session admission and completion stay in the host.

mod after_run;
mod before_run;
mod browser;
mod connectors;
mod coverage;
mod dialect;
mod events;
mod host;
mod journal;
mod ledger;
mod prompt;
pub(super) use prompt::for_host as instructions;
pub(super) mod run;
mod saved;
#[cfg(test)]
pub(super) mod surface;

use super::{
    ClawMcpService, HostGates, TOOL_LIST_WATCH_LIVENESS, session_handle, tab_grouping,
    with_agent_name_arg,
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
use tokio::sync::watch;

pub(super) fn listed_tools(host: &ClawMcpService, declare_agent_name: bool) -> Vec<Tool> {
    let mut tool = run_tool(host);
    if declare_agent_name {
        tool = with_agent_name_arg(tool);
    }
    vec![tab_grouping::tool(tool, host.tab_grouping())]
}

pub(super) fn get_tool(host: &ClawMcpService, name: &str) -> Option<Tool> {
    (name == "run").then(|| tab_grouping::tool(run_tool(host), host.tab_grouping()))
}

fn run_tool(host: &ClawMcpService) -> Tool {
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
    session_handle::offer(run)
}

/// Cached callers must learn the replacement before resolving any session or task.
pub(super) fn refusal(request: &CallToolRequestParams) -> Option<CallToolResult> {
    if request.name == "run" {
        return None;
    }
    let hint = coverage::refusal(&request.name, request.arguments.as_ref());
    Some(CallToolResult::error(vec![ContentBlock::text(hint)]))
}

pub(super) fn watch_run(state: &AppState, peer: Peer<RoleServer>) {
    let mut definition = RunDefinition::watch(state);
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

/// Advertise definition changes on every MCP transport. Readiness changes alone need no notice.
pub(super) struct RunDefinition {
    engine: NeoEngine,
    state: watch::Receiver<EngineState>,
    tool: RunTool,
    help: watch::Receiver<HumanHelp>,
    connectors: watch::Receiver<bool>,
    connectors_on: bool,
}

impl RunDefinition {
    pub(super) fn watch(state: &AppState) -> Self {
        let connectors = state.connectors.watch_configured();
        let connectors_on = *connectors.borrow();
        Self {
            engine: state.neo.clone(),
            state: state.neo.watch(),
            tool: state.neo.tool_snapshot(),
            help: state.agent_settings.watch_human_help(),
            connectors,
            connectors_on,
        }
    }

    pub(super) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        loop {
            tokio::select! {
                changed = self.help.changed() => return changed,
                changed = self.connectors.changed() => {
                    changed?;
                    let current = *self.connectors.borrow();
                    if current != self.connectors_on {
                        self.connectors_on = current;
                        return Ok(());
                    }
                    continue;
                }
                changed = self.state.changed() => changed?,
            }
            let current = self.engine.tool_snapshot();
            if current.description != self.tool.description
                || current.input_schema != self.tool.input_schema
            {
                self.tool = current;
                return Ok(());
            }
        }
    }
}
