//! Check that desktop guidance never suggests a retired MCP tool.

use super::coverage;

pub(in crate::api::mcp::service) fn removed_tools() -> impl Iterator<Item = &'static str> {
    coverage::tools()
        .filter(|name| *name != "run")
        .chain(["setViewport"])
}

/// One matcher for host-authored desktop prose. Ordinary English and SDK method
/// names remain valid; only references to the retired MCP tools are forbidden.
pub(in crate::api::mcp::service) fn removed_tool_reference(text: &str) -> Option<&'static str> {
    for name in removed_tools() {
        if name.contains('_') || name == "setViewport" {
            if text.contains(name) {
                return Some(name);
            }
        } else if text.contains(&format!("`{name}`"))
            || text
                .match_indices(&format!("{name} action="))
                .any(|(index, _)| {
                    index == 0
                        || text[..index]
                            .chars()
                            .next_back()
                            .is_none_or(|ch| !ch.is_alphanumeric() && ch != '_')
                })
        {
            return Some(name);
        }
    }
    ["snapshot and act", "from tabs or navigate", "tabs action="]
        .into_iter()
        .find(|phrase| text.contains(phrase))
}

#[test]
fn wording_matcher_distinguishes_tool_references_from_ordinary_words() {
    for name in removed_tools() {
        assert!(
            removed_tool_reference(&format!("Use `{name}` here")).is_some(),
            "{name}"
        );
        assert!(
            removed_tool_reference(&format!("Use {name} action=list")).is_some(),
            "{name}"
        );
        if name.contains('_') || name == "setViewport" {
            assert!(
                removed_tool_reference(&format!("Use {name} here")).is_some(),
                "{name}"
            );
        } else {
            assert_eq!(
                removed_tool_reference(&format!("You can {name} the page")),
                None,
                "{name}"
            );
        }
    }
    for phrase in ["snapshot and act", "from tabs or navigate", "tabs action="] {
        assert!(removed_tool_reference(phrase).is_some());
    }
    assert_eq!(
        removed_tool_reference("Use page.screenshot() and page.ariaSnapshot() to inspect tabs."),
        None
    );
}
