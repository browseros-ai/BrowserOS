//! Keep the run description and the page ownership note consistent with
//! the server's tab grouping policy.

use crate::{api::mcp::effects::page_ownership_notice, config::TabGrouping};
use rmcp::model::Tool;
use serde_json::Value;
use std::{borrow::Cow, sync::Arc};

/// Each promise of a server-made group, and what an agent reads instead under explicit
/// grouping.
pub(super) const EXPLICIT_REWRITES: [(&str, &str); 2] = [
    // neo.describeTask documents the desktop label alongside its privacy rules.
    (
        "Tabs are grouped as <client>/<name>; the label",
        "The label",
    ),
    (
        page_ownership_notice::RECLAIM_ADVICE,
        "If that was you, carry on in it.",
    ),
];

/// `text` as an agent should read it under `grouping`.
pub(super) fn text(text: &str, grouping: TabGrouping) -> Cow<'_, str> {
    let mut text = Cow::Borrowed(text);
    if grouping.is_automatic() {
        return text;
    }
    for (promise, explicit) in EXPLICIT_REWRITES {
        if text.contains(promise) {
            text = Cow::Owned(text.replace(promise, explicit));
        }
    }
    text
}

/// A listed tool as an agent should read it under `grouping`: its description and the
/// description of each argument. Names and schemas are untouched, because clients validate
/// their calls against them.
pub(super) fn tool(mut tool: Tool, grouping: TabGrouping) -> Tool {
    if grouping.is_automatic() {
        return tool;
    }
    if let Some(description) = &tool.description
        && let Cow::Owned(rewritten) = text(description, grouping)
    {
        tool.description = Some(rewritten.into());
    }
    let mut schema = tool.input_schema.as_ref().clone();
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        for property in properties.values_mut() {
            if let Some(Value::String(description)) = property.get_mut("description")
                && let Cow::Owned(rewritten) = text(description, grouping)
            {
                *description = rewritten;
            }
        }
    }
    tool.input_schema = Arc::new(schema);
    tool
}
