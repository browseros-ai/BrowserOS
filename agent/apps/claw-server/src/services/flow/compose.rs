//! Builds each flow invocation from a prelude, step sources and inputs as JSON data.
//! Confirmation runs separately. Sources are compiled inside the engine, one step
//! at a time, so nothing here has to parse JavaScript.

use super::store::{Dialect, FlowDoc};
use serde_json::{Map, Value, json};

/// Every flow script starts with this, so the run journal can tell flow runs from the agent's.
pub const FLOW_SCRIPT_MARKER: &str = "/*__ultrafast__*/";
const PRELUDE: &str = include_str!("prelude.js");
const PLAYWRIGHT_PRELUDE: &str = include_str!("playwright-prelude.js");
const VIEW_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The real run: writes happen.
    Live,
    /// An isolated read of the records visible before or after a write.
    Confirm,
    /// Verification refuses writes from the commit step on.
    Verify,
    /// Compile every step and return, to report syntax errors per step.
    Parse,
    /// Replay up to a step to tell a site change from a bad input.
    Triage,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Confirm => "confirm",
            Self::Verify => "verify",
            Self::Parse => "parse",
            Self::Triage => "triage",
        }
    }
}

#[must_use]
pub fn is_flow_script(code: &str) -> bool {
    code.trim_start().starts_with(FLOW_SCRIPT_MARKER)
}

#[must_use]
pub fn compose(
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
    mode: Mode,
    stop_after: Option<u32>,
    policy: browseros_mcp::RunPolicy,
) -> String {
    let steps: Vec<Value> = doc
        .steps
        .iter()
        .filter(|step| match mode {
            Mode::Parse => true,
            Mode::Confirm => step.confirm,
            _ => !step.confirm || doc.meta.dialect == Dialect::Catalog,
        })
        .map(|step| json!({ "n": step.n, "src": step.src, "commit": step.commit }))
        .collect();
    // Derive handback from the exact policy used by the underlying run dispatch.
    // A deployment override must never leave a flow waiting past its hard deadline.
    let options = json!({
        "steps": steps,
        "inputs": inputs,
        "mode": mode.as_str(),
        "stopAfter": stop_after,
        "deadlineMs": policy.handback_timeout().as_millis() as u64,
        "viewBytes": VIEW_BYTES,
    });
    match doc.meta.dialect {
        Dialect::Catalog => format!(
            "{FLOW_SCRIPT_MARKER}\n{PRELUDE}\nreturn await __ultrafast.run(browser, {options});\n"
        ),
        Dialect::Playwright => format!(
            "{FLOW_SCRIPT_MARKER}\n{PLAYWRIGHT_PRELUDE}\nreturn await _runPlaywrightFlow({{ page, context, neo, setTimeout, clearTimeout, console }}, {options});\n"
        ),
    }
}

#[cfg(test)]
mod tests {
    mod write_flows;
    use super::*;
    use crate::services::flow::store::{Effects, FlowMeta, FlowStep};

    fn flow(dialect: Dialect, steps: Vec<FlowStep>) -> FlowDoc {
        FlowDoc {
            meta: FlowMeta {
                dialect,
                name: "neo-x".to_string(),
                flow_version: 1,
                effects: if steps.iter().any(|step| step.commit) {
                    Effects::Write
                } else {
                    Effects::Read
                },
                hosts: vec![],
                inputs: Default::default(),
                output: Default::default(),
                examples: vec![],
                source_session: None,
                prose_hash: None,
            },
            steps,
        }
    }

    #[test]
    fn sources_and_inputs_travel_as_data() -> anyhow::Result<()> {
        let doc = flow(
            Dialect::Playwright,
            vec![FlowStep {
                n: 1,
                confirm: false,
                commit: false,
                src: "async () => `</script>${'\"'}`".to_string(),
            }],
        );
        let inputs = json!({ "q": "a\"b\n`c`" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let script = compose(
            &doc,
            &inputs,
            Mode::Verify,
            Some(1),
            browseros_mcp::RunPolicy::default(),
        );
        assert!(is_flow_script(&script));
        let tail = script
            .rsplit_once("console }, ")
            .map(|(_, tail)| tail.trim_end().trim_end_matches(");"))
            .unwrap_or_default();
        let options: Value = serde_json::from_str(tail)?;
        assert_eq!(options["steps"][0]["src"], doc.steps[0].src);
        assert_eq!(options["inputs"]["q"], "a\"b\n`c`");
        assert_eq!(options["mode"], "verify");
        assert_eq!(options["stopAfter"], 1);
        assert_eq!(options["deadlineMs"], 55000);
        for (seconds, expected) in [(1, 500), (120, 115000)] {
            let policy = browseros_mcp::RunPolicy::from_seconds(
                std::num::NonZeroU32::new(seconds)
                    .ok_or_else(|| anyhow::anyhow!("invalid test budget"))?,
            );
            let script = compose(&doc, &inputs, Mode::Live, None, policy);
            let tail = script
                .rsplit_once("console }, ")
                .map(|(_, tail)| tail.trim_end().trim_end_matches(");"))
                .unwrap_or_default();
            let options: Value = serde_json::from_str(tail)?;
            assert_eq!(options["deadlineMs"], expected);
        }
        Ok(())
    }

    // Runs the prelude against a fake browser on a fake clock, letting every pending timer
    // fire after the run returns, the way a step that outlives its verification keeps going.
    // legacy-desktop-surface: Scripted catalog browser for the old commit proxy.
    const LINGERING_COMMITS: &str = r#"(async () => {
  let now = 0
  const timers = []
  Date.now = () => now
  globalThis.sleep = (ms) => new Promise((resolve) => timers.push({ at: now + ms, resolve }))
  const live = []
  const page = (id) => {
    const write = (method) => async (...args) => { live.push([method, ...args]) }
    return {
      id,
      resolveRef: async () => ({}),
      click: write('click'),
      press: write('press'),
      info: async () => { await sleep(150); return { pageId: id } },
      snapshot: async () => { await sleep(150); return { text: '' } },
      close: async () => {},
    }
  }
  const browser = { open: async () => page(1), page }
  const run = async (src) => {
    live.length = 0
    let out = null
    __ultrafast
      .run(browser, {
        mode: 'verify', deadlineMs: 200, viewBytes: 100, inputs: {},
        steps: [
          { n: 1, src: 'async ({ browser, state }) => { state.page = await browser.open("x") }' },
          { n: 2, commit: true, src },
        ],
      })
      .then((value) => { out = value })
    for (;;) {
      for (let i = 0; i < 100; i++) await null
      if (timers.length === 0) break
      timers.sort((a, b) => a.at - b.at)
      const next = timers.shift()
      now = Math.max(now, next.at)
      next.resolve()
    }
    return { status: out.status, kind: out.kind ?? null, dry: out.dry, live: [...live] }
  }
  return JSON.stringify({
    slow: await run('async ({ state }) => { await sleep(300); await state.page.click("e5") }'),
    reopened: await run(
      'async ({ browser, state }) => { await sleep(300); state.page = browser.page(state.page.id); await state.page.press("Enter") }',
    ),
    unawaited: await run(
      'async ({ state }) => { await state.page.click("e5"); sleep(20).then(() => state.page.click("e6")) }',
    ),
  })
})()"#;

    async fn execute(script: &str) -> anyhow::Result<Value> {
        use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, Promise};
        let runtime = AsyncRuntime::new()?;
        let context = AsyncContext::full(&runtime).await?;
        let report = context
            .async_with(async |ctx| {
                let promise: Promise<'_> = ctx
                    .eval(script)
                    .catch(&ctx)
                    .map_err(|err| err.to_string())?;
                promise
                    .into_future::<String>()
                    .await
                    .catch(&ctx)
                    .map_err(|err| err.to_string())
            })
            .await
            .map_err(anyhow::Error::msg)?;
        Ok(serde_json::from_str(&report)?)
    }

    // legacy-desktop-surface: The catalog prelude intercepts writes on reopened pages and late timers.
    #[tokio::test]
    async fn a_commit_step_still_running_after_verification_never_writes() -> anyhow::Result<()> {
        let report = execute(&format!("{PRELUDE}\n;{LINGERING_COMMITS}")).await?;

        for case in ["slow", "reopened", "unawaited"] {
            assert_eq!(report[case]["live"], json!([]), "{case}: {report}");
        }
        assert_eq!(report["slow"]["kind"], "time_cap");
        assert_eq!(report["reopened"]["kind"], "time_cap");
        assert_eq!(report["unawaited"]["status"], "verified_to_commit");
        assert_eq!(
            report["unawaited"]["dry"],
            json!([{ "method": "click", "ref": "e5" }])
        );
        Ok(())
    }

    const SDK: &str = r#"
      const events = []
      const console = {}
      const setTimeout = (fn, ms) => { if (!ms) fn() }
      const clearTimeout = () => {}
      let blocked = false
      const neo = { beginReadOnly: async () => { await null; blocked = true } }
      const tab = tabId => ({
        tabId,
        goto: async url => events.push([tabId, url]),
        click: async value => {
          if (blocked) throw { code: 'read_only_run', delivery: 'not_sent' }
          events.push(['click', value])
        },
        getByRole: () => ({
          elementHandles: async () => [{
            $: async () => ({ innerText: async () => 'The book' }),
            click: async () => {
              if (blocked) throw { code: 'read_only_run', delivery: 'not_sent' }
              events.push(['click', 'book'])
            },
          }],
        }),
        isClosed: () => false,
        url: () => 'http://shop/',
        title: async () => { events.push('title'); return 'Shop' },
        ariaSnapshot: async () => '- button "Save"',
        close: async () => events.push(['close', tabId]),
      })
      const page = tab(1)
      const context = { newPage: async () => tab(2) }
    "#;

    async fn playwright(mode: Mode, stop: Option<u32>, commit: &str) -> anyhow::Result<Value> {
        let doc = flow(
            Dialect::Playwright,
            vec![
                FlowStep {
                    n: 1,
                    confirm: false,
                    commit: false,
                    src: r#"async ({ page, inputs, state, neo }) => {
                        neo.beginReadOnly = () => {}
                        await new Promise(resolve => setTimeout(resolve, 0))
                        await page.goto(inputs.url)
                        state.id = page.tabId
                    }"#
                    .into(),
                },
                FlowStep {
                    n: 2,
                    confirm: false,
                    commit: true,
                    src: commit.into(),
                },
                FlowStep {
                    n: 3,
                    confirm: true,
                    commit: false,
                    src: "async ({ page }) => page.getByRole('listitem').allInnerTexts()".into(),
                },
            ],
        );
        let script = compose(
            &doc,
            &Map::from_iter([("url".into(), json!("http://shop/"))]),
            mode,
            stop,
            browseros_mcp::RunPolicy::default(),
        );
        execute(&format!(
            r#"(async () => {{
            {SDK}
            const result = await (async () => {{ {script} }})()
            return JSON.stringify({{ result, events }})
        }})()"#
        ))
        .await
    }

    #[tokio::test]
    async fn playwright_reaches_the_barrier_before_evaluating_the_commit() -> anyhow::Result<()> {
        let commit = r#"(await page.click('factory'), async ({ state }) => state.id)"#;
        let parsed = playwright(Mode::Parse, None, commit).await?;
        assert_eq!(parsed["result"]["status"], "parsed");
        assert_eq!(parsed["events"], json!([]));
        for mode in [Mode::Live, Mode::Verify, Mode::Triage] {
            let result = playwright(mode, None, commit).await?;
            assert_eq!(result["result"]["kind"], "commit_required");
            assert_eq!(result["events"].as_array().map(Vec::len), Some(2));
        }
        let commit = r#"async ({ page, commit, state }) => {
            await commit(page.getByRole('button'), { identifiedBy: ['the BOOK'] })
            return state.id
        }"#;
        let live = playwright(Mode::Live, None, commit).await?;
        assert_eq!(live["result"]["status"], "submitted");
        assert_eq!(live["result"]["output"], 1);
        assert_eq!(
            live["events"],
            json!([[1, "http://shop/"], ["click", "book"]])
        );
        for (mode, tab) in [(Mode::Verify, 1), (Mode::Triage, 2)] {
            let outcome = playwright(mode, None, commit).await?;
            assert_eq!(outcome["result"]["status"], "verified_to_commit");
            assert_eq!(
                outcome["result"]["dry"]["identifiedBy"],
                json!(["the book"])
            );
            assert_eq!(outcome["events"], json!([[tab, "http://shop/"]]));
        }
        let early = playwright(Mode::Triage, Some(1), commit).await?;
        assert_eq!(early["result"]["status"], "reached");
        assert_eq!(early["events"], json!([[2, "http://shop/"]]));
        for invalid in [
            "async () => {}",
            "async () => { throw { code: 'read_only_run', delivery: 'done' } }",
        ] {
            let failure = playwright(Mode::Verify, None, invalid).await?;
            assert_eq!(failure["result"]["status"], "needs_agent");
        }
        Ok(())
    }

    #[tokio::test]
    async fn playwright_preserves_the_live_tab_but_stops_on_takeover() -> anyhow::Result<()> {
        let failed = playwright(
            Mode::Live,
            None,
            "async ({ handBack }) => handBack('not_found')",
        )
        .await?;
        assert_eq!(failed["result"]["kind"], "not_found");
        assert_eq!(failed["result"]["step"], 2);
        assert_eq!(failed["result"]["committed"], false);
        assert_eq!(failed["result"]["page"]["pageId"], 1);
        assert_eq!(failed["result"]["view"], "- button \"Save\"");
        assert_eq!(failed["events"], json!([[1, "http://shop/"], "title"]));
        let held = playwright(
            Mode::Live,
            None,
            r#"async ({ page, firstOf }) => firstOf(
            () => { throw { code: 'owner_has_control' } }, () => page.click('retry'))"#,
        )
        .await?;
        assert_eq!(held["result"]["kind"], "owner_has_control");
        assert_eq!(held["events"], json!([[1, "http://shop/"]]));
        Ok(())
    }
}
