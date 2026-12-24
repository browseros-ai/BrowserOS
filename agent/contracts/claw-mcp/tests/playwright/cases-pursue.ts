/** A signed test plan and a loopback decisions worker drive the real Pursue loop. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { apiGet, expectError, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { Person } from '../person'
import { decisionsPort, startPursueServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { openRequest } from './cases-help'
import { checkHostChild, openHostPage, runValue } from './sdk-helpers'

function choice(id: string) {
  return {
    type: 'choice',
    choice: id,
    confidence: 1,
    probabilities: { [id]: 1, other: 0 },
  }
}

function record(value: unknown): asserts value is Record<string, unknown> {
  assert(value && typeof value === 'object' && !Array.isArray(value))
}

function decide(body: unknown, fillName: boolean) {
  record(body)
  const { state, questions } = body
  record(state)
  record(state.page)
  record(questions)
  if (questions.worth_acting_on) {
    return { worth_acting_on: { type: 'noul', noul: 1 } }
  }
  if (!fillName && state.page.title === 'Form fixture') {
    return { operation: choice('DONE') }
  }
  const control = fillName ? 'textbox "Name"' : 'link "Form page"'
  record(questions.target)
  record(questions.target.criteria)
  const target = Object.entries(questions.target.criteria).find(
    ([, description]) => {
      record(description)
      return description.control === control
    },
  )
  assert(target, `worker was not offered ${control}`)
  return {
    operation: choice('ACT'),
    act_how: choice(fillName ? 'FILL' : 'CLICK'),
    target: choice(target[0]),
    ...(fillName ? { fill_value: choice('name') } : {}),
  }
}

function decisions(start: 'links' | 'form' = 'links') {
  let fillName = start === 'form'
  // A second tab synchronizes the busy probe with an in-flight decision.
  // The cancellation probe instead waits for the HTTP client to disconnect.
  let asked = Promise.withResolvers<void>()
  let resume = Promise.withResolvers<void>()
  let mode: 'normal' | 'busy' | 'cancel' = 'normal'
  let pending: AbortSignal | undefined
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    idleTimeout: 30,
    async fetch(request) {
      const path = new URL(request.url).pathname
      if (path === '/waiting') {
        await asked.promise
        return new Response('working')
      }
      if (path === '/resume') {
        resume.resolve()
        return new Response('resuming')
      }
      if (path !== '/v1/jev/systemone')
        return new Response(null, { status: 404 })
      const answers = decide(await request.json(), fillName)
      if ('operation' in answers) fillName = false
      if (mode === 'busy') {
        asked.resolve()
        await resume.promise
      } else if (mode === 'cancel') {
        pending = request.signal
        if (!pending.aborted)
          await new Promise<void>((resolve) =>
            request.signal.addEventListener('abort', () => resolve(), {
              once: true,
            }),
          )
      }
      return Response.json({
        model: 'jev-1.13.0',
        answers,
        usage: { input_tokens: 10, output_tokens: 0 },
      })
    },
  })
  assert(server.port)
  return {
    port: server.port,
    busy() {
      asked = Promise.withResolvers<void>()
      resume = Promise.withResolvers<void>()
      mode = 'busy'
      return server.url.origin
    },
    cancel() {
      mode = 'cancel'
    },
    pending: () => pending,
    async [Symbol.asyncDispose]() {
      asked.resolve()
      resume.resolve()
      await server.stop(true)
    },
  }
}

async function runPursueInput(
  ctx: CaseContext,
  start: 'links' | 'form',
  code: string,
) {
  const port = decisionsPort(process.env)
  await using worker = port === undefined ? decisions(start) : undefined
  const workerPort = worker?.port ?? port
  assert(workerPort)
  const server = await startPursueServer(ctx.browser.cdpPort, workerPort)
  try {
    await waitUntil(
      async () => (await apiGet(server, '/system/ready')).ok,
      'Pursue SDK startup',
    )
    const mcp = await McpSession.connect(server.baseUrl, 'pursue-input')
    try {
      await openHostPage(mcp, ctx.fixture(`/${start}.html`))
      return await runValue({ mcp }, code)
    } finally {
      await mcp.close()
    }
  } finally {
    await server.stop()
  }
}

export const pursueInputCases: ContractCase[] = [
  {
    name: 'pursue: fills an uncovered field with the supplied value',
    async run(ctx) {
      const result = await runPursueInput(
        ctx,
        'form',
        `
        const reply = await neo.pursue({ page, goal: 'Fill in Name', values: { name: 'Ada' } })
        return { reply, value: await page.locator('#name').inputValue() }`,
      )
      expect(result).toMatchObject({
        value: 'Ada',
        reply: {
          outcome: 'completed',
          actions: 1,
          story: ['typed "Ada" into Name', 'said the goal was met'],
        },
      })
    },
  },
  {
    name: 'pursue: delivers a pointer click to the chosen link',
    async run(ctx) {
      const result = await runPursueInput(
        ctx,
        'links',
        `
        await page.evaluate(() => {
          const link = document.querySelector('a[href="/form.html"]')
          sessionStorage.pointerEvents = ''
          for (const type of ['pointerdown', 'pointerup', 'click']) {
            link.addEventListener(type, event => {
              if (event.isTrusted && event.pointerType === 'mouse') sessionStorage.pointerEvents += event.type + ' '
            })
          }
        })
        const reply = await neo.pursue({ page, goal: 'Open the form page' })
        return { reply, events: await page.evaluate(() => sessionStorage.pointerEvents.trim()) }`,
      )
      expect(result).toMatchObject({
        events: 'pointerdown pointerup click',
        reply: { outcome: 'completed', actions: 1 },
      })
    },
  },
]

export async function pursue(ctx: CaseContext, example: string) {
  // The timing probes need /waiting, /resume and cancellation on the same worker.
  await using worker = decisions()
  const server = await startPursueServer(ctx.browser.cdpPort, worker.port)
  const sessions: McpSession[] = []
  const connect = async (name: string) => {
    const mcp = await McpSession.connect(server.baseUrl, name)
    sessions.push(mcp)
    return mcp
  }
  try {
    await waitUntil(
      async () => (await apiGet(server, '/system/ready')).ok,
      'Pursue SDK startup',
    )
    const first = await connect('pursue-ledger')
    const second = await connect('pursue-busy')
    const tools = await first.listTools()
    expect(tools.map((tool) => tool.name)).toEqual(['run'])
    expect(tools[0].description).toContain('neo.pursue')
    const tab = await openHostPage(first, ctx.fixture('/links.html'))
    expect(await runValue({ mcp: first }, example)).toMatchObject({
      outcome: 'completed',
      page: tab,
      actions: 1,
      story: ['clicked Form page', 'said the goal was met'],
    })
    expect(await runValue({ mcp: first }, 'return await page.title()')).toBe(
      'Form fixture',
    )

    const other = await openHostPage(second, ctx.fixture('/links.html'))
    const url = worker.busy()
    const id = JSON.stringify(first.sessionId)
    const checked = await runValue(
      { mcp: second },
      `
      const probe = await context.newPage()
      const running = neo.pursue({page, goal: 'Open the form page', values: {name:'private value'},
        destinations: [], maxSteps: 3, session: ${id}, sessionId: ${id}})
      await probe.goto('${url}/waiting')
      let busy
      try { await page.goto('${ctx.fixture('/scroll.html')}') } catch (e) { busy = e.code }
      await probe.goto('${url}/resume')
      const result = await running
      return {busy, result, title: await page.title()}`,
    )
    expect(checked).toMatchObject({
      busy: 'page_busy',
      title: 'Form fixture',
      result: { outcome: 'completed', page: other, actions: 1 },
    })
    for (const mcp of [first, second]) {
      const detail = await checkHostChild(server, mcp, 'pursue', [
        'Open the form page',
        'private value',
      ])
      expect(detail).toMatchObject({
        session: {
          sessionId: mcp.sessionId,
          pursue: { outcome: 'completed', steps: [{ action: 'click' }] },
        },
      })
    }
    const savings = await apiGet(server, '/api/v1/plan/savings')
    assert(savings.ok)
    const payload: unknown = await savings.json()
    record(payload)
    record(payload.totals)
    expect(payload.tasks).toBe(2)
    expect(payload.totals.pagesRead).toBeGreaterThanOrEqual(4)
    expect(payload.totals.tokensSaved).toBeGreaterThan(0)

    for (const resumeAfter of [0, 100, 'cockpit'] as const) {
      const taken = await connect(`pursue-takeover-${resumeAfter}`)
      const links = ctx.fixture(`/links.html?active=${crypto.randomUUID()}`)
      const held = await openHostPage(taken, links)
      const person = await Person.on(ctx, links)
      const gate = worker.busy()
      const bodyFocused = 'document.activeElement === document.body'
      try {
        const pursuing = taken.callTool('run', {
          code: `await page.locator('h1').click(); ${example}`,
          timeout: 30_000,
        })
        try {
          assert(
            (
              await fetch(`${gate}/waiting`, {
                signal: AbortSignal.timeout(10_000),
              })
            ).ok,
          )
          expect(await person.read(bodyFocused)).toBe(true)
          await person.press('Escape', 27)
          if (resumeAfter === 'cockpit') {
            await waitUntil(
              async () => !!(await openRequest(server, taken)),
              'Pursue takeover',
            )
            const blocked = await first.callTool('run', {
              code: `await context.pages().find(p => p.tabId === ${held}).goto('${ctx.fixture('/scroll.html')}')`,
            })
            expect(blocked.structuredContent?.error).toMatchObject({
              code: 'owner_has_control',
              owner: 'host',
            })
          } else if (resumeAfter > 0) {
            await Bun.sleep(resumeAfter)
          }
        } finally {
          await fetch(`${gate}/resume`)
        }
        const outcome = await pursuing
        expect(await person.read(bodyFocused)).toBe(true)
        const detail = await checkHostChild(server, taken, 'pursue', [])
        assert(Array.isArray(detail.dispatches))
        expect(
          detail.dispatches.filter((row) =>
            ['act', 'navigate', 'tabs'].includes(row.toolName),
          ),
        ).toEqual([])
        expect(await person.read('location.href')).toBe(links)
        expect(outcome.structuredContent?.value).toMatchObject({
          outcome: 'cancelled',
          actions: 0,
          said: expect.stringContaining('It took no action'),
          story: [
            expect.stringMatching(
              /^chose to click Form page, but did not because (a person took over the page|could not verify the target after focus)$/,
            ),
          ],
        })
      } finally {
        person.close()
      }
    }

    const stopped = await connect('pursue-stop')
    await openHostPage(stopped, ctx.fixture('/links.html'))
    worker.cancel()
    const running = stopped.callTool('run', { code: example, timeout: 30_000 })
    await waitUntil(() => !!worker.pending(), 'Pursue to contact the worker')
    const stop = await fetch(
      `${server.baseUrl}/api/v1/sessions/${stopped.sessionId}/cancel`,
      {
        method: 'POST',
        signal: AbortSignal.timeout(10_000),
      },
    )
    assert(stop.ok)
    expectError(await running, 'stopped Pursue')
    await waitUntil(
      () => worker.pending()?.aborted === true,
      'Pursue to drop the decision request',
    )
  } finally {
    await Promise.allSettled(sessions.map((session) => session.close()))
    await server.stop()
  }
}
