//! The Playwright prelude on a host-side QuickJS realm with fake SDK objects. The fakes keep
//! their state in private fields, as the SDK's own classes do, so a guard that calls a method
//! with any receiver other than the real object fails these tests.

use super::super::{PRELUDE_PLAYWRIGHT, compose};
use super::Mode;
use crate::services::flow::store::{Effects, Engine, FlowDoc, FlowMeta, FlowStep};
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, Promise};
use serde_json::{Value, json};

/// A fake SDK: pages, locators, a keyboard and `neo`, every call logged in `calls`. Timers run
/// on a fake clock that `drive` advances after the run returns, so a step that outlives its
/// verification keeps going the way it would in a real run.
const FAKE_SDK: &str = r##"
let now = 0
const timers = []
Date.now = () => now
globalThis.setTimeout = (fn, ms) => { timers.push({ at: now + (ms || 0), fn }); return timers.length }
const calls = []
class Locator {
  #sel
  constructor(sel) { this.#sel = sel }
  toString() { return `locator(${this.#sel})` }
  first() { return new Locator(`${this.#sel} >> nth=0`) }
  getByRole(role, o) { return new Locator(`${this.#sel} >> role=${role}[${o && o.name}]`) }
  async waitFor() {
    if (this.#sel.includes('missing')) {
      const error = new Error('Timeout 30000ms exceeded.')
      error.name = 'TimeoutError'
      throw error
    }
  }
  async isEnabled() { return true }
  async isEditable() { return true }
  async click(options) { calls.push(['click', this.#sel, options ?? null]) }
  async fill(value) { calls.push(['fill', this.#sel, value]) }
  async press(key) { calls.push(['press', this.#sel, key]) }
  async evaluate() { calls.push(['evaluate', this.#sel]) }
  async dispatchEvent(type) { calls.push(['dispatchEvent', this.#sel, type]) }
  async innerText() { return 'twelve chars' }
}
class Frame {
  #page
  constructor(page) { this.#page = page }
  locator(sel) { return new Locator(sel) }
  async evaluate() { calls.push(['frame.evaluate', this.#page.tabId]) }
}
class Keyboard {
  #page
  constructor(page) { this.#page = page }
  async press(key) { calls.push(['keyboard.press', key, this.#page.tabId]) }
}
class Page {
  #id
  #closed = false
  constructor(id) { this.#id = id; this.keyboard = new Keyboard(this) }
  get tabId() { return this.#id }
  url() { return `https://shop.test/${this.#id}` }
  async title() { return 'Shop' }
  async goto(url) { calls.push(['goto', url]) }
  locator(sel) { return new Locator(sel) }
  getByRole(role, o) { return new Locator(`role=${role}[${o && o.name}]`) }
  async click(sel, options) { calls.push(['page.click', sel, options ?? null]) }
  async ariaSnapshot() { return '- button "Add to cart"' }
  async close() { this.#closed = true; calls.push(['close', this.#id]) }
  mainFrame() { return new Frame(this) }
  async waitForFunction(fn) { calls.push(['waitForFunction', String(fn)]); return true }
  async evaluate() { calls.push(['page.evaluate']) }
  async exposeFunction(name) { calls.push(['exposeFunction', name]) }
  async addInitScript() { calls.push(['addInitScript']) }
  async route(url) { calls.push(['route', url]) }
  async setContent(html) { calls.push(['setContent', html]) }
}
class Context {
  #pages = []
  async newPage() { const page = new Page(this.#pages.length + 1); this.#pages.push(page); return page }
  pages() { return [...this.#pages] }
}
class Neo { async cdp(method) { calls.push(['cdp', method]) } }
globalThis.__neo_invoke = async (...args) => { calls.push(['raw', ...args]) }
globalThis.__neo = { invoke: async (...args) => { calls.push(['raw', ...args]) } }
const globals = { page: new Page(99), context: new Context(), browser: {}, neo: new Neo() }
async function drive(o) {
  let out = null
  __ultrafast.run(globals, o).then((value) => { out = value })
  for (;;) {
    for (let i = 0; i < 200; i++) await null
    if (timers.length === 0) break
    timers.sort((a, b) => a.at - b.at)
    const next = timers.shift()
    now = Math.max(now, next.at)
    next.fn()
  }
  return out
}
const open = 'async ({ context, state }) => { state.page = await context.newPage(); await state.page.goto("https://shop.test/s") }'
const verify = async (commit, deadlineMs = 5000) => {
  calls.length = 0
  const out = await drive({
    mode: 'verify', deadlineMs, viewBytes: 100, inputs: {},
    steps: [{ n: 1, src: open }, { n: 2, commit: true, src: commit }],
  })
  return { out, calls: [...calls] }
}
"##;

async fn realm_eval(cases: &str) -> anyhow::Result<Value> {
    let runtime = AsyncRuntime::new()?;
    let context = AsyncContext::full(&runtime).await?;
    let script = format!("(async () => {{\n{FAKE_SDK}\n{cases}\n}})()");
    let report = context
        .async_with(async |ctx| {
            ctx.eval::<(), _>(PRELUDE_PLAYWRIGHT)
                .catch(&ctx)
                .map_err(|err| err.to_string())?;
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

/// Every call the fake saw while verifying was opening the page, closing it, or a rehearsed
/// click: anything else could have changed the page.
fn only_trials(calls: &Value) -> bool {
    calls.as_array().is_some_and(|calls| {
        calls.iter().all(|call| match call[0].as_str() {
            Some("click" | "page.click") => call[2]["trial"] == json!(true),
            Some("goto" | "close") => true,
            _ => false,
        })
    })
}

#[tokio::test]
async fn a_commit_click_is_rehearsed_and_typing_only_waits() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"return JSON.stringify({
  locator: await verify('async ({ state }) => { await state.page.getByRole("button", { name: "Add" }).first().click() }'),
  onPage: await verify('async ({ state }) => { await state.page.click("#buy", { force: false }) }'),
  fill: await verify('async ({ state }) => { await state.page.locator("#q").fill("x") }'),
  global: await verify('async ({ state }) => { await page.getByRole("button", { name: "Add" }).click() }'),
})"##,
    )
    .await?;
    for case in ["locator", "onPage", "fill", "global"] {
        assert_eq!(
            report[case]["out"]["status"], "verified_to_commit",
            "{case}: {report}"
        );
        assert!(only_trials(&report[case]["calls"]), "{case}: {report}");
    }
    assert_eq!(
        report["locator"]["out"]["dry"],
        json!([{ "method": "click", "locator": "locator(role=button[Add] >> nth=0)" }])
    );
    assert_eq!(
        report["onPage"]["calls"][1],
        json!(["page.click", "#buy", { "force": false, "trial": true }])
    );
    assert_eq!(report["fill"]["out"]["dry"][0]["method"], "fill");
    Ok(())
}

#[tokio::test]
async fn a_commit_that_can_only_act_hands_back_unsafe() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"return JSON.stringify({
  evaluate: await verify('async ({ state }) => { await state.page.locator("#x").evaluate(() => 1) }'),
  keyboard: await verify('async ({ state }) => { await state.page.keyboard.press("Enter") }'),
  cdp: await verify('async ({ state }) => { await state.page.locator("#x").first(); await neo.cdp("Input.dispatchKeyEvent") }'),
})"##,
    )
    .await?;
    for case in ["evaluate", "keyboard", "cdp"] {
        assert_eq!(report[case]["out"]["status"], "needs_agent", "{case}");
        assert_eq!(report[case]["out"]["kind"], "unsafe_commit", "{case}");
        assert!(only_trials(&report[case]["calls"]), "{case}: {report}");
    }
    Ok(())
}

#[tokio::test]
async fn a_commit_that_runs_page_code_hands_back_unsafe() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"return JSON.stringify({
  waitForFunction: await verify('async ({ state }) => { await state.page.waitForFunction(() => { document.forms[0].submit(); return true }) }'),
  pageEvaluate: await verify('async ({ state }) => { await state.page.evaluate(() => 1) }'),
  frameEvaluate: await verify('async ({ state }) => { await state.page.mainFrame().evaluate(() => 1) }'),
  dispatchEvent: await verify('async ({ state }) => { await state.page.locator("#buy").dispatchEvent("click") }'),
  exposeFunction: await verify('async ({ state }) => { await state.page.exposeFunction("go", () => 1) }'),
  addInitScript: await verify('async ({ state }) => { await state.page.addInitScript(() => 1) }'),
  route: await verify('async ({ state }) => { await state.page.route("**/cart", () => 1) }'),
  setContent: await verify('async ({ state }) => { await state.page.setContent("<p>done</p>") }'),
})"##,
    )
    .await?;
    for case in [
        "waitForFunction",
        "pageEvaluate",
        "frameEvaluate",
        "dispatchEvent",
        "exposeFunction",
        "addInitScript",
        "route",
        "setContent",
    ] {
        assert_eq!(
            report[case]["out"]["status"], "needs_agent",
            "{case}: {report}"
        );
        assert_eq!(
            report[case]["out"]["kind"], "unsafe_commit",
            "{case}: {report}"
        );
        assert!(only_trials(&report[case]["calls"]), "{case}: {report}");
    }
    Ok(())
}

#[tokio::test]
async fn no_step_reaches_the_sdk_natives_past_the_guard() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"
calls.length = 0
const live = await drive({
  mode: 'live', deadlineMs: 5000, viewBytes: 10, inputs: {},
  steps: [
    { n: 1, src: open },
    { n: 2, src: 'async () => ({ invoke: typeof __neo_invoke, neo: typeof __neo, log: typeof __neo_log, sleep: typeof __neo_sleep })' },
    { n: 3, src: 'async ({ state }) => state.page.waitForFunction(() => true)' },
  ],
})
const liveCalls = [...calls]
return JSON.stringify({
  live,
  liveCalls,
  invoke: await verify('async ({ state }) => { await state.page.locator("#a").first(); await __neo_invoke("locator.click", "{}", "") }'),
  neo: await verify('async ({ state }) => { await state.page.locator("#a").first(); await __neo.invoke("locator.click", {}) }'),
})"##,
    )
    .await?;
    assert_eq!(report["live"]["status"], "done", "{report}");
    assert_eq!(
        report["live"]["output"],
        json!(true),
        "outside the commit step a flow may still wait on page code: {report}"
    );
    assert!(
        report["liveCalls"]
            .as_array()
            .is_some_and(|calls| !calls.iter().any(|call| call[0] == "raw")),
        "{report}"
    );
    for case in ["invoke", "neo"] {
        assert_eq!(
            report[case]["out"]["status"], "needs_agent",
            "{case}: {report}"
        );
        assert!(only_trials(&report[case]["calls"]), "{case}: {report}");
    }
    Ok(())
}

#[tokio::test]
async fn a_commit_still_running_after_verification_never_writes() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"return JSON.stringify({
  slow: await verify('async ({ state }) => { await sleep(300); await state.page.locator("#buy").click() }', 200),
  reopened: await verify('async ({ context, state }) => { await sleep(300); state.page = context.pages()[0]; await state.page.locator("#q").press("Enter") }', 200),
  unawaited: await verify('async ({ state }) => { await state.page.locator("#a").click(); sleep(20).then(() => state.page.locator("#b").click()) }'),
})"##,
    )
    .await?;
    for case in ["slow", "reopened", "unawaited"] {
        assert!(only_trials(&report[case]["calls"]), "{case}: {report}");
    }
    assert_eq!(report["slow"]["out"]["kind"], "time_cap");
    assert_eq!(report["reopened"]["out"]["kind"], "time_cap");
    assert_eq!(report["unawaited"]["out"]["status"], "verified_to_commit");
    assert_eq!(
        report["unawaited"]["out"]["dry"],
        json!([{ "method": "click", "locator": "locator(#a)" }])
    );
    Ok(())
}

#[tokio::test]
async fn live_runs_write_count_reads_and_hand_back_a_tab() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"
calls.length = 0
const done = await drive({
  mode: 'live', deadlineMs: 5000, viewBytes: 12, inputs: { q: 'x' },
  steps: [
    { n: 1, src: open },
    { n: 2, src: 'async ({ state }) => state.page.locator("#title").innerText()' },
    { n: 3, commit: true, src: 'async ({ state }) => { await state.page.locator("#buy").click(); return { ok: true } }' },
  ],
})
const live = [...calls]
const waited = await drive({
  mode: 'live', deadlineMs: 5000, viewBytes: 12, inputs: {},
  steps: [{ n: 1, src: open }, { n: 2, src: 'async ({ state }) => state.page.locator("missing").waitFor()' }],
})
const handed = await drive({
  mode: 'live', deadlineMs: 5000, viewBytes: 12, inputs: {},
  steps: [{ n: 1, src: open }, { n: 2, src: 'async ({ handBack }) => handBack("not_found")' }],
})
return JSON.stringify({ done, live, waited, handed })"##,
    )
    .await?;
    assert_eq!(report["done"]["status"], "done");
    assert_eq!(report["done"]["output"], json!({ "ok": true }));
    assert_eq!(report["done"]["readChars"], 12);
    assert!(
        report["live"]
            .as_array()
            .is_some_and(|calls| calls.contains(&json!(["click", "#buy", null]))),
        "{report}"
    );
    assert_eq!(report["waited"]["kind"], "wait_timeout");
    assert_eq!(report["waited"]["step"], 2);
    assert_eq!(report["handed"]["kind"], "not_found");
    assert_eq!(
        report["handed"]["page"],
        json!({ "tabId": 3, "url": "https://shop.test/3", "title": "Shop" }),
        "the third flow's own tab, which a live hand-back leaves open"
    );
    assert_eq!(report["handed"]["view"], "- button \"Ad");
    Ok(())
}

#[tokio::test]
async fn parse_mode_reports_the_step_that_does_not_compile() -> anyhow::Result<()> {
    let report = realm_eval(
        r##"return JSON.stringify({
  ok: await drive({ mode: 'parse', deadlineMs: 5000, viewBytes: 10, inputs: {}, steps: [{ n: 1, src: open }] }),
  bad: await drive({ mode: 'parse', deadlineMs: 5000, viewBytes: 10, inputs: {}, steps: [{ n: 1, src: open }, { n: 2, src: 'async ( => {' }] }),
})"##,
    )
    .await?;
    assert_eq!(report["ok"], json!({ "status": "parsed", "steps": 1 }));
    assert_eq!(report["bad"]["kind"], "syntax");
    assert_eq!(report["bad"]["step"], 2);
    Ok(())
}

fn playwright_doc(steps: Vec<FlowStep>) -> FlowDoc {
    FlowDoc {
        meta: FlowMeta {
            name: "neo-shop-add".to_string(),
            flow_version: 1,
            engine: Engine::Playwright,
            effects: Effects::Write,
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
fn a_playwright_flow_hands_the_prelude_the_sdk_globals() {
    let doc = playwright_doc(vec![FlowStep {
        n: 1,
        commit: false,
        src: "async () => 1".to_string(),
    }]);
    let script = compose(
        &doc,
        &serde_json::Map::new(),
        Mode::Live,
        None,
        browseros_mcp::RunPolicy::default(),
    );
    assert!(super::super::is_flow_script(&script));
    assert!(script.contains(PRELUDE_PLAYWRIGHT));
    assert!(script.contains("return await __ultrafast.run({ page, context, browser, neo }, {"));
}
