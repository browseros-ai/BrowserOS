/**
 * agent.d.ts: what a script sent to Neo's MCP `run` tool can use. Give this file to your
 * agent together with Neo's MCP URL. The `run` tool's own description says how to work a page
 * (look with `page.ariaSnapshot()`, act on its refs, look again); this file declares the API and
 * holds the differences from Playwright that description leaves out.
 *
 * `code` is the body of an async function: `await` each call, `return` a JSON value.
 * Each `run` call starts with fresh JavaScript; browser tabs carry over.
 * A run has a task when the host gives it one or the script picks one. With no task,
 * built-in `page` and `context.newPage()` each open a NEW tab with no task.
 * To keep tabs across runs yourself, create a task and return its id:
 *   first run:        const task = await neo.createTask('hn top 5'); return task.id
 *   every later run:  const task = await neo.task('<that id>')
 *   when finished:    await task.close()
 * With a task (the host's, or after `neo.createTask()` or `neo.task()`), built-in `page` uses
 * that task's last-used open tab, else another open tab, else a new one. `context.newPage()` opens in the task.
 * The latest task pick wins. Popups join their opener's task. You may declare `const page`.
 * Built-in `page` keeps the first tab it gets for the whole run. `await neo.task(id)` gives it
 * the task's open tab at once, so `page.url()` is that tab's on the next line. Otherwise (no
 * task, none of its tabs open, or this run already holds that tab's Page, say from
 * `context.pages()`) it takes its tab at its first action: before that, `page.tabId` and
 * `page.taskId` are null and `page.url()` is 'about:blank'.
 * Tab ids here are short for reading; real ones are large numbers, e.g. 1157427185.
 *
 * The reply is what you return, plus console lines and existing notes. Return `task.id`
 * to keep it. Lost it? `context.pages().find(p => p.url().includes('ycombinator'))?.taskId`
 * `context.pages()` lists the tabs this run may use. When the host binds runs to their task,
 * those are only this task's tabs: the ones its runs opened, their popups, and the tabs of
 * tasks you created; any other tab is refused with `page_not_in_task`.
 * Tasks live in Neo's memory and end with `task.close()`. A task with open tabs comes back
 * after a restart of Neo's server; a browser restart ends them all.
 */

// A hand-out, not application code: no workspace tsconfig includes it, so these globals
// never leak into the apps. It type-checks on its own against Playwright's types.
/// <reference types="node" />
import type { Expect } from '@playwright/test'
import type * as pw from 'playwright-core'

declare module 'playwright-core' {
  /** The options Neo's `ariaSnapshot()` takes beyond Playwright's. */
  interface NeoAriaSnapshotOptions {
    /** Left out: Neo's short list of what can be acted on, with refs. `'full'`: Playwright's own
     * text with a ref on every visible element, capped at `maxTokens`. */
    mode?: 'ai' | 'default' | 'full'
    /** `true`: always include the page's text; `false`: never. Left out: only while the whole
     * stays under about 3,000 tokens, and a line at its top says when it was left out. */
    text?: boolean
    /** Print each link's url. */
    urls?: boolean
    /** The cap, about 8,000 tokens by default. A `# cut:` line says what was left out and which
     * section to snapshot instead; a block with a dialog, alertdialog, alert or status role past
     * the cut is still printed whole. */
    maxTokens?: number
    /** On a page: only what changed since your last whole-page snapshot of this tab. */
    delta?: boolean
    /** `true`: the snapshot exactly as it was before Neo left out what the browser has made inert,
     * such as the page behind a modal dialog. Left out: a `# not listed:` line at the top says
     * how much was left out and names this option. */
    inert?: boolean
    timeout?: number
  }
  interface Locator {
    ariaSnapshot(options?: NeoAriaSnapshotOptions): Promise<string>
    /** Neo-only. Strictly resolves one attached element and returns its node-bound ref.
     * Reuses an engine ref or mints n<k>, prefixed f<seq> in other documents. Keep the ref
     * with its task's page for later runs. Removal or navigation makes it stale; minting
     * changes neither snapshots nor actionability checks. */
    ref(options?: { timeout?: number }): Promise<string>
  }
  /** Playwright's Page, plus: */
  interface Page {
    ariaSnapshot(options?: NeoAriaSnapshotOptions): Promise<string>
    /** The tab's id. It stays the same across runs. `null` only for the built-in `page`
     * before it has a tab (see `page`). */
    readonly tabId: number | null
    /** The tab's task; `null` when it has no task (or for the built-in `page` before it has
     * a tab). */
    readonly taskId: string | null
  }
}

declare global {
  /** Your own set of tabs for one piece of work, such as one user request. */
  interface Task {
    /** Pass this to `neo.task()` in later runs, e.g. "hn-top-5-3f9a". */
    readonly id: string
    /** This task's tabs, oldest first (popups from its tabs included). */
    pages(): Page[]
    /** One of this task's tabs, by tab id. Throws `task_page_missing` if it has no such tab. */
    page(tabId: number): Page
    /** Open a new tab in this task. */
    newPage(): Promise<Page>
    /** Close all of this task's tabs and end the task. */
    close(): Promise<void>
  }

  /** Playwright 1.64's Page plus `tabId` and `taskId`. */
  type Page = pw.Page

  /** One candidate element reported in a Jev stop hand-back (`stopped.lookalikes`). */
  interface NeoLookalike {
    ref: string
    is: string
    p: number
  }

  /** Hand-back payload returned as `{ stopped: NeoStop }` when a Jev helper or `neo.stop` halts. */
  interface NeoStop {
    ask: string
    at: string
    call:
      | 'neo.jevFind'
      | 'neo.jevFindAll'
      | 'neo.jevCheck'
      | 'neo.jevChoose'
      | 'neo.stop'
    log: string[]
    lookalikes: NeoLookalike[]
    next: string
    tab: number | null
    url: string
    why:
      | 'not_found'
      | 'ambiguous'
      | 'unsure'
      | 'script'
      | 'jev_down'
      | 'too_big'
  }

  /** Options shared by the one-call speed macros. */
  interface NeoMacroOptions {
    /** False omits the snapshot; an object is passed to `ariaSnapshot`. Default: snapshot on. */
    snapshot?: boolean | pw.NeoAriaSnapshotOptions
    /** Page the macro acts on; default the built-in `page`. */
    page?: Page
  }

  /** One element target for a macro: a selector string, a Locator, or exactly one of the
   * ref/selector/role (+name)/label/placeholder/text/testId forms. */
  type NeoMacroTarget =
    | string
    | pw.Locator
    | {
        ref?: string
        selector?: string
        role?: string
        name?: string
        label?: string
        placeholder?: string
        text?: string
        testId?: string
        exact?: boolean
      }

  /** One step of `neo.batch()`. Exactly one target form; `fill`, `press`, `select` and
   * `setChecked` need `value` (`press` also accepts `key`). */
  interface NeoBatchAction {
    action:
      | 'click'
      | 'dblclick'
      | 'hover'
      | 'fill'
      | 'press'
      | 'check'
      | 'uncheck'
      | 'select'
      | 'selectOption'
      | 'setChecked'
      | 'focus'
      | 'clear'
    value?: string | number | boolean | string[]
    key?: string
    timeout?: number
    ref?: string
    selector?: string
    role?: string
    name?: string
    label?: string
    placeholder?: string
    text?: string
    testId?: string
    exact?: boolean
  }

  interface NeoBatchResult {
    ok: boolean
    done: number
    total: number
    results: { index: number; action: string; ok: boolean; error?: string }[]
    snapshot: string | null
    failedAt?: number
    error?: string
    snapshotError?: string
  }

  /** One field of `neo.fillForm()`, targeted by its label. `kind` defaults to `check` for
   * boolean values and `fill` otherwise. */
  interface NeoFormField {
    label: string
    value?: string | number | boolean | string[]
    kind?: 'fill' | 'select' | 'check' | 'uncheck' | 'radio' | 'press' | 'click' | 'clear'
    exact?: boolean
    timeout?: number
  }

  interface NeoFillFormResult {
    ok: boolean
    filled: number
    submitted: boolean
    snapshot: string | null
    failedLabel?: string
    failedAt?: number
    error?: string
    snapshotError?: string
  }

  /** One branch handed to a `neo.parallel()` function. */
  interface NeoParallelBranch {
    index: number
    /** The branch's own tab: a new tab in its isolated task, or the shared page. */
    page: Page
    /** The branch's isolated task when `isolate` is on, else `null`. */
    task: Task | null
    /** The branch's `neo` view; when isolated, `open()` and `findPage()` stay in its task. */
    neo: Neo
    /** The branch's `context` view; when isolated, `newPage()` and `pages()` stay in its task. */
    context: pw.BrowserContext
  }

  /** A branch of `neo.parallel()`: an async function called with its branch object, or a
   * string compiled as an async function body with `neo`, `page`, `context`, `task` and
   * `branch` in scope. */
  type NeoParallelScript =
    | ((branch: NeoParallelBranch) => unknown | Promise<unknown>)
    | string

  interface NeoParallelOptions {
    /** Most branches running at once. Default `min(4, scripts.length)`. */
    concurrency?: number
    /** Give each branch its own task (`neo.createTask`) and new tab (`task.newPage`).
     * Default `true`, or `false` when `page` is given. */
    isolate?: boolean
    /** Shared page for every branch (implies `isolate: false`). Default the built-in `page`. */
    page?: Page
  }

  interface NeoParallelSuccess {
    index: number
    ok: true
    value: unknown
    taskId: string | null
    tabId: number | null
  }

  interface NeoParallelFailure {
    index: number
    ok: false
    error: string
    code?: string
    owner?: 'neo' | 'script' | 'website' | 'host'
    delivery?: 'not_sent' | 'done' | 'unknown'
    retryable?: boolean
    operationId?: string
    taskId: string | null
    tabId: number | null
  }

  type NeoParallelResultEntry = NeoParallelSuccess | NeoParallelFailure

  interface NeoParallelResult {
    ok: boolean
    total: number
    failed: number
    results: NeoParallelResultEntry[]
  }

  interface Neo {
    /** Send one CDP request. Works only when the host launch file sets flags.script_cdp to true.
     * With page, use its tab session. Bypasses Neo's page model; prefer Playwright when possible. */
    cdp(
      method: string,
      params?: Record<string, unknown>,
      options?: { page?: Page },
    ): Promise<unknown>
    /** Create and pick a task. `name` is an optional label. Return `task.id`. */
    createTask(name?: string): Promise<Task>
    /** Pick a task. An unknown id throws `task_not_found`; recover with
     * `context.pages()` and each page's `taskId`. */
    task(id: string): Promise<Task>
    /** Runs one fresh solve attempt on the page's CAPTCHA. Reports only what Neo did, never
     * whether the site accepted it: inspect a fresh `page.ariaSnapshot()` and `page.screenshot()`
     * afterwards to verify the page. */
    solveCaptcha(page: Page): Promise<{
      attempted: boolean
      type: string | null
      method: 'none' | 'auto_pass' | 'checkbox' | 'tiles' | 'token'
      reason: string
      message: string
      durationMs: number
      paidTasks: number
      /** The last provider that charged for this solve, including a failed task. Free solves return null. */
      provider: 'capsolver' | '2captcha' | null
    }>
    /** Find the one element described by `ask` on `page` (or a popup opened from it in this run).
     * With `optional: true`, returns `null` on `not_found` or `ambiguous` instead of stopping. Requires Jev. */
    jevFind(
      page: Page,
      ask: string,
      options?: { role?: string; timeout?: number; optional?: false },
    ): Promise<pw.Locator>
    jevFind(
      page: Page,
      ask: string,
      options: { role?: string; timeout?: number; optional: true },
    ): Promise<pw.Locator | null>
    /** Find every element matching `ask` in page order on `page` (or a popup opened from it in this run). Requires Jev. */
    jevFindAll(
      page: Page,
      ask: string,
      options?: { role?: string },
    ): Promise<pw.Locator[]>
    /** Check whether `claim` holds on `page` (or a popup opened from it in this run); polls until true when `timeout` > 0. Requires Jev. */
    jevCheck(
      page: Page,
      claim: string,
      options?: { timeout?: number },
    ): Promise<boolean>
    /** Pick one string from `options` answering `question` for `page` (or a popup opened from it in this run). Requires Jev. */
    jevChoose<T extends string>(
      page: Page,
      question: string,
      options: readonly T[],
    ): Promise<T>
    /** One call: navigate the page and return `url`, `title`, `tabId` and the snapshot (unless
     * `snapshot: false`). Saves the separate look round trip after `goto`. */
    go(
      url: string,
      options?: NeoMacroOptions & {
        waitUntil?: 'load' | 'domcontentloaded' | 'networkidle' | 'commit'
        timeout?: number
      },
    ): Promise<{ url: string; title: string; tabId: number | null; snapshot: string | null }>
    /** One call: open a new tab in the picked task, navigate and snapshot. Closes the tab
     * if navigation or the snapshot throws. */
    open(
      url: string,
      options?: NeoMacroOptions & {
        waitUntil?: 'load' | 'domcontentloaded' | 'networkidle' | 'commit'
        timeout?: number
      },
    ): Promise<{
      tabId: number | null
      page: Page
      url: string
      title: string
      snapshot: string | null
    }>
    /** Run several script branches concurrently with bounded `concurrency` (default
     * `min(4, scripts.length)`) and return their results in input order. A branch is an async
     * function called with a `NeoParallelBranch`, or a string compiled as an async function
     * body with `neo`, `page`, `context`, `task`, `branch` in scope. Every branch settles:
     * a throwing branch becomes `{ ok: false, error, code?, … }` in its slot instead of
     * rejecting the call (a `stopped` error still stops the script). With default
     * `isolate: true`, each branch gets its own task and tab; branch `context.newPage()` and
     * branch `neo.open()`/`findPage()` stay inside that task. Pass `isolate: false` (or
     * `page`) to share the run's page or the given page instead. Tasks and tabs stay open
     * afterwards; result entries carry their `taskId`/`tabId` so you can close them with
     * `(await neo.task(taskId)).close()` or reuse them. */
    parallel(
      scripts: NeoParallelScript[],
      options?: NeoParallelOptions,
    ): Promise<NeoParallelResult>
    /** One call: run a short sequence of locator actions, then snapshot. Every action is
     * validated before the first one runs; an action failure returns `ok: false` with
     * `failedAt`/`error` and stops by default (`stopOnError: false` continues). */
    batch(
      actions: NeoBatchAction[],
      options?: NeoMacroOptions & { stopOnError?: boolean },
    ): Promise<NeoBatchResult>
    /** One call: fill fields by label (selects with `kind: 'select'`, booleans as
     * check/uncheck), optionally click `submit`, then snapshot. Validates every field before
     * filling the first. */
    fillForm(
      fields: NeoFormField[],
      options?: NeoMacroOptions & { submit?: NeoMacroTarget; timeout?: number },
    ): Promise<NeoFillFormResult>
    /** One call: read the first matched table with `evaluateAll` and return its header row
     * (from `th` cells) and data rows as JSON. */
    extractTable(
      target: NeoMacroTarget,
      options?: { page?: Page },
    ): Promise<{ headers: string[]; rows: string[][] }>
    /** One call: read the links under target with `evaluateAll` and return deduplicated
     * `[text, href]` pairs. */
    extractLinks(
      target: NeoMacroTarget,
      options?: { page?: Page },
    ): Promise<[string, string][]>
    /** Synchronously find the first open tab whose URL or title contains `query` (or matches
     * it), over `context.pages()`. No SDK operation; returns `null` when none matches. */
    findPage(
      query: string | RegExp,
      options?: { taskId?: string; includeClosed?: boolean },
    ): Page | null
    /** Synchronously stop the script and return `{ stopped }` with the current tab, URL and log. */
    stop(page: Page, why: string): never
  }

  const neo: Neo
  /** The picked task's last-used open tab, else another open tab, else a new one; without a
   * task, a NEW tab with no task. `neo.task(id)` binds it to an open tab of the task at once,
   * unless this run already holds that tab's Page; otherwise it picks at its first action.
   * Once it has a tab, it keeps it for the run. */
  const page: Page
  /** `pages()` lists the tabs this run may use (when the host binds runs to their task, only
   * this task's tabs). `newPage()` opens in the picked task, or with no task. */
  const context: pw.BrowserContext
  const browser: pw.Browser
  const expect: Expect
  const playwright: {
    selectors: { setTestIdAttribute(name: string): void }
    errors: { TimeoutError: typeof TimeoutError }
  }
  /** Node's Buffer: `screenshot` and `pdf` resolve to one; `setInputFiles` takes one. */
  var Buffer: BufferConstructor

  /** Every SDK failure. */
  class NeoError extends Error {
    constructor(message: string)
    /** e.g. `task_not_found`, `task_page_missing`, `page_closed`, `method_unavailable`. */
    code?: string
    /** Optional detail, e.g. `target_crashed` beside primary `internal_error`. Ignore unknown values. */
    diagnosticCode?: string
    /** Who must fix it. */
    owner?: 'neo' | 'script' | 'website' | 'host'
    /** `unknown`: a write may have happened. Look at the page before repeating it. */
    delivery?: 'not_sent' | 'done' | 'unknown'
    /**
     * A repeat is safe: nothing was sent, or the call only read. Never a promise that a repeat
     * will succeed; read `message` before trying again.
     */
    retryable?: boolean
    operationId?: string
    /** Present when `code === 'stopped'` (thrown by a Jev helper or `neo.stop`). */
    stop?: NeoStop
    /**
     * With `code: 'covered'`: what took the pointer at the element's point until the timeout
     * ran out. The message shows it, its controls and what to do; `ref` works with `getByRef`.
     */
    cover?: {
      ref: string
      role: string
      name: string
      kind:
        | 'page'
        | 'frame'
        | 'partial'
        | 'label'
        | 'wrapper'
        | 'labels'
        | 'nothing'
        | 'folded'
      controls: { ref: string; role: string; name: string }[]
    }
  }
  /** A timeout, as Playwright's. */
  class TimeoutError extends NeoError {}
  // Actions and reads wait up to 30 s (expect: 5 s, toPass: no limit); pass { timeout } to fail sooner, 0 for none.

  // Also given to every script: `console` (its lines come back with the result),
  // `setTimeout` and `clearTimeout`. The engine is QuickJS: no `Intl`, no Node APIs but Buffer.
}

/**
 * Where Neo differs from Playwright 1.64. A member Neo lacks fails `method_unavailable` and names
 * what to use instead, and most refusals say how to do it; these are the differences a script
 * meets without such an error, or that change what a later run sees:
 * - Init scripts and bindings (`addInitScript`, `exposeBinding`, `exposeFunction`, and the
 *   `exposeFunctions` option of `addInitScript` and `evaluate`) last until the run ends. A
 *   context's reaches each tab at the run's first write to it, so a popup's first document and
 *   cross-site iframes run without it. A call the page does not await may run after the op that
 *   caused it returned.
 * - `page.emulateMedia` and `page.setViewportSize` stay on the tab in later runs, until it closes.
 * - `waitForFunction` polls every 100 ms for `polling: 'raf'` (background tabs fire no animation
 *   frames); the handle it resolves to holds the value, which `jsonValue()` reads.
 * - A result nested more than about 50 objects deep fails `Maximum call stack size exceeded`.
 * - `goto` opens http, https, data, about and javascript URLs; a `javascript:` URL runs, then
 *   fails `net::ERR_ABORTED`. `reload` opens http, https, data and about. `file:` pages are
 *   refused: write a local page with `page.setContent`, which refuses `waitUntil: 'networkidle'`.
 * - Path reads (`setInputFiles`, `drop`, script and style tags, init scripts) must be inside the
 *   host's `files.readDirs`, the downloads folder by default, so a later run can upload what
 *   `download.path()` returned. A `{ name, mimeType, buffer }` payload needs no folder and totals
 *   under 10 MiB a call. A directory upload needs its tab in front, which the tabs Neo opens for
 *   a script never are.
 * - In hosted BrowserOS a script receives no console messages and no page errors, by design.
 */

/**
 * Walkthrough: Hacker News, top five links in five tabs
 *
 * // Run 1 — create the task and return its id
 * const task = await neo.createTask('hn top 5')
 * return task.id                                   // "hn-top-5-3f9a"
 *
 * // Run 2 — plain Playwright; every tab lands in the task
 * await neo.task('hn-top-5-3f9a')
 * await page.goto('https://news.ycombinator.com')
 * const links = await page.locator('.titleline > a')
 *   .evaluateAll(as => as.slice(0, 5).map(a => a.href))
 * for (const url of links) await (await context.newPage()).goto(url)
 *
 * // Run 3 — pick one tab of the task
 * const task = await neo.task('hn-top-5-3f9a')
 * const page = task.pages().find(p => p.url().includes('github.com'))
 * return await page.title()
 *
 * // Run 4 — done
 * await (await neo.task('hn-top-5-3f9a')).close()
 */
