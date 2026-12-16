/** Follow one saved skill across the desktop switch, including the agent's
 * explicit rewrite. Only the loopback library can tell us what was saved. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { apiGet, expectError, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import type { CaseContext } from './cases'
import { skillServer } from './cases-skills'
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
            }
          </script>`)
      }
      if (pathname === '/wait') {
        await handBack.promise
        return new Response(null)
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
      return html(`<h1>${Bun.escapeHTML(title)}</h1>
        <form method="post"><button>${button}</button></form>`)
    },
  })
  return {
    origin: server.url.origin,
    opened,
    saved,
    release: release.resolve,
    handBack: handBack.resolve,
    renameButton() {
      button = 'Bookmark'
    },
    async [Symbol.asyncDispose]() {
      release.resolve()
      handBack.resolve()
      await server.stop(true)
    },
  }
}

function approve(reply: unknown) {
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
      { step: 3, commit: true, fn: `async ({ page }) => { ${click} }` },
      { step: 4, fn: `async ({ page }) => { ${confirm} }` },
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
    steps: ['Read the title on this page.'],
  })
  const forged = await save(mcp, {
    ...inputs,
    flow: [
      {
        step: 1,
        commit: true,
        fn: "async () => { throw { code: 'read_only_run', delivery: 'not_sent' } }",
      },
    ],
  })
  assert(forged.includes('no write was refused'))
  const read = await save(mcp, {
    ...inputs,
    effects: 'read',
    flow: [
      {
        step: 1,
        fn: `async ({ page, context, neo, inputs }) => {
        if (typeof neo.task !== 'function' || neo.runSkill || !context.pages().length)
          throw new Error('unexpected flow surface')
        const title = await page.locator('h1').innerText()
        return { title: inputs.query + ': ' + title }
      }`,
      },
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
    expect(await runValue({ mcp }, example)).toMatchObject(done)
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
    const rollback = await skill()
    expect(rollback).toContain('browseros-run: playwright')
    expectPersonalEdits(rollback)
    expect(rollback).not.toMatch(/Run it fast|Make it fast again|neo\.runSkill/)
    expect(await flow()).toBe(current)
    expect(books.opened).toEqual([])
    expect(books.saved).toEqual([])
  })
  await visit('playwright', async (mcp, server) => {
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
    expect(await savings.json()).toMatchObject({
      latest: expect.arrayContaining([
        expect.objectContaining({
          sessionId: mcp.sessionId,
          ultrafast: expect.objectContaining({
            durationMs: expect.any(Number),
          }),
        }),
      ]),
    })

    const held = runValue(
      { mcp },
      `try { return await neo.runSkill({ name: '${name}', inputs: { query: 'Orlando' } }) }
       catch (error) { return error.message.includes('control') }`,
    )
    await waitUntil(
      () => books.opened.includes('Orlando'),
      'flow before takeover',
    )
    const help = runValue(
      { mcp },
      "return await neo.requestHelp({ page, reason: 'Check this book' })",
    )
    try {
      expect(await held).toBe(true)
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
    } finally {
      books.handBack()
    }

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
          fn: "async ({ page }) => { await page.getByRole('button', { name: 'Bookmark' }).click() }",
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
    // This fixture has no Delete button. A refused click cannot prove it exists.
    const restricted = await save(mcp, {
      patch: [
        {
          step: 3,
          fn: "async ({ page }) => { await page.getByRole('button', { name: 'Delete' }).click() }",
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
