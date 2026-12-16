//! QuickJS has a real Playwright `browser`. Only explain a missing legacy member
//! after the script fails, so valid calls, quoted code and caught errors still work.

use super::coverage;
use ress::Scanner;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::Value;

fn legacy_member(code: &str, message: &str) -> bool {
    if !code.contains("browser") {
        return false;
    }
    // QuickJS points at the member for browser.open(), but at the statement
    // for browser.pages.list(), where reading the nested property failed first.
    let mut tokens = Scanner::new(code)
        .map_while(Result::ok)
        .filter(|item| !item.token.is_comment());
    while let Some(object) = tokens.next() {
        if !object.token.matches_ident_str("browser")
            || !tokens
                .next()
                .is_some_and(|item| item.token.matches_punct_str("."))
        {
            continue;
        }
        let Some(member) = tokens.next() else { break };
        if member.token.matches_ident_str("pages")
            && let Some((property, _)) = message
                .strip_prefix("TypeError: cannot read property '")
                .and_then(|text| text.split_once("' of undefined"))
            && tokens
                .next()
                .is_some_and(|item| item.token.matches_punct_str("."))
            && tokens
                .next()
                .is_some_and(|item| item.token.matches_ident_str(property))
        {
            return true;
        }
        if member.token.is_ident()
            && message == format!("TypeError: not a function (run:{})", member.location.start)
        {
            return true;
        }
    }
    false
}

/// Keep the error in sync across MCP representations. Preserve the SDK's log
/// lines, unconfirmed-write warnings and retryability.
pub(super) fn explain(reply: &mut CallToolResult, code: &str) {
    let Some(error) = reply
        .structured_content
        .as_mut()
        .and_then(|v| v.get_mut("error"))
    else {
        return;
    };
    let Some(message) = error["message"].as_str() else {
        return;
    };
    if error["owner"] != "script"
        || error["code"] != "script_error"
        || !legacy_member(code, message)
    {
        return;
    }
    let hint = format!(
        "{message}. This run uses Playwright. Replace the old browser.* helpers with page, context.pages() or context.newPage(). {}",
        coverage::refusal("run", None)
    );
    if let Some(ContentBlock::Text(text)) = reply.content.first_mut() {
        text.text = text.text.replacen(message, &hint, 1);
    }
    error["message"] = Value::String(hint);
    if let Some(meta) = reply
        .meta
        .as_mut()
        .and_then(|m| m.0.get_mut("com.browseros.neo/run"))
    {
        meta["error"] = error.clone();
    }
}
