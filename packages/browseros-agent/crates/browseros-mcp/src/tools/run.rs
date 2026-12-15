use super::evaluate_in_page::safe_prefix;
use crate::{
    constants::MAX_INLINE_OVERRIDE_BYTES,
    format::coverage::insert_coverage,
    framework::{
        HelperSource, InnerCallRecord, ToolCtx, ToolDef, ToolError, ToolExecResult, ToolResult,
        execute_tool, page_json, parse_args, text_result,
    },
    output_file::write_temp_tool_output_file,
};
use browseros_core::{
    NativeFeature, PageId, Ref, SessionId, WindowId,
    input::{ClickOptions, ScrollDirection},
    overlay,
    pages::NewPageOptions,
    snapshot::{SnapshotMode, SnapshotOptions},
};
use futures_util::future::BoxFuture;
use rquickjs::{
    Array, AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Exception, FromJs,
    Function, IntoJs, Object, Promise, Value as JsValue,
    function::{Async, Func},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::time::{Instant, sleep, sleep_until};

const RUN_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const RUN_STACK_SIZE_BYTES: usize = 512 * 1024;
const MAX_LOG_ENTRIES: usize = 1_000;
const MAX_LOG_BYTES: usize = 1_000_000;
const MAX_RETURN_VALUE_BYTES: usize = 2_000_000;
/// What a run hands back to the model inline: its return value plus its logs, in UTF-8 bytes.
/// About 10k estimated tokens. The script itself reads pages
/// whole, so only its answer has to fit; a larger one comes back as a preview plus a file.
const DEFAULT_INLINE_RESULT_BYTES: usize = 30_000;

const DESCRIPTION: &str = r#"The primary way to drive the browser - prefer run for any task; the granular tools are the fallback. Do multi-step flows, pagination, bulk extraction, and repeated act/read loops - in ONE call: async JavaScript against the `browser` SDK in the server runtime. console.log is captured; return a value to read it back; exceptions come back as a result, not thrown. Every call is `await`-able. Each run shares one wall-clock budget across execution, browser operations and waits. The timeout schema gives this server's default and maximum in milliseconds; callers may shorten it. A timeout above that maximum is rejected before script execution. For longer or open-ended page-driven loops, do one bounded chunk per call, or start the work on the page and poll its result with short follow-up calls.

Runtime: a bare engine, not Node and not a page. You get `browser`, `console`, `setTimeout`/`clearTimeout`, and nothing else. (`sleep(ms)` exists for a deliberate pause and is almost never the right tool: opening, navigating and page-changing evaluates all return settled, so pausing after them only adds the time you picked.) There is no fetch, require, process, window, document or localStorage. Read pages with page.snapshot/read/grep, which run no script in the page. page.evaluateInPage runs your own script inside the page, where the page can watch it: only when the user asks to run code in the page or those cannot answer.

Readiness is handled for you, so do not pause to let a page catch up. `browser.open`, `page.goto`/`back`/`forward`/`reload` return once the page has stopped changing, not merely once it has loaded. `page.evaluateInPage` detects a script that changed the page and settles before returning, reporting `changed`. If you find yourself writing `await sleep(...)` after any of these, the wait has already happened. `page.click`/`fill`/`hover`/`selectOption` go straight to the input bridge and return once the input is delivered, so after one of those, wait on the thing you expect with `page.waitForSelector`/`waitForText`, never a fixed pause.

One rule: anything that needs a page hangs off a page handle, anything that does not hangs off `browser`. Get a handle with `browser.open(url)`, or `browser.page(id)` for an id you already have. Page actions address a snapshot ref like "e12", never a CSS selector.

The return shapes below are stable. Do NOT probe them at runtime (no typeof / Object.keys / getOwnPropertyNames) and do NOT re-open a page to inspect what a call returned; that just piles up duplicate tabs.

browser (nothing here takes a page):
  browser.open(url)   -> a Page handle. Always opens in the background; it never switches the user's tab.
  browser.page(id)    -> a Page handle for an id you already have. Safe to call on a handle too.
  browser.pages.list()-> [{ pageId, url, title, ownership, ownerLabel, ... }] for open tabs admitted by this task's target (every tab when unbound), including the user's and other agents'. `ownership` is "mine" | "user" | "other-agent"; "other-agent" tabs also carry ownerLabel. Act only on your own ("mine") tabs. Leave the others alone unless the user explicitly asks.
  browser.history({ maxResults }) / tabGroups(opts) / windows(opts)
  A handle stays valid only while that tab is open and still yours. Reuse one across steps and across calls while that holds. If a call fails instantly on a handle from an earlier turn, the tab is gone or was taken over - do not retry it. Re-derive from browser.pages.list() filtered to ownership === "mine", or open a fresh page. Carrying the URL between calls is safer than carrying the id.
Page handle (refs eN come from a snapshot's text/refs):
  page.id                            -> the page id as a NUMBER, for logs and return values
  page.goto(url)                     -> { status } (the HTTP status, null when unknown), or { download: true } when the url is a file the browser downloaded instead. A url the browser cannot load (unknown host, refused connection) throws.
  page.back() / forward()            -> { navigated }, false when there is no history entry that way (the page is unchanged)
  page.reload()
  page.snapshot({ mode, depth }?)    -> { text, refs, url, partial, frameErrors? }. mode "interactive" plus depth keeps a big page small; it leaves out layout-table wrappers and writes links on the page's own origin as paths, which resolve against url. partial: some frame was not fully read (frameErrors says which and why), so content it holds is unknown, not absent; every ref returned still works.
  page.diff()                        -> { text, added, removed, changed, partial, frameErrors?, uncomparedFrames? }. uncomparedFrames: frames the previous capture read differently, left out of the diff rather than counted as added or removed.
  page.resolveRef(ref)               -> { backendNodeId, sessionId }
  page.read(selector?)               -> the whole page as a markdown STRING, so the script can search or slice all of it; return only what you need
  page.grep(pattern, { over, limit }?) -> matching lines as a STRING
  page.click(ref) / fill(ref,value) / hover(ref) / selectOption(ref,value)
    click scrolls, briefly waits and tries exposed points before native input. If preparation fails before a press, a single left click uses DOM fallback once: it presses the element itself, through banners, overlays and open dialogs, and logs it (inert: true when the target was behind a dialog); verify application state. Disabled, invisible and detached targets are refused. If neither path dispatches, the error includes the blocker ref/reason. An unknown click outcome must not be automatically repeated.
    fill types the value and leaves the result to the page, which may reformat it ("440 212") or reject it; after filling a form, page.snapshot() shows what each field holds. Date, time, color and range inputs take the value in their own format (2026-10-29, 14:30, #ff8800, 75) and hold it as the browser stores it (a range clamps to its bounds); fill throws only on a date or time the browser cannot parse
  page.check(ref) / uncheck(ref) / focus(ref) / drag(fromRef,toRef)
  page.type(text) / press(key) / insertText(text)   - these act on whatever has focus, so they take no ref. type sends key presses, so \n presses Enter; insertText inserts the text as-is, newlines included, without key events
  page.scroll(dir,amount,ref?) / clickAt(x,y) / typeAt(x,y,text) / hoverAt(x,y) / dragAt(x1,y1,x2,y2)
  page.dialogAccept() / dialogDismiss() - accept or dismiss an open JavaScript dialog (confirm/prompt/beforeunload). An action that opens one gets back { dialogOpen: true, kind, message } instead of its usual result, and the page stays blocked until you accept or dismiss, so do that before anything else on the page.
  page.waitForSelector(sel) / waitForText(text) / waitForTime(ms) - resolve when ready. For content that loads in, wait on the thing itself with waitForSelector (or waitForText); it resolves the moment it appears, polling up to 10s by default (pass { timeout } to change it, max 30s) and returning { matched }. On timeout matched is false and it does NOT throw, so check matched instead of assuming the wait succeeded. waitForTime is a plain fixed pause and a last resort: wait on the thing itself instead. Never poll in a loop (re-checking a count with a fixed wait between tries) - wait on the selector once instead.
  page.evaluateInPage(fn, arg?, opts?) - runs your script inside the page's own main world, where page scripts can watch it; only when the user explicitly asks to run code in the page, or snapshot/read/grep cannot answer. Returns { changed } alongside the value: a script that mutated the page is settled before you get it back, so never pause afterwards. For an effect that is entirely asynchronous (a click whose result arrives over the network) pass { settle: true } to wait for quiet regardless. Pass a real function; a second argument is JSON-serialized and handed to it, e.g. page.evaluateInPage((sel) => document.querySelectorAll(sel).length, '.row'). It does not close over script variables. A code string with a `return` also works: page.evaluateInPage("return document.title").
  page.screenshot(opts?) / pdf(opts?)
    screenshot has no default cap; size caps CSS pixels, with omitted axes unconstrained. One image pixel is one CSS pixel, the coordinates clickAt takes; { scale: 'device' } keeps the display's density
  An upload picker is intercepted on agent-created tabs: click may return { fileChooserOpen: true, multiple }. Finish with page.upload(null, files); selecting files does not submit the website form.
  page.download(ref) / upload(ref, files); upload(null, files) or upload(files[]) finishes a pending file chooser
  page.close() / info()
Reusable helpers (self-healing): saved helpers for a host, hot-loaded as helpers.<name>(browser, page) where page is the id NUMBER.
  page.saveHelper(name, source) - source is a function, or the same thing as a string: async (browser, page) => { ... }
  page.listHelpers() -> { host, helpers: [{ name, ageDays, candidate }] }; page.readHelper(name) -> source string
Raw CDP: browser.cdp(method, params?, sessionId?) / page.cdp(method, paramsJson). Methods or parameters that need a newer BrowserOS return native_feature_unavailable without being sent.

What a run returns to you, its return value plus its logs, is kept inline up to 30000 UTF-8 bytes (raise it with maxChars, up to 150000). Past that you get a preview and output.id; use read_output in the same session to retrieve the complete JSON result and logs. The separate maximum return value is 2000000 bytes. Return only what the task needs to keep context small.

Do the whole task in as few run calls as possible: loop over all the items in one call rather than one run per item. Parallelize independent work with Promise.all so N pages cost one wait cycle, not N. Keep steps on the same page sequential. The run budget includes navigation and waiting: batching reads of already-loaded pages is cheap, batching navigations is not, so keep it to about 5 fresh pages per call and split the rest into more calls. Efficient pattern:
  const pages = await Promise.all(urls.map(u => browser.open(u)));
  await Promise.all(pages.map(p => p.waitForSelector('.result')));
  return await Promise.all(pages.map(p => p.read()));"#;

/// Appended to the description only for browsers with profile targeting; the matching SDK
/// exports are installed under the same condition (see `install_globals`).
const PROFILE_NOTE: &str = "Profile management: browser.profiles({ action: 'list'|'load', name?, browserProfileId? }) and browser.target({ action: 'get' }) (read status). Change selection between run calls with browser_target; mutating browser.target inside run returns target_change_in_run. All direct/tool/raw primitives in this run keep one captured view. Raw CDP methods follow the same captured profile/window scope; unsupported methods return target_scope_unsupported. With no browser_target selection, every primitive uses the browser's original Default profile (directory \"Default\"), not the focused window; browser.open opens a new inactive Default window when it has none. Only regular profiles' normal windows and pages are admitted: OAuth/window.open popups return page_out_of_scope even in the selected profile; browser_target clear returns to Default and does not widen scope.";

const BOOTSTRAP_JS: &str = r#"
(() => {
  const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;

  // Timers: the runtime is a bare engine, so bridge setTimeout/sleep to a real
  // async sleep. For content that loads in, prefer page.waitForSelector(sel).
  globalThis.sleep = (ms) => __browserosSleep(Number(ms) || 0);
  globalThis.setTimeout = (fn, ms) => {
    __browserosSleep(Number(ms) || 0).then(() => { if (typeof fn === 'function') fn(); });
    return 0;
  };
  globalThis.clearTimeout = () => {};

  function safeStringify(value) {
    if (value === undefined) return 'undefined';
    try {
      const encoded = JSON.stringify(value, null, 2);
      return encoded ?? String(value);
    } catch {
      return String(value);
    }
  }

  function jsonSafeString(value) {
    const seen = new WeakSet();
    let encoded;
    try {
      encoded = JSON.stringify(value, (_key, next) => {
        if (typeof next === 'bigint') return next.toString();
        if (typeof next === 'function' || typeof next === 'symbol') {
          return String(next);
        }
        if (typeof next === 'number' && !Number.isFinite(next)) return null;
        if (typeof next === 'object' && next !== null) {
          if (seen.has(next)) return '[Circular]';
          seen.add(next);
        }
        return next;
      });
    } catch {
      return JSON.stringify(safeStringify(value));
    }
    return encoded;
  }

  function call(method, args) {
    // The third flag marks primitives that ran inside a hot-loaded helper, so
    // distillation can skip a successful reuse's replayed actions.
    return __browserosCall(method, JSON.stringify(args ?? []), (globalThis.__helperDepth || 0) > 0);
  }

  function scoped(prefix, pageId) {
    return (name, args) => call(`${prefix}.${name}`, [pageId, ...args]);
  }

  // Both SDK facades share the recovery policy. Delivery metadata is logged even
  // when a script ignores click's return value, so fallback is never silent.
  async function clickRef(input, ref, extra) {
    if (extra.length) throw new Error('click(ref) does not accept options; recovery is automatic.');
    const result = await input('click', [asRef(ref, 'click')]);
    if (result?.domFallback) __browserosConsole.log(`Click ${ref}: ${result.notice}`);
    return result;
  }

  const REF_PATTERN = /^e\d+$/;

  // Page actions address a snapshot ref, not a selector. The handle is shaped
  // like the browser-automation APIs a caller already knows, so a selector is
  // the likeliest wrong guess; catching it here names the fix instead of
  // letting it reach the wire as an unresolvable ref.
  function asRef(value, method) {
    if (typeof value === 'string' && REF_PATTERN.test(value)) return value;
    throw new Error(
      `page.${method}() takes a snapshot ref like "e12", not a CSS selector. ` +
      'Call await page.snapshot() and use the [ref=eN] handle for the element you want.'
    );
  }

  // A helper is stored as source text. Accept a real function too, for symmetry
  // with page.evaluateInPage, and serialize it here rather than letting the JSON
  // boundary drop it and the bridge complain about a missing string.
  function helperSource(source) {
    const text = typeof source === 'function' ? String(source) : source;
    if (typeof text !== 'string' || !text.trim()) {
      throw new Error(
        'saveHelper: source must be a function, or a non-empty function-expression string'
      );
    }
    let fn;
    try { fn = new Function('return (' + text + '\n);')(); }
    catch (e) { throw new Error('saveHelper: source must be valid JS (' + e + ')'); }
    if (typeof fn !== 'function') {
      throw new Error('saveHelper: source must evaluate to a function, e.g. async (browser, page) => { ... }');
    }
    return text;
  }

  // Members of other browser-automation libraries that this SDK deliberately
  // does not have, each with the way to do it here. Kept in the runtime rather
  // than in the tool description: a caller that never reaches for one pays
  // nothing, and a caller that does gets the answer for what it actually tried.
  // Mirrored by ABSENT_SURFACE in error_allowlist.rs so the misses stay countable.
  const ABSENT = {
    locator: 'There are no locators or selectors. Call await page.snapshot() and use the [ref=eN] handles.',
    getByRole: 'There are no locators or selectors. Call await page.snapshot() and use the [ref=eN] handles.',
    getByText: 'There are no locators. Call await page.snapshot() and use the [ref=eN] handles, or page.waitForText(text).',
    getByLabel: 'There are no locators. Call await page.snapshot() and use the [ref=eN] handles.',
    getByTestId: 'There are no locators. Call await page.snapshot() and use the [ref=eN] handles.',
    getByPlaceholder: 'There are no locators. Call await page.snapshot() and use the [ref=eN] handles.',
    frameLocator: 'There are no frame locators. Use page.cdp(method, paramsJson) for cross-frame work.',
    evaluate: 'page.evaluate is gone: page.evaluateInPage runs a script inside the page, where the page can watch it. Use it only when the user asks to run code in the page; read pages with page.snapshot/read/grep.',
    expect: 'There are no assertions. Use page.waitForSelector/waitForText.',
    route: 'There is no network interception. Call the site API from inside page.evaluateInPage.',
    unroute: 'There is no network interception. Call the site API from inside page.evaluateInPage.',
    waitForRequest: 'There is no network interception. Call the site API from inside page.evaluateInPage.',
    waitForResponse: 'There is no network interception. Call the site API from inside page.evaluateInPage.',
    waitForEvent: 'There is no event subscription in this runtime. Wait on the page instead: page.waitForSelector(sel).',
    on: 'There is no event subscription in this runtime. Wait on the page instead: page.waitForSelector(sel).',
    frames: 'Frames are not addressable. Use page.cdp(method, paramsJson).',
    mainFrame: 'Frames are not addressable. Use page.cdp(method, paramsJson).',
    setContent: 'Set content from inside page.evaluateInPage instead.',
    setViewportSize: __browserosFeatures.viewport
      ? 'Use page.setViewport({ mode: "mobile" | "desktop" | "default", zoom?, width?, height? }).'
      : 'The viewport is the user\'s. Pass { size } to page.screenshot to cap a capture.',
    addInitScript: 'There is no init-script hook. Run the script with page.evaluateInPage after page.goto.',
    exposeFunction: 'There is no binding hook. Return a value from page.evaluateInPage instead.',
    ariaSnapshot: 'Use page.snapshot(), which returns { text, refs, url } rather than YAML.',
    content: 'Use page.read() for markdown, or page.evaluateInPage("return document.documentElement.outerHTML") for raw HTML.',
    waitForTimeout: 'Use page.waitForTime(ms).',
    waitForURL: 'Not available. Poll with page.info() or wait on something the new page renders.',
    waitForLoadState: 'Not available. Wait on the thing itself: page.waitForSelector(sel).',
    goBack: 'Use page.back().',
    goForward: 'Use page.forward().',
    setInputFiles: 'Use page.upload(ref, files).',
    dragAndDrop: 'Use page.drag(fromRef, toRef).',
    dblclick: 'Use page.clickAt(x, y) twice, or page.click(ref).',
  };

  // Property reads a host does on any object. These must answer rather than
  // throw: `await page` probes then, JSON.stringify probes toJSON.
  const PROBES = new Set([
    'then', 'toJSON', 'inspect', 'constructor', 'valueOf', 'toString',
    'nodeType', 'length', 'name', '$$typeof', 'asymmetricMatch',
  ]);

  function nearest(name, names) {
    const target = name.toLowerCase();
    let best = null;
    let bestScore = Infinity;
    for (const candidate of names) {
      const other = candidate.toLowerCase();
      // Cheap prefix/substring affinity is enough to point at the right family.
      let score = Math.abs(other.length - target.length);
      if (other.startsWith(target) || target.startsWith(other)) score -= 8;
      else if (other.includes(target) || target.includes(other)) score -= 4;
      else continue;
      if (score < bestScore) { bestScore = score; best = candidate; }
    }
    return best ? ` Did you mean page.${best}()?` : '';
  }

  function guard(handle) {
    const names = Object.keys(handle);
    return new Proxy(handle, {
      get(target, prop) {
        if (prop in target) return target[prop];
        if (typeof prop !== 'string' || PROBES.has(prop)) return undefined;
        if (Object.hasOwn(ABSENT, prop)) {
          throw new Error(`page.${prop} is not part of this SDK. ${ABSENT[prop]}`);
        }
        throw new Error(
          `page.${prop} is not a method of the page handle.${nearest(prop, names)} ` +
          'Every page action hangs off the handle you got from browser.open(url) or browser.page(id).'
        );
      },
    });
  }

  function pageHandle(pageId) {
    // Idempotent, so browser.page(x) is always safe to write.
    if (pageId !== null && typeof pageId === 'object') return pageId;

    const obs = scoped('observe', pageId);
    const inp = scoped('input', pageId);
    const nav = scoped('nav', pageId);
    const tool = (name, opts) => call(`tool:${name}`, [pageId, opts]);
    const act = (kind, extra) => call('tool:act', [pageId, { kind, ...extra }]);

    return guard({
      id: pageId,

      goto: (url) => nav('goto', [url]),
      back: () => nav('back', []),
      forward: () => nav('forward', []),
      reload: () => nav('reload', []),
      info: () => call('pages.getInfo', [pageId]),
      close: () => call('pages.close', [pageId]),

      snapshot: (opts) => obs('snapshot', [opts]),
      diff: () => obs('diff', []),
      resolveRef: (ref) => obs('resolveRef', [asRef(ref, 'resolveRef')]),
      // The subject comes first and options last, so the natural positional
      // call is the correct one.
      read: (selector, opts) =>
        tool('read', typeof selector === 'string' ? { ...opts, selector } : selector),
      grep: (pattern, opts) =>
        tool('grep', typeof pattern === 'string' ? { ...opts, pattern } : pattern),

      click: (ref, ...extra) => clickRef(inp, ref, extra),
      fill: (ref, value) => inp('fill', [asRef(ref, 'fill'), value]),
      hover: (ref) => inp('hover', [asRef(ref, 'hover')]),
      selectOption: (ref, value) => inp('selectOption', [asRef(ref, 'selectOption'), value]),
      check: (ref) => act('check', { ref: asRef(ref, 'check') }),
      uncheck: (ref) => act('uncheck', { ref: asRef(ref, 'uncheck') }),
      focus: (ref) => act('focus', { ref: asRef(ref, 'focus') }),
      drag: (fromRef, toRef) =>
        act('drag', { ref: asRef(fromRef, 'drag'), targetRef: asRef(toRef, 'drag') }),
      upload: (ref, files) => {
        if (Array.isArray(ref) && files === undefined) return tool('upload', { files: ref });
        const target = ref == null ? {} : { ref: asRef(ref, 'upload') };
        return tool('upload', Array.isArray(files) ? { ...target, files } : { ...target, file: files });
      },
      download: (ref) => tool('download', { ref: asRef(ref, 'download') }),

      type: (text) => inp('type', [text]),
      press: (key) => inp('press', [key]),
      insertText: (text) => inp('insertText', [text]),
      scroll: (dir, amount, ref) => inp('scroll', [dir, amount, ref]),
      clickAt: (x, y, opts) => act('click_at', { x, y, ...opts }),
      typeAt: (x, y, text) => act('type_at', { x, y, text }),
      hoverAt: (x, y) => act('hover_at', { x, y }),
      dragAt: (x1, y1, x2, y2) =>
        act('drag_at', { startX: x1, startY: y1, endX: x2, endY: y2 }),
      dialogAccept: () => act('dialog_accept', {}),
      dialogDismiss: () => act('dialog_dismiss', {}),

      waitForSelector: (value, opts) => tool('wait', { ...opts, for: 'selector', value }),
      waitForText: (value, opts) => tool('wait', { ...opts, for: 'text', value }),
      waitForTime: (ms) => tool('wait', { value: ms }),
      wait: (opts) => tool('wait', opts),

      ...(__browserosFeatures.credentials
        ? { credentials: (opts) => tool('credentials', opts) }
        : {}),
      ...(__browserosFeatures.viewport
        ? { setViewport: (opts) => call('viewport.set', [pageId, opts]) }
        : {}),
      ...(__browserosFeatures.paymentCards
        ? { paymentCards: (opts) => tool('payment_cards', opts) }
        : {}),
      screenshot: (opts) => tool('screenshot', opts),
      pdf: (opts) => tool('pdf', opts),
      // A real function is serialized here, before the JSON boundary drops it.
      // For a function, the second argument is its input; for a code string,
      // which cannot take one, the second argument is the options object.
      evaluateInPage: (code, argOrOpts, opts) => {
        if (typeof code === 'function') {
          const source = String(code);
          const func = argOrOpts === undefined
            ? source
            : `() => (${source})(${JSON.stringify(argOrOpts)})`;
          return tool('evaluate_in_page', { ...opts, func });
        }
        if (typeof code === 'string') return tool('evaluate_in_page', { ...argOrOpts, code });
        return tool('evaluate_in_page', code);
      },

      cdp: (method, paramsJson) => call('cdpJsonForPage', [pageId, method, paramsJson]),
      // Same names as on `browser`, one hop like every other member. The page
      // is implied, so these take no options object.
      saveHelper: (name, source) =>
        call('helpers.save', [String(name), helperSource(source), { page: pageId }]),
      listHelpers: () => call('helpers.list', [{ page: pageId }]),
      readHelper: (name) => call('helpers.read', [String(name), { page: pageId }]),
    });
  }

  const browser = {
    page: (pageId) => pageHandle(pageId),
    open: async (url, opts) => pageHandle(await call('pages.newPage', [url, opts])),
    history: (opts) => call('tool:history', [opts]),
    ...(__browserosFeatures.credentials
      ? { credentials: (opts) => call('tool:credentials', [opts]) }
      : {}),
    ...(__browserosFeatures.paymentCards
      ? { paymentCards: (opts) => call('tool:payment_cards', [opts]) }
      : {}),
    // Discovery only: Rust refuses tool:browser_profiles/browser_target on older natives
    // whether or not a script finds a way to call them.
    ...(__browserosFeatures.profileTargeting
      ? {
          profiles: (opts) => call('tool:browser_profiles', [opts]),
          target: (opts) => call('tool:browser_target', [opts]),
        }
      : {}),
    pages: {
      list: () => call('pages.list', []),
      newPage: (url, opts) => call('pages.newPage', [url, opts]),
      close: (pageId) => call('pages.close', [pageId]),
      getInfo: (pageId) => call('pages.getInfo', [pageId]),
    },
    observe: (pageId) => {
      const run = scoped('observe', pageId);
      return {
        snapshot: () => run('snapshot', []),
        diff: () => run('diff', []),
        resolveRef: (ref) => run('resolveRef', [ref]),
      };
    },
    input: (pageId) => {
      const run = scoped('input', pageId);
      return {
        click: (ref, ...extra) => clickRef(run, ref, extra),
        fill: (ref, value) => run('fill', [ref, value]),
        type: (text) => run('type', [text]),
        press: (key) => run('press', [key]),
        hover: (ref) => run('hover', [ref]),
        selectOption: (ref, value) => run('selectOption', [ref, value]),
        scroll: (dir, amount, ref) => run('scroll', [dir, amount, ref]),
      };
    },
    nav: (pageId) => {
      const run = scoped('nav', pageId);
      return {
        goto: (url) => run('goto', [url]),
        back: () => run('back', []),
        forward: () => run('forward', []),
        reload: () => run('reload', []),
      };
    },
    cdp: (method, params, sessionId) => call('cdp', [method, params, sessionId]),
    cdpJsonForPage: (pageId, method, paramsJson) =>
      call('cdpJsonForPage', [pageId, method, paramsJson]),
    read: (pageId, opts) => call('tool:read', [pageId, opts]),
    grep: (pageId, opts) => call('tool:grep', [pageId, opts]),
    wait: (pageId, opts) => call('tool:wait', [pageId, opts]),
    screenshot: (pageId, opts) => call('tool:screenshot', [pageId, opts]),
    evaluateInPage: (pageId, opts) => call('tool:evaluate_in_page', [pageId, opts]),
    download: (pageId, opts) => call('tool:download', [pageId, opts]),
    pdf: (pageId, opts) => call('tool:pdf', [pageId, opts]),
    upload: (pageId, opts) => call('tool:upload', [pageId, opts]),
    tabGroups: (opts) => call('tool:tab_groups', [opts]),
    windows: (opts) => call('tool:windows', [opts]),
    saveHelper: (name, source, opts) =>
      call('helpers.save', [String(name), helperSource(source), opts || {}]),
    listHelpers: (opts) => call('helpers.list', [opts || {}]),
    readHelper: (name, opts) => call('helpers.read', [String(name), opts || {}]),
  };

  const sink = (level) => (...parts) => {
    __browserosPushLog(
      `${level}${parts
        .map((part) => (typeof part === 'string' ? part : safeStringify(part)))
        .join(' ')}`
    );
  };

  globalThis.__browserosBrowser = browser;
  globalThis.__browserosConsole = {
    log: sink(''),
    info: sink(''),
    warn: sink('warn: '),
    error: sink('error: '),
    debug: sink(''),
  };
  globalThis.__browserosMakeRunFunction = (code) =>
    new AsyncFunction('browser', 'console', `"use strict";\n${code}`);
  globalThis.__browserosJsonSafeString = jsonSafeString;
  globalThis.__browserosSafeStringify = safeStringify;
})();
"#;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    /// Async-capable JS body. Use top-level await; `return` a value.
    code: String,
    /// Wall-clock budget in milliseconds, including browser operations and waits.
    /// Omit for the configured default; a value above the deployment maximum is rejected.
    #[serde(default, deserialize_with = "deserialize_timeout")]
    #[schemars(with = "f64")]
    timeout: Option<f64>,
    /// Max size of the result kept inline (return value plus logs), in UTF-8 bytes: default
    /// 30000, max 150000. Larger results return a preview and an output ID; read_output
    /// retrieves the complete JSON value/logs. Raise this to keep more inline.
    #[serde(default, rename = "maxChars")]
    max_chars: Option<u64>,
}

// Absence selects the host default. A present null must remain an argument error,
// rather than silently granting the default budget to a malformed action-bearing script.
fn deserialize_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    f64::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, serde::Serialize, JsonSchema)]
struct RunOutput {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// True when the result was over the inline limit: `value` and `logs` are then left out
    /// and the complete JSON result is available through output.id and at `path`.
    #[serde(rename = "writtenToFile", skip_serializing_if = "Option::is_none")]
    written_to_file: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(rename = "contentLength", skip_serializing_if = "Option::is_none")]
    content_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<crate::output_store::OutputReference>,
}

pub fn definition() -> crate::framework::ToolDef {
    crate::framework::ToolDef {
        feature_note: super::profile_note(PROFILE_NOTE),
        ..super::def_with_output::<RunArgs, RunOutput>(
            "run",
            DESCRIPTION,
            Some(super::open_world_annotations()),
            handler,
        )
    }
}

/// Advertise the same resolved policy that the host passes into ToolCtx. This is discovery
/// decoration only; resolve_timeout remains the authority even for clients with cached schemas.
#[must_use]
pub fn with_policy(mut tool: rmcp::model::Tool, policy: crate::RunPolicy) -> rmcp::model::Tool {
    if tool.name != "run" {
        return tool;
    }
    let maximum = policy.wall_timeout().as_millis() as u64;
    let mut schema = tool.input_schema.as_ref().clone();
    if let Some(timeout) = schema
        .get_mut("properties")
        .and_then(|p| p.get_mut("timeout"))
        .and_then(Value::as_object_mut)
    {
        timeout.insert("default".to_string(), json!(maximum));
        timeout.insert("maximum".to_string(), json!(maximum));
        timeout.insert("exclusiveMinimum".to_string(), json!(0));
        timeout.insert("description".to_string(), json!(format!("Wall-clock budget in milliseconds. Default and maximum: {maximum}. Includes browser operations and waits; larger values are rejected.")));
    }
    tool.input_schema = Arc::new(schema);
    tool
}

fn handler<'a>(
    raw: Value,
    ctx: &'a ToolCtx,
    _response: &'a mut crate::response::ToolResponse,
) -> BoxFuture<'a, ToolExecResult<Option<ToolResult>>> {
    Box::pin(async move {
        let args: RunArgs = parse_args(raw)?;
        let inline_limit = args
            .max_chars
            .map_or(DEFAULT_INLINE_RESULT_BYTES, |max_chars| {
                usize::try_from(max_chars)
                    .unwrap_or(usize::MAX)
                    .min(MAX_INLINE_OVERRIDE_BYTES)
            });
        let outcome = match execute_run(args, ctx).await {
            Ok(outcome) => outcome,
            Err(RunError::Syntax(message)) => {
                RunOutcome::failure(format!("run: syntax error - {message}"), Vec::new())
            }
            Err(RunError::Cancelled) => return Err(ToolError::Cancelled),
            Err(RunError::Engine(message)) => return Err(ToolError::message(message)),
        };
        Ok(Some(
            outcome.into_capped_tool_result(inline_limit, ctx).await,
        ))
    })
}

#[derive(Clone)]
struct RunControl {
    cancel: tokio_util::sync::CancellationToken,
    deadline: Instant,
    timeout_message: Arc<str>,
    /// Names this run in a timeout's message and the server log, so the two can be matched.
    run_id: Arc<str>,
    /// Browser calls the script is waiting on, so a timeout can say where the budget went.
    in_flight: Arc<Mutex<InFlight>>,
    /// The calls still running when the deadline passed, taken once at the first moment it did.
    at_limit: Arc<OnceLock<Vec<StillRunning>>>,
}

/// The run's browser calls in flight, by call order.
#[derive(Default)]
struct InFlight {
    next: u64,
    calls: BTreeMap<u64, (String, Option<u32>, Instant)>,
}

/// A browser call that was still running when the run's deadline passed. A plain data bag.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StillRunning {
    method: String,
    page: Option<u32>,
    ran: Duration,
}

/// Removes its call from the run's in-flight set when the call ends, however it ends.
struct Tracked {
    in_flight: Arc<Mutex<InFlight>>,
    id: u64,
}

impl Tracked {
    /// Names the call by what it does once that is known (`cdp:Page.navigate` for raw CDP).
    fn describe(&self, method: &str, page: Option<u32>) {
        if let Ok(mut in_flight) = self.in_flight.lock()
            && let Some(call) = in_flight.calls.get_mut(&self.id)
        {
            call.0 = method.to_string();
            call.1 = page;
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if let Ok(mut in_flight) = self.in_flight.lock() {
            in_flight.calls.remove(&self.id);
        }
    }
}

impl RunControl {
    fn new(
        cancel: tokio_util::sync::CancellationToken,
        deadline: Instant,
        timeout_message: Arc<str>,
    ) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        Self {
            cancel,
            deadline,
            timeout_message,
            run_id: Arc::from(&id[..8]),
            in_flight: Arc::default(),
            at_limit: Arc::default(),
        }
    }

    async fn race<F, T>(&self, future: F) -> Result<T, String>
    where
        F: Future<Output = Result<T, browseros_core::CoreError>>,
    {
        tokio::select! {
            () = self.cancel.cancelled() => Err("cancelled".to_string()),
            () = sleep_until(self.deadline) => {
                self.note_limit();
                Err(self.timeout_message.to_string())
            }
            result = future => {
                // A call that ends past the deadline, before the timer fired, is noted while
                // its guard still holds it, or the timeout would say no call was running.
                if self.past_deadline() {
                    self.note_limit();
                }
                result.map_err(|err| err.to_string())
            }
        }
    }

    /// Marks `method` (on `page`) as running until the returned guard drops.
    fn track(&self, method: &str, page: Option<u32>) -> Tracked {
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = in_flight.next;
        in_flight.next += 1;
        in_flight
            .calls
            .insert(id, (method.to_string(), page, Instant::now()));
        Tracked {
            in_flight: Arc::clone(&self.in_flight),
            id,
        }
    }

    /// Takes the calls still running as the deadline passes. Only the first take counts, so
    /// calls the deadline cuts short do not vanish from it as they unwind.
    fn note_limit(&self) -> &[StillRunning] {
        self.at_limit.get_or_init(|| {
            let now = Instant::now();
            let in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            in_flight
                .calls
                .values()
                .map(|(method, page, started)| StillRunning {
                    method: method.clone(),
                    page: *page,
                    ran: now.saturating_duration_since(*started),
                })
                .collect()
        })
    }

    /// The run's timeout, with where its budget went and what to do next.
    fn timed_out(&self, logs: Vec<String>) -> RunOutcome {
        let still_running = self.note_limit();
        tracing::warn!(
            run_id = %self.run_id,
            still_running = ?still_running,
            "run exceeded its time budget"
        );
        let mut outcome = RunOutcome::failure(self.timeout_message.to_string(), logs);
        outcome.timeout_detail = Some(timeout_detail(&self.run_id, still_running));
        outcome
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn past_deadline(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// `run a1b2c3d4: still running at the limit: goto on page 7 (11.9 s).` and a next step.
fn timeout_detail(run_id: &str, still_running: &[StillRunning]) -> String {
    let running = if still_running.is_empty() {
        "no browser call was running, so the script's own code or its timers used the budget"
            .to_string()
    } else {
        still_running
            .iter()
            .map(|call| {
                let on = call
                    .page
                    .map(|page| format!(" on page {page}"))
                    .unwrap_or_default();
                format!("{}{on} ({:.1} s)", call.method, call.ran.as_secs_f64())
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "run {run_id}: still running at the limit: {running}.\nnext: give slow pages a run of their own, open fewer pages per call, or pass a smaller timeout to waits. The run's earlier steps may have changed pages, so check before repeating it."
    )
}

#[derive(Clone)]
struct BrowserBridge {
    /// One immutable view for the whole run. Direct, tool-backed, and raw CDP
    /// primitives reuse this context; no primitive recaptures a host binding.
    /// Hooks retain the same view for delayed ownership/grouping work.
    ctx: ToolCtx,
    control: RunControl,
}

enum BrowserCallValue {
    Json(Value),
    Undefined,
}

#[derive(Debug)]
enum RunError {
    Syntax(String),
    Cancelled,
    Engine(String),
}

struct RunOutcome {
    ok: bool,
    value: Option<Value>,
    return_text: Option<String>,
    logs: Vec<String>,
    error: Option<String>,
    /// For a timeout: where the budget went and what to do next. Text only, so the structured
    /// `error` stays the stable `run exceeded <ms>ms`.
    timeout_detail: Option<String>,
}

#[derive(Default)]
struct CapturedLogs {
    entries: Vec<String>,
    bytes: usize,
    limit_message: Option<String>,
}

type SharedLogs = Arc<Mutex<CapturedLogs>>;

enum JsonValueError<'js> {
    Js(CaughtError<'js>),
    Limit(String),
}

impl RunOutcome {
    fn success(value: Option<Value>, return_text: Option<String>, logs: Vec<String>) -> Self {
        Self {
            ok: true,
            value,
            return_text,
            logs,
            error: None,
            timeout_detail: None,
        }
    }

    fn failure(error: impl Into<String>, logs: Vec<String>) -> Self {
        Self {
            ok: false,
            value: None,
            return_text: None,
            logs,
            error: Some(error.into()),
            timeout_detail: None,
        }
    }

    /// [`into_tool_result`](Self::into_tool_result), with a result over `inline_limit` bytes
    /// cut to a preview and saved whole to a file, so one large return cannot flood the model.
    async fn into_capped_tool_result(self, inline_limit: usize, ctx: &ToolCtx) -> ToolResult {
        let text = format_outcome(&self);
        if text.len() <= inline_limit {
            return self.into_tool_result();
        }
        // The saved primary result is typed JSON, independent of the display preview.
        // Trusted callers can recover value/logs without parsing formatted prose.
        let complete = json!({ "isError": !self.ok, "structuredContent": self.structured_value(), "text": [text] });
        let saved =
            write_temp_tool_output_file(&ctx.output_files, "result", "json", &complete.to_string())
                .await;
        let advice = format!(
            "Return only what you need, or raise maxChars (up to {MAX_INLINE_OVERRIDE_BYTES}) to receive more inline."
        );
        let note = match &saved {
            Ok(path) => format!(
                "Result truncated at {inline_limit} bytes. Full result ({} bytes) saved to: {}. {advice}",
                text.len(),
                path.display()
            ),
            Err(error) => format!(
                "Result truncated at {inline_limit} bytes. Full result ({} bytes) could not be saved to a BrowserOS output file: {error}. {advice}",
                text.len()
            ),
        };
        let mut structured = json!({
            "ok": self.ok,
            "logs": [],
            "writtenToFile": saved.is_ok(),
            "contentLength": text.len(),
        });
        if let Ok(path) = &saved {
            structured["path"] = json!(path.to_string_lossy());
        }
        if let Some(error) = &self.error {
            structured["error"] = json!(safe_prefix(error, inline_limit));
        }
        let mut result = text_result(
            format!("{}\n\n{note}", safe_prefix(&text, inline_limit)),
            Some(structured),
        );
        result.is_error = !self.ok;
        result
    }

    fn into_tool_result(self) -> ToolResult {
        let text = format_outcome(&self);
        let structured = self.structured_value();
        let mut result = text_result(text, Some(structured));
        result.is_error = !self.ok;
        result
    }

    fn structured_value(&self) -> Value {
        if self.ok {
            let mut object = Map::new();
            object.insert("ok".to_string(), json!(true));
            if let Some(value) = &self.value {
                object.insert("value".to_string(), value.clone());
            }
            object.insert("logs".to_string(), json!(self.logs));
            Value::Object(object)
        } else {
            json!({
                "ok": false,
                "logs": self.logs,
                "error": self.error,
            })
        }
    }
}

async fn execute_run(args: RunArgs, ctx: &ToolCtx) -> Result<RunOutcome, RunError> {
    ctx.throw_if_cancelled().map_err(|_| RunError::Cancelled)?;
    let logs = Arc::new(Mutex::new(CapturedLogs::default()));
    let duration = ctx
        .run_policy
        .resolve_timeout(args.timeout)
        .map_err(RunError::Engine)?;
    let timeout_ms = duration.as_millis();
    let deadline = Instant::now() + duration;
    let timeout_message: Arc<str> = Arc::from(format!("run exceeded {timeout_ms}ms"));
    let control = RunControl::new(ctx.cancel.clone(), deadline, timeout_message);
    let mut script_ctx = ctx.clone();
    script_ctx.within_script = true;
    let run = execute_quickjs(
        args.code,
        script_ctx,
        logs.clone(),
        control.clone(),
        duration,
    );
    tokio::select! {
        () = ctx.cancel.cancelled() => Err(RunError::Cancelled),
        // The limit is noted inside the branch: select drops the script's future, and with it
        // the calls it is waiting on, before the branch's handler runs.
        () = async {
            sleep_until(deadline).await;
            control.note_limit();
        } => Ok(control.timed_out(logs_snapshot(&logs))),
        result = run => result,
    }
}

/// Loads the host-provided helpers into the script context as `helpers.<name>`
/// after the SDK bootstrap. A broken helper is contained by its try/catch and
/// reported through the captured console; it never fails the run.
fn load_preloaded_helpers(ctx: &Ctx<'_>, helpers: &[HelperSource]) {
    // Always expose the namespace, even with nothing to load, so a script that
    // references `helpers.<name>` gets a clean `undefined` instead of a
    // `ReferenceError: helpers is not defined`.
    let _ = ctx
        .eval::<(), _>("globalThis.helpers = globalThis.helpers || {}; globalThis.__helperDepth = globalThis.__helperDepth || 0;")
        .catch(ctx);
    for helper in helpers {
        let name = serde_json::to_string(&helper.name).unwrap_or_else(|_| "\"helper\"".to_string());
        // Wrap so calls made inside the helper run at helperDepth > 0, tagging
        // their primitives as replayed; the depth is restored even if it throws.
        let snippet = format!(
            "try {{ const __fn = (\n{source}\n); helpers[{name}] = async (...args) => {{ globalThis.__helperDepth++; try {{ return await __fn(...args); }} finally {{ globalThis.__helperDepth--; }} }}; }} catch (e) {{ console.log('helper load failed: ' + {name} + ': ' + e); }}",
            source = helper.source,
        );
        let _ = ctx.eval::<(), _>(snippet).catch(ctx);
    }
}

async fn execute_quickjs(
    code: String,
    mut tool_ctx: ToolCtx,
    logs: SharedLogs,
    control: RunControl,
    duration: Duration,
) -> Result<RunOutcome, RunError> {
    let preloaded_helpers = std::mem::take(&mut tool_ctx.preloaded_helpers);
    let runtime = AsyncRuntime::new().map_err(engine_error)?;
    runtime.set_memory_limit(RUN_MEMORY_LIMIT_BYTES).await;
    runtime.set_max_stack_size(RUN_STACK_SIZE_BYTES).await;
    let interrupt_control = control.clone();
    let interrupt_deadline = std::time::Instant::now() + duration;
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            interrupt_control.is_cancelled() || std::time::Instant::now() >= interrupt_deadline
        })))
        .await;
    let context = AsyncContext::full(&runtime).await.map_err(engine_error)?;
    let result = context
        .async_with(async |ctx| {
            install_globals(&ctx, tool_ctx, logs.clone(), control.clone())?;
            ctx.eval::<(), _>(BOOTSTRAP_JS).catch(&ctx).map_err(|err| {
                RunError::Engine(format!(
                    "failed to initialize run runtime: {}",
                    js_error_message(&ctx, err)
                ))
            })?;
            load_preloaded_helpers(&ctx, &preloaded_helpers);

            let make_run: Function<'_> = ctx
                .globals()
                .get("__browserosMakeRunFunction")
                .catch(&ctx)
                .map_err(|err| RunError::Engine(js_error_message(&ctx, err)))?;
            let user_fn: Function<'_> = make_run
                .call((code,))
                .catch(&ctx)
                .map_err(|err| RunError::Syntax(js_error_message(&ctx, err)))?;
            let browser: Object<'_> = ctx
                .globals()
                .get("__browserosBrowser")
                .catch(&ctx)
                .map_err(|err| RunError::Engine(js_error_message(&ctx, err)))?;
            let console: Object<'_> = ctx
                .globals()
                .get("__browserosConsole")
                .catch(&ctx)
                .map_err(|err| RunError::Engine(js_error_message(&ctx, err)))?;
            let promise: Promise<'_> = match user_fn.call((browser, console)).catch(&ctx) {
                Ok(promise) => promise,
                Err(err) => {
                    if control.is_cancelled() {
                        return Err(RunError::Cancelled);
                    }
                    if control.past_deadline() {
                        return Ok(control.timed_out(logs_snapshot(&logs)));
                    }
                    return Ok(RunOutcome::failure(
                        js_error_message(&ctx, err),
                        logs_snapshot(&logs),
                    ));
                }
            };

            match promise.into_future::<JsValue<'_>>().await.catch(&ctx) {
                Ok(value) => match json_safe_value(&ctx, value) {
                    Ok((value, return_text)) => {
                        if control.is_cancelled() {
                            return Err(RunError::Cancelled);
                        }
                        if control.past_deadline() {
                            return Ok(control.timed_out(logs_snapshot(&logs)));
                        }
                        Ok(RunOutcome::success(
                            value,
                            return_text,
                            logs_snapshot(&logs),
                        ))
                    }
                    Err(JsonValueError::Limit(message)) => {
                        Ok(RunOutcome::failure(message, logs_snapshot(&logs)))
                    }
                    Err(JsonValueError::Js(err)) => {
                        Err(RunError::Engine(js_error_message(&ctx, err)))
                    }
                },
                Err(err) => {
                    if control.is_cancelled() {
                        Err(RunError::Cancelled)
                    } else if control.past_deadline() {
                        Ok(control.timed_out(logs_snapshot(&logs)))
                    } else {
                        Ok(RunOutcome::failure(
                            js_error_message(&ctx, err),
                            logs_snapshot(&logs),
                        ))
                    }
                }
            }
        })
        .await;
    runtime.set_interrupt_handler(None).await;
    result
}

/// The code a host-withheld feature is refused with (`CoreError::FeatureWithheld`, and a bound
/// task's `TargetError::ProfileWithheld`), whichever primitive met it.
const PLAN_WITHHELD: &str = "plan_feature_unavailable:";

fn install_globals<'js>(
    ctx: &Ctx<'js>,
    tool_ctx: ToolCtx,
    logs: SharedLogs,
    control: RunControl,
) -> Result<(), RunError> {
    // The JS/Rust boundary for native features: the SDK reads one flag per feature to decide
    // which exports to define. The flags only shape discovery; refusals stay in Rust.
    let mut features = NativeFeature::ALL
        .iter()
        .map(|feature| {
            (
                feature.key().to_string(),
                Value::Bool(tool_ctx.browser.supports(*feature)),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    // Not a native feature: the host decides, by attaching viewport state (hosted only).
    features.insert(
        "viewport".to_string(),
        Value::Bool(tool_ctx.browser.offers_viewport()),
    );
    let bridge = BrowserBridge {
        ctx: tool_ctx,
        control,
    };
    let call_bridge = {
        let bridge = bridge.clone();
        move |ctx: Ctx<'js>, method: String, args_json: String, from_helper: bool| {
            let bridge = bridge.clone();
            async move {
                match bridge.call(&method, &args_json, from_helper).await {
                    Ok(BrowserCallValue::Json(value)) => json_to_js(&ctx, value),
                    Ok(BrowserCallValue::Undefined) => Ok(JsValue::new_undefined(ctx.clone())),
                    Err(message) => Err(Exception::throw_message(&ctx, &message)),
                }
            }
        }
    };
    let push_log = move |ctx: Ctx<'js>, line: String| {
        push_log(&logs, line).map_err(|message| Exception::throw_message(&ctx, &message))
    };
    // Backs the JS setTimeout/sleep shims: the runtime is a bare rquickjs engine
    // with no timers, so bridge a fixed pause to a real async sleep. Capped to the
    // run budget; the run deadline still bounds total wall time.
    let max_sleep_ms = bridge.ctx.run_policy.wall_timeout().as_millis() as f64;
    let sleep_bridge = move |_ctx: Ctx<'js>, ms: f64| async move {
        let capped = ms.max(0.0).min(max_sleep_ms) as u64;
        tokio::time::sleep(Duration::from_millis(capped)).await;
    };
    let globals = ctx.globals();
    globals
        .set(
            "__browserosFeatures",
            json_to_js(ctx, Value::Object(features))
                .catch(ctx)
                .map_err(|err| RunError::Engine(js_error_message(ctx, err)))?,
        )
        .catch(ctx)
        .map_err(|err| RunError::Engine(js_error_message(ctx, err)))?;
    globals
        .set("__browserosCall", Func::from(Async(call_bridge)))
        .catch(ctx)
        .map_err(|err| RunError::Engine(js_error_message(ctx, err)))?;
    globals
        .set("__browserosSleep", Func::from(Async(sleep_bridge)))
        .catch(ctx)
        .map_err(|err| RunError::Engine(js_error_message(ctx, err)))?;
    globals
        .set("__browserosPushLog", Func::from(push_log))
        .catch(ctx)
        .map_err(|err| RunError::Engine(js_error_message(ctx, err)))?;
    Ok(())
}

impl BrowserBridge {
    /// The page a primitive works on and the method a host classifies it by. Raw CDP is named by
    /// the CDP method it sends (`cdp:Page.navigate`), and a raw call to a page session is
    /// resolved to that page, so the host sees what it actually does to which page.
    async fn page_work(
        &self,
        method: &str,
        args: &[Value],
        page: Option<u32>,
    ) -> (Option<u32>, String) {
        match method {
            "cdp" => {
                let cdp_method = args.first().and_then(Value::as_str).unwrap_or_default();
                let page = match args.get(2).and_then(Value::as_str) {
                    Some(session) => self
                        .ctx
                        .browser
                        .page_for_session(&SessionId::from(session))
                        .await
                        .map(|page| page.0),
                    None => None,
                };
                (page, format!("cdp:{cdp_method}"))
            }
            "cdpJsonForPage" => {
                let cdp_method = args.get(1).and_then(Value::as_str).unwrap_or_default();
                (page, format!("cdp:{cdp_method}"))
            }
            _ => (page, method.to_string()),
        }
    }

    /// Raw `Input.*` from a script lowers the working overlay's shield like neo's own input.
    async fn held<T>(
        &self,
        page: Option<PageId>,
        send: impl Future<Output = Result<T, browseros_core::CoreError>>,
    ) -> Result<T, browseros_core::CoreError> {
        let Some(page) = page.filter(|_| overlay::enabled()) else {
            return send.await;
        };
        match self.ctx.browser.page_session(page).await {
            Ok(page) => overlay::with_yield(&page.session, Box::pin(send)).await,
            Err(_) => send.await,
        }
    }

    /// The page a primitive fills a card into, including raw
    /// `browser.cdp(method, params, sessionId)` sent to a page's session.
    async fn card_fill_page(&self, method: &str, args: &[Value]) -> Option<u32> {
        if let Some(page) = crate::tools::sensitive::primitive_card_fill_page(method, args) {
            return Some(page);
        }
        if method != "cdp" || !crate::tools::sensitive::fills_card(args.first()?.as_str()?) {
            return None;
        }
        let session = SessionId::from(args.get(2)?.as_str()?.to_owned());
        self.ctx
            .browser
            .page_for_session(&session)
            .await
            .map(|page| page.0)
    }

    async fn call(
        &self,
        method: &str,
        args_json: &str,
        from_helper: bool,
    ) -> Result<BrowserCallValue, String> {
        let args = parse_bridge_args(args_json)?;
        let page = target_page(method, &args);
        let tracked = self.control.track(method, page);
        // Mark before host authorization/native gating: even a rejected call may
        // have a password or card literal in its parent script or serialized CDP input.
        let sensitive_input = crate::tools::sensitive::is_sensitive_primitive(method, &args);
        if sensitive_input && let Some(hook) = &self.ctx.inner_call_hook {
            hook.mark_sensitive_input();
        }
        // Kept for the audit record and the self-healing distiller; dispatch
        // consumes the owned args below.
        let recorded_args = Value::Array(args.clone());
        if let Some(hook) = &self.ctx.inner_call_hook {
            hook.authorize(page).await?;
            if let Some(card_page) = self.card_fill_page(method, &args).await {
                hook.hold_card_data(card_page).await;
            }
        }
        // Tool-backed primitives restore inside execute_tool; taking the page twice would wait
        // on itself.
        let viewport = match page {
            Some(page) if restores_viewport(method) => Some(
                self.control
                    .race(self.ctx.browser.prepare_viewport(PageId(page)))
                    .await?,
            ),
            _ => None,
        };
        let (work_page, work_method) = self.page_work(method, &args, page).await;
        tracked.describe(&work_method, work_page.or(page));
        let working_page = match (work_page, &self.ctx.inner_call_hook) {
            (Some(page), Some(hook)) => {
                hook.begin_page_work(&work_method, page).await?;
                Some(page)
            }
            _ => None,
        };
        let started = Instant::now();
        // Boxed: dispatch is one state machine sized by its largest SDK arm, and an unboxed
        // copy of it on the worker's stack overflows a debug build's 2 MiB worker thread.
        let outcome = Box::pin(self.dispatch(method, args)).await;
        drop(viewport);
        if let (Some(page), Some(hook)) = (working_page, &self.ctx.inner_call_hook) {
            hook.end_page_work(page).await;
        }
        if let Some(hook) = &self.ctx.inner_call_hook {
            if method == "pages.newPage"
                && let Ok(BrowserCallValue::Json(Value::Number(number))) = &outcome
                && let Some(page_id) = number.as_u64().and_then(|value| u32::try_from(value).ok())
            {
                hook.on_page_created(page_id).await;
            }
            let output_token_estimate = match &outcome {
                Ok(BrowserCallValue::Json(value)) => {
                    crate::token_estimate::estimate_json_output_tokens(value)
                }
                Ok(BrowserCallValue::Undefined) | Err(_) => 0,
            };
            hook.record(InnerCallRecord {
                method,
                page,
                args: &recorded_args,
                from_helper,
                is_error: outcome.is_err(),
                plan_withheld: matches!(&outcome, Err(error) if error.contains(PLAN_WITHHELD)),
                file_chooser_open: matches!(&outcome, Ok(BrowserCallValue::Json(value)) if value["fileChooserOpen"] == true),
                duration_ms: started.elapsed().as_millis() as i64,
                output_token_estimate,
            })
            .await;
        }
        outcome
    }

    /// Returns control when input opens a JavaScript dialog or intercepted file chooser.
    /// Dialogs can prevent the input ack altogether; chooser notifications can follow it,
    /// so both the outstanding action and its completed path observe the shared state.
    async fn race_input<F, T>(
        &self,
        page_id: &PageId,
        activates: bool,
        future: F,
    ) -> Result<Option<T>, String>
    where
        F: Future<Output = Result<T, browseros_core::CoreError>>,
    {
        let signals = self.ctx.browser.signals().clone();
        let page = page_id.clone();
        let dialog = async move {
            while signals.pending_dialog(&page).is_none() {
                if self
                    .ctx
                    .browser
                    .files()
                    .pending_chooser(page.clone())
                    .await
                    .map_err(|error| error.to_string())?
                    .is_some()
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            Ok::<(), String>(())
        };
        tokio::select! {
            biased;
            result = self.control.race(future) => {
                let value = result?;
                let files = self.ctx.browser.files();
                // Native mouse/key input can post a chooser after its ack. Hover, scroll
                // and semantic selection only read pending state, without waiting.
                let chooser = if activates {
                    self.control.race(files.chooser_after_action(page_id.clone())).await?
                } else {
                    self.control.race(files.pending_chooser(page_id.clone())).await?
                };
                if chooser.is_some() { Ok(None) } else { Ok(Some(value)) }
            },
            interrupted = dialog => {
                interrupted?;
                // The dialog race cancels the action future before its guarded
                // handle returns. Re-admit before exposing global page signals.
                if self.ctx.browser.binding().is_some() {
                    self.control.race(self.ctx.browser.page(page_id.clone())).await?;
                }
                Ok(None)
            },
        }
    }

    /// Report pending interaction state without exposing its native node/session handle.
    /// File selection and JavaScript-dialog resolution retain their existing tool seams.
    async fn interaction_open_value(&self, page_id: &PageId) -> Result<BrowserCallValue, String> {
        match self.ctx.browser.signals().pending_dialog(page_id) {
            Some(dialog) => Ok(BrowserCallValue::Json(json!({
                "dialogOpen": true,
                "kind": dialog.kind,
                "message": dialog.message,
            }))),
            None => {
                let result = crate::framework::pending_file_chooser_result(
                    &self.ctx,
                    page_id.clone(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                Ok(match result.and_then(|result| result.structured_content) {
                    Some(value) => BrowserCallValue::Json(value),
                    None => BrowserCallValue::Undefined,
                })
            }
        }
    }

    async fn dispatch(&self, method: &str, args: Vec<Value>) -> Result<BrowserCallValue, String> {
        match method {
            "pages.list" => {
                let listing = self.control.race(self.ctx.browser.list_pages()).await?;
                let mut values: Vec<Value> = listing.pages.iter().map(page_json).collect();
                if let Some(hook) = &self.ctx.inner_call_hook {
                    values = hook.annotate_pages(&values).await;
                }
                Ok(BrowserCallValue::Json(Value::Array(values)))
            }
            "pages.newPage" => {
                let url = string_arg(&args, 0, "url")?;
                let opts = optional_object_arg(&args, 1)?;
                if opts.is_some_and(|options| options.contains_key("hidden")) {
                    return Err("pages.newPage: hidden is no longer supported".to_string());
                }
                let window_id = optional_i64_field(opts, "windowId")?.map(WindowId);
                let tab_group_id = self
                    .control
                    .race(super::page_creation::tab_group_for_creation(
                        &self.ctx,
                        optional_string_field(opts, "tabGroupId")?,
                        window_id,
                    ))
                    .await?;
                let page_id = self
                    .control
                    .race(self.ctx.browser.new_page(
                        &url,
                        NewPageOptions {
                            // Always a background tab: an agent must never switch
                            // the user's tab. A `background` option is ignored
                            // rather than rejected so older scripts keep working.
                            background: Some(true),
                            window_id,
                            tab_group_id,
                            browser_context_id: None,
                        },
                    ))
                    .await?;
                Ok(BrowserCallValue::Json(json!(page_id.page_id.0)))
            }
            "pages.close" => {
                let page_id = page_arg(&args, 0)?;
                self.control
                    .race(self.ctx.browser.close_page(page_id))
                    .await?;
                Ok(BrowserCallValue::Undefined)
            }
            "pages.getInfo" => {
                let page_id = page_arg(&args, 0)?;
                let info = self
                    .control
                    .race(self.ctx.browser.refresh_page(page_id))
                    .await?;
                Ok(BrowserCallValue::Json(
                    info.map(|page| page_json(&page)).unwrap_or(Value::Null),
                ))
            }
            "observe.snapshot" => {
                let page_id = page_arg(&args, 0)?;
                let opts = optional_object_arg(&args, 1)?;
                let options = snapshot_options(opts)?;
                let observer = self.control.race(self.ctx.browser.observe(page_id)).await?;
                let snapshot = self
                    .control
                    .race(observer.snapshot_with_options(options))
                    .await?;
                let mut value = json!({
                    "text": snapshot.text,
                    "refs": refs_json(&snapshot.refs),
                    "url": snapshot.url,
                });
                insert_coverage(&mut value, &snapshot.coverage, &[]);
                Ok(BrowserCallValue::Json(value))
            }
            "observe.diff" => {
                let page_id = page_arg(&args, 0)?;
                let observer = self.control.race(self.ctx.browser.observe(page_id)).await?;
                let diff = self.control.race(observer.diff()).await?;
                Ok(BrowserCallValue::Json(diff_json(&diff)))
            }
            "observe.resolveRef" => {
                let page_id = page_arg(&args, 0)?;
                let ref_id = string_arg(&args, 1, "ref")?;
                let observer = self.control.race(self.ctx.browser.observe(page_id)).await?;
                let resolved = self
                    .control
                    .race(observer.resolve_ref(&Ref(ref_id)))
                    .await?;
                Ok(BrowserCallValue::Json(json!({
                    "backendNodeId": resolved.backend_node_id,
                    "sessionId": resolved.session.session_id().map(ToString::to_string),
                })))
            }
            "input.click" => {
                let (page_id, ref_id) = page_ref_args(&args)?;
                if args.len() != 2 {
                    return Err("click(ref) does not accept options; recovery is automatic.".into());
                }
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                let outcome = self
                    .race_input(
                        &page_id,
                        true,
                        input.click(&Ref(ref_id), ClickOptions::default()),
                    )
                    .await?;
                let value = match outcome {
                    Some(_) => BrowserCallValue::Undefined,
                    None => self.interaction_open_value(&page_id).await?,
                };
                if let Some((delivery, notice)) =
                    super::click_feedback::fallback_feedback(input.dom_fallback_status())
                {
                    // Interaction responses are objects; preserve the dialog or
                    // chooser alongside delivery instead of replacing either.
                    let mut value = match value {
                        BrowserCallValue::Json(value) => value,
                        BrowserCallValue::Undefined => json!({}),
                    };
                    value["click"] = delivery;
                    value["domFallback"] = json!(true);
                    value["notice"] = json!(notice);
                    return Ok(BrowserCallValue::Json(value));
                }
                Ok(value)
            }

            "input.fill" => {
                let (page_id, ref_id) = page_ref_args(&args)?;
                let value = string_arg(&args, 2, "value")?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(&page_id, true, input.fill(&Ref(ref_id), &value, true))
                    .await?
                {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.type" => {
                let page_id = page_arg(&args, 0)?;
                let text = string_arg(&args, 1, "text")?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(&page_id, true, input.type_text(&text))
                    .await?
                {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.insertText" => {
                let page_id = page_arg(&args, 0)?;
                let text = string_arg(&args, 1, "text")?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(&page_id, true, input.insert_text(&text))
                    .await?
                {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.press" => {
                let page_id = page_arg(&args, 0)?;
                let key = string_arg(&args, 1, "key")?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self.race_input(&page_id, true, input.press(&key)).await? {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.hover" => {
                let (page_id, ref_id) = page_ref_args(&args)?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(&page_id, false, input.hover(&Ref(ref_id)))
                    .await?
                {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.selectOption" => {
                let (page_id, ref_id) = page_ref_args(&args)?;
                let value = string_arg(&args, 2, "value")?;
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(&page_id, false, input.select_option(&Ref(ref_id), &value))
                    .await?
                {
                    Some(selected) => Ok(BrowserCallValue::Json(json!(selected))),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "input.scroll" => {
                let page_id = page_arg(&args, 0)?;
                let direction = scroll_direction(&string_arg(&args, 1, "dir")?)?;
                let amount = optional_f64_arg(&args, 2).unwrap_or(3.0).round() as i64;
                let ref_id = optional_string_arg(&args, 3)?.map(Ref);
                let input = self
                    .control
                    .race(self.ctx.browser.input(page_id.clone()))
                    .await?;
                match self
                    .race_input(
                        &page_id,
                        false,
                        input.scroll(direction, amount, ref_id.as_ref()),
                    )
                    .await?
                {
                    Some(_) => Ok(BrowserCallValue::Undefined),
                    None => self.interaction_open_value(&page_id).await,
                }
            }
            "nav.goto" => {
                let page_id = page_arg(&args, 0)?;
                let url = string_arg(&args, 1, "url")?;
                let nav = self.control.race(self.ctx.browser.nav(page_id)).await?;
                let outcome = self.control.race(nav.goto(&url)).await?;
                Ok(BrowserCallValue::Json(if outcome.download {
                    json!({ "download": true })
                } else {
                    json!({ "status": outcome.status })
                }))
            }
            "nav.back" => {
                let page_id = page_arg(&args, 0)?;
                let nav = self.control.race(self.ctx.browser.nav(page_id)).await?;
                let navigated = self.control.race(nav.back()).await?;
                Ok(BrowserCallValue::Json(json!({ "navigated": navigated })))
            }
            "nav.forward" => {
                let page_id = page_arg(&args, 0)?;
                let nav = self.control.race(self.ctx.browser.nav(page_id)).await?;
                let navigated = self.control.race(nav.forward()).await?;
                Ok(BrowserCallValue::Json(json!({ "navigated": navigated })))
            }
            "nav.reload" => {
                let page_id = page_arg(&args, 0)?;
                let nav = self.control.race(self.ctx.browser.nav(page_id)).await?;
                self.control.race(nav.reload()).await?;
                Ok(BrowserCallValue::Undefined)
            }
            "cdp" => {
                let method = string_arg(&args, 0, "method")?;
                let params = optional_json_arg(&args, 1).unwrap_or_else(|| json!({}));
                let session_id = optional_string_arg(&args, 2)?.map(SessionId::from);
                let page_id = match &session_id {
                    Some(session) if is_input_method(&method) => {
                        self.ctx.browser.page_for_session(session).await
                    }
                    _ => None,
                };
                let send = self.ctx.browser.cdp(&method, params, session_id.as_ref());
                let value = self.control.race(self.held(page_id, send)).await?;
                Ok(BrowserCallValue::Json(value))
            }
            "cdpJsonForPage" => {
                let page_id = page_arg(&args, 0)?;
                let method = string_arg(&args, 1, "method")?;
                let params_json = string_arg(&args, 2, "paramsJson")?;
                let held_page = is_input_method(&method).then(|| page_id.clone());
                let send = self
                    .ctx
                    .browser
                    .cdp_json_for_page(page_id, &method, &params_json);
                let raw = self.control.race(self.held(held_page, send)).await?;
                let value = serde_json::from_str(&raw).map_err(|err| err.to_string())?;
                Ok(BrowserCallValue::Json(value))
            }
            "helpers.save" => {
                let name = string_arg(&args, 0, "name")?;
                let source = string_arg(&args, 1, "source")?;
                let opts = optional_object_arg(&args, 2)?;
                let host = self.resolve_helper_host(opts).await?;
                self.helper_hook()?
                    .save_helper(&host, &name, &source)
                    .await?;
                Ok(BrowserCallValue::Json(
                    json!({ "saved": name, "host": host }),
                ))
            }
            "helpers.list" => {
                let opts = optional_object_arg(&args, 0)?;
                let host = self.resolve_helper_host(opts).await?;
                let helpers = self.helper_hook()?.list_helpers(&host).await;
                Ok(BrowserCallValue::Json(
                    json!({ "host": host, "helpers": helpers }),
                ))
            }
            "helpers.read" => {
                let name = string_arg(&args, 0, "name")?;
                let opts = optional_object_arg(&args, 1)?;
                let host = self.resolve_helper_host(opts).await?;
                match self.helper_hook()?.read_helper(&host, &name).await {
                    Some(source) => Ok(BrowserCallValue::Json(Value::String(source))),
                    None => Ok(BrowserCallValue::Json(Value::Null)),
                }
            }
            "viewport.set" => {
                let page_id = page_arg(&args, 0)?;
                let mut raw = optional_object_arg(&args, 1)?.cloned().unwrap_or_default();
                raw.insert("page".to_string(), json!(page_id.0));
                let (page_id, request) = super::viewport::parse_for_script(Value::Object(raw))?;
                let report = self
                    .control
                    .race(
                        self.ctx
                            .browser
                            .set_viewport(page_id, request, &self.ctx.cancel),
                    )
                    .await?;
                Ok(BrowserCallValue::Json(super::viewport::report_json(
                    &report,
                )))
            }
            method if method.starts_with("tool:") => {
                let tool_name = &method["tool:".len()..];
                self.run_tool(tool_name, build_tool_args(&args)).await
            }
            _ => Err(format!("Unknown browser method {method}")),
        }
    }

    /// The injected hook, or an error surfaced to the script when helpers are
    /// unavailable (no host attached, e.g. a unit-test context).
    fn helper_hook(&self) -> Result<&Arc<dyn crate::framework::InnerCallHook>, String> {
        self.ctx
            .inner_call_hook
            .as_ref()
            .ok_or_else(|| "helpers are not available in this context".to_string())
    }

    /// Resolves the helper host bucket from `{ host }` (explicit) or `{ page }`
    /// (the page's URL, host-side). One is required.
    async fn resolve_helper_host(
        &self,
        opts: Option<&Map<String, Value>>,
    ) -> Result<String, String> {
        if let Some(host) = optional_string_field(opts, "host")? {
            return Ok(host);
        }
        if let Some(page) = optional_i64_field(opts, "page")? {
            let page = u32::try_from(page).map_err(|_| "page id is out of range".to_string())?;
            self.control
                .race(self.ctx.browser.page(PageId(page)))
                .await?;
            if let Some(host) = self.helper_hook()?.resolve_host(page).await {
                return Ok(host);
            }
            return Err(format!(
                "no host for page {page}; navigate to a site first or pass an explicit host"
            ));
        }
        Err("helpers need a host: pass { host } or { page }".to_string())
    }

    /// Dispatches a tool-backed primitive through the real tool handler so the
    /// SDK reaches full parity without reimplementing each tool. The inner-call
    /// hook already wrapped this via `call`, so `execute_tool` runs the handler
    /// with the same ctx.
    async fn run_tool(&self, tool_name: &str, args: Value) -> Result<BrowserCallValue, String> {
        // Reading status can recover a stale selection, but a nested mutation
        // would make script intent disagree with its immutable execution view.
        if tool_name == "browser_target" && args.get("action").is_some_and(|action| action != "get")
        {
            return Err(browseros_core::TargetError::ChangeInRun.to_string());
        }
        let def = tool_def(tool_name).ok_or_else(|| format!("Unknown tool {tool_name}"))?;
        let result = execute_tool(&def, args, &self.ctx)
            .await
            .map_err(|err| err.to_string())?;
        if result.is_error {
            return Err(tool_result_text(&result));
        }
        // Text-producing primitives return their text, not the metadata: a
        // script wants the markdown from read and the matching lines from grep,
        // not { format, path, contentLength }.
        if matches!(tool_name, "read" | "grep") {
            return Ok(BrowserCallValue::Json(Value::String(tool_result_text(
                &result,
            ))));
        }
        Ok(match result.structured_content {
            Some(value) => BrowserCallValue::Json(value),
            None => {
                let text = tool_result_text(&result);
                if text.is_empty() {
                    BrowserCallValue::Undefined
                } else {
                    BrowserCallValue::Json(Value::String(text))
                }
            }
        })
    }
}

/// Resolves a tool-backed primitive name to its definition. Only the tools that
/// are not already covered by the session-direct SDK are routable.
fn tool_def(name: &str) -> Option<ToolDef> {
    use crate::tools;
    Some(match name {
        "read" => tools::read::definition(),
        "grep" => tools::grep::definition(),
        "wait" => tools::wait::definition(),
        "screenshot" => tools::screenshot::definition(),
        "evaluate_in_page" => tools::evaluate_in_page::definition(),
        "download" => tools::download::definition(),
        "pdf" => tools::pdf::definition(),
        "upload" => tools::upload::definition(),
        "tab_groups" => tools::tab_groups::definition(),
        "windows" => tools::windows::definition(),
        // `act` backs the handle's check/uncheck/focus/drag, the coordinate
        // variants and the dialog pair, so the SDK reaches every act kind.
        "act" => tools::act::definition(),
        "history" => tools::history::definition(),
        "credentials" => tools::credentials::definition(),
        "payment_cards" => tools::payment_cards::definition(),
        "browser_profiles" => tools::browser_profiles::definition(),
        "browser_target" => tools::browser_target::definition(),
        _ => return None,
    })
}

/// Builds a tool's argument object from the SDK call arguments. Page-scoped
/// primitives pass `[pageId, opts]`; page-less ones pass `[opts]`.
fn build_tool_args(args: &[Value]) -> Value {
    match args.first() {
        Some(Value::Number(page)) => {
            let mut object = args
                .get(1)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            object.insert("page".to_string(), Value::Number(page.clone()));
            Value::Object(object)
        }
        Some(object @ Value::Object(_)) => object.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// Snapshot presentation options from `page.snapshot({ mode, depth })`. Depth is
/// clamped the same way the granular snapshot tool clamps it.
fn snapshot_options(opts: Option<&Map<String, Value>>) -> Result<SnapshotOptions, String> {
    let mode = match optional_string_field(opts, "mode")?.as_deref() {
        None | Some("full") => SnapshotMode::Full,
        Some("interactive") => SnapshotMode::Interactive,
        Some(other) => {
            return Err(format!(
                "snapshot: mode must be \"full\" or \"interactive\", got {other:?}"
            ));
        }
    };
    let depth = opts
        .and_then(|object| object.get("depth"))
        .and_then(Value::as_f64)
        .filter(|depth| depth.is_finite())
        .map(|depth| depth.floor().clamp(1.0, 100.0) as usize);
    Ok(SnapshotOptions { mode, depth })
}

fn tool_result_text(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            rmcp::model::ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_bridge_args(args_json: &str) -> Result<Vec<Value>, String> {
    serde_json::from_str::<Vec<Value>>(args_json)
        .map_err(|err| format!("Invalid browser call arguments: {err}"))
}

/// The page a bridge primitive targets, for the ownership hook. Page-scoped
/// SDK helpers (`observe`/`input`/`nav` and the page-first `pages`/`cdp`
/// variants) carry the page id as their first argument; the rest address no
/// specific page.
fn target_page(method: &str, args: &[Value]) -> Option<u32> {
    if matches!(method, "tool:credentials" | "tool:payment_cards")
        && args.first().is_some_and(Value::is_object)
    {
        return args
            .first()?
            .get("page")?
            .as_u64()
            .and_then(|page| u32::try_from(page).ok());
    }
    let page_first = method.starts_with("observe.")
        || method.starts_with("input.")
        || method.starts_with("nav.")
        || method.starts_with("tool:")
        || matches!(
            method,
            "pages.close" | "pages.getInfo" | "cdpJsonForPage" | "viewport.set"
        );
    if !page_first {
        return None;
    }
    args.first()
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

/// Direct primitives that read, capture or act on a page restore its fixed viewport first.
fn restores_viewport(method: &str) -> bool {
    method.starts_with("observe.")
        || method.starts_with("input.")
        || method.starts_with("nav.")
        || method == "cdpJsonForPage"
}

fn page_arg(args: &[Value], index: usize) -> Result<PageId, String> {
    let raw = args
        .get(index)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("pageId argument {index} is required"))?;
    let page_id = u32::try_from(raw).map_err(|_| format!("pageId {raw} is out of range"))?;
    Ok(PageId(page_id))
}

fn page_ref_args(args: &[Value]) -> Result<(PageId, String), String> {
    Ok((page_arg(args, 0)?, string_arg(args, 1, "ref")?))
}

fn string_arg(args: &[Value], index: usize, name: &str) -> Result<String, String> {
    args.get(index)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| format!("{name} argument is required"))
}

fn optional_string_arg(args: &[Value], index: usize) -> Result<Option<String>, String> {
    match args.get(index) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("argument {index} must be a string")),
    }
}

fn optional_f64_arg(args: &[Value], index: usize) -> Option<f64> {
    args.get(index).and_then(Value::as_f64)
}

fn optional_json_arg(args: &[Value], index: usize) -> Option<Value> {
    match args.get(index) {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.clone()),
    }
}

fn optional_object_arg(
    args: &[Value],
    index: usize,
) -> Result<Option<&Map<String, Value>>, String> {
    match args.get(index) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(value)) => Ok(Some(value)),
        Some(_) => Err(format!("argument {index} must be an object")),
    }
}

fn optional_i64_field(
    object: Option<&Map<String, Value>>,
    name: &str,
) -> Result<Option<i64>, String> {
    match object.and_then(|object| object.get(name)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{name} must be an integer")),
        Some(_) => Err(format!("{name} must be an integer")),
    }
}

fn optional_string_field(
    object: Option<&Map<String, Value>>,
    name: &str,
) -> Result<Option<String>, String> {
    match object.and_then(|object| object.get(name)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{name} must be a string")),
    }
}

fn scroll_direction(value: &str) -> Result<ScrollDirection, String> {
    match value {
        "up" => Ok(ScrollDirection::Up),
        "down" => Ok(ScrollDirection::Down),
        "left" => Ok(ScrollDirection::Left),
        "right" => Ok(ScrollDirection::Right),
        _ => Err(format!("Unknown scroll direction {value}")),
    }
}

fn refs_json(refs: &browseros_core::snapshot::RefMap) -> Value {
    Value::Array(
        refs.entries_in_order()
            .into_iter()
            .map(|entry| {
                let mut value = json!({
                    "ref": entry.ref_id.as_str(),
                    "backendNodeId": entry.backend_node_id,
                    "role": entry.role,
                    "name": entry.name,
                    "nth": entry.nth,
                });
                if let (Value::Object(object), Some(frame_id)) = (&mut value, &entry.frame_id) {
                    object.insert("frameId".to_string(), json!(frame_id.as_str()));
                }
                value
            })
            .collect(),
    )
}

fn diff_json(diff: &browseros_core::snapshot::SnapshotDiff) -> Value {
    let mut value = json!({
        "text": diff.text,
        "added": diff.added,
        "removed": diff.removed,
        "changed": diff.changed,
    });
    if let Value::Object(object) = &mut value {
        if let Some(before_url) = &diff.before_url {
            object.insert("beforeUrl".to_string(), json!(before_url));
        }
        if let Some(after_url) = &diff.after_url {
            object.insert("afterUrl".to_string(), json!(after_url));
        }
    }
    insert_coverage(&mut value, &diff.coverage, &diff.uncompared);
    value
}

fn json_to_js<'js>(ctx: &Ctx<'js>, value: Value) -> rquickjs::Result<JsValue<'js>> {
    match value {
        Value::Null => Ok(JsValue::new_null(ctx.clone())),
        Value::Bool(value) => Ok(JsValue::new_bool(ctx.clone(), value)),
        Value::Number(value) => Ok(JsValue::new_number(
            ctx.clone(),
            value.as_f64().unwrap_or_default(),
        )),
        Value::String(value) => value.into_js(ctx),
        Value::Array(values) => {
            let array = Array::new(ctx.clone())?;
            for (index, value) in values.into_iter().enumerate() {
                array.set(index, json_to_js(ctx, value)?)?;
            }
            Ok(array.into_value())
        }
        Value::Object(values) => {
            let object = Object::new(ctx.clone())?;
            for (key, value) in values {
                object.set(key, json_to_js(ctx, value)?)?;
            }
            Ok(object.into_value())
        }
    }
}

fn json_safe_value<'js>(
    ctx: &Ctx<'js>,
    value: JsValue<'js>,
) -> Result<(Option<Value>, Option<String>), JsonValueError<'js>> {
    let encode: Function<'_> = ctx
        .globals()
        .get("__browserosJsonSafeString")
        .catch(ctx)
        .map_err(JsonValueError::Js)?;
    let encoded: Option<String> = encode
        .call((value.clone(),))
        .catch(ctx)
        .map_err(JsonValueError::Js)?;
    let Some(encoded) = encoded else {
        return Ok((None, None));
    };
    if encoded.len() > MAX_RETURN_VALUE_BYTES {
        return Err(JsonValueError::Limit(format!(
            "run return value exceeded {MAX_RETURN_VALUE_BYTES} byte limit"
        )));
    }
    let display: Function<'_> = ctx
        .globals()
        .get("__browserosSafeStringify")
        .catch(ctx)
        .map_err(JsonValueError::Js)?;
    let return_text: String = display
        .call((value,))
        .catch(ctx)
        .map_err(JsonValueError::Js)?;
    let value = serde_json::from_str(&encoded).map_err(|err| {
        JsonValueError::Js(CaughtError::Error(rquickjs::Error::new_from_js_message(
            "string",
            "JSON",
            err.to_string(),
        )))
    })?;
    Ok((Some(value), Some(return_text)))
}

fn js_error_message<'js>(ctx: &Ctx<'js>, error: CaughtError<'js>) -> String {
    match error {
        CaughtError::Error(error) => error.to_string(),
        CaughtError::Exception(exception) => {
            exception.message().unwrap_or_else(|| exception.to_string())
        }
        CaughtError::Value(value) => js_value_string(ctx, value),
    }
}

fn js_value_string<'js>(ctx: &Ctx<'js>, value: JsValue<'js>) -> String {
    if value.is_undefined() {
        return "undefined".to_string();
    }
    if value.is_null() {
        return "null".to_string();
    }
    if let Some(value) = value.as_bool() {
        return value.to_string();
    }
    if let Some(value) = value.as_number() {
        return value.to_string();
    }
    if let Ok(value) = String::from_js(ctx, value.clone()) {
        return value;
    }
    let string_constructor: rquickjs::Result<Function<'_>> = ctx.globals().get("String");
    match string_constructor.and_then(|func| func.call((value,))) {
        Ok(value) => value,
        Err(err) => err.to_string(),
    }
}

fn format_outcome(outcome: &RunOutcome) -> String {
    let mut sections = Vec::new();
    if let Some(error) = &outcome.error {
        sections.push(format!("error: {error}"));
        if let Some(detail) = &outcome.timeout_detail {
            sections.push(detail.clone());
        }
    } else {
        sections.push("ok".to_string());
        if let Some(value) = &outcome.return_text {
            sections.push(format!("return: {value}"));
        }
    }
    if !outcome.logs.is_empty() {
        sections.push(format!("logs:\n{}", outcome.logs.join("\n")));
    }
    sections.join("\n")
}

fn logs_snapshot(logs: &SharedLogs) -> Vec<String> {
    logs.lock()
        .map(|logs| logs.entries.clone())
        .unwrap_or_else(|_| Vec::new())
}

fn push_log(logs: &SharedLogs, line: String) -> Result<(), String> {
    let mut logs = logs
        .lock()
        .map_err(|_| "run log capture unavailable".to_string())?;
    if let Some(message) = &logs.limit_message {
        return Err(message.clone());
    }
    if logs.entries.len() >= MAX_LOG_ENTRIES
        || logs.bytes.saturating_add(line.len()) > MAX_LOG_BYTES
    {
        let message = format!(
            "run console output exceeded limit (max {MAX_LOG_ENTRIES} entries, {MAX_LOG_BYTES} bytes)"
        );
        logs.limit_message = Some(message.clone());
        return Err(message);
    }
    logs.bytes = logs.bytes.saturating_add(line.len());
    logs.entries.push(line);
    Ok(())
}

fn engine_error(error: rquickjs::Error) -> RunError {
    RunError::Engine(error.to_string())
}

fn is_input_method(method: &str) -> bool {
    method.starts_with("Input.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framework::InnerCallHook;
    use crate::{
        framework::{BrowserToolDefaults, BrowserToolOptions, ToolCtx, execute_tool},
        output_file::create_browser_output_file_access,
        tests::{check_fixed_fixture_epoch, select_fixture_tab},
    };
    use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
    use browseros_core::{
        BrowserSession, BrowserSessionHooks, BrowserView, CdpConnection, WindowId,
    };
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tokio::sync::{broadcast, mpsc};
    use tokio_util::sync::CancellationToken;

    /// Script fixture with an immutable transport epoch, including guarded creation readbacks.
    struct RunFakeConnection {
        sender: broadcast::Sender<Arc<CdpEvent>>,
        targeted: TargetedEvents,
        state: Arc<Mutex<RunFakeState>>,
    }

    #[derive(Default)]
    struct RunFakeState {
        create_tab_params: Vec<Value>,
        add_group_params: Vec<Value>,
        created_tab: Option<Value>,
        /// Keyboard input the page received, in order: (method, params).
        keyboard: Vec<(String, Value)>,
    }

    impl RunFakeConnection {
        fn new() -> Self {
            let (sender, _receiver) = broadcast::channel(8);
            Self {
                sender,
                targeted: TargetedEvents::default(),
                state: Arc::new(Mutex::new(RunFakeState::default())),
            }
        }

        fn create_tab_params(&self) -> Vec<Value> {
            self.state
                .lock()
                .map(|state| state.create_tab_params.clone())
                .unwrap_or_default()
        }

        fn add_group_params(&self) -> Vec<Value> {
            self.state
                .lock()
                .map(|state| state.add_group_params.clone())
                .unwrap_or_default()
        }

        fn tabs(&self) -> Vec<Value> {
            let mut tabs = vec![fake_tab_json(
                7,
                "target-7",
                "https://example.com",
                "Example",
                1,
                0,
            )];
            if let Some(tab) = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .created_tab
                .clone()
            {
                tabs.push(tab);
            }
            tabs
        }

        fn emit(&self, method: &str, params: Value, session_id: Option<&str>) {
            let event = CdpEvent {
                method: method.to_string(),
                params,
                session_id: session_id.map(SessionId::from),
            };
            if let Some(event) = self.targeted.deliver(event) {
                let _ = self.sender.send(Arc::new(event));
            }
        }
    }

    impl CdpConnection for RunFakeConnection {
        fn send<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            _session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            let state = self.state.clone();
            Box::pin(async move {
                match method {
                    "Browser.getTabs" => Ok(json!({ "tabs": self.tabs() })),
                    "Browser.getWindows" => Ok(json!({ "windows": [] })),
                    "Browser.hang" => {
                        futures_util::future::pending::<Result<Value, CdpError>>().await
                    }
                    "Browser.createTab" => {
                        let mut tab = fake_tab_json(
                            9,
                            "target-9",
                            params
                                .get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("about:blank"),
                            "Created",
                            params.get("windowId").and_then(Value::as_i64).unwrap_or(1),
                            1,
                        );
                        tab["isActive"] = json!(
                            !params
                                .get("background")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                        );
                        let mut state = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.create_tab_params.push(params);
                        // Origin/readiness reads and inventory use this exact create reply.
                        state.created_tab = Some(tab.clone());
                        Ok(json!({ "tab": tab }))
                    }
                    "Browser.getTabInfo" => Ok(json!({
                        "tab": select_fixture_tab(&self.tabs(), &params)?
                    })),
                    "Input.insertText" | "Input.dispatchKeyEvent" => {
                        state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .keyboard
                            .push((method.to_string(), params));
                        Ok(json!({}))
                    }
                    "Target.attachToTarget" => Ok(json!({ "sessionId": "session-target-7" })),
                    "Page.enable"
                    | "DOM.enable"
                    | "Runtime.enable"
                    | "Accessibility.enable"
                    | "Runtime.runIfWaitingForDebugger"
                    | "Target.setAutoAttach"
                    | "Page.setInterceptFileChooserDialog"
                    | "Emulation.setFocusEmulationEnabled"
                    | "Page.reload" => Ok(json!({})),
                    "Browser.addTabsToGroup" => {
                        let group_id = params
                            .get("groupId")
                            .and_then(Value::as_str)
                            .unwrap_or("group-1");
                        let tab_ids = params.get("tabIds").cloned().unwrap_or_else(|| json!([]));
                        let mut state = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.add_group_params.push(params.clone());
                        let tab = state
                            .created_tab
                            .as_mut()
                            .filter(|tab| {
                                tab_ids
                                    .as_array()
                                    .is_some_and(|ids| ids.contains(&tab["tabId"]))
                            })
                            .ok_or_else(|| CdpError::Protocol {
                                code: -1,
                                message: format!("Unknown created fixture tab: {tab_ids}"),
                            })?;
                        // These placement cases use groups in the created tab's actual window.
                        // Successful grouping changes membership without moving its identity.
                        tab["groupId"] = json!(group_id);
                        Ok(json!({
                            "group": {
                                "groupId": group_id,
                                "windowId": tab["windowId"],
                                "title": "group",
                                "color": "blue",
                                "collapsed": false,
                                "tabIds": tab_ids
                            }
                        }))
                    }
                    _ => Err(CdpError::Protocol {
                        code: -1,
                        message: format!("unexpected fake CDP call: {method}"),
                    }),
                }
            })
        }

        fn send_raw_json<'a>(
            &'a self,
            method: &'a str,
            params_json: &'a str,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async move {
                match method {
                    "Runtime.evaluate" => Ok(json!({ "result": { "value": 3 } }).to_string()),
                    _ => {
                        let params = serde_json::from_str(params_json).map_err(|err| {
                            CdpError::Protocol {
                                code: -32602,
                                message: err.to_string(),
                            }
                        })?;
                        Ok(self.send(method, params, session).await?.to_string())
                    }
                }
            })
        }

        fn send_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params: Value,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<Value, CdpError>> {
            Box::pin(async move {
                check_fixed_fixture_epoch(expected_epoch, self.connection_epoch())?;
                self.send(method, params, session).await
            })
        }

        fn send_raw_json_at_epoch<'a>(
            &'a self,
            expected_epoch: u64,
            method: &'a str,
            params_json: &'a str,
            session: Option<&'a SessionId>,
        ) -> BoxFuture<'a, Result<String, CdpError>> {
            Box::pin(async move {
                check_fixed_fixture_epoch(expected_epoch, self.connection_epoch())?;
                self.send_raw_json(method, params_json, session).await
            })
        }

        fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
            self.sender.subscribe()
        }

        fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
            self.targeted.subscribe(method)
        }

        fn is_connected(&self) -> bool {
            true
        }

        fn connection_epoch(&self) -> u64 {
            1
        }
    }

    fn test_ctx() -> ToolCtx {
        test_ctx_for(
            Arc::new(RunFakeConnection::new()),
            BrowserToolDefaults::default(),
        )
    }

    fn test_ctx_for(connection: Arc<RunFakeConnection>, defaults: BrowserToolDefaults) -> ToolCtx {
        ToolCtx::new(BrowserToolOptions {
            browser: BrowserView::unbound(
                BrowserSession::new(connection, BrowserSessionHooks::default()),
                defaults.default_window_id,
            ),
            target: None,
            defaults,
            cancel: CancellationToken::new(),
            output_files: create_browser_output_file_access(),
            inner_call_hook: None,
            preloaded_helpers: Vec::new(),
        })
    }

    fn test_bridge(ctx: ToolCtx) -> BrowserBridge {
        BrowserBridge {
            ctx,
            control: RunControl::new(
                CancellationToken::new(),
                Instant::now() + Duration::from_secs(30),
                Arc::from("run: timed out"),
            ),
        }
    }

    #[tokio::test]
    async fn a_call_finishing_past_the_deadline_is_noted_as_still_running() {
        // The deadline has passed but the timer has not fired when the call's answer lands:
        // the call is noted while its guard still holds it, not after it drops out.
        for _ in 0..16 {
            let control = RunControl::new(
                CancellationToken::new(),
                Instant::now(),
                Arc::from("run exceeded 1ms"),
            );
            let tracked = control.track("goto", Some(7));
            let _ = control
                .race(async { Ok::<_, browseros_core::CoreError>(()) })
                .await;
            drop(tracked);
            let noted: Vec<(&str, Option<u32>)> = control
                .note_limit()
                .iter()
                .map(|call| (call.method.as_str(), call.page))
                .collect();
            assert_eq!(noted, [("goto", Some(7))]);
        }
    }

    #[tokio::test]
    async fn legacy_fixture_epoch_dispatch_preserves_created_identity() -> anyhow::Result<()> {
        let connection = RunFakeConnection::new();
        let epoch = connection.connection_epoch();
        let params = json!({
            "url": "https://fixture-created.example/",
            "windowId": 88,
            "background": true
        });
        let raw_params = params.to_string();
        let decoded =
            connection.send_at_epoch(epoch + 1, "Browser.createTab", params.clone(), None);
        let raw =
            connection.send_raw_json_at_epoch(epoch + 1, "Browser.createTab", &raw_params, None);
        for result in [decoded.await.map(|_| ()), raw.await.map(|_| ())] {
            assert!(matches!(
                result,
                Err(CdpError::ConnectionEpochChanged {
                    expected: 2,
                    actual: 1
                })
            ));
        }
        assert!(connection.create_tab_params().is_empty());
        assert_eq!(
            connection.send("Browser.getTabs", json!({}), None).await?["tabs"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        let created = connection
            .send_at_epoch(epoch, "Browser.createTab", params, None)
            .await?["tab"]
            .clone();
        assert_eq!(created["url"], json!("https://fixture-created.example/"));
        assert_eq!(created["windowId"], json!(88));
        assert_eq!(created["isActive"], json!(false));
        let group = connection
            .send_at_epoch(
                epoch,
                "Browser.addTabsToGroup",
                json!({ "groupId": "fixture-group", "tabIds": [created["tabId"]] }),
                None,
            )
            .await?;
        assert_eq!(group["group"]["windowId"], json!(88));
        let selector = json!({ "targetId": created["targetId"] });
        let readback = connection
            .send_raw_json_at_epoch(epoch, "Browser.getTabInfo", &selector.to_string(), None)
            .await?;
        let mut grouped = created;
        grouped["groupId"] = json!("fixture-group");
        assert_eq!(serde_json::from_str::<Value>(&readback)?["tab"], grouped);
        let inventory = connection
            .send_at_epoch(epoch, "Browser.getTabs", json!({}), None)
            .await?;
        assert!(
            inventory["tabs"]
                .as_array()
                .is_some_and(|tabs| tabs.contains(&grouped))
        );
        assert!(matches!(
            connection
                .send_at_epoch(
                    epoch,
                    "Browser.getTabInfo",
                    json!({ "tabId": grouped["tabId"], "targetId": grouped["targetId"] }),
                    None,
                )
                .await,
            Err(CdpError::Protocol { code: -32602, .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn race_input_returns_the_value_when_no_dialog_opens() -> anyhow::Result<()> {
        let bridge = test_bridge(test_ctx());
        let outcome = bridge
            .race_input(&PageId(1), false, async {
                Ok::<_, browseros_core::CoreError>(7u32)
            })
            .await
            .map_err(|message| anyhow::anyhow!(message))?;
        assert_eq!(outcome, Some(7));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_input_skips_chooser_handoff() -> anyhow::Result<()> {
        let ctx = test_ctx();
        // Agent-created pages retain interception. A fixture without it would skip the
        // handoff even on the activating path and could falsely pass this regression.
        let page = ctx
            .browser
            .new_page("about:blank", NewPageOptions::default())
            .await?;
        ctx.browser.page_session(page.page_id.clone()).await?;
        let bridge = test_bridge(ctx);
        let started = Instant::now();
        bridge
            .race_input(&page.page_id, true, async {
                Ok::<_, browseros_core::CoreError>(())
            })
            .await
            .map_err(|message| anyhow::anyhow!(message))?;
        assert_eq!(started.elapsed(), Duration::from_millis(100));

        // Exercise the same 100-input workload without wall-clock or native-input cost.
        // The old unconditional handoff advances this clock by ten seconds.
        let started = Instant::now();
        for _ in 0..100 {
            let value = bridge
                .race_input(&page.page_id, false, async {
                    Ok::<_, browseros_core::CoreError>(7_u32)
                })
                .await
                .map_err(|message| anyhow::anyhow!(message))?;
            assert_eq!(value, Some(7));
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        Ok(())
    }

    #[tokio::test]
    async fn race_input_yields_when_a_dialog_blocks_the_action() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(connection.clone(), BrowserToolDefaults::default());
        ctx.browser
            .signals()
            .attach_page(PageId(1), SessionId::from("session-1"));
        connection.emit(
            "Page.javascriptDialogOpening",
            json!({ "type": "confirm", "message": "sure?" }),
            Some("session-1"),
        );
        for _ in 0..100 {
            if ctx.browser.signals().pending_dialog(&PageId(1)).is_some() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert!(ctx.browser.signals().pending_dialog(&PageId(1)).is_some());

        // The action future never resolves, standing in for a click whose CDP ack
        // never returns while the renderer is frozen by the dialog.
        let bridge = test_bridge(ctx);
        let outcome = bridge
            .race_input(
                &PageId(1),
                true,
                futures_util::future::pending::<Result<(), browseros_core::CoreError>>(),
            )
            .await
            .map_err(|message| anyhow::anyhow!(message))?;
        assert!(outcome.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn interaction_open_value_describes_the_pending_dialog() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(connection.clone(), BrowserToolDefaults::default());
        ctx.browser
            .signals()
            .attach_page(PageId(1), SessionId::from("session-1"));
        connection.emit(
            "Page.javascriptDialogOpening",
            json!({ "type": "confirm", "message": "sure?" }),
            Some("session-1"),
        );
        for _ in 0..100 {
            if ctx.browser.signals().pending_dialog(&PageId(1)).is_some() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }

        let bridge = test_bridge(ctx);
        match bridge
            .interaction_open_value(&PageId(1))
            .await
            .map_err(anyhow::Error::msg)?
        {
            BrowserCallValue::Json(value) => {
                assert_eq!(value["dialogOpen"], json!(true));
                assert_eq!(value["kind"], json!("confirm"));
                assert_eq!(value["message"], json!("sure?"));
            }
            BrowserCallValue::Undefined => anyhow::bail!("expected a dialog value"),
        }
        Ok(())
    }

    async fn run_tool(code: &str, timeout: Option<f64>) -> anyhow::Result<ToolResult> {
        let ctx = test_ctx();
        run_tool_with_ctx(code, timeout, &ctx).await
    }

    async fn run_tool_with_ctx(
        code: &str,
        timeout: Option<f64>,
        ctx: &ToolCtx,
    ) -> anyhow::Result<ToolResult> {
        let mut args = json!({ "code": code });
        if let (Value::Object(object), Some(timeout)) = (&mut args, timeout) {
            object.insert("timeout".to_string(), json!(timeout));
        }
        let def = definition();
        execute_tool(&def, args, ctx)
            .await
            .map_err(|err| anyhow::anyhow!(err.to_string()))
    }

    #[derive(Default)]
    struct HookLog {
        authorized: Vec<Option<u32>>,
        recorded: Vec<(String, Option<u32>, bool)>,
        created: Vec<u32>,
        reject: Option<String>,
        annotated: usize,
        saved: Vec<(String, String, String)>,
        from_helper: Vec<(String, bool)>,
    }

    struct MockHook(Arc<Mutex<HookLog>>);

    impl InnerCallHook for MockHook {
        fn authorize<'a>(&'a self, page: Option<u32>) -> BoxFuture<'a, Result<(), String>> {
            let mut log = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            log.authorized.push(page);
            let result = match &log.reject {
                Some(message) => Err(message.clone()),
                None => Ok(()),
            };
            Box::pin(async move { result })
        }

        fn record<'a>(&'a self, record: InnerCallRecord<'a>) -> BoxFuture<'a, ()> {
            let mut log = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            log.recorded
                .push((record.method.to_owned(), record.page, record.is_error));
            log.from_helper
                .push((record.method.to_owned(), record.from_helper));
            Box::pin(async move {})
        }

        fn on_page_created<'a>(&'a self, page_id: u32) -> BoxFuture<'a, ()> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .created
                .push(page_id);
            Box::pin(async move {})
        }

        fn annotate_pages<'a>(&'a self, pages: &'a [Value]) -> BoxFuture<'a, Vec<Value>> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .annotated += 1;
            let tagged = pages
                .iter()
                .map(|page| {
                    let mut page = page.clone();
                    if let Value::Object(fields) = &mut page {
                        fields.insert("ownership".to_owned(), Value::String("mine".to_owned()));
                    }
                    page
                })
                .collect();
            Box::pin(async move { tagged })
        }

        fn resolve_host<'a>(&'a self, _page: u32) -> BoxFuture<'a, Option<String>> {
            Box::pin(async move { Some("resolved.example".to_string()) })
        }

        fn save_helper<'a>(
            &'a self,
            host: &'a str,
            name: &'a str,
            source: &'a str,
        ) -> BoxFuture<'a, Result<(), String>> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .saved
                .push((host.to_owned(), name.to_owned(), source.to_owned()));
            Box::pin(async move { Ok(()) })
        }

        fn list_helpers<'a>(&'a self, _host: &'a str) -> BoxFuture<'a, Vec<Value>> {
            Box::pin(
                async move { vec![json!({ "name": "greet", "ageDays": 2, "candidate": false })] },
            )
        }

        fn read_helper<'a>(
            &'a self,
            _host: &'a str,
            _name: &'a str,
        ) -> BoxFuture<'a, Option<String>> {
            Box::pin(async move { Some("async () => 42".to_string()) })
        }
    }

    fn ctx_with_hook(log: Arc<Mutex<HookLog>>) -> ToolCtx {
        let mut ctx = test_ctx();
        ctx.inner_call_hook = Some(Arc::new(MockHook(log)));
        ctx
    }

    #[tokio::test]
    async fn run_tags_primitives_called_inside_a_helper() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let mut ctx = ctx_with_hook(log.clone());
        ctx.preloaded_helpers = vec![HelperSource {
            name: "act".to_string(),
            source: "async (browser) => browser.pages.getInfo(1)".to_string(),
        }];
        // One direct primitive, then one via the helper.
        let result = run_tool_with_ctx(
            "await browser.pages.getInfo(1); await helpers.act(browser); return 'ok';",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The direct call is not from a helper; the one inside act() is.
        assert_eq!(
            log.from_helper,
            vec![
                ("pages.getInfo".to_string(), false),
                ("pages.getInfo".to_string(), true),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn settimeout_and_sleep_shims_resolve() -> anyhow::Result<()> {
        // The runtime is a bare engine with no native timers; the bootstrap
        // bridges setTimeout/sleep to a real async sleep, so the model's natural
        // `await new Promise(r => setTimeout(r, ms))` idiom resolves instead of
        // throwing `setTimeout is not defined`.
        let result = run_tool(
            "await new Promise((r) => setTimeout(r, 5)); await sleep(5); return 'ok';",
            None,
        )
        .await?;
        assert!(!result.is_error);
        Ok(())
    }

    #[tokio::test]
    async fn run_exposes_an_empty_helpers_namespace_without_preloads() -> anyhow::Result<()> {
        // No preloaded_helpers: referencing helpers.<name> must not throw.
        let ctx = test_ctx();
        let result = run_tool_with_ctx(
            "return { kind: typeof helpers, missing: typeof helpers.nope };",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["kind"], json!("object"));
        assert_eq!(structured["value"]["missing"], json!("undefined"));
        Ok(())
    }

    #[tokio::test]
    async fn run_hot_loads_preloaded_helpers_and_skips_a_broken_one() -> anyhow::Result<()> {
        let mut ctx = test_ctx();
        ctx.preloaded_helpers = vec![
            HelperSource {
                name: "double".to_string(),
                source: "async (x) => x * 2".to_string(),
            },
            // A syntax-broken helper must be skipped without failing the run.
            HelperSource {
                name: "broken".to_string(),
                source: "async (x) => {".to_string(),
            },
        ];
        let result = run_tool_with_ctx(
            "const ok = typeof helpers.broken; return { doubled: await helpers.double(21), broken: ok };",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["doubled"], json!(42));
        assert_eq!(structured["value"]["broken"], json!("undefined"));
        Ok(())
    }

    #[tokio::test]
    async fn run_save_helper_routes_to_the_hook_with_explicit_host() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "return await browser.saveHelper('greet', 'async (browser, page) => 1', { host: 'linkedin.com' })",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            log.saved,
            vec![(
                "linkedin.com".to_string(),
                "greet".to_string(),
                "async (browser, page) => 1".to_string()
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_save_helper_resolves_the_host_from_a_page() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "return await browser.saveHelper('greet', 'async () => 1', { page: 1 })",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(log.saved[0].0, "resolved.example");
        Ok(())
    }

    #[tokio::test]
    async fn run_save_helper_rejects_a_non_function_source() -> anyhow::Result<()> {
        let ctx = test_ctx();
        let result = run_tool_with_ctx(
            "try { await browser.saveHelper('x', '123', { host: 'h' }); return 'saved'; } catch (e) { return String(e); }",
            None,
            &ctx,
        )
        .await?;
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        let value = structured["value"].as_str().unwrap_or_default();
        assert!(
            value.contains("saveHelper"),
            "expected rejection, got: {value}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_list_and_read_helpers_route_to_the_hook() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log);
        let listed = run_tool_with_ctx(
            "return (await browser.listHelpers({ host: 'h' })).helpers.map((x) => x.name)",
            None,
            &ctx,
        )
        .await?;
        assert_eq!(
            listed.structured_content,
            Some(json!({ "ok": true, "value": ["greet"], "logs": [] }))
        );
        let read = run_tool_with_ctx(
            "return await browser.readHelper('greet', { host: 'h' })",
            None,
            &ctx,
        )
        .await?;
        assert_eq!(
            read.structured_content,
            Some(json!({ "ok": true, "value": "async () => 42", "logs": [] }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_hook_authorizes_and_records_page_scoped_primitive() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx("return await browser.pages.getInfo(1)", None, &ctx).await?;
        assert!(!result.is_error);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(log.authorized, vec![Some(1)]);
        assert_eq!(
            log.recorded,
            vec![("pages.getInfo".to_owned(), Some(1), false)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_hook_rejection_blocks_primitive_before_dispatch() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog {
            reject: Some("page 1 is not owned by this agent".to_owned()),
            ..HookLog::default()
        }));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx("return await browser.pages.getInfo(1)", None, &ctx).await?;
        assert!(result.is_error);
        let text = result_text(&result)?;
        assert!(text.contains("not owned by this agent"));
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(log.authorized, vec![Some(1)]);
        // Rejected before dispatch, so nothing is recorded.
        assert!(log.recorded.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn run_routes_tool_backed_primitive_through_handler_and_hooks_it() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "return await browser.windows({ action: 'list' })",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        // The windows tool ran and its structured output is the script's return value.
        assert_eq!(structured["value"]["action"], json!("list"));
        // A page-less tool primitive authorizes with no page and is recorded.
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(log.authorized, vec![None]);
        assert_eq!(log.recorded, vec![("tool:windows".to_owned(), None, false)]);
        Ok(())
    }

    #[tokio::test]
    async fn run_returns_json_safe_value() -> anyhow::Result<()> {
        let result = run_tool("return 1 + 1", None).await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": true,
                "value": 2,
                "logs": []
            }))
        );
        let text = result_text(&result)?;
        assert!(text.contains("ok"));
        assert!(text.contains("return: 2"));
        Ok(())
    }

    #[tokio::test]
    async fn run_captures_console_output() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
console.log('a', { b: 1 });
console.info('i');
console.warn('w');
console.error('e');
return undefined;
"#,
            None,
        )
        .await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": true,
                "logs": [
                    "a {\n  \"b\": 1\n}",
                    "i",
                    "warn: w",
                    "error: e"
                ]
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_reports_runtime_exception_as_structured_error() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
console.log('before');
throw new Error('boom');
"#,
            None,
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": false,
                "logs": ["before"],
                "error": "boom"
            }))
        );
        let text = result_text(&result)?;
        assert!(text.contains("error: boom"));
        Ok(())
    }

    #[tokio::test]
    async fn run_reports_syntax_error_as_structured_error() -> anyhow::Result<()> {
        let result = run_tool("return (", None).await?;
        assert!(result.is_error);
        let structured = result
            .structured_content
            .as_ref()
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("missing structured object"))?;
        assert_eq!(structured.get("ok"), Some(&json!(false)));
        assert_eq!(structured.get("logs"), Some(&json!([])));
        let error = structured
            .get("error")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing structured error"))?;
        assert!(
            error.starts_with("run: syntax error - "),
            "unexpected error: {error}"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn run_default_allows_work_past_the_old_thirty_second_cap() -> anyhow::Result<()> {
        let result = run_tool("await sleep(31000); return 'completed';", None).await?;
        assert!(!result.is_error, "{:?}", result.structured_content);
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .map(|data| &data["value"]),
            Some(&json!("completed"))
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn run_default_expires_after_sixty_seconds() -> anyhow::Result<()> {
        let result = run_tool(
            "console.log('started'); await sleep(60000); await sleep(1000);",
            None,
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({ "ok": false, "logs": ["started"], "error": "run exceeded 60000ms" }))
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn run_configured_budget_controls_default_override_and_timer_bridge() -> anyhow::Result<()>
    {
        let mut ctx = test_ctx();
        ctx.run_policy = crate::RunPolicy::from_seconds(
            std::num::NonZeroU32::new(75).ok_or_else(|| anyhow::anyhow!("invalid test budget"))?,
        );
        for timeout in [None, Some(65000.0)] {
            let started = Instant::now();
            let result =
                run_tool_with_ctx("await sleep(61000); return 'completed';", timeout, &ctx).await?;
            assert!(!result.is_error, "{:?}", result.structured_content);
            assert_eq!(
                result
                    .structured_content
                    .as_ref()
                    .map(|data| &data["value"]),
                Some(&json!("completed"))
            );
            assert_eq!(started.elapsed(), Duration::from_secs(61));
        }
        ctx.run_policy = crate::RunPolicy::from_seconds(
            std::num::NonZeroU32::new(1).ok_or_else(|| anyhow::anyhow!("invalid test budget"))?,
        );
        for (timeout, expected) in [
            (None, "run exceeded 1000ms"),
            (Some(100.0), "run exceeded 100ms"),
        ] {
            let result = run_tool_with_ctx(
                "console.log('started'); await sleep(1500); return 'late';",
                timeout,
                &ctx,
            )
            .await?;
            assert_eq!(
                result.structured_content,
                Some(json!({ "ok": false, "logs": ["started"], "error": expected }))
            );
        }
        let result =
            run_tool_with_ctx("console.log('should not run');", Some(1001.0), &ctx).await?;
        assert!(result.is_error);
        assert!(result_text(&result)?.contains("configured maximum of 1000ms"));
        assert!(!result_text(&result)?.contains("should not run"));
        Ok(())
    }

    #[tokio::test]
    async fn run_reports_timeout_with_logs_so_far() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
console.log('before');
while (true) {}
"#,
            Some(10.0),
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": false,
                "logs": ["before"],
                "error": "run exceeded 10ms"
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_timeout_names_the_browser_call_still_running_and_the_run() -> anyhow::Result<()> {
        let result = run_tool(
            "await browser.cdp('Browser.hang'); return 'late';",
            Some(50.0),
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({ "ok": false, "logs": [], "error": "run exceeded 50ms" })),
            "the structured error stays the stable message"
        );
        let text = result_text(&result)?;
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("error: run exceeded 50ms"));
        let detail = lines.next().unwrap_or_default();
        assert!(detail.starts_with("run "), "names the run: {text}");
        assert!(
            detail.contains(": still running at the limit: cdp:Browser.hang ("),
            "names the call the budget went to: {text}"
        );
        assert!(
            lines
                .next()
                .unwrap_or_default()
                .starts_with("next: give slow pages a run of their own"),
            "says what to do next: {text}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_timeout_with_no_browser_call_running_blames_the_script() -> anyhow::Result<()> {
        let result = run_tool("while (true) {}", Some(10.0)).await?;
        let text = result_text(&result)?;
        assert!(
            text.contains("no browser call was running, so the script's own code or its timers used the budget"),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn the_timeout_detail_lists_each_call_with_its_page_and_time() {
        let detail = timeout_detail(
            "a1b2c3d4",
            &[
                StillRunning {
                    method: "goto".to_string(),
                    page: Some(7),
                    ran: Duration::from_millis(11_900),
                },
                StillRunning {
                    method: "pages.newPage".to_string(),
                    page: None,
                    ran: Duration::from_millis(400),
                },
            ],
        );
        assert_eq!(
            detail.lines().next(),
            Some(
                "run a1b2c3d4: still running at the limit: goto on page 7 (11.9 s), pages.newPage (0.4 s)."
            )
        );
    }

    #[tokio::test]
    async fn run_timeout_cannot_be_caught_as_success() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
try {
  await browser.cdp('Browser.hang');
} catch (_err) {
  return 'caught';
}
"#,
            Some(10.0),
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": false,
                "logs": [],
                "error": "run exceeded 10ms"
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_rejects_null_timeout_before_executing_the_script() -> anyhow::Result<()> {
        let ctx = test_ctx();
        let result = execute_tool(
            &definition(),
            json!({ "code": "console.log('executed'); return 'executed';", "timeout": null }),
            &ctx,
        )
        .await?;
        assert!(result.is_error);
        assert!(!result_text(&result)?.contains("executed"));
        Ok(())
    }

    #[tokio::test]
    async fn run_rejects_invalid_timeout_before_executing_the_script() -> anyhow::Result<()> {
        for timeout in [f64::MAX, 60001.0, 0.0, -1.0] {
            let result =
                run_tool("console.log('executed'); return 'executed';", Some(timeout)).await?;
            assert!(result.is_error, "timeout={timeout}");
            let text = result_text(&result)?;
            assert!(text.contains("run timeout"), "{text}");
            assert!(!text.contains("executed"), "{text}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn run_rejects_excessive_console_output_as_structured_error() -> anyhow::Result<()> {
        let result = run_tool(
            &format!("console.log('x'.repeat({}));", MAX_LOG_BYTES + 1),
            None,
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": false,
                "logs": [],
                "error": format!(
                    "run console output exceeded limit (max {MAX_LOG_ENTRIES} entries, {MAX_LOG_BYTES} bytes)"
                )
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_default_keeps_a_result_between_the_old_and_new_budgets_inline()
    -> anyhow::Result<()> {
        let result = run_tool("return 'x'.repeat(29000);", None).await?;
        assert!(!result.is_error);
        let value = result
            .structured_content
            .as_ref()
            .and_then(|data| data.get("value"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("29k result should remain inline"))?;
        assert_eq!(value.len(), 29_000);
        Ok(())
    }

    #[tokio::test]
    async fn run_result_over_the_inline_limit_comes_back_as_a_preview() -> anyhow::Result<()> {
        let result = run_tool("return 'x'.repeat(31000);", None).await?;
        assert!(!result.is_error);
        let text = tool_result_text(&result);
        assert!(text.contains("Result truncated at 30000 bytes"), "{text}");
        assert!(text.len() < 31_000, "{}", text.len());
        let structured = result
            .structured_content
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing structured content"))?;
        assert!(structured.get("value").is_none());
        assert_eq!(structured["ok"], json!(true));
        assert_eq!(structured["writtenToFile"], json!(true));
        Ok(())
    }

    #[tokio::test]
    async fn run_max_chars_raises_the_inline_limit() -> anyhow::Result<()> {
        let def = definition();
        let result = execute_tool(
            &def,
            json!({ "code": "return 'x'.repeat(30000);", "maxChars": 40000 }),
            &test_ctx(),
        )
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        assert!(!result.is_error);
        let value = result
            .structured_content
            .as_ref()
            .and_then(|structured| structured.get("value"))
            .and_then(Value::as_str)
            .map(str::len);
        assert_eq!(value, Some(30_000));
        Ok(())
    }

    #[tokio::test]
    async fn run_clamps_inline_overrides_without_lowering_the_saved_return_limit()
    -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut ctx = test_ctx();
        ctx.output_files =
            crate::output_store::OutputStore::new(directory.path().join("outputs"), "budget");
        let result = execute_tool(
            &definition(),
            json!({ "code": "return 'x'.repeat(200000);", "maxChars": 2000000 }),
            &ctx,
        )
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        assert!(!result.is_error);
        assert!(tool_result_text(&result).contains("Result truncated at 150000 bytes"));
        let id = result
            .structured_content
            .as_ref()
            .and_then(|data| data.pointer("/output/id"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing complete saved output"))?;
        let mut bytes = Vec::new();
        let mut offset = 0;
        loop {
            let chunk = ctx
                .output_files
                .read(id, "result.json", offset, 64 * 1024)
                .await?;
            bytes.extend(chunk.bytes);
            match chunk.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        let saved: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(
            saved
                .pointer("/structuredContent/value")
                .and_then(Value::as_str)
                .map(str::len),
            Some(200_000)
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_rejects_excessive_return_output_as_structured_error() -> anyhow::Result<()> {
        let result = run_tool(
            &format!("return 'x'.repeat({});", MAX_RETURN_VALUE_BYTES + 1),
            None,
        )
        .await?;
        assert!(result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": false,
                "logs": [],
                "error": format!("run return value exceeded {MAX_RETURN_VALUE_BYTES} byte limit")
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_proxies_browser_pages_list() -> anyhow::Result<()> {
        let result = run_tool("return await browser.pages.list()", None).await?;
        assert!(!result.is_error);
        let page = result
            .structured_content
            .as_ref()
            .and_then(|structured| structured.pointer("/value/0"))
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("missing page value"))?;
        assert_eq!(page.get("pageId"), Some(&json!(1)));
        assert_eq!(page.get("tabId"), Some(&json!(7)));
        assert!(!page.contains_key("isHidden"));
        Ok(())
    }

    #[tokio::test]
    async fn run_pages_list_routes_through_the_hook_annotation() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "const pages = await browser.pages.list(); return pages.map((p) => p.ownership);",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({ "ok": true, "value": ["mine"], "logs": [] }))
        );
        assert_eq!(
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .annotated,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_proxies_browser_pages_get_info_with_refresh() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
const page = await browser.pages.getInfo(1);
return { pageId: page.pageId, tabId: page.tabId, url: page.url, title: page.title };
"#,
            None,
        )
        .await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": true,
                "value": {
                    "pageId": 1,
                    "tabId": 7,
                    "url": "https://example.com",
                    "title": "Example"
                },
                "logs": []
            }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_pages_new_page_forwards_default_placement() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(
            connection.clone(),
            BrowserToolDefaults {
                default_window_id: Some(WindowId(42)),
                default_tab_group_id: Some("group-1".to_string()),
            },
        );
        let result = run_tool_with_ctx(
            "return await browser.pages.newPage('https://new.example')",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": true,
                "value": 1,
                "logs": []
            }))
        );

        let create_params = connection.create_tab_params();
        assert_eq!(create_params.len(), 1);
        // The tab opens on about:blank; the requested URL is loaded by navigating it.
        assert_eq!(
            create_params.first().and_then(|params| params.get("url")),
            Some(&json!("about:blank"))
        );
        assert_eq!(
            create_params
                .first()
                .and_then(|params| params.get("windowId")),
            Some(&json!(42))
        );

        let group_params = connection.add_group_params();
        assert_eq!(group_params.len(), 1);
        assert_eq!(
            group_params
                .first()
                .and_then(|params| params.get("groupId")),
            Some(&json!("group-1"))
        );
        assert_eq!(
            group_params.first().and_then(|params| params.get("tabIds")),
            Some(&json!([9]))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_pages_new_page_forwards_options_object() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(
            connection.clone(),
            BrowserToolDefaults {
                default_window_id: Some(WindowId(42)),
                default_tab_group_id: Some("default-group".to_string()),
            },
        );
        let result = run_tool_with_ctx(
            r#"
return await browser.pages.newPage('https://new.example', {
  background: false,
  windowId: 88,
  tabGroupId: 'group-opts',
});
"#,
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error);
        assert_eq!(
            result.structured_content,
            Some(json!({
                "ok": true,
                "value": 1,
                "logs": []
            }))
        );

        let create_params = connection.create_tab_params();
        assert_eq!(create_params.len(), 1);
        // The tab opens on about:blank; the requested URL is loaded by navigating it.
        assert_eq!(
            create_params.first().and_then(|params| params.get("url")),
            Some(&json!("about:blank"))
        );
        // `background: false` is accepted but ignored: agents never get a
        // foreground tab.
        assert_eq!(
            create_params
                .first()
                .and_then(|params| params.get("background")),
            Some(&json!(true))
        );
        assert_eq!(
            create_params
                .first()
                .and_then(|params| params.get("windowId")),
            Some(&json!(88))
        );
        assert!(
            create_params
                .first()
                .and_then(|params| params.get("hidden"))
                .is_none()
        );

        let group_params = connection.add_group_params();
        assert_eq!(group_params.len(), 1);
        assert_eq!(
            group_params
                .first()
                .and_then(|params| params.get("groupId")),
            Some(&json!("group-opts"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_pages_new_page_rejects_hidden_option() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(connection.clone(), BrowserToolDefaults::default());
        let result = run_tool_with_ctx(
            "return await browser.pages.newPage('https://new.example', { hidden: true })",
            None,
            &ctx,
        )
        .await?;

        assert!(result.is_error);
        assert!(result_text(&result)?.contains("pages.newPage: hidden is no longer supported"));
        assert!(connection.create_tab_params().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn run_exercises_remaining_browser_namespaces() -> anyhow::Result<()> {
        let result = run_tool(
            r#"
const seen = {};
seen.cdp = (await browser.cdp('Browser.getTabs')).tabs.length;
seen.cdpJsonForPage = await browser.cdpJsonForPage(
  1,
  'Runtime.evaluate',
  '{"expression":"1+1"}'
);
for (const [name, action] of Object.entries({
  observe: () => browser.observe(999).snapshot(),
  input: () => browser.input(999).type('x'),
  nav: () => browser.nav(999).reload(),
})) {
  try {
    await action();
    seen[name] = 'ok';
  } catch (err) {
    seen[name] = String(err && err.message ? err.message : err);
  }
}
return seen;
"#,
            None,
        )
        .await?;
        assert!(!result.is_error);
        let value = result
            .structured_content
            .as_ref()
            .and_then(|structured| structured.get("value"))
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("missing structured value"))?;
        assert_eq!(value.get("cdp"), Some(&json!(1)));
        assert_eq!(
            value.get("cdpJsonForPage"),
            Some(&json!({ "result": { "value": 3 } }))
        );
        for namespace in ["observe", "input", "nav"] {
            let error = value
                .get(namespace)
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("missing {namespace} result"))?;
            assert!(
                error.contains("Unknown page 999"),
                "unexpected {namespace} error: {error}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn run_insert_text_keeps_newlines_instead_of_pressing_enter() -> anyhow::Result<()> {
        let connection = Arc::new(RunFakeConnection::new());
        let ctx = test_ctx_for(connection.clone(), BrowserToolDefaults::default());
        let result = run_tool_with_ctx(
            "await browser.page(1).insertText('first line\\nsecond line'); return 1;",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error, "{}", tool_result_text(&result));
        let keyboard = connection
            .state
            .lock()
            .map(|state| state.keyboard.clone())
            .unwrap_or_default();
        assert_eq!(
            keyboard,
            [(
                "Input.insertText".to_string(),
                json!({ "text": "first line\nsecond line" })
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_browser_api_failure_rejects_into_structured_error() -> anyhow::Result<()> {
        let result = run_tool("await browser.cdp('Browser.nope')", None).await?;
        assert!(result.is_error);
        let structured = result
            .structured_content
            .as_ref()
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("missing structured object"))?;
        assert_eq!(structured.get("ok"), Some(&json!(false)));
        assert_eq!(structured.get("logs"), Some(&json!([])));
        let error = structured
            .get("error")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing structured error"))?;
        assert!(
            error.contains("unexpected fake CDP call: Browser.nope"),
            "unexpected error: {error}"
        );
        Ok(())
    }

    fn result_text(result: &ToolResult) -> anyhow::Result<&str> {
        result
            .content
            .first()
            .and_then(|content| content.as_text())
            .map(|content| content.text.as_str())
            .ok_or_else(|| anyhow::anyhow!("missing text result"))
    }

    // --- the uniform page handle -------------------------------------------
    //
    // The fake connection answers tab management but not page-level CDP, so
    // these assert on what reached the wire rather than on a CDP result. That
    // is the right level anyway: the change is a marshalling change, and what
    // it must preserve is the wire method names.

    /// Drives one page primitive from each of the three groups that used to
    /// have different call shapes: navigation and observation were chained,
    /// reading and waiting took the page as a first argument.
    const ONE_OF_EACH: &str = "const page = browser.page(1);
         for (const step of [
           () => page.goto('https://example.com'),
           () => page.snapshot(),
           () => page.read(),
           () => page.waitForSelector('.row'),
         ]) { try { await step(); } catch (error) {} }
         return page.id;";

    #[tokio::test]
    async fn every_page_primitive_hangs_off_one_handle() -> anyhow::Result<()> {
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        run_tool_with_ctx(ONE_OF_EACH, None, &ctx).await?;
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let methods: Vec<&str> = log.recorded.iter().map(|(m, _, _)| m.as_str()).collect();
        // Unchanged wire names, so the audit log and the analytics history stay
        // comparable across this change.
        assert_eq!(
            methods,
            vec!["nav.goto", "observe.snapshot", "tool:read", "tool:wait"]
        );
        assert!(log.recorded.iter().all(|(_, page, _)| *page == Some(1)));
        Ok(())
    }

    #[tokio::test]
    async fn the_legacy_call_shapes_reach_the_same_wire_methods() -> anyhow::Result<()> {
        // Saved helpers live as source strings on user machines and were
        // generated in the old shape. They must keep running untouched.
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        run_tool_with_ctx(
            "for (const step of [
               () => browser.nav(1).goto('https://example.com'),
               () => browser.observe(1).snapshot(),
               () => browser.read(1),
               () => browser.wait(1, { for: 'selector', value: '.row' }),
             ]) { try { await step(); } catch (error) {} }
             return 'ok';",
            None,
            &ctx,
        )
        .await?;
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let methods: Vec<&str> = log.recorded.iter().map(|(m, _, _)| m.as_str()).collect();
        assert_eq!(
            methods,
            vec!["nav.goto", "observe.snapshot", "tool:read", "tool:wait"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn open_returns_a_handle_and_page_is_idempotent() -> anyhow::Result<()> {
        let result = run_tool(
            "const page = await browser.open('https://new.example');
             const again = browser.page(page);
             return { id: page.id, same: again.id === page.id };",
            None,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["id"], json!(1));
        assert_eq!(structured["value"]["same"], json!(true));
        Ok(())
    }

    #[tokio::test]
    async fn newpage_still_returns_a_plain_number() -> anyhow::Result<()> {
        // The safer split: the legacy entry point's return type is untouched,
        // so a stored helper doing arithmetic or a typeof check on it keeps
        // working. browser.page(id) is how a number becomes a handle.
        let result = run_tool(
            "const id = await browser.pages.newPage('https://new.example');
             return { kind: typeof id, plus: id + 1 };",
            None,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["kind"], json!("number"));
        assert_eq!(structured["value"]["plus"], json!(2));
        Ok(())
    }

    #[tokio::test]
    async fn the_subject_comes_before_the_options() -> anyhow::Result<()> {
        // A positional grep used to fail with `missing field pattern`, which is
        // the whole InvalidCallArguments error class. Whatever else happens
        // downstream, the arguments must now parse.
        let result = run_tool("await browser.page(1).grep('Total');", None).await?;
        let text = result_text(&result)?;
        assert!(!text.contains("missing field"), "{text}");
        let read = run_tool("await browser.page(1).read('.results');", None).await?;
        assert!(!result_text(&read)?.contains("missing field"));
        Ok(())
    }

    #[tokio::test]
    async fn a_selector_where_a_ref_belongs_names_the_fix() -> anyhow::Result<()> {
        // The handle is shaped like the browser APIs a caller already knows, so
        // a CSS selector is the likeliest wrong guess. It must not reach the
        // wire as an unresolvable ref.
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result =
            run_tool_with_ctx("await browser.page(1).click('.add-to-cart');", None, &ctx).await?;
        assert!(result.is_error);
        let text = result_text(&result)?;
        assert!(text.contains("snapshot ref"), "{text}");
        assert!(text.contains("page.snapshot()"), "{text}");
        assert!(
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recorded
                .is_empty(),
            "the selector must be caught before it reaches the wire"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_handle_method_points_at_the_right_one() -> anyhow::Result<()> {
        let result = run_tool("await browser.page(1).waitFor('.row');", None).await?;
        assert!(result.is_error);
        assert!(
            result_text(&result)?.contains("Did you mean page.wait"),
            "{}",
            result_text(&result)?
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_member_of_another_library_says_how_to_do_it_here() -> anyhow::Result<()> {
        // The boundary lives here rather than in the tool description: a caller
        // that never reaches for one of these pays no context for it.
        let result = run_tool("browser.page(1).getByRole('button');", None).await?;
        assert!(result.is_error);
        let text = result_text(&result)?;
        assert!(text.contains("not part of this SDK"), "{text}");
        assert!(text.contains("[ref=eN]"), "{text}");
        Ok(())
    }

    #[tokio::test]
    async fn the_guard_answers_the_probes_a_host_makes() -> anyhow::Result<()> {
        // A get-trap that throws on everything unknown breaks `await handle`
        // (which probes .then) and JSON.stringify (which probes .toJSON).
        let result = run_tool(
            "const page = await browser.open('https://new.example');
             const round = JSON.parse(JSON.stringify({ id: page.id }));
             return { awaited: (await page).id, round: round.id };",
            None,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["awaited"], json!(1));
        assert_eq!(structured["value"]["round"], json!(1));
        Ok(())
    }

    #[tokio::test]
    async fn evaluate_in_page_takes_a_real_function_and_an_argument() -> anyhow::Result<()> {
        // Args are JSON-serialized on the way out, so a function value used to
        // be dropped silently, and `provide code or func` was its own error
        // class. The shim serializes it before that boundary and folds the
        // argument into the source.
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "try { await browser.page(1).evaluateInPage((sel) => sel.length, '.row'); } catch (e) {}
             return 'ok';",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(log.recorded[0].0, "tool:evaluate_in_page");
        Ok(())
    }

    #[tokio::test]
    async fn the_act_backed_kinds_are_reachable_from_run() -> anyhow::Result<()> {
        // check/uncheck/focus/drag, the coordinate variants and the dialog pair
        // existed only on the granular act tool, which contradicted "run is the
        // primary way to drive the browser". history had no SDK route at all.
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        run_tool_with_ctx(
            "const page = browser.page(1);
             for (const step of [
               () => page.check('e1'),
               () => page.dialogAccept(),
               () => browser.history({ maxResults: 5 }),
             ]) { try { await step(); } catch (error) {} }
             return 'ok';",
            None,
            &ctx,
        )
        .await?;
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let methods: Vec<&str> = log.recorded.iter().map(|(m, _, _)| m.as_str()).collect();
        assert!(methods.contains(&"tool:act"), "{methods:?}");
        assert!(methods.contains(&"tool:history"), "{methods:?}");
        // history is page-less, so it must not be authorized against a page.
        assert_eq!(
            log.recorded
                .iter()
                .find(|(m, _, _)| m == "tool:history")
                .map(|(_, page, _)| *page),
            Some(None)
        );
        Ok(())
    }

    #[tokio::test]
    async fn snapshot_rejects_an_unknown_compactness_mode() -> anyhow::Result<()> {
        // The granular snapshot tool has taken mode and depth for a while; the
        // SDK's snapshot took no arguments at all, so a big page could only be
        // read at full cost from inside run.
        let bad = run_tool("await browser.page(1).snapshot({ mode: 'nope' });", None).await?;
        assert!(bad.is_error);
        let text = result_text(&bad)?;
        assert!(text.contains("interactive"), "{text}");
        // A valid mode gets past argument parsing and fails only at the wire,
        // which the fake connection does not serve.
        let good = run_tool(
            "await browser.page(1).snapshot({ mode: 'interactive', depth: 4 });",
            None,
        )
        .await?;
        assert!(!result_text(&good)?.contains("mode must be"));
        Ok(())
    }

    #[tokio::test]
    async fn a_helper_can_be_saved_from_a_real_function() -> anyhow::Result<()> {
        // The source is stored as text, so a function used to be dropped at the
        // JSON boundary and the bridge complained about a missing string. Both
        // save paths serialize it first, matching page.evaluateInPage.
        let log = Arc::new(Mutex::new(HookLog::default()));
        let ctx = ctx_with_hook(log.clone());
        let result = run_tool_with_ctx(
            "await browser.page(1).saveHelper('search', async (browser, page) => page.read());
             return 'ok';",
            None,
            &ctx,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let saved = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .saved
            .clone();
        let (_, name, source) = saved.first().cloned().unwrap_or_default();
        assert_eq!(name, "search");
        assert!(source.contains("async (browser, page)"), "{source}");
        Ok(())
    }

    #[tokio::test]
    async fn a_helper_source_that_is_not_a_function_is_refused() -> anyhow::Result<()> {
        let result = run_tool("await browser.page(1).saveHelper('x', 42);", None).await?;
        assert!(result.is_error);
        assert!(result_text(&result)?.contains("must be a function"));
        Ok(())
    }

    #[tokio::test]
    async fn the_handle_has_no_nested_namespaces() -> anyhow::Result<()> {
        // One hop for every page-scoped call, with no exceptions. A nested
        // namespace would reintroduce exactly the "which shape does this one
        // want" question the handle exists to remove, and it is why the
        // keyboard and mouse groupings were not adopted either.
        let result = run_tool(
            "const page = browser.page(1);
             const nested = Object.keys(page).filter(
               (key) => typeof page[key] === 'object' && page[key] !== null
             );
             return { nested, saveHelper: typeof page.saveHelper };",
            None,
        )
        .await?;
        assert!(!result.is_error, "{:?}", result.content);
        let structured = result
            .structured_content
            .ok_or_else(|| anyhow::anyhow!("structured content"))?;
        assert_eq!(structured["value"]["nested"], json!([]));
        assert_eq!(structured["value"]["saveHelper"], json!("function"));
        Ok(())
    }

    #[test]
    fn an_emitted_event_reaches_its_targeted_subscriber_and_not_the_broadcast() -> anyhow::Result<()>
    {
        let connection = RunFakeConnection::new();
        let mut broadcast = connection.events();
        let mut targeted = connection.events_targeted("Runtime.bindingCalled");
        connection.emit(
            "Runtime.bindingCalled",
            json!({ "name": "probe" }),
            Some("session-7"),
        );
        assert_eq!(targeted.try_recv()?.params["name"], "probe");
        assert!(
            broadcast.try_recv().is_err(),
            "a method with a live targeted subscriber must bypass the broadcast"
        );
        Ok(())
    }

    fn fake_tab_json(
        tab_id: i64,
        target_id: &str,
        url: &str,
        title: &str,
        window_id: i64,
        index: i64,
    ) -> Value {
        json!({
            "tabId": tab_id,
            "targetId": target_id,
            "url": url,
            "title": title,
            "isActive": true,
            "isLoading": false,
            "loadProgress": 1.0,
            "isPinned": false,
            "isHidden": false,
            "windowId": window_id,
            "index": index
        })
    }
}
