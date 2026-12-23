//! The trace brief handed back when a skill is saved: what the session actually ran,
//! which runs led to the result, where time was lost, and how to write the flow. It does the
//! mechanical analysis so the agent only makes the judgement calls.

use super::{journal::JournalEntry, store::Dialect};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

const MAX_BRIEF_BYTES: usize = 16 * 1024;
const MAX_GOLDEN_CODE_BYTES: usize = 6 * 1024;
const WRITE_METHODS: &[&str] = &["click", "fill", "selectOption", "press", "check", "type"];
/// The `wait` tool's own default when a script passes no timeout.
const DEFAULT_WAIT_TIMEOUT_MS: i64 = 10_000;

/// One primitive a run made, from its child audit row.
#[derive(Clone, Debug, PartialEq)]
pub struct CallTrace {
    pub method: String,
    pub ms: i64,
    pub error: bool,
    pub wait_timeout_ms: Option<i64>,
    /// What a wait waited for, e.g. `text "Added to cart"`.
    pub waited_for: Option<String>,
}

impl CallTrace {
    /// Reads a child audit row's arguments: a JSON array whose object element holds the
    /// options, e.g. `[7, { "for": "text", "timeout": 3000, "value": "Added to cart" }]`.
    #[must_use]
    pub fn from_row(method: String, ms: i64, error: bool, args_json: Option<&str>) -> Self {
        let options = args_json
            .and_then(|args| serde_json::from_str::<Value>(args).ok())
            .and_then(|args| match args {
                Value::Array(items) => items.into_iter().find(Value::is_object),
                object @ Value::Object(_) => Some(object),
                _ => None,
            })
            .unwrap_or(Value::Null);
        let waited_for = options.get("value").map(|value| {
            let kind = options.get("for").and_then(Value::as_str).unwrap_or("for");
            format!("{kind} {value}")
        });
        Self {
            method,
            ms,
            error,
            wait_timeout_ms: options.get("timeout").and_then(Value::as_i64),
            waited_for,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunTrace {
    pub entry: JournalEntry,
    pub calls: Vec<CallTrace>,
}

pub const TEMPLATE: &str = "Answer with save_skill { name, flow, inputs, output, effects, examples }.\n\
flow: one entry per numbered step above, { step: N, fn: \"<function source>\" }, plus commit: true on the single irreversible step of a write flow (the click that adds, submits, sends or buys).\n\
Each fn is async ({ browser, inputs, state, handBack, firstOf }) => { ... }:\n\
- state is shared across steps. Open the page in step 1 and keep it in state.page; the commit step must act only through state.page.\n\
- handBack(kind, data) stops the flow cleanly and hands the page to the agent: use not_found, wait_timeout or parse_failed.\n\
- firstOf(a, b, ...) tries strategies in order and returns the first non-empty result.\n\
- The last step's return value is the output.\n\
Rules: refs come from a snapshot taken inside the flow, never a literal like \"e12\"; check matched on every waitForSelector or waitForText and handBack when it is false; no sleep or waitForTime above 1000 ms; no generated CSS class names; reach pages by URL when the site has one.\n\
inputs and output map names to \"string\", \"number\" or \"boolean\". effects is \"read\" or \"write\".\n\
examples: at least 3 input objects. The first is this session's own input; add 2 more realistic ones that change every input (another product and its own search text, another name) so the flow is checked on other pages, not just the one it was written from. Writes are never performed while verifying.";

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

static LITERAL_REF: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"['"`](e\d+)['"`]"#).ok());
static VALUE_TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"\be\d+\b|https?://[^\s"'`)]+"#).ok());
static OPEN_URL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?:browser\.open|\.goto)\(\s*['"`]([^'"`]+)['"`]"#).ok());

fn writes_in(code: &str) -> Vec<&'static str> {
    WRITE_METHODS
        .iter()
        .filter(|method| code.contains(&format!(".{method}(")))
        .copied()
        .collect()
}

/// Which runs fed the result: a run is golden when a later run used a ref or URL it returned,
/// or when it holds the session's last write.
fn golden_runs(runs: &[RunTrace]) -> Vec<bool> {
    let last_write = runs
        .iter()
        .rposition(|run| run.entry.ok && !writes_in(&run.entry.code).is_empty());
    runs.iter()
        .enumerate()
        .map(|(index, run)| {
            if Some(index) == last_write {
                return true;
            }
            let produced: Vec<String> = run
                .entry
                .value
                .as_deref()
                .zip(VALUE_TOKEN.as_ref())
                .map(|(value, token)| {
                    token
                        .find_iter(value)
                        .map(|m| m.as_str().to_string())
                        .collect()
                })
                .unwrap_or_default();
            run.entry.ok
                && runs[index + 1..].iter().any(|later| {
                    produced
                        .iter()
                        .any(|token| later.entry.code.contains(token.as_str()))
                })
        })
        .collect()
}

fn hints(runs: &[RunTrace], golden: &[bool]) -> Vec<String> {
    let mut hints = Vec::new();
    for run in runs {
        for call in &run.calls {
            if !call.method.contains("wait") {
                continue;
            }
            let timeout = call.wait_timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
            if call.ms + 150 >= timeout {
                let what = call
                    .waited_for
                    .as_deref()
                    .map_or_else(String::new, |what| format!(" for {what}"));
                hints.push(format!(
                    "a {} call{what} ran for {} ms, its full timeout, so it most likely never matched: wait on something that does appear instead",
                    call.method, call.ms
                ));
            }
        }
    }
    for (run, is_golden) in runs.iter().zip(golden) {
        if !is_golden {
            continue;
        }
        let literals = LITERAL_REF
            .as_ref()
            .map(|re| re.captures_iter(&run.entry.code));
        for literal in literals.into_iter().flatten() {
            hints.push(format!(
                "ref {} is written as a literal: find the element again from a snapshot inside the flow",
                &literal[1]
            ));
        }
        let urls = OPEN_URL
            .as_ref()
            .map(|re| re.captures_iter(&run.entry.code));
        for url in urls.into_iter().flatten() {
            hints.push(format!(
                "the session reached {} by URL: build it from the inputs in step 1",
                &url[1]
            ));
        }
    }
    if let Some(run) = runs
        .iter()
        .rev()
        .find(|run| run.entry.ok && !writes_in(&run.entry.code).is_empty())
    {
        hints.push(format!(
            "the last write was {}: if it adds, submits, sends or buys something, put it alone in the step marked commit: true",
            writes_in(&run.entry.code).join(", ")
        ));
    }
    hints.dedup();
    hints
}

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
    render(goal, steps, runs, Dialect::Catalog)
}

#[must_use]
pub fn build_playwright(goal: Option<&str>, steps: &[String], runs: &[RunTrace]) -> Value {
    render(goal, steps, runs, Dialect::Playwright)
}

fn render(goal: Option<&str>, steps: &[String], runs: &[RunTrace], dialect: Dialect) -> Value {
    let (template, golden, hints) = match dialect {
        Dialect::Catalog => {
            let golden = golden_runs(runs);
            let hints = hints(runs, &golden);
            (TEMPLATE, golden, hints)
        }
        // SDK journals omit results. Retain successful scripts, including
        // pure reads, without trying to infer dependencies from return values.
        Dialect::Playwright => (
            PLAYWRIGHT_TEMPLATE,
            runs.iter().map(|run| run.entry.ok).collect(),
            vec![],
        ),
    };
    let mut run_values: Vec<Value> = runs
        .iter()
        .zip(&golden)
        .enumerate()
        .map(|(index, (run, is_golden))| {
            let calls: Vec<Value> = run
                .calls
                .iter()
                .map(|call| json!({ "method": call.method, "ms": call.ms, "error": call.error }))
                .collect();
            let mut value = json!({
                "i": index + 1,
                "ok": run.entry.ok,
                "ms": run.entry.duration_ms,
                "tag": if *is_golden { "golden" } else { "explore" },
                "calls": calls,
            });
            if *is_golden {
                value["code"] = json!(cut(&run.entry.code, MAX_GOLDEN_CODE_BYTES));
            }
            if dialect == Dialect::Catalog {
                if *is_golden {
                    if let Some(returned) = &run.entry.value {
                        value["returned"] = json!(cut(returned, 1024));
                    }
                } else if let Some(error) = &run.entry.error {
                    value["error"] = json!(cut(error, 300));
                }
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
        "hints": hints,
        "template": template,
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

    // legacy-desktop-surface: Only catalog journals infer golden runs and hints from tool results.
    #[test]
    fn the_brief_tags_golden_runs_and_points_at_lost_time() {
        let mut runs = vec![
            run(
                "const p = await browser.open('http://shop/s?k=x'); return p.id",
                Some("7"),
                vec![],
            ),
            run(
                "const p = browser.page(7); const s = await p.snapshot(); return s.text",
                Some("- button \"Add to cart\" [ref=e182]"),
                vec![],
            ),
            run("return 'poking around'", None, vec![]),
            run(
                "const p = browser.page(7); await p.click('e182'); return await p.waitForText('Added to cart')",
                Some("{\"matched\":false}"),
                vec![CallTrace::from_row(
                    "wait".into(),
                    3_004,
                    false,
                    Some(r#"[7,{"for":"text","timeout":3000,"value":"Added to cart"}]"#),
                )],
            ),
        ];
        for run in &mut runs {
            run.entry.dialect = None;
        }
        let brief = build(Some("shop add"), &["Open".into(), "Add".into()], &runs);
        let tags: Vec<&str> = brief["runs"]
            .as_array()
            .map(|runs| runs.iter().filter_map(|run| run["tag"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(tags, ["explore", "golden", "explore", "golden"]);
        let hints = brief["hints"].to_string();
        assert!(hints.contains("for text \\\"Added to cart\\\" ran for 3004 ms"));
        assert!(hints.contains("ref e182 is written as a literal"));
        assert!(hints.contains("last write was click"));
        assert_eq!(brief["journal"], "ok");
        assert_eq!(brief["steps"][1]["step"], 2);
    }

    #[test]
    fn an_empty_journal_still_explains_the_format() {
        let brief = build_playwright(None, &["Open".into()], &[]);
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
        let brief = build_playwright(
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
        assert!(build_playwright(None, &[], &many).to_string().len() <= MAX_BRIEF_BYTES);
    }

    #[test]
    fn the_brief_stays_under_its_cap() {
        let runs: Vec<RunTrace> = (0..40)
            .map(|_| run(&"x".repeat(2_000), None, vec![]))
            .collect();
        assert!(build_playwright(None, &[], &runs).to_string().len() <= MAX_BRIEF_BYTES);
    }
}
