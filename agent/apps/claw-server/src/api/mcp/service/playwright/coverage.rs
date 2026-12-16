//! The desktop migration table is shared with the live contract suite. The host
//! returns the same example the suite runs, before resolving a cached caller's session.

use rmcp::model::JsonObject;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

static LEDGER: LazyLock<BTreeMap<String, Vec<Row>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../../../../resources/skills/browserclaw/run-coverage.json"
    ))
    .unwrap_or_else(|error| panic!("invalid embedded run coverage ledger: {error}"))
});

#[derive(Deserialize)]
struct Row {
    action: String,
    #[serde(flatten)]
    replacement: Replacement,
}

/// Reachable statuses all give the tested example. Dropped and temporarily
/// disabled actions give a reason. Only planned actions name a future method.
#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
enum Replacement {
    #[serde(rename = "playwright", alias = "built-in", alias = "host-method")]
    Reachable {
        example: String,
        method: String,
        #[cfg(test)]
        snippet: String,
    },
    Planned {
        method: String,
    },
    #[serde(alias = "off-for-now")]
    Dropped {
        reason: String,
    },
}

#[cfg(test)]
pub(super) fn tools() -> impl Iterator<Item = &'static str> {
    LEDGER.keys().map(String::as_str)
}

// Old schemas use several discriminators. A stale client may omit them or send
// malformed arguments, so each tool's first row doubles as its general hint.
fn action<'a>(name: &str, args: &'a JsonObject) -> Option<&'a str> {
    let field = match name {
        "act" => "kind",
        "wait" => "for",
        "snapshot" => "mode",
        "read" if args.contains_key("page") && !args.contains_key("format") => {
            return Some("markdown");
        }
        "read" => "format",
        "grep" => "over",
        "read_output" => "encoding",
        "screenshot" if args.get("annotate") == Some(&Value::Bool(true)) => {
            return Some("annotate");
        }
        "tab_groups"
            if args.get("action")?.as_str()? == "create" && args.contains_key("groupId") =>
        {
            return Some("add");
        }
        _ => "action",
    };
    args.get(field)?.as_str()
}

pub(super) fn refusal(name: &str, args: Option<&JsonObject>) -> String {
    let Some(rows) = LEDGER.get(name) else {
        return "Unknown desktop tool. Use run with Playwright.".into();
    };
    let requested = args.and_then(|args| action(name, args));
    let row = rows
        .iter()
        .find(|row| Some(row.action.as_str()) == requested)
        .unwrap_or(&rows[0]);
    match &row.replacement {
        Replacement::Reachable { example, .. } => {
            let mut hint = format!("Use run: `{example}`");
            if requested.is_none() {
                for other in rows.iter().skip(1) {
                    if let Replacement::Reachable { method, .. } = &other.replacement
                        && method.starts_with("neo.")
                    {
                        hint.push_str(&format!(" or `{method}(...)`"));
                    }
                }
            }
            for row in rows {
                if let Replacement::Dropped { reason } = &row.replacement {
                    hint.push(' ');
                    hint.push_str(reason);
                }
            }
            hint
        }
        Replacement::Planned { method } => {
            format!("{method} is planned for run and is not available yet.")
        }
        Replacement::Dropped { reason } => reason.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn retired_host_tools_point_to_their_registered_methods() {
        for method in crate::services::neo::methods::METHODS {
            let hint = refusal(method.tool, None);
            assert!(hint.contains(&format!("{}(", method.name)), "{hint}");
        }
    }

    #[test]
    fn read_defaults_to_markdown_only_when_given_a_page() {
        let mut args = JsonObject::new();
        let general = refusal("read", Some(&args));
        assert!(general.contains("locator.innerText()"));
        args.insert("page".into(), Value::from(7));
        let default = refusal("read", Some(&args));
        args.insert("format".into(), Value::from("markdown"));
        assert_eq!(default, refusal("read", Some(&args)));
        assert!(default.contains("Markdown"));
        assert_ne!(default, general);
    }

    #[test]
    fn covers_the_frozen_desktop_catalog() -> anyhow::Result<()> {
        let frozen: BTreeMap<String, Vec<String>> = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/desktop-actions.json"
        ))?;
        assert_eq!(frozen.len(), 30);
        assert_eq!(
            tools().collect::<Vec<_>>(),
            frozen.keys().collect::<Vec<_>>()
        );
        for (tool, actions) in frozen {
            let rows = &LEDGER[&tool];
            let mut seen = BTreeSet::new();
            for row in rows {
                assert!(seen.insert(&row.action), "duplicate {tool}.{}", row.action);
                match &row.replacement {
                    Replacement::Reachable {
                        example,
                        method,
                        snippet,
                    } => {
                        assert!(
                            !method.is_empty() && example.contains(method),
                            "{tool}: {example}"
                        );
                        assert!(
                            !example.contains('\n') && !snippet.trim().is_empty(),
                            "{tool}"
                        );
                    }
                    Replacement::Planned { method } => {
                        assert!(method.starts_with("neo.") && method.len() > 4, "{tool}")
                    }
                    Replacement::Dropped { reason } => {
                        assert!(!reason.trim().is_empty(), "{tool}");
                        assert!(refusal(&tool, None).contains(reason), "{tool}: {reason}");
                    }
                }
            }
            for action in actions {
                assert!(seen.contains(&action), "missing {tool}.{action}");
            }
        }
        Ok(())
    }
}
