/**
 * Unit tests for the one-call speed macros in src/runtime/js/neo_prelude.js (neo.go, neo.open,
 * neo.batch, neo.fillForm, neo.extractTable, neo.extractLinks, neo.findPage). The prelude is a
 * QuickJS script, so it is loaded here with a tiny `__neo` host stub and a recording stand-in
 * page/locator. Browser-side evaluateAll callbacks are run against small fake DOM nodes.
 */
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'

const prelude = readFileSync(
  new URL('../../src/runtime/js/neo_prelude.js', import.meta.url),
  'utf8',
)

let invokeHandler = async () => {
  throw new Error('native invoke is not expected in macro unit tests')
}

const factory = (() => {
  let registered = null
  const previousNeo = globalThis.__neo
  const previousSleep = globalThis.__neo_sleep
  globalThis.__neo = {
    provide(name, create) {
      if (name === 'neo') registered = create
    },
    refuse(call, code, message) {
      const error = new Error(message)
      error.name = 'NeoError'
      error.code = code
      error.call = call
      return error
    },
    onReply() {},
    invoke: (...args) => invokeHandler(...args),
    callSite: () => '(macro test)',
  }
  globalThis.__neo_sleep = async () => {}
  new Function(prelude)()
  globalThis.__neo = previousNeo
  globalThis.__neo_sleep = previousSleep
  if (!registered) throw new Error('neo_prelude did not register neo')
  return registered
})()

function createNeo({ page, pages, newPage, invoke } = {}) {
  invokeHandler = invoke ?? (async () => {
    throw new Error('native invoke is not expected in macro unit tests')
  })
  const openedPages = []
  const context = {
    _knownPages: () => pages ?? (page ? [page] : []),
    pages: () => pages ?? (page ? [page] : []),
    _settleFrames: async () => {},
    _pageFromResult: (listed) => listed,
    newPage: async () => {
      const next = newPage ? newPage() : makePage({ url: 'about:blank', title: '' })
      openedPages.push(next)
      return next
    },
  }
  const neo = factory(
    { pages: [], hostMethods: [] },
    { context, page, NeoError: Error },
    {},
  )
  return { neo, context, openedPages }
}

function makeLocator(key, page, log) {
  const fail = (action) => {
    const byKey = page.actionErrors?.[key]
    const message =
      typeof byKey === 'string' ? byKey : (byKey?.[action] ?? page.actionErrors?.[action])
    if (message) throw new Error(message)
  }
  const record = (action, args) => {
    log.push([action, key, ...args])
    fail(action)
    if (action === 'click' || action === 'check' || action === 'setChecked') {
      page.onClick?.(key, action)
    }
  }
  return {
    key,
    click: async (options) => record('click', [options]),
    dblclick: async (options) => record('dblclick', [options]),
    hover: async (options) => record('hover', [options]),
    fill: async (value, options) => record('fill', [value, options]),
    press: async (value, options) => record('press', [value, options]),
    check: async (options) => record('check', [options]),
    uncheck: async (options) => record('uncheck', [options]),
    setChecked: async (value, options) => record('setChecked', [value, options]),
    selectOption: async (value, options) => record('selectOption', [value, options]),
    focus: async (options) => record('focus', [options]),
    clear: async (options) => record('clear', [options]),
    evaluateAll: async (fn) => {
      log.push(['evaluateAll', key])
      const elements = page.elements?.[key] ?? []
      return fn(elements)
    },
  }
}

function makePage(options = {}) {
  const log = []
  const page = {
    tabId: options.tabId ?? 11,
    taskId: options.taskId ?? 'task-1',
    _title: options.title ?? 'Example',
    _url: options.url ?? 'https://example.test/',
    _closed: false,
    log,
    snapshotText: options.snapshotText ?? '- heading "Results" [ref=e1]',
    actionErrors: options.actionErrors,
    elements: options.elements,
    url() {
      return page._url
    },
    isClosed() {
      return page._closed
    },
    async goto(url, gotoOptions) {
      log.push(['goto', url, gotoOptions])
      if (page.gotoError) throw new Error(page.gotoError)
      page._url = url
      return null
    },
    async ariaSnapshot(snapshotOptions) {
      log.push(['snapshot', snapshotOptions])
      if (page.snapshotError) throw new Error(page.snapshotError)
      return page.snapshotText
    },
    async close() {
      log.push(['close'])
      page._closed = true
    },
    locator(selector, locatorOptions) {
      log.push(['locator', selector, locatorOptions])
      return makeLocator(`css=${selector}`, page, log)
    },
    getByRef(ref) {
      log.push(['getByRef', ref])
      return makeLocator(`ref=${ref}`, page, log)
    },
    getByRole(role, roleOptions) {
      log.push(['getByRole', role, roleOptions])
      return makeLocator(`role=${role}:${roleOptions?.name ?? ''}`, page, log)
    },
    getByLabel(text, labelOptions) {
      log.push(['getByLabel', text, labelOptions])
      return makeLocator(`label=${text}`, page, log)
    },
    getByPlaceholder(text, placeholderOptions) {
      log.push(['getByPlaceholder', text, placeholderOptions])
      return makeLocator(`placeholder=${text}`, page, log)
    },
    getByText(text, textOptions) {
      log.push(['getByText', text, textOptions])
      return makeLocator(`text=${text}`, page, log)
    },
    getByTestId(text) {
      log.push(['getByTestId', text])
      return makeLocator(`testId=${text}`, page, log)
    },
  }
  return page
}

const fakeTable = {
  tagName: 'TABLE',
  querySelectorAll(selector) {
    if (selector !== 'tr') return []
    const rows = [
      [['TH', 'Name'], ['TH', 'Role'], ['TH', 'City']],
      [['TD', 'Ada Lovelace'], ['TD', 'Engineer'], ['TD', 'London']],
      [['TD', 'Grace Hopper'], ['TD', 'Admiral'], ['TD', 'New York']],
    ]
    return rows.map((cells) => ({
      querySelectorAll(cellSelector) {
        if (cellSelector !== 'th,td') return []
        return cells.map(([tag, text]) => ({
          tagName: tag,
          innerText: ` ${text} `,
          textContent: text,
        }))
      },
    }))
  },
}

const fakeLinks = {
  tagName: 'UL',
  querySelectorAll(selector) {
    if (selector !== 'a[href]') return []
    return [
      {
        tagName: 'A',
        href: 'https://example.com/one',
        innerText: ' First result ',
        getAttribute: () => null,
      },
      {
        tagName: 'A',
        href: 'https://example.com/two',
        innerText: 'Second result',
        getAttribute: () => null,
      },
      {
        tagName: 'A',
        href: 'https://example.com/one',
        innerText: 'First result',
        getAttribute: () => null,
      },
    ]
  },
}

describe('neo prelude macros', () => {
  test('exposes the macro set on the frozen neo object', () => {
    const { neo } = createNeo({ page: makePage() })
    for (const name of [
      'go',
      'open',
      'batch',
      'fillForm',
      'extractTable',
      'extractLinks',
      'findPage',
      'parallel',
    ]) {
      expect(typeof neo[name]).toBe('function')
    }
    expect(Object.isFrozen(neo)).toBe(true)
  })

  test('neo.go navigates and returns the snapshot by default', async () => {
    const page = makePage({ url: 'about:blank', title: 'Before' })
    const { neo } = createNeo({ page })
    const result = await neo.go('https://example.test/table', {
      waitUntil: 'domcontentloaded',
      timeout: 5000,
    })
    expect(result.url).toBe('https://example.test/table')
    expect(result.snapshot).toBe('- heading "Results" [ref=e1]')
    expect(result.tabId).toBe(11)
    expect(page.log).toEqual([
      ['goto', 'https://example.test/table', { timeout: 5000, waitUntil: 'domcontentloaded' }],
      ['snapshot', {}],
    ])
  })

  test('neo.go forwards snapshot options and can skip the snapshot', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const withMode = await neo.go('https://example.test/', { snapshot: { mode: 'full' } })
    expect(withMode.snapshot).toContain('Results')
    expect(page.log[1]).toEqual(['snapshot', { mode: 'full' }])
    page.log.length = 0
    const off = await neo.go('https://example.test/', { snapshot: false })
    expect(off.snapshot).toBeNull()
    expect(page.log.some((entry) => entry[0] === 'snapshot')).toBe(false)
  })

  test('neo.go refuses bad input before navigating', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    await expect(neo.go('')).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.go('https://example.test/', { waitUntil: 'never' }),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.go('https://example.test/', { timeout: -1 }),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    expect(page.log).toEqual([])
  })

  test('neo.open opens a tab in the picked task and snapshots it', async () => {
    const opened = makePage({ url: 'about:blank', title: 'New', tabId: 42 })
    const { neo, openedPages } = createNeo({
      page: makePage(),
      newPage: () => opened,
    })
    const result = await neo.open('https://example.test/form')
    expect(openedPages).toEqual([opened])
    expect(result.tabId).toBe(42)
    expect(result.page).toBe(opened)
    expect(result.url).toBe('https://example.test/form')
    expect(result.snapshot).toBe(opened.snapshotText)
    expect(opened.log.map((entry) => entry[0])).toEqual(['goto', 'snapshot'])
  })

  test('neo.open closes its tab when navigation fails', async () => {
    const opened = makePage({ url: 'about:blank' })
    opened.gotoError = 'net::ERR_FAILED'
    const { neo } = createNeo({ page: makePage(), newPage: () => opened })
    await expect(neo.open('https://example.test/')).rejects.toThrow('net::ERR_FAILED')
    expect(opened.isClosed()).toBe(true)
    expect(opened.log.map((entry) => entry[0])).toEqual(['goto', 'close'])
  })

  test('neo.batch runs actions in order, then snapshots', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const result = await neo.batch(
      [
        { action: 'click', role: 'link', name: 'More information' },
        { action: 'fill', label: 'Name', value: 'Ada', timeout: 1000 },
        { action: 'select', label: 'Country', value: 'UK' },
        { action: 'press', label: 'Notes', value: 'Enter' },
        { action: 'setChecked', ref: 'e9', value: true },
      ],
      { snapshot: { mode: 'ai' } },
    )
    expect(result.ok).toBe(true)
    expect(result.done).toBe(5)
    expect(result.total).toBe(5)
    expect(result.snapshot).toBe(page.snapshotText)
    expect(result.results.every((entry) => entry.ok)).toBe(true)
    // Locators are resolved before the first action; actions and the snapshot follow in order.
    expect(page.log).toEqual([
      ['getByRole', 'link', { name: 'More information' }],
      ['getByLabel', 'Name', undefined],
      ['getByLabel', 'Country', undefined],
      ['getByLabel', 'Notes', undefined],
      ['getByRef', 'e9'],
      ['click', 'role=link:More information', {}],
      ['fill', 'label=Name', 'Ada', { timeout: 1000 }],
      ['selectOption', 'label=Country', 'UK', {}],
      ['press', 'label=Notes', 'Enter', {}],
      ['setChecked', 'ref=e9', true, {}],
      ['snapshot', { mode: 'ai' }],
    ])
  })

  test('neo.batch defaults snapshot on and can turn it off', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const withSnapshot = await neo.batch([{ action: 'click', selector: '#go' }])
    expect(withSnapshot.snapshot).toBe(page.snapshotText)
    const without = await neo.batch([{ action: 'click', selector: '#go' }], {
      snapshot: false,
    })
    expect(without.snapshot).toBeNull()
    expect(page.log.filter((entry) => entry[0] === 'snapshot').length).toBe(1)
  })

  test('neo.batch validates every action before running the first', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    await expect(
      neo.batch([
        { action: 'click', selector: '#go' },
        { action: 'fill', selector: '#name' },
      ]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(neo.batch([])).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.batch([{ action: 'explode', selector: '#go' }]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.batch([{ action: 'click', role: 'link', selector: '#go' }]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    expect(page.log).toEqual([])
  })

  test('neo.batch reports a failed action and stops by default, continuing when asked', async () => {
    const page = makePage({
      actionErrors: { 'role=link:Missing': 'locator.click: timeout 30000ms exceeded' },
    })
    const { neo } = createNeo({ page })
    const stopped = await neo.batch([
      { action: 'click', role: 'link', name: 'Missing' },
      { action: 'click', selector: '#next' },
    ])
    expect(stopped.ok).toBe(false)
    expect(stopped.done).toBe(0)
    expect(stopped.failedAt).toBe(0)
    expect(stopped.error).toContain('timeout 30000ms exceeded')
    expect(stopped.snapshot).toBe(page.snapshotText)
    expect(page.log.filter((entry) => entry[0] === 'click').length).toBe(1)

    page.log.length = 0
    const continued = await neo.batch(
      [
        { action: 'click', role: 'link', name: 'Missing' },
        { action: 'click', selector: '#next' },
      ],
      { stopOnError: false },
    )
    expect(continued.ok).toBe(false)
    expect(continued.done).toBe(1)
    expect(continued.results.length).toBe(2)
    expect(continued.results[0].ok).toBe(false)
    expect(continued.results[1].ok).toBe(true)
    expect(page.log.filter((entry) => entry[0] === 'click').length).toBe(2)
  })

  test('neo.fillForm fills by label, handles selects and booleans, submits and snapshots', async () => {
    const page = makePage()
    page.onClick = (key) => {
      if (key === 'role=button:Submit') page.snapshotText = '- text: submitted: Ada Lovelace'
    }
    const { neo } = createNeo({ page })
    const result = await neo.fillForm(
      [
        { label: 'Name', value: 'Ada Lovelace' },
        { label: 'Email', value: 'ada@example.com' },
        { label: 'Country', value: 'UK', kind: 'select' },
        { label: 'Subscribe', value: true },
        { label: 'Notes', value: 'bench' },
      ],
      { submit: { role: 'button', name: 'Submit' }, snapshot: true },
    )
    expect(result.ok).toBe(true)
    expect(result.filled).toBe(5)
    expect(result.submitted).toBe(true)
    expect(result.snapshot).toContain('submitted: Ada Lovelace')
    expect(page.log).toEqual([
      ['getByLabel', 'Name', undefined],
      ['getByLabel', 'Email', undefined],
      ['getByLabel', 'Country', undefined],
      ['getByLabel', 'Subscribe', undefined],
      ['getByLabel', 'Notes', undefined],
      ['getByRole', 'button', { name: 'Submit' }],
      ['fill', 'label=Name', 'Ada Lovelace', {}],
      ['fill', 'label=Email', 'ada@example.com', {}],
      ['selectOption', 'label=Country', 'UK', {}],
      ['check', 'label=Subscribe', {}],
      ['fill', 'label=Notes', 'bench', {}],
      ['click', 'role=button:Submit', {}],
      ['snapshot', {}],
    ])
  })

  test('neo.fillForm validates all fields and the submit target before filling any', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    await expect(
      neo.fillForm(
        [{ label: 'Name', value: 'Ada' }],
        { submit: { role: 'button', name: '' } },
      ),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.fillForm([{ label: 'Name', value: 'Ada' }, { label: 'X', value: 1, kind: 'bogus' }]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      neo.fillForm([{ label: '', value: 'Ada' }]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(neo.fillForm([])).rejects.toMatchObject({ code: 'invalid_input' })
    expect(page.log).toEqual([])
  })

  test('neo.fillForm reports a failed field and still returns the snapshot', async () => {
    const page = makePage({
      actionErrors: { 'label=Email': { fill: 'element is not editable' } },
    })
    const { neo } = createNeo({ page })
    const result = await neo.fillForm(
      [
        { label: 'Name', value: 'Ada' },
        { label: 'Email', value: 'ada@example.com' },
        { label: 'Notes', value: 'bench' },
      ],
      { submit: { role: 'button', name: 'Submit' } },
    )
    expect(result.ok).toBe(false)
    expect(result.filled).toBe(1)
    expect(result.submitted).toBe(false)
    expect(result.failedLabel).toBe('Email')
    expect(result.failedAt).toBe(1)
    expect(result.error).toContain('not editable')
    expect(result.snapshot).toBe(page.snapshotText)
    expect(page.log.filter((entry) => entry[0] === 'click').length).toBe(0)
  })

  test('neo.extractTable returns headers and rows from the table', async () => {
    const page = makePage({ elements: { 'css=#results': [fakeTable] } })
    const { neo } = createNeo({ page })
    const table = await neo.extractTable(page.locator('#results'))
    expect(table).toEqual({
      headers: ['Name', 'Role', 'City'],
      rows: [
        ['Ada Lovelace', 'Engineer', 'London'],
        ['Grace Hopper', 'Admiral', 'New York'],
      ],
    })
  })

  test('neo.extractLinks returns deduplicated [text, url] pairs', async () => {
    const page = makePage({ elements: { 'css=#items': [fakeLinks] } })
    const { neo } = createNeo({ page })
    const links = await neo.extractLinks(page.locator('#items'))
    expect(links).toEqual([
      ['First result', 'https://example.com/one'],
      ['Second result', 'https://example.com/two'],
    ])
  })

  test('neo.findPage matches url or title synchronously across open pages', () => {
    const closed = makePage({ url: 'https://closed.test/', title: 'Closed', tabId: 1 })
    closed._closed = true
    const otherTask = makePage({
      url: 'https://other.test/',
      title: 'Other',
      tabId: 2,
      taskId: 'task-2',
    })
    const table = makePage({
      url: 'https://data.test/table',
      title: 'Bench table',
      tabId: 3,
    })
    const { neo } = createNeo({ page: table, pages: [closed, otherTask, table] })
    expect(neo.findPage('DATA.TEST/table')).toBe(table)
    expect(neo.findPage('bench table')).toBe(table)
    expect(neo.findPage(/other/i)).toBe(otherTask)
    expect(neo.findPage('closed')).toBeNull()
    expect(neo.findPage('closed', { includeClosed: true })).toBe(closed)
    expect(neo.findPage('other', { taskId: 'task-2' })).toBe(otherTask)
    expect(neo.findPage('other', { taskId: 'task-1' })).toBeNull()
    expect(() => neo.findPage('')).toThrow()
    expect(() => neo.findPage(/x/, { taskId: 42 })).toThrow()
    expect(neo.findPage('other', { taskId: 'missing-task' })).toBeNull()
  })

  test('neo.parallel runs branches with bounded concurrency and returns input order', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const gates = Array.from({ length: 4 }, () => {
      let resolve
      const promise = new Promise((done) => {
        resolve = done
      })
      return { promise, resolve }
    })
    const started = []
    let active = 0
    let maxActive = 0
    const flush = () => new Promise((resolve) => setTimeout(resolve, 0))
    const scripts = gates.map((gate, i) => async (branch) => {
      expect(branch.index).toBe(i)
      expect(branch.page).toBe(page)
      expect(branch.task).toBeNull()
      expect(branch.neo).toBe(neo)
      started.push(i)
      active += 1
      maxActive = Math.max(maxActive, active)
      await gate.promise
      active -= 1
      return `value-${i}`
    })
    const pending = neo.parallel(scripts, { concurrency: 2, page })
    expect(started).toEqual([0, 1])
    gates[1].resolve()
    await flush()
    expect(started).toEqual([0, 1, 2])
    expect(maxActive).toBe(2)
    gates[0].resolve()
    gates[2].resolve()
    await flush()
    expect(started).toEqual([0, 1, 2, 3])
    gates[3].resolve()
    const out = await pending
    expect(out).toEqual({
      ok: true,
      total: 4,
      failed: 0,
      results: [0, 1, 2, 3].map((index) => ({
        index,
        ok: true,
        value: `value-${index}`,
        taskId: 'task-1',
        tabId: 11,
      })),
    })
  })

  test('neo.parallel shares the default page with isolate false and creates no tasks', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const out = await neo.parallel(
      ['return page.tabId', async (branch) => branch.page === page],
      { isolate: false },
    )
    expect(out.ok).toBe(true)
    expect(out.results.map((entry) => entry.value)).toEqual([11, true])
    expect(page.log).toEqual([])
  })

  test('neo.parallel isolates a task and tab per branch by default', async () => {
    const tasks = []
    const opened = []
    const pages = []
    let nextTab = 40
    const invoke = async (name, input) => {
      if (name === 'neo.createTask') {
        const id = `task-p${tasks.length + 1}`
        tasks.push(id)
        return { id, pages: [] }
      }
      if (name === 'task.newPage') {
        const tabId = nextTab++
        const page = makePage({ tabId, taskId: input.task, url: 'about:blank' })
        opened.push({ tabId, taskId: input.task })
        pages.push(page)
        return { page, url: 'about:blank' }
      }
      throw new Error(`unexpected invoke ${name}`)
    }
    const { neo } = createNeo({ pages, invoke })
    const out = await neo.parallel([
      async (branch) => {
        const extra = await branch.context.newPage()
        return {
          task: branch.task.id,
          tab: branch.page.tabId,
          pageTask: branch.page.taskId,
          extraTask: extra.taskId,
          contextPages: branch.context.pages().map((page) => page.tabId),
        }
      },
      'return { task: task.id, tab: page.tabId, own: neo.findPage("example")?.tabId ?? null, contextPages: context.pages().map((page) => page.tabId) }',
    ])
    expect(out.ok).toBe(true)
    expect(opened).toEqual([
      { tabId: 40, taskId: 'task-p1' },
      { tabId: 41, taskId: 'task-p2' },
      { tabId: 42, taskId: 'task-p1' },
    ])
    expect(out.results[0]).toEqual({
      index: 0,
      ok: true,
      value: {
        task: 'task-p1',
        tab: 40,
        pageTask: 'task-p1',
        extraTask: 'task-p1',
        contextPages: [40, 42],
      },
      taskId: 'task-p1',
      tabId: 40,
    })
    expect(out.results[1]).toEqual({
      index: 1,
      ok: true,
      value: { task: 'task-p2', tab: 41, own: 41, contextPages: [41] },
      taskId: 'task-p2',
      tabId: 41,
    })
  })

  test('neo.parallel records every branch failure and keeps successful values', async () => {
    const page = makePage()
    const { neo } = createNeo({ page })
    const failure = Object.assign(new Error('boom'), {
      code: 'page_closed',
      owner: 'website',
      delivery: 'done',
      retryable: false,
      operationId: 'op-9',
    })
    const out = await neo.parallel(
      [
        async () => 'first',
        async () => {
          throw failure
        },
        'return page.tabId',
      ],
      { isolate: false, concurrency: 2 },
    )
    expect(out.ok).toBe(false)
    expect(out.total).toBe(3)
    expect(out.failed).toBe(1)
    expect(out.results[0]).toEqual({
      index: 0,
      ok: true,
      value: 'first',
      taskId: 'task-1',
      tabId: 11,
    })
    expect(out.results[1]).toEqual({
      index: 1,
      ok: false,
      error: 'boom',
      code: 'page_closed',
      owner: 'website',
      delivery: 'done',
      retryable: false,
      operationId: 'op-9',
      taskId: 'task-1',
      tabId: 11,
    })
    expect(out.results[2]).toEqual({
      index: 2,
      ok: true,
      value: 11,
      taskId: 'task-1',
      tabId: 11,
    })
  })

  test('neo.parallel rethrows a stopped branch and refuses bad input before side effects', async () => {
    const page = makePage()
    let invokes = 0
    const { neo } = createNeo({
      page,
      invoke: async () => {
        invokes += 1
        throw new Error('unexpected invoke')
      },
    })
    const stopped = Object.assign(new Error('stopped'), {
      name: 'NeoError',
      code: 'stopped',
    })
    await expect(
      neo.parallel(
        [
          async () => {
            throw stopped
          },
          async () => 'later',
        ],
        { isolate: false },
      ),
    ).rejects.toBe(stopped)
    const plain = makePage()
    const shared = createNeo({ page: plain })
    await expect(shared.neo.parallel([])).rejects.toMatchObject({
      code: 'invalid_input',
    })
    await expect(shared.neo.parallel('not-an-array')).rejects.toMatchObject({
      code: 'invalid_input',
    })
    await expect(
      shared.neo.parallel([async () => 1, 42]),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(shared.neo.parallel(['   '])).rejects.toMatchObject({
      code: 'invalid_input',
    })
    await expect(
      shared.neo.parallel(['if (']),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      shared.neo.parallel([async () => 1], { concurrency: 0 }),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      shared.neo.parallel([async () => 1], { isolate: 'yes' }),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    await expect(
      shared.neo.parallel([async () => 1], { page: plain, isolate: true }),
    ).rejects.toMatchObject({ code: 'invalid_input' })
    expect(invokes).toBe(0)
    expect(plain.log).toEqual([])
  })
})
