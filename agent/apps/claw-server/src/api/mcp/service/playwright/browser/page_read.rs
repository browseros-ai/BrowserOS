//! Page reads share the SDK's browser view and page session. In particular, a console
//! harvest must see the same Runtime lease as a script's live console listener.

use std::num::NonZeroUsize;

use browseros_core::{
    ConsoleEntry, PageJs, TabId,
    content_markdown::{ContentMarkdownOptions, build_content_markdown_expression},
};
use neo_server::hosted::{HostError, HostOperation};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{BrowserAction, Method, answer_error, decode, decode_no_args};

// A control character can take six bytes in JSON. Even that worst case leaves
// room for the surrounding object under run's 256 KiB result limit.
const MAX_CODE_POINTS: usize = 40 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Markdown {
    selector: Option<String>,
    viewport_only: Option<bool>,
    include_links: Option<bool>,
    include_images: Option<bool>,
    #[serde(default)]
    offset: usize,
    limit: Option<NonZeroUsize>,
}

fn chunk(text: &str, offset: usize, limit: Option<NonZeroUsize>) -> Value {
    let limit = limit
        .map_or(MAX_CODE_POINTS, NonZeroUsize::get)
        .min(MAX_CODE_POINTS);
    let mut remaining = text.chars().skip(offset);
    let markdown: String = remaining.by_ref().take(limit).collect();
    let truncated = remaining.next().is_some();
    let mut result = json!({ "markdown": markdown, "truncated": truncated });
    if truncated {
        result["nextOffset"] = json!(offset + limit);
    }
    result
}

pub(super) async fn invoke(
    method: &Method,
    action: BrowserAction,
    input: Value,
    tabs: &[TabId],
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let [tab] = tabs else {
        return Err(HostError::invalid("Expected one Page".into()));
    };
    let options = match action {
        BrowserAction::ReadMarkdown => Some(decode::<Markdown>(input).map_err(HostError::invalid)?),
        BrowserAction::ConsoleHistory => {
            decode_no_args(input).map_err(HostError::invalid)?;
            None
        }
        _ => return Err("Expected a page read".into()),
    };
    // The SDK supplies a native tab id. Resolve it within this run's profile
    // and window, never through the catalog's separate page number space.
    let reservation = operation.reserve(&[])?;
    let view = reservation.view();
    let failed = |error| answer_error(method.name, error);
    let id = view
        .resolve_tab_ids(tabs)
        .await
        .map_err(failed)?
        .remove(tab)
        .ok_or("Page is no longer available")?;
    let signals = view.signals();
    if options.is_some() && signals.pending_dialog(&id).is_some() {
        return Err("Resolve the open dialog before reading the page.".into());
    }
    let page = view.page_session(id.clone()).await.map_err(failed)?;
    // For reads this only rechecks ownership and takeover. A hand-off during
    // attachment or during the read must not return the page's contents.
    reservation.mark_sent()?;
    let result = if let Some(options) = options {
        let expression = build_content_markdown_expression(&ContentMarkdownOptions {
            selector: options.selector,
            viewport_only: options.viewport_only,
            include_links: options.include_links,
            include_images: options.include_images,
        });
        let text: String = PageJs::isolated(&page.session)
            .eval(&expression)
            .await
            .map_err(failed)?;
        chunk(&text, options.offset, options.limit)
    } else {
        signals
            .harvest_console(&id, &page.session)
            .await
            .map_err(failed)?;
        let entries = signals.console_entries(&id);
        json!(entries.iter().map(ConsoleEntry::line).collect::<Vec<_>>())
    };
    reservation.mark_sent()?;
    Ok(result)
}
