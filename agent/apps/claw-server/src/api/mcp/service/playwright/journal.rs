//! Only retain script source we can account for. A Playwright result, exception,
//! log or host reply can contain private page data even when its source is safe.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{
    clock::now_epoch_ms,
    ids::DispatchId,
    services::{
        flow::{compose::is_flow_script, journal::JournalEntry, store::Dialect},
        neo::RunOperation,
    },
};

pub(super) fn entry(
    operations: &[RunOperation],
    dispatch: &DispatchId,
    duration_ms: i64,
    code: &str,
    error: bool,
) -> Option<JournalEntry> {
    if !operations.iter().all(RunOperation::permits_journal) || !safe_source(code) {
        return None;
    }
    let mut entry = JournalEntry::from_run(
        dispatch.to_string(),
        now_epoch_ms(),
        duration_ms,
        code,
        &Value::Null,
        error,
    );
    entry.dialect = Some(Dialect::Playwright);
    Some(entry)
}

fn safe_source(code: &str) -> bool {
    if is_flow_script(code) || browseros_mcp::tools::sensitive::source_may_hold_secrets(code) {
        return false;
    }
    // The journal stores the entire source, including code that never ran.
    // Admit only complete calls whose only possible literals are fixed ARIA roles.
    static CALL: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r#"(?x-u)
            \A (?:return[\x20\t]+)? (?:await\s+)? page \s* \. \s*
            (?:
                title | ariaSnapshot
                | getByRole \s* \( \s*
                    (?: 'link' | "link" | 'button' | "button" | 'checkbox' | "checkbox" )
                  \s* \) \s* \. \s* (?: click | count | isVisible )
            ) \s* \( \s* \) \z
        "#,
        )
        .ok()
    });
    let Some(call) = CALL.as_ref() else {
        return false;
    };
    let code = code.trim_ascii();
    code.strip_suffix(';')
        .unwrap_or(code)
        .split(';')
        .all(|statement| call.is_match(statement.trim_ascii()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_reads_and_role_actions_are_journaled() {
        for code in [
            "return await page.title()",
            "return await page.ariaSnapshot()",
            "await page.getByRole('link').click()",
            "await page.getByRole(\"button\").click();\nreturn page.title();",
            "  return await page.getByRole( 'checkbox' ).isVisible( );\n",
            "await page.getByRole('button').count()",
        ] {
            let saved = entry(&[], &DispatchId::new(), 1, code, false);
            assert_eq!(saved.as_ref().map(|row| row.code.as_str()), Some(code));
        }
    }

    #[test]
    fn private_literals_or_unknown_syntax_anywhere_exclude_the_whole_script() {
        for code in [
            "",
            "return 1234",
            "return 0",
            "return value",
            "return await page.unknown()",
            "await page.title(); return 1234",
            "return await page.title(); const value = 1",
            "const value = 1; return await page.title()",
            "return await page.getByText('Example').count()",
            "return await page.getByRole('Example').count()",
            "await page.getByRole('button', { name: 'Save' }).click()",
            "await page.getByRole('link').click({ timeout: 50 })",
            "await page.getByRole(role).click()",
            "await page.getByRole('link\").click()",
            "return await page.getByTestId('item').count()",
            "return await page.locator('#item').count()",
            "return await page.ariaSnapshot({ mode: 'full' })",
            "await page.goto('https://example.test/'); return await page.ariaSnapshot()",
            "await page.goto('https://example.test/a2b')",
            "return await page.title() /* note */",
            "await page.locator('#field').fill(value)",
            "return await page.getByLabel('Password').inputValue()",
            "await page.keyboard.insertText(value)",
            "return await neo.awaitHelp()",
            "return 'private value'",
            "await page.goto('https://example.test/?token=value')",
            "return await page.title() // note",
            "return 123456",
            "return await page.getByText('123456').count()",
            "return await page.locator('#field').inputValue()",
            "return await page.getByLabel('OTP').isVisible()",
            "return await page.goto('https://example.test/token')",
            "return String.fromCharCode(97,98,99)",
            "return await page.evaluate(() => document.cookie)",
        ] {
            assert!(entry(&[], &DispatchId::new(), 1, code, false).is_none());
        }
    }

    #[test]
    fn a_disallowed_operation_vetoes_otherwise_safe_source() -> serde_json::Result<()> {
        let fill = serde_json::from_value(serde_json::json!({
            "id": "op", "name": "locator.fill", "effect": "write", "startedAt": 0
        }))?;
        let code = "return await page.title()";
        assert!(entry(&[fill], &DispatchId::new(), 1, code, false).is_none());
        Ok(())
    }
}
