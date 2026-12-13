use crate::{
    constants::{MAX_INLINE_OVERRIDE_BYTES, READ_DEFAULT_MAX_CHARS},
    framework::{
        ToolCtx, ToolExecResult, ToolResult, error_result, parse_args, pending_dialog_result,
        text_result,
    },
    large_page::{check_selector, resolve_cap, resolve_offset, slice_content},
    output_file::write_temp_tool_output_file,
    trust_boundary::wrap_untrusted,
};
use browseros_core::{
    CoreError, PageId, PageJs,
    content_markdown::{ContentMarkdownOptions, build_content_markdown_expression},
};
use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

const DESCRIPTION: &str = "\
Extract page content as markdown (default), plain text, links, or console errors. \
For reading/scraping, not acting. \
Extraction is capped by default (maxChars, default 30000 UTF-8 bytes, max 150000; \
null = uncapped): every result carries contentLength and truncated, plus hasMore/nextFrom \
for paging with from/to byte offsets. A selector that matches nothing is a \
selector_not_found error, never a silent full-page fallback.";

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ReadFormat {
    #[default]
    Markdown,
    Text,
    Links,
    Console,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    page: u32,
    #[serde(default)]
    format: ReadFormat,
    /// Restrict to a CSS subtree.
    selector: Option<String>,
    /// For markdown reads, include only visible viewport content.
    #[serde(rename = "viewportOnly")]
    viewport_only: Option<bool>,
    /// For markdown reads, render links as markdown links.
    #[serde(rename = "includeLinks")]
    include_links: Option<bool>,
    /// For markdown reads, include image references.
    #[serde(rename = "includeImages")]
    include_images: Option<bool>,
    /// Max UTF-8 bytes of extracted content returned inline (default 30000,
    /// max 150000). Absent selects the default; explicit `null` is the
    /// uncapped opt-in. Oversize content is spilled whole (see `path`) with
    /// the slice inline; page further with `from`/`nextFrom`.
    #[serde(rename = "maxChars", default)]
    max_chars: Option<Option<f64>>,
    /// UTF-8 byte offset to start the returned slice at (default 0).
    #[serde(default)]
    from: Option<f64>,
    /// UTF-8 byte offset to end the returned slice at (default: content end,
    /// further clamped to `from + maxChars`). Must be >= `from`.
    #[serde(default)]
    to: Option<f64>,
}

pub fn definition() -> crate::framework::ToolDef {
    super::def::<ReadArgs>(
        "read",
        DESCRIPTION,
        Some(super::read_only_annotations()),
        handler,
    )
}

fn handler<'a>(
    raw: Value,
    ctx: &'a ToolCtx,
    _response: &'a mut crate::response::ToolResponse,
) -> BoxFuture<'a, ToolExecResult<Option<ToolResult>>> {
    Box::pin(async move {
        let args: ReadArgs = parse_args(raw)?;
        let origin = ctx
            .browser
            .refresh_page(PageId(args.page))
            .await?
            .map(|info| info.url)
            .unwrap_or_else(|| "unknown".to_string());
        if matches!(args.format, ReadFormat::Console) {
            let page = ctx.browser.page_session(PageId(args.page)).await?;
            ctx.browser
                .signals()
                .harvest_console(&PageId(args.page), &page.session)
                .await?;
            let entries = ctx.browser.signals().console_entries(&PageId(args.page));
            let text = if entries.is_empty() {
                "(no console errors or warnings)".to_string()
            } else {
                entries
                    .iter()
                    .map(browseros_core::ConsoleEntry::line)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            return Ok(Some(text_result(
                wrap_untrusted(&text, &origin),
                Some(json!({
                    "page": args.page,
                    "format": format_name(&args.format),
                    "count": entries.len(),
                    "contentLength": text.len(),
                    "truncated": false,
                    "hasMore": false,
                    "nextFrom": null
                })),
            )));
        }
        if let Some(result) = pending_dialog_result(ctx, PageId(args.page)) {
            return Ok(Some(result));
        }
        let page = ctx.browser.page_session(PageId(args.page)).await?;
        // Selector enforcement (Issue 5): a requested selector that matches
        // nothing is `selector_not_found`, never a silent full-page fallback.
        // The markdown walker and the text/links roots all degrade to empty
        // or whole-page content on a miss, so existence is probed first. A
        // page-script error here (e.g. invalid selector syntax) falls through
        // to extraction, which reports it loudly on its own path.
        if let Some(selector) = args.selector.as_deref() {
            let probe = format!(
                "document.querySelector({}) !== null",
                serde_json::to_string(selector)?
            );
            match PageJs::isolated(&page.session).eval_value(&probe).await {
                Ok(found) => {
                    // Real pages answer a boolean; anything else (test fakes,
                    // odd engines) is treated as "found" rather than blocking.
                    let found = found
                        .value
                        .as_ref()
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if let Err(message) = check_selector(found, selector) {
                        return Ok(Some(error_result(format!("read: {message}"))));
                    }
                }
                Err(CoreError::PageScript(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let expression = expression_for(&args)?;
        let result = match PageJs::isolated(&page.session)
            .eval_value(&expression)
            .await
        {
            Ok(result) => result,
            Err(CoreError::PageScript(message)) => {
                return Ok(Some(error_result(format!("read: {message}"))));
            }
            Err(error) => return Err(error.into()),
        };
        let text = result
            .value
            .and_then(|value| value.as_str().map(ToString::to_string))
            .or(result.description)
            .unwrap_or_default();
        // Extraction-layer slicing (Issue 5): always carries `truncated` +
        // `contentLength`. In-script callers keep the legacy STRING shape only
        // when no slicing options were passed and nothing was truncated; any
        // truncation (or explicit paging options) returns the structured
        // object with `content`, so truncation can never be silent.
        let max_chars = match resolve_cap(
            args.max_chars,
            "maxChars",
            READ_DEFAULT_MAX_CHARS,
            Some(MAX_INLINE_OVERRIDE_BYTES),
        ) {
            Ok(cap) => cap,
            Err(message) => return Ok(Some(error_result(format!("read: {message}")))),
        };
        let from = match resolve_offset(args.from, "from") {
            Ok(offset) => offset,
            Err(message) => return Ok(Some(error_result(format!("read: {message}")))),
        };
        let to = match resolve_offset(args.to, "to") {
            Ok(offset) => offset,
            Err(message) => return Ok(Some(error_result(format!("read: {message}")))),
        };
        let sliced = match slice_content(&text, max_chars, from, to) {
            Ok(sliced) => sliced,
            Err(message) => return Ok(Some(error_result(format!("read: {message}")))),
        };
        let opts_passed = args.max_chars.is_some() || from.is_some() || to.is_some();
        let selector_applied = args.selector.is_some();
        let base = |written: bool| {
            json!({
                "page": args.page,
                "format": format_name(&args.format),
                "contentLength": sliced.content_length,
                "returnedLength": sliced.returned_length,
                "truncated": sliced.truncated,
                "hasMore": sliced.has_more,
                "nextFrom": sliced.next_from,
                "from": sliced.from,
                "to": sliced.to,
                "maxChars": sliced.max_chars,
                "selector": args.selector,
                "selectorApplied": selector_applied,
                "writtenToFile": written
            })
        };
        if ctx.within_script {
            // The SDK bridge returns structured content when present (see
            // run.rs `run_tool`); include `content` exactly in object mode so
            // truncation/paging options are loud in the script, and keep the
            // bare string otherwise.
            let display = if sliced.content.is_empty() && text.is_empty() {
                "(empty)"
            } else {
                &sliced.content
            };
            let mut structured = base(false);
            if opts_passed || sliced.truncated {
                structured["content"] = json!(sliced.content);
            }
            return Ok(Some(text_result(
                wrap_untrusted(display, &origin),
                Some(structured),
            )));
        }
        if !sliced.truncated {
            return Ok(Some(text_result(
                wrap_untrusted(if text.is_empty() { "(empty)" } else { &text }, &origin),
                Some(base(false)),
            )));
        }
        // Granular truncation: the whole extraction is still spilled (existing
        // escape hatch); the inline text is this call's slice. A spill failure
        // degrades to inline-only with explicit flags instead of losing the slice.
        let display = wrap_untrusted(&sliced.content, &origin);
        match write_temp_tool_output_file(
            &ctx.output_files,
            "read",
            if matches!(args.format, ReadFormat::Markdown) {
                "md"
            } else {
                "txt"
            },
            &wrap_untrusted(&text, &origin),
        )
        .await
        {
            Ok(path) => {
                let mut structured = base(true);
                structured["path"] = json!(path.to_string_lossy());
                Ok(Some(text_result(
                    [
                        display,
                        format!(
                            "Content truncated: returned {} bytes ({}..{}) of {} bytes. Full content saved to: {}",
                            sliced.returned_length,
                            sliced.from,
                            sliced.to,
                            sliced.content_length,
                            path.display()
                        ),
                    ]
                    .join("\n\n"),
                    Some(structured),
                )))
            }
            Err(error) => {
                let save_error = error.to_string();
                let mut structured = base(false);
                structured["outputWriteFailed"] = json!(true);
                structured["error"] = json!(save_error.clone());
                Ok(Some(text_result(
                    [
                        display,
                        format!(
                            "Content truncated: returned {} bytes ({}..{}) of {} bytes. Full content could not be saved to a BrowserOS output file: {save_error}",
                            sliced.returned_length,
                            sliced.from,
                            sliced.to,
                            sliced.content_length,
                        ),
                    ]
                    .join("\n\n"),
                    Some(structured),
                )))
            }
        }
    })
}

fn expression_for(args: &ReadArgs) -> ToolExecResult<String> {
    Ok(match args.format {
        ReadFormat::Markdown => build_content_markdown_expression(&ContentMarkdownOptions {
            selector: args.selector.clone(),
            viewport_only: args.viewport_only,
            include_links: args.include_links,
            include_images: args.include_images,
        }),
        ReadFormat::Text => {
            let root = root_expression(args.selector.as_deref())?;
            format!("(({root})?.innerText ?? '')")
        }
        ReadFormat::Links => {
            let root = root_expression(args.selector.as_deref())?;
            format!(
                "[...({root}?.querySelectorAll('a[href]') ?? [])].map(function(a){{return '[' + (a.textContent||'').trim() + '](' + a.href + ')'}}).join('\\n')"
            )
        }
        ReadFormat::Console => unreachable!("console reads are served from captured page signals"),
    })
}

fn root_expression(selector: Option<&str>) -> ToolExecResult<String> {
    Ok(match selector {
        Some(selector) => format!(
            "document.querySelector({})",
            serde_json::to_string(selector)?
        ),
        None => "document.body".to_string(),
    })
}

fn format_name(format: &ReadFormat) -> &'static str {
    match format {
        ReadFormat::Markdown => "markdown",
        ReadFormat::Text => "text",
        ReadFormat::Links => "links",
        ReadFormat::Console => "console",
    }
}

