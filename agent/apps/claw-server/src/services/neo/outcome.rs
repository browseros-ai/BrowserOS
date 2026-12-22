//! Read task touches even on failed calls, leaving the SDK's MCP metadata intact.

use rmcp::model::CallToolResult;
use serde::Deserialize;

use super::{Effects, EngineUnavailable, RunOutcome, RunStatus, TaskKey, TaskTouch, TaskTouchKind};

const RUN_META: &str = "com.browseros.neo/run";

#[derive(Deserialize)]
struct RunMeta {
    id: String,
    status: RunStatus,
    effects: Effects,
    tasks: Vec<TouchedTask>,
}

#[derive(Deserialize)]
struct TouchedTask {
    id: TaskKey,
    name: Option<String>,
    kind: TaskTouchKind,
    tabs: Vec<TouchedTab>,
}

#[derive(Deserialize)]
struct TouchedTab {
    #[serde(rename = "tabId")]
    tab_id: i64,
}

pub(super) fn outcome(reply: CallToolResult) -> Result<RunOutcome, EngineUnavailable> {
    let meta = reply
        .meta
        .as_ref()
        .and_then(|meta| meta.0.get(RUN_META))
        .ok_or_else(|| EngineUnavailable::new("the Playwright reply has no run metadata"))?;
    let meta: RunMeta = RunMeta::deserialize(meta).map_err(|error| {
        EngineUnavailable::new(format!("invalid Playwright run metadata: {error}"))
    })?;
    Ok(RunOutcome {
        pictures: None,
        page_states: std::sync::Arc::default(),
        reply,
        run_id: meta.id,
        status: meta.status,
        effects: meta.effects,
        tasks: meta
            .tasks
            .into_iter()
            .map(|task| TaskTouch {
                id: task.id,
                name: task.name,
                kind: task.kind,
                tabs: task.tabs.into_iter().map(|tab| tab.tab_id).collect(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn run_reply_preserves_value_and_failed_task_touches() -> Result<(), Box<dyn std::error::Error>>
    {
        let value = json!({
            "content": [{"type":"text","text":"failed"}],
            "structuredContent": {"error":{"message":"failed"}},
            "isError": true,
            "_meta": { RUN_META: {
                "id":"run-one", "status":"error", "effects":"unknown", "unknown":[],
                "tasks":[{"id":"task-one", "name":"work", "kind":"created", "tabs":[{"tabId":8,"url":"https://example.test"}]}]
            }}
        });
        let outcome = outcome(serde_json::from_value(value.clone())?)?;
        assert_eq!(outcome.run_id, "run-one");
        assert_eq!(outcome.status, RunStatus::Error);
        assert_eq!(outcome.effects, Effects::Unknown);
        assert_eq!(outcome.tasks[0].tabs, vec![8]);
        assert_eq!(serde_json::to_value(outcome.reply)?, value);
        Ok(())
    }
}
