//! QuickJS has a real Playwright `browser`. Only explain a missing legacy member
//! after the script fails, so valid calls, quoted code and caught errors still work.

use super::coverage;
use ress::{Position, Scanner};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::Value;
use std::collections::BTreeSet;

fn script_fault(message: &str) -> Option<(&str, Position)> {
    let (fault, site) = message.strip_suffix(')')?.rsplit_once(" (run:")?;
    let (line, column) = site.split_once(':')?;
    Some((
        fault,
        Position::new(line.parse().ok()?, column.parse().ok()?),
    ))
}

fn legacy_member(code: &str, message: &str) -> bool {
    if !code.contains("browser") {
        return false;
    }
    let Some((fault, site)) = script_fault(message) else {
        return false;
    };
    let tokens: Vec<_> = Scanner::new(code)
        .map_while(Result::ok)
        .filter(|item| !item.token.is_comment())
        .map(|item| (&code[item.span.start..item.span.end], item.location.start))
        .collect();
    if fault == "TypeError: not a function" {
        return tokens
            .windows(3)
            .any(|window| matches!(window, [("browser", _), (".", _), (_, at)] if *at == site));
    }
    let Some(property) = fault
        .strip_prefix("TypeError: cannot read property '")
        .and_then(|text| text.strip_suffix("' of undefined"))
    else {
        return false;
    };

    // QuickJS can point at the previous call (including a caught one) when
    // property lookup fails before the next call. Only consider later accesses.
    // If another receiver could explain the failure, keep the SDK diagnostic.
    let mut aliases = BTreeSet::new();
    let mut matched = false;
    for (i, &(word, at)) in tokens.iter().enumerate() {
        let before = &tokens[..i];
        if word == "="
            && let [.., (name, _)] = before
        {
            aliases.remove(name);
            if matches!(before, [.., ("const" | "let" | "var", _), _])
                && let [("browser", _), (".", _), ("pages", end), (next, start), ..] =
                    &tokens[i + 1..]
                && (*next == ";" || start.line > end.line)
            {
                aliases.insert(*name);
            }
        }
        if word != property || at <= site {
            continue;
        }
        match before {
            [.., ("browser", _), (".", _), ("pages", _), (".", _)] => matched = true,
            [.., (".", _), _, (".", _)] => return false,
            [.., (receiver, _), (".", _)] if aliases.contains(receiver) => matched = true,
            [.., (".", _)] => return false,
            _ => {}
        }
    }
    matched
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
    if let Some(meta_message) = reply
        .meta
        .as_mut()
        .and_then(|m| m.0.get_mut("com.browseros.neo/run"))
        .and_then(|run| run.pointer_mut("/error/message"))
    {
        *meta_message = Value::String(hint.clone());
    }
    error["message"] = Value::String(hint);
}
