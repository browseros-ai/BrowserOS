//! The desktop flow brief carries script source and timings, never the values
//! a script returned or the contents of errors and logs.

use super::journal::JournalEntry;
use serde_json::{Value, json};

const MAX_BRIEF_BYTES: usize = 16 * 1024;
const MAX_GOLDEN_CODE_BYTES: usize = 6 * 1024;

/// One primitive a run made, from its child audit row.
#[derive(Clone, Debug, PartialEq)]
pub struct CallTrace {
    pub method: String,
    pub ms: i64,
    pub error: bool,
}

#[derive(Clone, Debug)]
pub struct RunTrace {
    pub entry: JournalEntry,
    pub calls: Vec<CallTrace>,
}

const PLAYWRIGHT_TEMPLATE: &str = r#"In run, submit the flow with return await neo.saveSkill({ name, flow, inputs, output, effects, examples }).
Use the saved skill's name. Give flow one { step: N, fn: "<function source>" } per numbered step.
Write each fn as an async function string, e.g. "async ({ page, context, neo, inputs, state, handBack, firstOf }) => { await page.goto(inputs.url) }".
Use the supplied Playwright page. Share values across steps in state. Close any extra tabs you open. A read flow returns its output object in the last step.
Use stable locators like page.getByRole() and wait for the element. Avoid generated CSS classes, literal refs and fixed pauses over 1000 ms.
Call handBack(kind, data) to stop at a missing result or failed check. Use not_found, wait_timeout or parse_failed. firstOf(fn1, fn2) tries strategies in order until one returns a value.
Map input and output names to "string", "number" or "boolean" in inputs and output. Give examples as an array of at least three input objects. Start with this task's input, then change every input in two realistic examples. Keep secrets out of code and examples.
Set effects to "read" or "write". End a write flow with two numbered steps.
1. Mark the next-to-last step commit: true. Preparation runs for real during verification, so keep the write out of it. Wait for the item during preparation. Use only the commit helper to click, e.g. async ({ page, inputs, commit }) => { const item = page.getByRole('article').filter({ hasText: inputs.title }); await commit(item.getByRole('button', { name: 'Add to cart' }), { identifiedBy: [inputs.title] }); return { added: inputs.title } }. This step supplies the output. The runner checks one control and clicks that same element. Every string must appear in the nearest list item, row, article, group, form or dialog, or in the control's name if it stands alone. Use input values that vary across examples. Verification checks the target and blocks the click.
2. Mark the final step confirm: true. It runs separately with read access and only { page, context, inputs }. Open a tab with context.newPage(), go to the site's HTTP(S) record list and close that tab in finally. Return the matching records as short strings in an array, or [] if absent. Include a quantity or record number so a second write changes the line. Never return true. A success message is not a record. Reading only the page the click lands on cannot distinguish a stale result from a fresh one.
The server reads confirm before the write and polls afterward. Only new records count and appear in confirmedBy. If the result is unconfirmed, check the site's records before doing anything else.
The flow is saved when the reply says verified. When it says failing, fix what it names and save again.
Run a verified flow with return await neo.runSkill({ name, inputs }). When you do the task yourself, record it with await neo.markSkillRun({ name })."#;

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n/* ... cut ... */", &text[..end])
}

/// Builds the brief. `goal` is the session's name when it has one.
#[must_use]
pub fn build(goal: Option<&str>, steps: &[String], runs: &[RunTrace]) -> Value {
    let mut run_values: Vec<Value> = runs
        .iter()
        .enumerate()
        .map(|(index, run)| {
            let calls: Vec<Value> = run
                .calls
                .iter()
                .map(|call| json!({ "method": call.method, "ms": call.ms, "error": call.error }))
                .collect();
            let mut value = json!({
                "i": index + 1,
                "ok": run.entry.ok,
                "ms": run.entry.duration_ms,
                "tag": if run.entry.ok { "golden" } else { "explore" },
                "calls": calls,
            });
            if run.entry.ok {
                value["code"] = json!(cut(&run.entry.code, MAX_GOLDEN_CODE_BYTES));
            }
            value
        })
        .collect();
    let numbered: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(index, text)| json!({ "step": index + 1, "text": text }))
        .collect();
    let mut brief = json!({
        "goal": goal,
        "steps": numbered,
        "journal": if runs.is_empty() { "missing" } else { "ok" },
        "runs": run_values,
        "hints": [],
        "template": PLAYWRIGHT_TEMPLATE,
    });
    // Keep under the cap by dropping explore runs first, oldest first.
    while brief.to_string().len() > MAX_BRIEF_BYTES {
        let Some(index) = run_values
            .iter()
            .position(|run| run["tag"] == "explore")
            .or_else(|| (!run_values.is_empty()).then_some(0))
        else {
            break;
        };
        run_values.remove(index);
        brief["runs"] = json!(run_values);
    }
    brief
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::flow::store::Dialect;

    fn run(code: &str, value: Option<&str>, calls: Vec<CallTrace>) -> RunTrace {
        RunTrace {
            entry: JournalEntry {
                dialect: Some(Dialect::Playwright),
                dispatch_id: "d".into(),
                at: 0,
                duration_ms: 100,
                ok: true,
                code: code.into(),
                value: value.map(str::to_string),
                error: None,
                logs: None,
            },
            calls,
        }
    }

    #[test]
    fn an_empty_journal_still_explains_the_format() {
        let brief = build(None, &["Open".into()], &[]);
        assert_eq!(brief["journal"], "missing");
        assert!(
            brief["template"]
                .as_str()
                .is_some_and(|t| t.contains("commit: true"))
        );
    }

    #[test]
    fn playwright_teaches_the_flow_with_script_source_alone() {
        let code = "return await page.title()";
        let mut prior = run("return await page.ariaSnapshot()", Some("private"), vec![]);
        prior.entry.logs = Some("private".into());
        let mut failed = run("throw Error()", None, vec![]);
        failed.entry.ok = false;
        failed.entry.error = Some("private".into());
        let brief = build(
            None,
            &["Read the page".into()],
            &[prior, failed, run(code, None, vec![])],
        );
        assert_eq!(brief["runs"][2]["code"], code);
        assert_eq!(brief["runs"][0]["tag"], "golden");
        assert_eq!(brief["runs"][1]["tag"], "explore");
        assert_eq!(brief["steps"][0]["step"], 1);
        assert_eq!(brief["journal"], "ok");
        let text = brief.to_string();
        for required in [
            "page, context, neo",
            "neo.runSkill",
            "neo.saveSkill",
            "neo.markSkillRun",
            "commit: true",
        ] {
            assert!(text.contains(required));
        }
        for excluded in ["private", "save_skill", "run_skill", "browser.open"] {
            assert!(!text.contains(excluded));
        }
        let many = vec![run(&"a".repeat(MAX_GOLDEN_CODE_BYTES), None, vec![]); 10];
        assert!(build(None, &[], &many).to_string().len() <= MAX_BRIEF_BYTES);
    }

    #[test]
    fn the_brief_stays_under_its_cap() {
        let runs: Vec<RunTrace> = (0..40)
            .map(|_| run(&"x".repeat(2_000), None, vec![]))
            .collect();
        assert!(build(None, &[], &runs).to_string().len() <= MAX_BRIEF_BYTES);
    }
}
