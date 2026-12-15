use crate::{
    constants::{
        GREP_DEFAULT_MAX_SCAN_CHARS, GREP_MATCH_LINE_MAX_CHARS, GREP_MAX_MATCHES,
        INLINE_PAGE_CONTENT_MAX_CHARS,
    },
    framework::{
        ToolCtx, ToolExecResult, ToolResult, error_result, parse_args, pending_dialog_result,
        text_result,
    },
    large_page::{grep_scan, resolve_cap},
    output_file::write_temp_tool_output_file,
    trust_boundary::wrap_untrusted,
};
use browseros_core::{PageId, PageJs};
use futures_util::future::BoxFuture;
use regex::RegexBuilder;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

const DEFAULT_LIMIT: usize = 50;
const LINE_TRUNCATION_MARKER: &str = "... [truncated]";
const DESCRIPTION: &str = "\
Search the page without dumping it. over=\"ax\" greps the snapshot lines \
(matches keep their [ref=eN]); over=\"content\" greps visible text. Returns matching lines. \
Scanning is capped by default (maxScanChars, default 200000 UTF-8 bytes; null = uncapped): \
results always carry grepTruncated/matchesTruncated, scannedChars, contentLength and \
totalMatches (counted over the whole scanned prefix). Absence (0 hits) only proves \
nothing was found when grepTruncated is false.";

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum GrepOver {
    #[default]
    Ax,
    Content,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GrepArgs {
    page: u32,
    /// Case-insensitive regular expression.
    pattern: String,
    #[serde(default)]
    over: GrepOver,
    /// Max matching lines (default 50).
    limit: Option<f64>,
    /// Max UTF-8 bytes of extracted text scanned (default 200000). Absent
    /// selects the default; explicit `null` scans everything. Hits in the
    /// scanned prefix still return, flagged with `grepTruncated`.
    #[serde(rename = "maxScanChars", default)]
    max_scan_chars: Option<Option<f64>>,
}

pub fn definition() -> crate::framework::ToolDef {
    super::def::<GrepArgs>(
        "grep",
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
        let args: GrepArgs = parse_args(raw)?;
        let regex = match RegexBuilder::new(&args.pattern)
            .case_insensitive(true)
            .build()
        {
            Ok(regex) => regex,
            Err(err) => return Ok(Some(error_result(format!("grep: invalid regex - {err}")))),
        };
        if let Some(result) = pending_dialog_result(ctx, PageId(args.page)) {
            return Ok(Some(result));
        }
        let haystack = match args.over {
            GrepOver::Ax => {
                ctx.browser
                    .observe(PageId(args.page))
                    .await?
                    .snapshot()
                    .await?
                    .text
            }
            GrepOver::Content => {
                let page = ctx.browser.page_session(PageId(args.page)).await?;
                PageJs::isolated(&page.session)
                    .eval::<Option<String>>("(document.body?.innerText ?? '')")
                    .await?
                    .unwrap_or_default()
            }
        };
        let limit = clamp_limit(args.limit);
        // Scan-layer cap (Issue 5), below the output-spill layer further down:
        // bounds regex work over at most `maxScanChars` bytes and returns
        // flagged partial hits instead of timing out the whole call. The
        // total is counted over the whole scanned prefix before `limit`
        // clipping, so capped sweeps distinguish "200 of 200" from
        // "200 of 20,000" (agent12). Known remaining bound: extraction still
        // materialises the full page string in the browser; chunked
        // extraction is a follow-up.
        let max_scan_chars = match resolve_cap(
            args.max_scan_chars,
            "maxScanChars",
            GREP_DEFAULT_MAX_SCAN_CHARS,
            None,
        ) {
            Ok(cap) => cap,
            Err(message) => return Ok(Some(error_result(format!("grep: {message}")))),
        };
        let scan = grep_scan(&haystack, &regex, limit, max_scan_chars);
        let matches: Vec<String> = scan.matches.iter().map(|m| m.text.clone()).collect();
        let over = over_name(&args.over);
        if matches.is_empty() {
            let text = if scan.grep_truncated {
                format!(
                    "no matches in the scanned prefix ({} of {} bytes scanned; grepTruncated: absence not proven for the unscanned tail)",
                    scan.scanned_chars, scan.content_length
                )
            } else {
                "no matches".to_string()
            };
            return Ok(Some(text_result(
                text,
                Some(json!({
                    "page": args.page, "over": over, "count": 0,
                    "totalMatches": scan.total_matches,
                    "truncated": scan.grep_truncated,
                    "grepTruncated": scan.grep_truncated,
                    "matchesTruncated": scan.matches_truncated,
                    "scannedChars": scan.scanned_chars,
                    "contentLength": scan.content_length
                })),
            )));
        }
        let origin = ctx
            .browser
            .refresh_page(PageId(args.page))
            .await?
            .map(|info| info.url)
            .unwrap_or_else(|| "unknown".to_string());
        let rendered_matches = matches
            .iter()
            .map(|line| clamp_text(line, GREP_MATCH_LINE_MAX_CHARS))
            .collect::<Vec<_>>();
        let full_matches_text = matches.join("\n");
        if ctx.within_script {
            // A script consumes the selected matches itself; only its outer return is
            // bounded for the model, just like read/evaluate inside the SDK.
            // Legacy STRING shape only when nothing truncated and no scan
            // options were passed; otherwise the SDK bridge returns the
            // structured object (with `matches`) so truncation is loud.
            let object_mode =
                args.max_scan_chars.is_some() || scan.grep_truncated || scan.matches_truncated;
            let mut structured = json!({
                "page": args.page, "over": over,
                "count": scan.match_count,
                "totalMatches": scan.total_matches,
                "truncated": scan.grep_truncated || scan.matches_truncated,
                "grepTruncated": scan.grep_truncated,
                "matchesTruncated": scan.matches_truncated,
                "scannedChars": scan.scanned_chars,
                "contentLength": scan.content_length
            });
            if object_mode {
                structured["matches"] = json!(scan
                    .matches
                    .iter()
                    .map(|m| json!({
                        "lineNumber": m.line_number,
                        "text": m.text,
                        "partialLine": m.partial_line
                    }))
                    .collect::<Vec<_>>());
            }
            return Ok(Some(text_result(
                wrap_untrusted(&full_matches_text, &origin),
                Some(structured),
            )));
        }
        let rendered_text = rendered_matches.join("\n");
        let line_truncated = rendered_matches
            .iter()
            .zip(matches.iter())
            .any(|(left, right)| left != right);
        let total_truncated = rendered_text.len() > INLINE_PAGE_CONTENT_MAX_CHARS;
        let inline_text = clamp_text(&rendered_text, INLINE_PAGE_CONTENT_MAX_CHARS);
        if line_truncated || total_truncated {
            match write_temp_tool_output_file(
                &ctx.output_files,
                "grep",
                "txt",
                &wrap_untrusted(&full_matches_text, &origin),
            )
            .await
            {
                Ok(path) => {
                    return Ok(Some(text_result(
                        [
                            wrap_untrusted(&inline_text, &origin),
                            format!(
                                "Grep output truncated for {} match(es). Full matches ({} chars) saved to: {}",
                                matches.len(),
                                full_matches_text.len(),
                                path.display()
                            ),
                        ]
                        .join("\n\n"),
                        Some(json!({
                            "page": args.page,
                            "over": over,
                            "count": matches.len(),
                            "totalMatches": scan.total_matches,
                            "truncated": true,
                            "grepTruncated": scan.grep_truncated,
                            "matchesTruncated": scan.matches_truncated,
                            "scannedChars": scan.scanned_chars,
                            "contentLength": scan.content_length,
                            "path": path.to_string_lossy()
                        })),
                    )));
                }
                Err(err) => {
                    let save_error = err.to_string();
                    return Ok(Some(text_result(
                        [
                            wrap_untrusted(&inline_text, &origin),
                            format!(
                                "Grep output truncated for {} match(es). Full matches ({} chars) could not be saved to a BrowserOS output file: {save_error}",
                                matches.len(),
                                full_matches_text.len()
                            ),
                        ]
                        .join("\n\n"),
                        Some(json!({
                            "page": args.page,
                            "over": over,
                            "count": matches.len(),
                            "totalMatches": scan.total_matches,
                            "truncated": true,
                            "grepTruncated": scan.grep_truncated,
                            "matchesTruncated": scan.matches_truncated,
                            "scannedChars": scan.scanned_chars,
                            "contentLength": scan.content_length,
                            "writtenToFile": false,
                            "outputWriteFailed": true,
                            "error": save_error
                        })),
                    )));
                }
            }
        }
        Ok(Some(text_result(
            wrap_untrusted(&rendered_text, &origin),
            Some(json!({
                "page": args.page, "over": over,
                "count": matches.len(),
                "totalMatches": scan.total_matches,
                "truncated": scan.grep_truncated || scan.matches_truncated,
                "grepTruncated": scan.grep_truncated,
                "matchesTruncated": scan.matches_truncated,
                "scannedChars": scan.scanned_chars,
                "contentLength": scan.content_length
            })),
        )))
    })
}

pub(crate) fn clamp_limit(limit: Option<f64>) -> usize {
    let Some(limit) = limit else {
        return DEFAULT_LIMIT;
    };
    if !limit.is_finite() {
        return DEFAULT_LIMIT;
    }
    limit.floor().clamp(0.0, GREP_MAX_MATCHES as f64) as usize
}

pub(crate) fn clamp_text(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_string();
    }
    let prefix_length = max_chars.saturating_sub(LINE_TRUNCATION_MARKER.len());
    let mut end = prefix_length;
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}{}", &text[..end], LINE_TRUNCATION_MARKER)
}

fn over_name(over: &GrepOver) -> &'static str {
    match over {
        GrepOver::Ax => "ax",
        GrepOver::Content => "content",
    }
}
