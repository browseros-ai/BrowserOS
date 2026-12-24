//! Shared by build.rs and the desktop hint loader. Changing either embedded
//! file recompiles the build script, so a missing answer fails the build.

use anyhow::ensure;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const SOURCE: &str =
    include_str!("../../../../../../../resources/skills/browserclaw/run-coverage.json");
const INVENTORY: &str = include_str!("../../../../../tests/fixtures/desktop-actions.json");

pub(super) type Ledger = BTreeMap<String, Vec<Row>>;

#[derive(Deserialize)]
pub(super) struct Row {
    pub action: String,
    pub method: String,
    pub example: String,
    snippet: String,
    #[serde(flatten)]
    pub replacement: Replacement,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub(super) enum Replacement {
    #[serde(rename = "playwright", alias = "built-in", alias = "host-method")]
    Reachable,
    Policy {
        reason: String,
    },
}

pub(super) fn embedded() -> Ledger {
    load(SOURCE).unwrap_or_else(|error| panic!("invalid embedded run coverage ledger: {error}"))
}

fn load(source: &str) -> anyhow::Result<Ledger> {
    let ledger: Ledger = serde_json::from_str(source)?;
    let frozen: BTreeMap<String, Vec<String>> = serde_json::from_str(INVENTORY)?;
    let mut snippets = BTreeSet::new();
    for (tool, rows) in &ledger {
        ensure!(frozen.contains_key(tool), "unknown legacy tool {tool}");
        let mut seen = BTreeSet::new();
        for row in rows {
            let action = &row.action;
            ensure!(seen.insert(action), "duplicate {tool}.{action}");
            ensure!(
                !row.method.trim().is_empty()
                    && row.example.contains(&row.method)
                    && !row.example.contains(['\n', '\r']),
                "invalid example for {tool}.{action}"
            );
            ensure!(
                !row.snippet.trim().is_empty() && snippets.insert(&row.snippet),
                "missing or duplicate snippet for {tool}.{action}"
            );
            if let Replacement::Policy { reason } = &row.replacement {
                ensure!(
                    !reason.trim().is_empty(),
                    "missing reason for {tool}.{action}"
                );
            }
        }
    }
    // The original catalog's run.run also needs a migration example. Focus
    // was never a catalog action, but cached clients still ask for it.
    for (tool, actions) in frozen {
        for action in actions {
            ensure!(
                ledger
                    .get(&tool)
                    .is_some_and(|rows| rows.iter().any(|row| row.action == action)),
                "missing {tool}.{action}"
            );
        }
    }
    ensure!(
        ledger["tabs"]
            .iter()
            .any(|row| row.action == "focus"
                && matches!(row.replacement, Replacement::Policy { .. })),
        "missing policy for tabs.focus"
    );
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn desktop_inventory_stays_frozen() -> anyhow::Result<()> {
        let frozen: BTreeMap<String, Vec<String>> = serde_json::from_str(INVENTORY)?;
        assert_eq!(frozen.len(), 30);
        assert_eq!(frozen.values().map(Vec::len).sum::<usize>(), 79);
        Ok(())
    }

    #[test]
    fn rejects_unanswered_statuses_even_with_an_example() -> anyhow::Result<()> {
        let mut source: Value = serde_json::from_str(SOURCE)?;
        for status in ["dropped", "off-for-now"] {
            source["read"][0]["status"] = json!(status);
            source["read"][0]["reason"] = json!("Unavailable");
            let Err(error) = load(&source.to_string()) else {
                panic!("accepted {status}");
            };
            assert!(error.to_string().contains(status), "{error}");
        }
        Ok(())
    }

    #[test]
    fn a_policy_needs_a_reason_and_a_runnable_alternative() -> anyhow::Result<()> {
        for field in ["reason", "example", "method", "snippet"] {
            for value in [None, Some(json!(" "))] {
                let mut source: Value = serde_json::from_str(SOURCE)?;
                let focus = source["tabs"]
                    .as_array_mut()
                    .and_then(|rows| rows.iter_mut().find(|row| row["action"] == "focus"))
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| anyhow::anyhow!("missing tabs.focus"))?;
                if let Some(value) = value {
                    focus.insert(field.into(), value);
                } else {
                    focus.remove(field);
                }
                assert!(
                    load(&source.to_string()).is_err(),
                    "accepted invalid {field}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn missing_rows_identify_the_action() -> anyhow::Result<()> {
        for (tool, action) in [("read", "markdown"), ("run", "run"), ("tabs", "focus")] {
            let mut source: Value = serde_json::from_str(SOURCE)?;
            source[tool]
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("missing {tool}"))?
                .retain(|row| row["action"] != action);
            let Err(error) = load(&source.to_string()) else {
                panic!("accepted missing {tool}.{action}");
            };
            assert!(
                error.to_string().contains(&format!("{tool}.{action}")),
                "{error}"
            );
        }
        Ok(())
    }
}
