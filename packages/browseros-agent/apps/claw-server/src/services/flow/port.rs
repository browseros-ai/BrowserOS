//! Moving a skill's catalog flow to the Playwright run as it gets used. The old flow keeps
//! running; a finished run's reply asks the agent for the Playwright version now and then, and
//! that version replaces the old flow only once it verifies, with the old one kept as a backup.

use super::store::{Effects, FlowDoc};
use crate::db::entities::skill_flows;
use serde_json::{Map, Value, json};

/// Past this many failed ports, a flow is only ported when the site changes under it.
pub const MAX_FAILED_PORTS: i64 = 3;
/// A flow is offered a port at most once per this many of its runs...
pub const OFFER_EVERY_RUNS: usize = 5;
/// ...and at most once per this long.
pub const OFFER_EVERY_MS: i64 = 24 * 60 * 60 * 1000;
/// A ported flow paused within this many runs gives way to the old flow again.
pub const ROLLBACK_WITHIN_RUNS: usize = 5;

/// Whether a finished run of a catalog flow should offer the agent a port now.
#[must_use]
pub fn port_due(row: &skill_flows::Model, runs_since_offer: usize, now: i64) -> bool {
    if row.port_attempts >= MAX_FAILED_PORTS {
        return false;
    }
    match row.port_offered_at {
        None => true,
        Some(offered) => runs_since_offer >= OFFER_EVERY_RUNS && now - offered >= OFFER_EVERY_MS,
    }
}

/// What the agent needs to write the Playwright version without redoing the task: the old
/// steps, the flow's contract, its examples and how it has fared.
#[must_use]
pub fn port_brief(name: &str, doc: &FlowDoc, row: &skill_flows::Model) -> Value {
    let sources: Map<String, Value> = doc
        .steps
        .iter()
        .map(|step| (step.n.to_string(), json!(step.src)))
        .collect();
    let examples: Vec<Value> = doc
        .meta
        .examples
        .iter()
        .map(|example| json!({ "input": example.input, "source": example.source, "expect": example.expect }))
        .collect();
    json!({
        "why": "This skill's flow is written for the old run. Move it to the Playwright run so it keeps running fast.",
        "instructions": format!(
            "Tell the user the result above first and never redo the task. Look at the pages with read-only run scripts if you need to, then call save_skill with name {name} and a whole flow written against context and locators (flow, inputs, output, effects and examples). The old flow keeps running until the new one verifies, so nothing is lost if it does not."
        ),
        "oldSteps": sources,
        "inputs": doc.meta.inputs,
        "output": doc.meta.output,
        "effects": doc.meta.effects.as_str(),
        "commitStep": doc.commit_step().filter(|_| doc.meta.effects == Effects::Write),
        "examples": examples,
        "history": {
            "flowVersion": doc.meta.flow_version,
            "verifiedAt": row.verified_at,
            "p50Ms": row.p50_ms,
            "repairedAt": row.repaired_at,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::flow::{
        FlowStatus, new_row,
        store::{Engine, Example, FlowMeta, FlowStep},
    };

    #[test]
    fn a_port_is_offered_now_and_then_and_never_after_three_failures() {
        let now = 10 * OFFER_EVERY_MS;
        let mut row = new_row("neo-x", FlowStatus::Verified);
        assert!(port_due(&row, 0, now), "never offered");
        row.port_offered_at = Some(now - OFFER_EVERY_MS);
        assert!(port_due(&row, OFFER_EVERY_RUNS, now));
        assert!(!port_due(&row, OFFER_EVERY_RUNS - 1, now), "too few runs");
        row.port_offered_at = Some(now - OFFER_EVERY_MS + 1);
        assert!(!port_due(&row, 20, now), "within a day");
        row.port_offered_at = None;
        row.port_attempts = MAX_FAILED_PORTS;
        assert!(!port_due(&row, 20, now), "three failed ports");
    }

    #[test]
    fn the_brief_carries_the_old_flow_and_its_history() {
        let doc = FlowDoc {
            meta: FlowMeta {
                name: "neo-shop-add".to_string(),
                flow_version: 4,
                engine: Engine::Catalog,
                effects: Effects::Write,
                hosts: vec![],
                inputs: [("query".to_string(), "string".to_string())].into(),
                output: Default::default(),
                examples: vec![Example {
                    input: json!({ "query": "soap" })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    source: "original".to_string(),
                    expect: "done".to_string(),
                }],
                source_session: None,
                prose_hash: None,
            },
            steps: vec![
                FlowStep {
                    n: 1,
                    commit: false,
                    src: "async ({ browser }) => {}".to_string(),
                },
                FlowStep {
                    n: 2,
                    commit: true,
                    src: "async ({ state }) => state.page.click(r)".to_string(),
                },
            ],
        };
        let mut row = new_row("neo-shop-add", FlowStatus::Verified);
        row.p50_ms = Some(900);
        let brief = port_brief("neo-shop-add", &doc, &row);
        assert_eq!(
            brief["oldSteps"]["2"],
            "async ({ state }) => state.page.click(r)"
        );
        assert_eq!(brief["commitStep"], 2);
        assert_eq!(brief["effects"], "write");
        assert_eq!(brief["examples"][0]["input"]["query"], "soap");
        assert_eq!(
            brief["history"],
            json!({ "flowVersion": 4, "verifiedAt": null, "p50Ms": 900, "repairedAt": null })
        );
        assert!(
            brief["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("never redo the task"))
        );
    }
}
