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
    static PRIVATE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?ix)
            \d{5,} | [a-f0-9]{8}-[a-f0-9]{4}- | [a-z0-9_-]{32,} |
            \b(?: fromCharCode | fromCodePoint | atob | fill | type | press | pressSequentially |
                 insertText | selectOption | setInputFiles | keyboard | inputValue | evaluate\w* |
                 console | neo | secret | token | authorization | cookie | password | passcode | otp )\b
        ").ok()
    });
    static ARGUMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)
            \.(?:
                (?:getByRole|getByLabel|getByText|getByTestId|locator)\(\s*['"][\w\x20.\x23-]+['"]
                    (?:\s*,\s*\{\s*name:\s*['"][\w\x20.-]+['"]\s*\})?
                | goto\(\s*['"]https?://[\w.:-]+(?:/[\w./-]*)?['"]
            )\s*\)
        "#,
        )
        .ok()
    });
    let (Some(argument), Some(private)) = (ARGUMENT.as_ref(), PRIVATE.as_ref()) else {
        return false;
    };
    // Inspect literal contents before allowing the surrounding selector or URL syntax.
    !private.is_match(code)
        && !argument
            .replace_all(code, "")
            .contains(['\'', '"', '\x60', '/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_text_and_unclassified_input_are_never_journaled() {
        for code in [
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
            assert!(!safe_source(code));
        }
        for code in [
            "return await page.title()",
            "await page.goto('https://example.test/'); return await page.ariaSnapshot()",
            "await page.getByRole('button', { name: 'Save' }).click()",
        ] {
            assert!(safe_source(code));
        }
    }
}
