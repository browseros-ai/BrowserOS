/** Follow one saved skill across the desktop switch, including the agent's
 * explicit rewrite. Only the loopback library can tell us what was saved. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { apiGet, expectError, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { Person } from '../person'
import type { CaseContext, ContractCase } from './cases'
import { waitForTakeover } from './cases-overlay'
import { skillServer } from './cases-skills'
import { selectTab } from './native-tabs'
import { checkHostChild, runValue } from './sdk-helpers'

const name = 'save-book'
const prose = {
  name,
  description: 'Save a book to the reading list',
  steps: [
    'Search for the requested title.',
    'Open the result and find Save.',
    'Click Save.',
    'Check the saved title.',
  ],
}
const spec = {
  name,
  inputs: { query: 'string' },
  output: { saved: 'string' },
  examples: [{ query: 'Emma' }, { query: 'Beloved' }, { query: 'Hamlet' }],
  effects: 'write',
}

function library() {
  const opened: string[] = []
  const saved: string[] = []
  const release = Promise.withResolvers<void>()
  const handBack = Promise.withResolvers<void>()
  let paused:
    | {
        title: string
        searching: boolean
        link: PromiseWithResolvers<void>
      }
    | undefined
  const showLink = () => {
    paused?.link.resolve()
    paused = undefined
  }
  let button = 'Save'
  const html = (body: string) =>
    new Response(body, {
      headers: { 'content-type': 'text/html', 'cache-control': 'no-store' },
    })
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    idleTimeout: 30,
    async fetch(request) {
      const { pathname, searchParams } = new URL(request.url)
      if (pathname === '/') {
        return html(`<input aria-label="Search"><a></a>
          <script>
            const result = document.querySelector('a')
            document.querySelector('input').oninput = function () {
              result.textContent = this.value
              result.href = '/book?title=' + encodeURIComponent(this.value)
              if (this.value === ${JSON.stringify(paused?.title ?? null)}) {
                result.hidden = true
                fetch('/search').then(() => { result.hidden = false })
              }
            }
          </script>`)
      }
      if (pathname === '/search' && paused) {
        paused.searching = true
        await paused.link.promise
        return new Response(null)
      }
      if (pathname === '/wait') {
        await handBack.promise
        return new Response(null)
      }
      if (pathname === '/saved') {
        const lines = saved.map(
          (book, i) => `<li>${Bun.escapeHTML(book)} #${i + 1}</li>`,
        )
        return html(`<h1>Reading list</h1><ul>${lines.join('')}</ul>`)
      }
      const title = searchParams.get('title')
      if (pathname !== '/book' || !title)
        return new Response(null, { status: 404 })
      if (request.method === 'POST') {
        saved.push(title)
        return html(`<output>${Bun.escapeHTML(title)}</output>`)
      }
      opened.push(title)
      if (title === 'Solaris') await release.promise
      if (title === 'Orlando')
        return html(`<form method="post"><button>Save</button></form>
          <script>fetch('/wait').then(() => document.body.append(document.createElement('h1')))</script>`)
      return html(`<form method="post"><h1>${Bun.escapeHTML(title)}</h1>
        <button ${title === 'Middlemarch' ? 'disabled' : ''}>${button}</button>
        ${button === 'Bookmark' ? '<button type="button">Delete</button>' : ''}</form>`)
    },
  })
  return {
    origin: server.url.origin,
    opened,
    saved,
    release: release.resolve,
    handBack: handBack.resolve,
    pauseSearch(title: string) {
      paused = { title, searching: false, link: Promise.withResolvers<void>() }
    },
    searching: () => paused?.searching === true,
    showLink,
    renameButton() {
      button = 'Bookmark'
    },
    async [Symbol.asyncDispose]() {
      release.resolve()
      handBack.resolve()
      showLink()
      await server.stop(true)
    },
  }
}

export function approve(reply: unknown) {
  assert(reply && typeof reply === 'object' && 'consent' in reply)
  const { consent } = reply
  assert(consent && typeof consent === 'object' && 'token' in consent)
  return { token: consent.token, allow: true, answer: 'Without you' }
}

async function saveCatalogFlow(mcp: McpSession, origin: string) {
  expectOk(await mcp.callTool('save_skill', prose))
  const verified = await mcp.callTool('save_skill', {
    ...spec,
    flow: [
      {
        step: 1,
        fn: `async ({ browser, state, inputs }) => {
          state.page = await browser.open('${origin}/book?title=' + encodeURIComponent(inputs.query))
        }`,
      },
      {
        step: 2,
        fn: `async ({ state, handBack }) => {
          const ready = await state.page.waitForSelector('button')
          if (!ready.matched) handBack('not_found')
          const snapshot = await state.page.snapshot()
          state.ref = snapshot.text.match(/button "Save" \\[ref=(e\\d+)\\]/)[1]
        }`,
      },
      {
        step: 3,
        commit: true,
        fn: 'async ({ state }) => { await state.page.click(state.ref) }',
      },
      {
        step: 4,
        fn: `async ({ state, inputs, handBack }) => {
          const done = await state.page.waitForSelector('output')
          if (!done.matched) handBack('wait_timeout')
          return { saved: inputs.query }
        }`,
      },
    ],
  })
  expectOk(verified)
  expectOk(
    await mcp.callTool('save_skill', {
      name,
      consent: approve(verified.structuredContent),
    }),
  )
}

async function save(mcp: McpSession, args: object) {
  const value = await runValue(
    { mcp },
    `return await neo.saveSkill(${JSON.stringify({ name, ...args })})`,
  )
  assert(typeof value === 'string')
  expect(
    value.match(/\b(?:save_skill|run_skill|mark_skill_run)\b/)?.[0],
  ).toBeUndefined()
  return value
}

function expectGuidance(text: string) {
  for (const method of ['neo.saveSkill', 'neo.runSkill', 'neo.markSkillRun']) {
    assert(text.includes(method), `guidance omitted ${method}`)
  }
}

async function rewrite(
  mcp: McpSession,
  books: ReturnType<typeof library>,
  example: string,
) {
  const mark = `return await neo.markSkillRun({ name: '${name}' })`
  expect(await runValue({ mcp }, mark)).toContain('neo.saveSkill')
  const search = `await page.goto('${books.origin}')
    await page.getByRole('textbox').fill(inputs.query)`
  const open = "await page.getByRole('link').click()"
  const click = "await page.getByRole('button', { name: 'Save' }).click()"
  const confirm = "return { saved: await page.locator('output').innerText() }"
  // Typing can suppress journaling. The separate, safe script must reach the brief.
  expect(
    await runValue(
      { mcp },
      `const inputs = { query: 'Emma' }\n${search}\nreturn await page.getByRole('link').innerText()`,
    ),
  ).toBe('Emma')
  expectOk(await mcp.callTool('run', { code: open }))
  expect(await runValue({ mcp }, `${click}\n${confirm}`)).toEqual({
    saved: 'Emma',
  })
  expect(books.saved).toEqual(['Emma'])
  const brief = await save(mcp, prose)
  expectGuidance(brief)
  expect(JSON.parse(brief.slice(brief.indexOf('\n{')))).toMatchObject({
    journal: 'ok',
    template: expect.stringMatching(/page, context, neo/),
    runs: expect.arrayContaining([expect.objectContaining({ code: open })]),
  })

  books.opened.length = 0
  const verified = await save(mcp, {
    ...spec,
    flow: [
      { step: 1, fn: `async ({ page, inputs }) => { ${search} }` },
      {
        step: 2,
        fn: `async ({ page, handBack }) => {
          ${open}
          await page.locator('h1').waitFor()
          if (!await page.getByRole('button', { name: 'Save' }).isVisible()) handBack('not_found')
        }`,
      },
      {
        step: 3,
        commit: true,
        fn: `async ({ page, inputs, handBack, commit }) => {
          if (await page.locator('button:disabled').count()) handBack('unavailable')
          await commit(page.getByRole('button', {name:'Save'}), {identifiedBy:[inputs.query]})
          return {saved: inputs.query}
        }`,
      },
      {
        step: 4,
        confirm: true,
        fn: `async ({ context, inputs }) => {
          const list = await context.newPage()
          try {
            await list.goto('${books.origin}/saved')
            await list.getByRole('heading', { name: 'Reading list' }).waitFor()
            const lines = await list.locator('li').allInnerTexts()
            return lines.filter(line => line.startsWith(inputs.query + ' #'))
          } finally { await list.close() }
        }`,
      },
    ],
  })
  assert(verified.includes('verified'), 'Playwright flow did not verify')
  expectGuidance(verified)
  expect(books.opened).toEqual(['Emma', 'Beloved', 'Hamlet'])
  expect(books.saved).toEqual(['Emma'])
  const refusal = await runValue({ mcp }, example)
  expect(refusal).toMatchObject({ status: 'refused', reason: 'needs_consent' })
  expect(await save(mcp, { consent: approve(refusal) })).toContain(
    'without_agent',
  )
  expect(
    await runValue({ mcp }, `return await neo.runSkill({ name: '${name}' })`),
  ).toMatchObject({ status: 'refused', reason: 'inputs_invalid' })
  expect(books.saved).toEqual(['Emma'])
}

async function verifyRead(mcp: McpSession, origin: string) {
  const name = 'read-book'
  const inputs = { ...spec, name, output: { title: 'string' } }
  await save(mcp, {
    name,
    description: 'Read a book title',
    steps: ['Read the title on this page.', 'Return the title.'],
  })
  const forged = await save(mcp, {
    ...inputs,
    flow: [
      {
        step: 1,
        commit: true,
        fn: "async () => { throw { code: 'read_only_run', delivery: 'not_sent' } }",
      },
      { step: 2, confirm: true, fn: 'async () => []' },
    ],
  })
  assert(forged.includes('failing') && forged.includes('commit('))
  const read = await save(mcp, {
    ...inputs,
    effects: 'read',
    flow: [
      {
        step: 1,
        fn: `async ({ page, context, neo, inputs, state }) => {
        if (typeof neo.task !== 'function' || neo.runSkill || !context.pages().length)
          throw new Error('unexpected flow surface')
        const title = await page.locator('h1').innerText()
        state.title = inputs.query + ': ' + title
      }`,
      },
      { step: 2, fn: 'async ({ state }) => ({ title: state.title })' },
    ],
  })
  assert(read.includes('verified'))
  const current = await runValue(
    { mcp },
    "return await page.locator('h1').innerText()",
  )
  expect(
    await runValue(
      { mcp },
      `return await neo.runSkill({ name: '${name}', inputs: {query: 'Book'} })`,
    ),
  ).toMatchObject({ status: 'done', output: { title: `Book: ${current}` } })
  expect(
    await runValue(
      { mcp },
      `const task = await neo.createTask('Read another title')
       const book = await task.newPage()
       await book.goto('${origin}/book?title=Rebecca')
       return await neo.runSkill({ name: '${name}', inputs: { query: 'Task' } })`,
    ),
  ).toMatchObject({ status: 'done', output: { title: 'Task: Rebecca' } })
}

export const savedProseRollback: ContractCase = {
  name: 'skills: rollback between saving Playwright steps and replacing an old flow',
  async run(ctx) {
    await using books = library()
    const root = await mkdtemp(join(ctx.scratchDir, 'pending-flow-'))
    const visit = skillServer(ctx, root, true)
    const dir = join(root, 'skills', `neo-${name}`)
    const skill = () => readFile(join(dir, 'SKILL.md'), 'utf8')
    const path = join(dir, 'flow.md')
    const mark = `return await neo.markSkillRun({ name: '${name}' })`
    await visit('catalog', (mcp) => saveCatalogFlow(mcp, books.origin))
    const old = (await readFile(path, 'utf8')).replace(/^dialect: .*\n/m, '')
    await writeFile(path, old)
    await visit('playwright', async (mcp) => {
      expect(await runValue({ mcp }, mark)).toContain('neo.saveSkill')
      expectGuidance(
        await save(mcp, {
          ...prose,
          steps: [
            'Search with page.goto(url).',
            "Save with page.getByRole('button').click().",
          ],
        }),
      )
    })
    const saved = await skill()
    expect(saved).toContain('browseros-run: playwright')
    expect(saved).toContain('neo.markSkillRun')
    expect(saved).toContain('neo.saveSkill')
    expect(saved).not.toMatch(
      /\b(run_skill|mark_skill_run|save_skill)\b|Make it fast again/,
    )
    await visit('catalog', async (_mcp, server) => {
      const response = await apiGet(server, `/api/v1/skills/neo-${name}/flow`)
      expect(response.ok).toBe(true)
    })
    const rollback = await skill()
    expect(rollback).toContain('browseros-run: playwright')
    expect(rollback).toContain('mark_skill_run')
    expect(rollback).toContain('save_skill')
    expect(rollback).not.toMatch(/neo\.(markSkillRun|saveSkill|runSkill)/)
    await visit('playwright', async (mcp) => {
      expect(await skill()).toBe(saved)
      expect(await runValue({ mcp }, mark)).toBe(
        `recording this run of /neo-${name}`,
      )
    })
    expect(await readFile(path, 'utf8')).toBe(old)
  },
}

async function tabIds(mcp: McpSession): Promise<number[]> {
  const ids = await runValue(
    { mcp },
    'return context.pages().map(p => p.tabId).sort()',
  )
  assert(Array.isArray(ids) && ids.length && ids.every(Number.isInteger))
  return ids
}

async function waitForTabs(mcp: McpSession, expected: number[]) {
  await waitUntil(async () => {
    const current = await tabIds(mcp)
    return (
      current.length === expected.length &&
      current.every((id, i) => id === expected[i])
    )
  }, 'only the original tabs to remain after replay')
}

function runUntilTakeover(query: string) {
  return `try { return await neo.runSkill({ name: '${name}', inputs: { query: ${JSON.stringify(query)} } }) }
    catch (error) {
      return { control: error.message.includes('control'), delivery: error.delivery, retryable: error.retryable }
    }`
}

async function takeOverFlow(
  ctx: CaseContext,
  books: ReturnType<typeof library>,
  phase: 'live' | 'triage',
) {
  const { mcp } = ctx
  const live = await runValue(ctx, 'return page.tabId')
  assert(typeof live === 'number')
  await selectTab(ctx, live)
  const before = await tabIds(mcp)
  const query = phase === 'live' ? 'Persuasion' : 'Middlemarch'
  books.pauseSearch(phase === 'live' ? query : 'Emma')
  const pending = runValue(ctx, runUntilTakeover(query))
  // The nested click waits for the library to expose the result link.
  await waitUntil(books.searching, `${phase} to start searching`)
  const opened = [...books.opened]
  const person = await Person.on(ctx, `${books.origin}/`)
  let response: Response
  try {
    const during = await tabIds(mcp)
    const added = during.filter((id) => !before.includes(id))
    expect(added).toHaveLength(phase === 'triage' ? 1 : 0)
    const tab = phase === 'triage' ? added[0] : live
    await selectTab(ctx, tab)
    await person.press('Escape', 27)
    await waitForTakeover(ctx, mcp, tab)
    expect(await pending).toEqual({
      control: true,
      delivery: 'unknown',
      retryable: false,
    })
    books.showLink()
    await waitUntil(
      () => person.read<boolean>("!document.querySelector('a').hidden"),
      'the result link to appear under takeover',
    )
    const refused = await mcp.callTool('run', {
      code: `await context.pages().find(p => p.tabId === ${tab}).locator('a').click()`,
    })
    expect(refused.structuredContent?.error).toMatchObject({
      owner: 'host',
      code: 'owner_has_control',
      delivery: 'not_sent',
    })
    expect(await tabIds(mcp)).toEqual(during)
    expect(books.opened).toEqual(opened)
    expect(books.saved).toEqual(['Dune'])
  } finally {
    person.close()
    books.showLink()
    response = await fetch(
      `${mcp.baseUrl}/api/v1/sessions/${mcp.sessionId}/help/resolve`,
      { method: 'POST' },
    )
  }
  expect(await response.json()).toMatchObject({ resolved: true })
  await waitForTabs(mcp, before)
  expect(await runValue(ctx, 'return page.tabId')).toBe(live)
  if (phase === 'triage') {
    expect(
      await runValue(ctx, "return await page.locator('h1').innerText()"),
    ).toBe(query)
  }
  expect(books.opened).toEqual(opened)
}

const custom = '\n## Personal instructions\nPrefer the library edition.\n'

const metadata = 'metadata:\n  owner: library-team'
const personal = '- Prefer hardcover.\n### My library\n- Use the local branch.'

function expectPersonalEdits(body: string) {
  for (const part of [custom, metadata, personal]) {
    expect(body.split(part)).toHaveLength(2)
  }
}

export async function runSkill(ctx: CaseContext, example: string) {
  await using books = library()
  const root = await mkdtemp(join(ctx.scratchDir, 'ultrafast-'))
  const visit = skillServer(ctx, root, true)
  const dir = join(root, 'skills', `neo-${name}`)
  const skill = () => readFile(join(dir, 'SKILL.md'), 'utf8')
  const flow = () => readFile(join(dir, 'flow.md'), 'utf8')
  const args = { name, inputs: { query: 'Dune' } }
  const done = { status: 'done', output: { saved: 'Dune' } }
  await visit('catalog', (mcp) => saveCatalogFlow(mcp, books.origin))
  // Earlier releases wrote the same flow without a dialect field.
  const old = (await flow()).replace(/^dialect: .*\n/m, '')
  await writeFile(join(dir, 'flow.md'), old)
  const annotated =
    (await skill())
      .replace(/^<!--.*-->\n/gm, '')
      .replace(/^---\n/, `---\n${metadata}\n`)
      .replace(/^(- refused, .*?)$/m, `$1\n${personal}`) + custom
  expectPersonalEdits(annotated)
  await writeFile(join(dir, 'SKILL.md'), annotated)
  await visit('catalog', async (mcp) => {
    const result = await mcp.callTool('run_skill', args)
    expectOk(result)
    expect(result.structuredContent).toMatchObject(done)
    expect(books.saved).toEqual(['Dune'])
  })
  books.saved.length = 0
  books.opened.length = 0
  await visit('playwright', async (mcp) => {
    // /system/ready covers the SDK and browser. The plan gate refreshes
    // flow instructions in the background on each surface switch.
    await waitUntil(
      async () => (await skill()).includes('## Make it fast again'),
      'the Playwright rewrite instructions',
    )
    const guide = await skill()
    expectPersonalEdits(guide)
    expect(guide).toContain('## Make it fast again')
    expect(guide).toContain('neo.saveSkill')
    expect(guide).not.toContain('browseros-run: playwright')
    expect(
      await runValue(
        { mcp },
        "return await neo.runSkill({ name: 'missing-book' })",
      ),
    ).toMatchObject({ status: 'refused', reason: 'no_flow' })
    expect(await runValue({ mcp }, example)).toMatchObject({
      status: 'refused',
      reason: 'dialect_mismatch',
      next: expect.stringContaining('neo.saveSkill'),
    })
    expect(books.opened).toEqual([])
    expect(await flow()).toBe(old)
    await rewrite(mcp, books, example)
    expect(await runValue({ mcp }, example)).toMatchObject({
      ...done,
      confirmedBy: ['Dune #2'],
      effects: { committed: true },
    })
    expect(books.saved).toEqual(['Emma', 'Dune'])
  })
  const current = await flow()
  expect(current).toContain('dialect: "playwright"')
  const guide = await skill()
  expect(guide).toContain('browseros-run: playwright')
  expectPersonalEdits(guide)
  expect(guide).toContain('## Run it fast')
  expectGuidance(guide)
  books.saved.length = 0
  books.opened.length = 0

  await visit('catalog', async (mcp) => {
    const result = await mcp.callTool('run_skill', args)
    expectOk(result)
    expect(result.structuredContent).toMatchObject({
      status: 'refused',
      reason: 'dialect_mismatch',
    })
    expect(result.structuredContent?.next).not.toContain('save_skill')
    await waitUntil(
      async () => !(await skill()).includes('## Run it fast'),
      'the catalog to remove Playwright flow instructions',
    )
    const rollback = await skill()
    expect(rollback).toContain('browseros-run: playwright')
    expectPersonalEdits(rollback)
    expect(rollback).not.toMatch(/Run it fast|Make it fast again|neo\.runSkill/)
    expect(await flow()).toBe(current)
    expect(books.opened).toEqual([])
    expect(books.saved).toEqual([])
  })
  await visit('playwright', async (mcp, server) => {
    await waitUntil(
      async () => (await skill()).includes('## Run it fast'),
      'the restored Playwright flow instructions',
    )
    expect(await skill()).toBe(guide)
    // Suspend only the inner flow's result page. Release it after Stop so a
    // detached flow continuing in the background would save Solaris.
    const caller = await McpSession.connect(server.baseUrl, 'cancel-flow')
    try {
      const pending = caller.callTool('run', {
        code: `return await neo.runSkill({ name: '${name}', inputs: { query: 'Solaris' } })`,
      })
      await waitUntil(() => books.opened.includes('Solaris'), 'nested flow')
      const stop = await fetch(
        `${server.baseUrl}/api/v1/sessions/${caller.sessionId}/cancel`,
        {
          method: 'POST',
        },
      )
      assert(stop.ok)
      expect(await stop.json()).toMatchObject({ status: 'cancelled' })
      books.release()
      expectError(await pending)
    } finally {
      books.release()
      await caller.close()
    }

    expect(await runValue({ mcp }, example)).toMatchObject(done)
    expect(books.saved).toEqual(['Dune'])
    await checkHostChild(server, mcp, 'run_skill', ['Dune', name], 'ok')
    const savings = await apiGet(server, '/api/v1/plan/savings')
    assert(savings.ok)
    const payload: unknown = await savings.json()
    assert(
      payload &&
        typeof payload === 'object' &&
        'latest' in payload &&
        Array.isArray(payload.latest),
    )
    const replay = payload.latest.find(
      (task) => task.sessionId === mcp.sessionId,
    )?.ultrafast
    expect(replay?.durationMs).toEqual(expect.any(Number))
    expect(replay?.pagesRead).toBeGreaterThan(0)
    expect(replay?.tokensSaved).toBeGreaterThan(0)

    const held = runValue({ mcp }, runUntilTakeover('Orlando'))
    await waitUntil(
      () => books.opened.includes('Orlando'),
      'flow before takeover',
    )
    const help = runValue(
      { mcp },
      "return await neo.requestHelp({ page, reason: 'Check this book' })",
    )
    try {
      const interrupted = await held
      const refused = await runValue({ mcp }, runUntilTakeover('Emma'))
      // A flow already dispatched may have written. A second call while the
      // person owns the page must stop before even opening another book.
      expect(interrupted).toEqual({
        control: true,
        delivery: 'unknown',
        retryable: false,
      })
      expect(refused).toEqual({
        control: true,
        delivery: 'not_sent',
        retryable: true,
      })
      expect(books.opened.at(-1)).toBe('Orlando')
    } finally {
      books.handBack()
      const response = await fetch(
        `${server.baseUrl}/api/v1/sessions/${mcp.sessionId}/help/resolve`,
        {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: '{}',
        },
      )
      assert(response.ok)
      expect(await help).toMatchObject({ status: 'resolved' })
    }

    await takeOverFlow({ ...ctx, mcp, server }, books, 'live')
    const before = await tabIds(mcp)
    // Only this title is unavailable. Replay of the original reaches commit.
    expect(
      await runValue(
        { mcp },
        `return await neo.runSkill({ name: '${name}', inputs: { query: 'Middlemarch' } })`,
      ),
    ).toMatchObject({
      status: 'needs_agent',
      cause: 'input_only',
      failed: { step: 3 },
    })
    expect(books.opened.slice(-2)).toEqual(['Middlemarch', 'Emma'])
    expect(books.saved).toEqual(['Dune'])
    await waitForTabs(mcp, before)
    await takeOverFlow({ ...ctx, mcp, server }, books, 'triage')

    books.renameButton()
    expect(await runValue({ mcp }, example)).toMatchObject({
      status: 'needs_agent',
      cause: 'site_changed',
      failed: { step: 2 },
      effects: { committed: false },
      page: { owned: true },
      repair: expect.stringContaining('neo.saveSkill'),
    })
    // Triage replays the original input, leaving the live result for the agent.
    expect(books.opened.slice(-2)).toEqual(['Dune', 'Emma'])
    await waitForTabs(mcp, before)
    expect(
      await runValue({ mcp }, "return await page.locator('h1').innerText()"),
    ).toBe('Dune')
    const detail = await apiGet(server, `/api/v1/skills/neo-${name}`)
    assert(detail.ok)
    expect(await detail.json()).toMatchObject({
      skill: { ultrafast: { status: 'degraded' } },
    })
    for (let attempt = 2; attempt <= 3; attempt++) {
      expect(await runValue({ mcp }, example)).toMatchObject({
        status: 'needs_agent',
        cause: 'site_changed',
      })
    }
    expect(await runValue({ mcp }, example)).toMatchObject({
      status: 'refused',
      reason: 'flow_broken',
    })
    const repaired = await save(mcp, {
      patch: [
        {
          step: 2,
          fn: `async ({ page }) => {
            await page.getByRole('link').click()
            await page.getByRole('button', { name: 'Bookmark' }).waitFor()
          }`,
        },
        {
          step: 3,
          fn: "async ({ page, commit, inputs }) => commit(page.getByRole('button', { name: 'Bookmark' }), { identifiedBy: [inputs.query] })",
        },
      ],
    })
    assert(repaired.includes('repaired and verified'))
    expectPersonalEdits(await skill())
    expect(await save(mcp, { consent: { allow: false } })).toContain(
      'with_agent',
    )
    expect(await runValue({ mcp }, example)).toMatchObject({
      status: 'refused',
      reason: 'with_agent',
    })
    // Even a control with a verified target can require the agent.
    const restricted = await save(mcp, {
      patch: [
        {
          step: 3,
          fn: "async ({ page, commit, inputs }) => commit(page.getByRole('button', { name: 'Delete' }), { identifiedBy: [inputs.query] })",
        },
      ],
    })
    assert(restricted.includes('always run with you'))
    expect(await runValue({ mcp }, example)).toMatchObject({
      status: 'refused',
      reason: 'always_with_agent',
    })
    await verifyRead(mcp, books.origin)
    expect(books.saved).toEqual(['Dune'])
  })
}
