/**
 * Scenario catalogue. Each scenario is a sequence of `run` scripts (one per tool call) with
 * `{{var}}` placeholders filled from setup results and `fixtures.ts`. `{ fixture.table }`
 * style placeholders are JSON-quoted, so scripts write `goto({{fixture.table}})`.
 *
 * Browser scenarios use only embedded data-URL fixtures: no network, deterministic DOM.
 * Chain scenarios are the pre-macro agent behaviour (look in one call, act in the next);
 * macro scenarios collapse the same work into one MCP call and declare `baseline`.
 */

import { FIXTURES } from './fixtures'

export interface ScriptStep {
  label: string
  code: string
  /** Extract a returned property into a template variable: varName -> path in the value. */
  save?: Record<string, string>
  /** The run is expected to end as an error tool result (a measured error round trip). */
  expectError?: boolean
}

export interface Scenario {
  id: string
  group: string
  title: string
  description: string
  /** `run` (default): tools/call run. `tools_list`: one tools/list round trip. */
  kind?: 'run' | 'tools_list'
  /** Needs a real browser page (skipped with --no-browser). */
  needsBrowser?: boolean
  /**
   * Memory stress scenario: excluded from the default latency catalogue so latency baselines
   * stay comparable. Run with `--memory-only`, `--include-memory-only`, or an explicit `--only`.
   */
  memoryOnly?: boolean
  setup?: ScriptStep[]
  steps: ScriptStep[]
  teardown?: ScriptStep[]
  /** Scenario id whose per-iteration call count this scenario is compared against. */
  baseline?: string
  /** Note shown in the report. */
  note?: string
}

function taskPageSetup(fixture?: string, taskTag = 'bench'): {
  setup: ScriptStep[]
  teardown: ScriptStep[]
} {
  const openCode =
    fixture === undefined
      ? `await neo.task({{taskId}}); await context.newPage(); return { ok: true }`
      : `await neo.task({{taskId}}); const p = await context.newPage(); await p.goto(${fixture}); return { ok: true }`
  return {
    setup: [
      {
        label: 'create-task',
        code: `const t = await neo.createTask(${JSON.stringify(taskTag)}); return { taskId: t.id }`,
        save: { taskId: 'taskId' },
      },
      { label: 'open-page', code: openCode },
    ],
    teardown: [
      {
        label: 'close-task',
        code: `const t = await neo.task({{taskId}}); await t.close(); return { closed: true }`,
      },
    ],
  }
}

const taskPrefix = `await neo.task({{taskId}});`

const tablePage = taskPageSetup('{{fixture.table}}', 'bench-table')
const formPage = taskPageSetup('{{fixture.form}}', 'bench-form')
const linksPage = taskPageSetup('{{fixture.links}}', 'bench-links')
const blankPage = taskPageSetup(undefined, 'bench-nav')
const reuseTask: Scenario['setup'] = [
  {
    label: 'create-task',
    code: `const t = await neo.createTask('bench-reuse'); return { taskId: t.id }`,
    save: { taskId: 'taskId' },
  },
]
const reuseTeardown: Scenario['teardown'] = [
  {
    label: 'close-task',
    code: `const t = await neo.task({{taskId}}); await t.close(); return { closed: true }`,
  },
]

export const SCENARIOS: Scenario[] = [
  // ---------------------------------------------------------------- transport: MCP + QuickJS
  {
    id: 'transport.noop',
    group: 'transport',
    title: 'Empty script',
    description: '`return 1`: one full run round trip with no SDK call. The floor cost of a run.',
    steps: [{ label: 'noop', code: 'return 1' }],
  },
  {
    id: 'transport.result_1k',
    group: 'transport',
    title: 'Return ~1 KB JSON',
    description: 'Serialise a 100-row array: reply encoding and transfer cost.',
    steps: [
      {
        label: 'result_1k',
        code: `return Array.from({ length: 100 }, (_, i) => ({ id: i, title: 'row ' + i, ok: true }))`,
      },
    ],
  },
  {
    id: 'transport.console_50',
    group: 'transport',
    title: '50 console lines',
    description: 'Log capture and reply assembling.',
    steps: [
      {
        label: 'console_50',
        code: `for (let i = 0; i < 50; i++) console.log('line ' + i); return 'ok'`,
      },
    ],
  },
  {
    id: 'transport.error',
    group: 'transport',
    title: 'Script throws',
    description: 'Error path: NeoError wrapping, error text, isError reply.',
    steps: [{ label: 'throw', code: `throw new Error('benchmark failure')`, expectError: true }],
  },
  {
    id: 'transport.tools_list',
    group: 'transport',
    kind: 'tools_list',
    title: 'tools/list',
    description: 'One tools/list round trip; bytes are the run tool description a host reads.',
    steps: [{ label: 'tools_list', code: '' }],
  },

  // ---------------------------------------------------------------- tabs and tasks
  {
    id: 'tabs.context_pages',
    group: 'tabs',
    title: 'context.pages()',
    description: 'List the pages this run may use (sync, from seeded facts).',
    steps: [
      {
        label: 'pages',
        code: `return context.pages().map((p) => String(p.url()).length)`,
        save: { pages: 'pages' },
      },
    ],
  },
  {
    id: 'tabs.open_close',
    group: 'tabs',
    title: 'Open and close a tab',
    description: 'context.newPage() + close in one run.',
    needsBrowser: true,
    steps: [
      {
        label: 'open_close',
        code: `const p = await context.newPage(); await p.close(); return p.isClosed()`,
      },
    ],
  },
  {
    id: 'task.create_close',
    group: 'tabs',
    title: 'Create and close a task',
    description: 'neo.createTask() + task.close() with no tab.',
    steps: [
      {
        label: 'create_close',
        code: `const t = await neo.createTask('bench-create'); await t.close(); return t.id.length`,
      },
    ],
  },
  {
    id: 'task.lookup_warm',
    group: 'tabs',
    title: 'Reuse a task by id',
    description: 'neo.task(id) lookup: the per-run cost of keeping a task across calls.',
    setup: reuseTask,
    steps: [
      {
        label: 'lookup',
        code: `const t = await neo.task({{taskId}}); return t.pages().length`,
      },
    ],
    teardown: reuseTeardown,
  },
  {
    id: 'task.create_page_close',
    group: 'tabs',
    title: 'Create task, open tab, close task',
    description: 'The one-call cold task shape, no navigation.',
    needsBrowser: true,
    steps: [
      {
        label: 'create_page_close',
        code: `const t = await neo.createTask('bench-cold'); await t.newPage(); await t.close(); return true`,
      },
    ],
  },

  // ---------------------------------------------------------------- navigation and snapshots
  {
    id: 'nav.goto_warm',
    group: 'navigate',
    title: 'page.goto (same tab)',
    description: 'Navigate an existing tab to the table fixture; warm tab and browser cache.',
    needsBrowser: true,
    setup: blankPage.setup,
    steps: [
      {
        label: 'goto',
        code: `${taskPrefix} await page.goto({{fixture.table}}); return String(page.url()).length`,
      },
    ],
    teardown: blankPage.teardown,
  },
  {
    id: 'nav.cold_tab',
    group: 'navigate',
    title: 'New tab + goto + close',
    description: 'Fresh task and tab every iteration, navigated, then closed.',
    needsBrowser: true,
    steps: [
      {
        label: 'cold',
        code: `const t = await neo.createTask('bench-nav-cold'); const p = await t.newPage(); await p.goto({{fixture.table}}); await t.close(); return true`,
      },
    ],
  },
  {
    id: 'chain.nav_snapshot_2calls',
    group: 'chain',
    title: 'goto then snapshot (2 calls)',
    description: 'Pre-macro behaviour: one run navigates, the next looks.',
    needsBrowser: true,
    baseline: undefined,
    setup: blankPage.setup,
    steps: [
      {
        label: 'goto',
        code: `${taskPrefix} await page.goto({{fixture.table}}); return String(page.url()).length`,
      },
      {
        label: 'snapshot',
        code: `${taskPrefix} return await page.ariaSnapshot()`,
      },
    ],
    teardown: blankPage.teardown,
  },
  {
    id: 'macro.go_1call',
    group: 'macro',
    title: 'neo.go: goto + snapshot (1 call)',
    description: 'One run navigates and returns the snapshot. Replaces chain.nav_snapshot_2calls.',
    needsBrowser: true,
    baseline: 'chain.nav_snapshot_2calls',
    setup: blankPage.setup,
    steps: [
      {
        label: 'go',
        code: `${taskPrefix} const r = await neo.go({{fixture.table}}); return { urlChars: r.url.length, snapshotChars: r.snapshot.length }`,
      },
    ],
    teardown: blankPage.teardown,
  },
  {
    id: 'macro.open_1call',
    group: 'macro',
    title: 'neo.open: new tab + goto + snapshot (1 call)',
    description: 'Opens a tab in the task, navigates, snapshots, returns tabId.',
    needsBrowser: true,
    steps: [
      {
        label: 'open',
        code: `const t = await neo.createTask('bench-open'); await neo.task(t.id); const r = await neo.open({{fixture.table}}); await t.close(); return { tabId: r.tabId > 0, snapshotChars: r.snapshot.length, urlChars: r.url.length }`,
      },
    ],
  },
  {
    id: 'snap.default',
    group: 'snapshot',
    title: 'ariaSnapshot() default',
    description: 'Default snapshot format of the 6-row table page, warm tab.',
    needsBrowser: true,
    setup: tablePage.setup,
    steps: [{ label: 'snapshot', code: `${taskPrefix} return await page.ariaSnapshot()` }],
    teardown: tablePage.teardown,
  },
  {
    id: 'snap.full',
    group: 'snapshot',
    title: 'ariaSnapshot({ mode: "full" })',
    description: 'Playwright-style full snapshot of the same page.',
    needsBrowser: true,
    setup: tablePage.setup,
    steps: [
      {
        label: 'snapshot_full',
        code: `${taskPrefix} return await page.ariaSnapshot({ mode: 'full' })`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'snap.delta',
    group: 'snapshot',
    title: 'ariaSnapshot({ delta: true })',
    description: 'Delta snapshot on an unchanged page; warmups absorb the first whole snapshot.',
    needsBrowser: true,
    setup: tablePage.setup,
    steps: [
      {
        label: 'snapshot_delta',
        code: `${taskPrefix} return await page.ariaSnapshot({ delta: true })`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'snap.links_urls',
    group: 'snapshot',
    title: 'ariaSnapshot({ urls: true }) with links',
    description: 'Snapshot with link URLs on the links fixture; the verbose way to read links.',
    needsBrowser: true,
    setup: linksPage.setup,
    steps: [
      {
        label: 'snapshot_urls',
        code: `${taskPrefix} return await page.ariaSnapshot({ urls: true })`,
      },
    ],
    teardown: linksPage.teardown,
  },

  // ---------------------------------------------------------------- actions and macros
  {
    id: 'chain.look_act_look_2calls',
    group: 'chain',
    title: 'Look, act, look (2 calls)',
    description:
      'Pre-macro behaviour: snapshot in one run, then click the link by role and snapshot again.',
    needsBrowser: true,
    baseline: undefined,
    setup: tablePage.setup,
    steps: [
      { label: 'look', code: `${taskPrefix} return await page.ariaSnapshot()` },
      {
        label: 'act_look',
        code: `${taskPrefix} await page.getByRole('link', { name: 'More information' }).click(); return await page.ariaSnapshot()`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'macro.batch_1call',
    group: 'macro',
    title: 'neo.batch: click + snapshot (1 call)',
    description: 'One run locates the link by role, clicks it and returns the new snapshot.',
    needsBrowser: true,
    baseline: 'chain.look_act_look_2calls',
    setup: tablePage.setup,
    steps: [
      {
        label: 'batch',
        code: `${taskPrefix} const r = await neo.batch([{ action: 'click', role: 'link', name: 'More information' }], { snapshot: true }); return { ok: r.ok, done: r.done, snapshotChars: (r.snapshot || '').length }`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'chain.form_2calls',
    group: 'chain',
    title: 'Inspect form then fill and submit (2 calls)',
    description:
      'Pre-macro behaviour: snapshot in one run, then fill five fields by label, submit and snapshot.',
    needsBrowser: true,
    baseline: undefined,
    setup: formPage.setup,
    steps: [
      { label: 'look', code: `${taskPrefix} return await page.ariaSnapshot()` },
      {
        label: 'fill_submit',
        code: `${taskPrefix} await page.getByLabel('Name').fill('Ada Lovelace'); await page.getByLabel('Email').fill('ada@example.com'); await page.getByLabel('Country').selectOption('UK'); await page.getByLabel('Subscribe').check(); await page.getByLabel('Notes').fill('bench'); await page.getByRole('button', { name: 'Submit' }).click(); return await page.ariaSnapshot()`,
      },
    ],
    teardown: formPage.teardown,
  },
  {
    id: 'macro.fill_form_1call',
    group: 'macro',
    title: 'neo.fillForm: five fields, submit, snapshot (1 call)',
    description: 'One run fills the form by label, submits and returns the resulting snapshot.',
    needsBrowser: true,
    baseline: 'chain.form_2calls',
    setup: formPage.setup,
    steps: [
      {
        label: 'fill_form',
        code: `${taskPrefix} const r = await neo.fillForm([{ label: 'Name', value: 'Ada Lovelace' }, { label: 'Email', value: 'ada@example.com' }, { label: 'Country', value: 'UK', kind: 'select' }, { label: 'Subscribe', value: true }, { label: 'Notes', value: 'bench' }], { submit: { role: 'button', name: 'Submit' }, snapshot: true }); return { ok: r.ok, filled: r.filled, snapshotChars: (r.snapshot || '').length, submitted: (r.snapshot || '').includes('submitted: Ada Lovelace') }`,
      },
    ],
    teardown: formPage.teardown,
  },
  {
    id: 'chain.extract_table_2calls',
    group: 'chain',
    title: 'Snapshot then extract table (2 calls)',
    description:
      'Pre-macro behaviour: look at the page in one run, then run evaluateAll in another.',
    needsBrowser: true,
    baseline: undefined,
    setup: tablePage.setup,
    steps: [
      { label: 'look', code: `${taskPrefix} return await page.ariaSnapshot()` },
      {
        label: 'extract',
        code: `${taskPrefix} return await page.locator('#results').evaluateAll((els) => els.map((t) => Array.from(t.querySelectorAll('tr')).map((tr) => Array.from(tr.querySelectorAll('th,td')).map((c) => c.innerText.trim()))))`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'macro.extract_table_1call',
    group: 'macro',
    title: 'neo.extractTable (1 call)',
    description: 'One run returns the table as compact JSON: headers and rows.',
    needsBrowser: true,
    baseline: 'chain.extract_table_2calls',
    setup: tablePage.setup,
    steps: [
      {
        label: 'extract_table',
        code: `${taskPrefix} return await neo.extractTable(page.locator('#results'))`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'macro.extract_links_1call',
    group: 'macro',
    title: 'neo.extractLinks (1 call)',
    description: 'One run returns [text, url] pairs for the links fixture.',
    needsBrowser: true,
    baseline: 'snap.links_urls',
    setup: linksPage.setup,
    steps: [
      {
        label: 'extract_links',
        code: `${taskPrefix} return await neo.extractLinks(page.locator('#items'))`,
      },
    ],
    teardown: linksPage.teardown,
  },
  {
    id: 'tab.find_page_sync',
    group: 'tabs',
    title: 'neo.findPage (sync lookup)',
    description: 'Find an open tab by URL substring in-process, no SDK op.',
    needsBrowser: true,
    setup: tablePage.setup,
    steps: [
      {
        label: 'find_page',
        code: `${taskPrefix} const p = neo.findPage('data:text/html'); return p ? p.tabId > 0 : false`,
      },
    ],
    teardown: tablePage.teardown,
  },
  // ---------------------------------------------------------- memory-only stress scenarios
  {
    id: 'memory.alloc_peak',
    group: 'memory',
    memoryOnly: true,
    title: 'JS heap peak: retain 32 MiB of strings',
    description:
      'Allocates and retains 16 x 2 MiB strings inside one run, then drops them at run end: measures JS active heap peak and realm teardown.',
    note: 'Memory-only scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'alloc_peak',
        code: `const chunks = []; for (let i = 0; i < 16; i++) chunks.push('x'.repeat(2 * 1024 * 1024)); return chunks.length`,
      },
    ],
  },
  {
    id: 'memory.alloc_churn',
    group: 'memory',
    memoryOnly: true,
    title: 'JS heap churn: repeated 2 MiB allocations',
    description:
      'Allocates and replaces a 2 MiB string 32 times in one run: allocator reuse and RSS retention under churn.',
    note: 'Memory-only scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'alloc_churn',
        code: `let total = 0; for (let i = 0; i < 32; i++) { const chunk = 'a'.repeat(2 * 1024 * 1024); total += chunk.length } return total`,
      },
    ],
  },
  {
    id: 'memory.large_result',
    group: 'memory',
    memoryOnly: true,
    title: 'Large result envelope (~150 KB)',
    description:
      'Returns a ~150 KB string: result fitting, reply copy and JSON encoding retention inside the per-run caps.',
    note: 'Memory-only scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'large_result',
        code: `const rows = []; for (let i = 0; i < 1500; i++) rows.push('row-' + i + '-' + 'y'.repeat(80)); return rows.join('\\n')`,
      },
    ],
  },
  {
    id: 'memory.trace_ops',
    group: 'memory',
    memoryOnly: true,
    title: 'Trace operation churn: 80 task ops',
    description:
      'Creates and closes 40 tasks in one run (80 SDK operations): trace writer open-run maps and operation backlogs under churn.',
    note: 'Memory-only scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'trace_ops',
        code: `let n = 0; for (let i = 0; i < 40; i++) { const t = await neo.createTask('bench-mem-' + i); await t.close(); n++ } return n`,
      },
    ],
  },
  {
    id: 'memory.task_churn',
    group: 'memory',
    memoryOnly: true,
    title: 'Task registry churn: 200 create/close cycles',
    description:
      'Creates and closes 200 tasks: task book, holder feed and trace operation retention return to steady state.',
    note: 'Memory-only scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'task_churn',
        code: `let n = 0; for (let i = 0; i < 200; i++) { const t = await neo.createTask('mem-churn-' + i); await t.close(); n++ } return n`,
      },
    ],
  },
  {
    id: 'memory.tab_churn',
    group: 'memory',
    memoryOnly: true,
    needsBrowser: true,
    title: 'Tab/session churn: 50 open/close cycles',
    description:
      'Opens and closes 50 tabs in one run: tab registry maps, page caches and CDP target teardown under churn.',
    note: 'Memory-only browser scenario; excluded from the default latency catalogue.',
    steps: [
      {
        label: 'tab_churn',
        code: `let n = 0; for (let i = 0; i < 50; i++) { const p = await context.newPage(); await p.close(); n++ } return n`,
      },
    ],
  },
  {
    id: 'memory.dom_snapshot',
    group: 'memory',
    memoryOnly: true,
    needsBrowser: true,
    title: 'Large DOM and ariaSnapshot',
    description:
      'Appends 3,000 table rows to the page, then takes an ariaSnapshot: snapshot construction and result fitting under a large DOM.',
    note: 'Memory-only browser scenario; excluded from the default latency catalogue.',
    setup: tablePage.setup,
    steps: [
      {
        label: 'large_snapshot',
        code: `${taskPrefix} await page.evaluate(() => { const table = document.createElement('table'); for (let i = 0; i < 3000; i++) { const row = document.createElement('tr'); row.innerHTML = '<td>Row ' + i + '</td><td><a href="#item-' + i + '">Item ' + i + '</a></td><td>Value ' + i + '</td>'; table.appendChild(row) } document.body.appendChild(table); return true }); return (await page.ariaSnapshot()).length`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'memory.screenshot_stress',
    group: 'memory',
    memoryOnly: true,
    needsBrowser: true,
    title: 'Trace screenshot stress: 6 captures',
    description:
      'Takes six page screenshots in one run with trace screenshots per operation: camera queue, encode buffers and answer retention.',
    note: 'Memory-only browser scenario; excluded from the default latency catalogue.',
    setup: tablePage.setup,
    steps: [
      {
        label: 'screenshots',
        code: `${taskPrefix} let n = 0; for (let i = 0; i < 6; i++) { await page.screenshot(); n++ } return n`,
      },
    ],
    teardown: tablePage.teardown,
  },
  {
    id: 'memory.cdp_large_frame',
    group: 'memory',
    memoryOnly: true,
    needsBrowser: true,
    title: 'Large CDP Runtime.evaluate reply (4 MiB)',
    description:
      'Evaluates a script returning a 4 MiB string from the page: one large CDP WebSocket frame through the reader and reply path.',
    note: 'Memory-only browser scenario; excluded from the default latency catalogue.',
    setup: tablePage.setup,
    steps: [
      {
        label: 'large_frame',
        code: `${taskPrefix} const size = await page.evaluate(() => 'x'.repeat(4 * 1024 * 1024)); return size.length`,
      },
    ],
    teardown: tablePage.teardown,
  },
]

export type ScenarioVars = Record<string, unknown>

export function scenarioVars(extra: ScenarioVars = {}): ScenarioVars {
  return { ...FIXTURES, ...extra }
}

/** Replaces `{{name}}` with JSON-encoded values; throws on an unknown name. */
export function interpolate(code: string, vars: ScenarioVars): string {
  return code.replace(/\{\{([A-Za-z0-9_.-]+)\}\}/g, (_whole, name: string) => {
    if (!(name in vars)) throw new Error(`unknown template variable: ${name}`)
    return JSON.stringify(vars[name] ?? null)
  })
}

/** Reads a dot path from a value; `$value` is the value itself. */
export function readPath(value: unknown, path: string): unknown {
  if (path === '$value') return value
  let current: unknown = value
  for (const part of path.split('.')) {
    if (current === null || typeof current !== 'object') return undefined
    current = (current as Record<string, unknown>)[part]
  }
  return current
}
