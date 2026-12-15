use crate::{
    constants::{GREP_MATCH_LINE_MAX_CHARS, GREP_MAX_MATCHES, INLINE_PAGE_CONTENT_MAX_CHARS},
    framework::{
        ToolCtx, ToolExecResult, ToolResult, error_result, parse_args, pending_dialog_result,
        text_result,
    },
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
(matches keep their [ref=eN]); over=\"content\" greps visible text. Returns matching lines.";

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
        let (matches, total_matches) = select_matches(&haystack, &regex, clamp_limit(args.limit));
        let over = over_name(&args.over);
        let limited = matches.len() < total_matches;
        let counts = |truncated: bool| {
            json!({
                "page": args.page,
                "over": over,
                "count": matches.len(),
                "totalMatches": total_matches,
                "truncated": truncated
            })
        };
        let limit_note = limited.then(|| capped_note(matches.len(), total_matches));
        if matches.is_empty() {
            return Ok(Some(text_result(
                limit_note.unwrap_or_else(|| "no matches".to_string()),
                Some(counts(limited)),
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
            return Ok(Some(text_result(
                wrap_untrusted(&full_matches_text, &origin),
                Some(counts(limited)),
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
                    let mut structured = counts(true);
                    structured["path"] = json!(path.to_string_lossy());
                    return Ok(Some(text_result(
                        [
                            wrap_untrusted(&inline_text, &origin),
                            format!(
                                "Grep output truncated for {} match(es). Full matches ({} bytes) saved to: {}",
                                matches.len(),
                                full_matches_text.len(),
                                path.display()
                            ),
                        ]
                        .into_iter()
                        .chain(limit_note)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                        Some(structured),
                    )));
                }
                Err(err) => {
                    let save_error = err.to_string();
                    let mut structured = counts(true);
                    structured["writtenToFile"] = json!(false);
                    structured["outputWriteFailed"] = json!(true);
                    structured["error"] = json!(save_error);
                    return Ok(Some(text_result(
                        [
                            wrap_untrusted(&inline_text, &origin),
                            format!(
                                "Grep output truncated for {} match(es). Full matches ({} bytes) could not be saved to a BrowserOS output file: {save_error}",
                                matches.len(),
                                full_matches_text.len()
                            ),
                        ]
                        .into_iter()
                        .chain(limit_note)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                        Some(structured),
                    )));
                }
            }
        }
        Ok(Some(text_result(
            [wrap_untrusted(&rendered_text, &origin)]
                .into_iter()
                .chain(limit_note)
                .collect::<Vec<_>>()
                .join("\n\n"),
            Some(counts(limited)),
        )))
    })
}

/// Says a search was capped. Raising the limit is only offered while it can still go up.
pub(crate) fn capped_note(shown: usize, total: usize) -> String {
    if shown >= GREP_MAX_MATCHES {
        format!("Showing {shown} of {total} matching lines. Narrow the pattern to see the rest.")
    } else {
        format!(
            "Showing {shown} of {total} matching lines. Raise limit (max {GREP_MAX_MATCHES}) or narrow the pattern to see the rest."
        )
    }
}

/// The first `limit` matching lines and the count of all of them. The full count makes
/// "200 of 200" distinguishable from "200 of 20,000", so a capped sweep is never read as
/// proof that nothing else matched.
fn select_matches(haystack: &str, regex: &regex::Regex, limit: usize) -> (Vec<String>, usize) {
    let mut selected = Vec::new();
    let mut total = 0;
    for line in haystack.split('\n').filter(|line| regex.is_match(line)) {
        if selected.len() < limit {
            selected.push(line.to_string());
        }
        total += 1;
    }
    (selected, total)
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

#[cfg(test)]
mod tests {
    use super::{capped_note, select_matches};

    #[test]
    fn only_offers_a_higher_limit_while_one_exists() {
        assert_eq!(
            capped_note(200, 900),
            "Showing 200 of 900 matching lines. Narrow the pattern to see the rest."
        );
        assert!(capped_note(50, 900).contains("Raise limit (max 200)"));
    }

    #[test]
    fn counts_every_match_even_past_the_limit() -> anyhow::Result<()> {
        let regex = regex::Regex::new("item")?;
        let haystack = (0..250)
            .map(|index| format!("item {index}"))
            .chain(["other".to_string()])
            .collect::<Vec<_>>()
            .join("\n");
        let (selected, total) = select_matches(&haystack, &regex, 200);
        assert_eq!(selected.len(), 200);
        assert_eq!(total, 250);
        let (none, total) = select_matches(&haystack, &regex, 0);
        assert!(none.is_empty());
        assert_eq!(total, 250);
        let (exact, total) = select_matches("item 1\nitem 2", &regex, 200);
        assert_eq!((exact.len(), total), (2, 2));
        Ok(())
    }
}
