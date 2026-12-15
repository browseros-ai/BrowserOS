//! Turns a bare `Unknown page` into a typed restart error when the page predates
//! this server boot.
//!
//! A watchdog/system restart of Neo's server used to leave clients holding page ids
//! from the previous boot with only `Unknown page 1375` to show for them: nothing
//! said the server restarted, nothing named the tab group that would reattach the
//! page, and a genuinely closed tab looked identical. The persisted tab-group pages
//! in `target-bindings.json` (see `TargetBindings::restarted_message`) distinguish
//! the two: a page recorded by an earlier boot gets the `server_restarted` message
//! (when the server restarted, its group, its last url, and the exact
//! `tabs action="new" groupId=...` reattach), while a page recorded in this boot —
//! or no restart at all — keeps the plain `Unknown page`.
//!
//! Like the ownership notice this is a label, never a permission: it only rewrites
//! the text of an error the call already produced, and only when the persisted
//! state positively identifies a pre-restart page.

use crate::api::mcp::dispatch::{ToolEffect, ToolEffectContext, extract_page_id};
use browseros_mcp::ToolResult;
use futures_util::future::BoxFuture;
use rmcp::model::ContentBlock;

/// Rewrites the first `Unknown page` text block of an error result, when the page
/// is known to predate this boot. Returns `None` (result untouched) otherwise.
pub fn apply(context: ToolEffectContext<'_>) -> BoxFuture<'_, anyhow::Result<Option<ToolResult>>> {
    Box::pin(async move {
        if !context.result.is_error {
            return Ok(None);
        }
        let Some((index, text)) =
            context
                .result
                .content
                .iter()
                .enumerate()
                .find_map(|(index, block)| match block {
                    ContentBlock::Text(text) if text.text.contains("Unknown page") => {
                        Some((index, text.text.clone()))
                    }
                    _ => None,
                })
        else {
            return Ok(None);
        };
        let Some(page_id) = extract_page_id(context.call).or_else(|| unknown_page_id(&text)) else {
            return Ok(None);
        };
        let Some(message) = context.call.state.targets.restarted_message(page_id).await else {
            return Ok(None);
        };
        let mut replacement = context.result.clone();
        if let Some(ContentBlock::Text(text)) = replacement.content.get_mut(index) {
            text.text = message;
        }
        Ok(Some(replacement))
    })
}

const _: ToolEffect = apply;

/// The page id in a core `Unknown page {id}` message, when the call itself carries
/// none (e.g. a `run` script naming a page from before a restart).
fn unknown_page_id(text: &str) -> Option<u32> {
    let rest = text.split("Unknown page").nth(1)?;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::unknown_page_id;

    #[test]
    fn parses_core_unknown_page_messages() {
        assert_eq!(
            unknown_page_id("Unknown page 1375. List pages to see what is open."),
            Some(1375)
        );
        assert_eq!(unknown_page_id("Unknown page 42."), Some(42));
        assert_eq!(unknown_page_id("some other failure"), None);
        assert_eq!(unknown_page_id("Unknown page."), None);
    }
}
