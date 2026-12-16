/** Drive help through the MCP script and the same HTTP routes the cockpit uses. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { isDeepStrictEqual } from 'node:util'
import { apiGet, expectError, waitUntil } from '../helpers'
import type { McpSession } from '../mcp-client'
import type { ContractServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import {
  checkHostChild,
  checkTrace,
  openHostPage,
  runValue,
} from './sdk-helpers'

export async function openRequest(server: ContractServer, mcp: McpSession) {
  const response = await apiGet(server, '/api/v1/sessions?status=live')
  assert(response.ok)
  const body: unknown = await response.json()
  assert(
    body &&
      typeof body === 'object' &&
      'items' in body &&
      Array.isArray(body.items),
  )
  const request: unknown = body.items.find(
    (item) => item.sessionId === mcp.sessionId,
  )?.live?.helpRequest
  if (!request) return
  assert(
    typeof request === 'object' &&
      'requestId' in request &&
      typeof request.requestId === 'string',
  )
  return { id: request.requestId, request }
}

export async function handBack(mcp: McpSession, note?: string) {
  const response = await fetch(
    `${mcp.baseUrl}/api/v1/sessions/${mcp.sessionId}/help/resolve`,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ note }),
      signal: AbortSignal.timeout(10_000),
    },
  )
  assert(response.ok)
  expect(await response.json()).toEqual({ resolved: true })
}

export async function requestHelp(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('help-live')
  expect((await mcp.listTools())[0].description).toContain('neo.requestHelp')
  const tab = await openHostPage(mcp, ctx.fixture('/form.html'))
  const request = async (note?: string) => {
    const pending = mcp.callTool('run', { code: example })
    await waitUntil(
      async () => !!(await openRequest(ctx.server, mcp)),
      'cockpit request',
    )
    const help = await openRequest(ctx.server, mcp)
    assert(help)
    await handBack(mcp, note)
    return { ...help, reply: await pending }
  }
  const marker = crypto.randomUUID()
  const note = `${marker}\n"quoted" \\ \`throw new Error()\``
  const help = await request(note)
  expect(help.reply).toMatchObject({
    _meta: { 'com.browseros.neo/run': { effects: 'done' } },
  })
  expect(help.request).toMatchObject({
    reason: 'Sign in to continue',
    kind: 'login',
    browserTabId: tab,
  })
  const expected = { requestId: help.id, status: 'resolved', note }
  assert(
    isDeepStrictEqual(help.reply.structuredContent?.value, expected),
    'neo.requestHelp must return the matching note as data',
  )
  assert(help.reply.content[0]?.text?.includes(JSON.stringify(note)))
  await checkHostChild(ctx.server, mcp, 'request_human_help', [
    'Sign in to continue',
    help.id,
    marker,
  ])
  const next = await request()
  expect(next.id).not.toBe(help.id)
  expect(next.reply.structuredContent?.value).toEqual({
    requestId: next.id,
    status: 'resolved',
  })
  await checkTrace(ctx, [marker])
}

// The help request stays open when a run times out. Both scripts name the other
// session, but only their MCP transport can select the request they wait for.
export async function awaitHelp(ctx: CaseContext, example: string) {
  const first = await ctx.openSession('help-first')
  const second = await ctx.openSession('help-second')
  expect((await first.listTools())[0].description).toContain('neo.awaitHelp')
  const interrupted = async (mcp: McpSession, other: McpSession) => {
    const tab = await openHostPage(mcp, ctx.fixture('/form.html'))
    const reply = await mcp.callTool('run', {
      code: `return await neo.requestHelp({
        page, reason: 'private reason', kind: 'approval', details: 'private details',
        resumeHint: 'private hint', session: ${JSON.stringify(other.sessionId)},
        sessionId: ${JSON.stringify(other.sessionId)}})`,
      timeout: 3000,
    })
    expect(expectError(reply)).toContain('run_timeout')
    expect(reply).toMatchObject({
      _meta: { 'com.browseros.neo/run': { effects: 'unknown' } },
    })
    const help = await openRequest(ctx.server, mcp)
    assert(help)
    expect(help.request).toMatchObject({
      reason: 'private reason',
      kind: 'approval',
      details: 'private details',
      resumeHint: 'private hint',
      browserTabId: tab,
    })
    await checkHostChild(ctx.server, mcp, 'request_human_help', [
      'private reason',
      'private details',
      'private hint',
    ])
    return help.id
  }
  const [a, b] = await Promise.all([
    interrupted(first, second),
    interrupted(second, first),
  ])
  expect(a).not.toBe(b)
  const note = crypto.randomUUID()
  const resumed = runValue({ mcp: first }, example)
  await handBack(first, note)
  assert(
    isDeepStrictEqual(await resumed, {
      requestId: a,
      status: 'resolved',
      note,
    }),
    'neo.awaitHelp must return the matching note in a later run',
  )
  expect((await openRequest(ctx.server, second))?.id).toBe(b)
  const otherNote = crypto.randomUUID()
  const secrets = [a, b, note, otherNote]
  await checkHostChild(ctx.server, first, 'await_human_help', secrets)
  await handBack(second, otherNote)
  const byId = `return await neo.awaitHelp(${JSON.stringify(b)})`
  expect(await runValue({ mcp: first }, byId)).toEqual({
    requestId: b,
    status: 'timed_out',
  })
  assert(
    isDeepStrictEqual(await runValue({ mcp: second }, byId), {
      requestId: b,
      status: 'resolved',
      note: otherNote,
    }),
    'only the owning session can consume the note by requestId',
  )
  await checkHostChild(ctx.server, second, 'await_human_help', secrets)
  await checkTrace(ctx, [note, otherNote])
}

async function setHelp(mcp: McpSession, enabled: boolean) {
  assert(mcp.sessionId)
  const stream = await fetch(`${mcp.baseUrl}/mcp`, {
    headers: { accept: 'text/event-stream', 'mcp-session-id': mcp.sessionId },
    signal: AbortSignal.timeout(10_000),
  })
  assert(stream.ok && stream.body)
  const reader = stream.body.getReader()
  try {
    const response = await fetch(`${mcp.baseUrl}/api/v1/settings/agent`, {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ humanHelpEnabled: enabled }),
      signal: AbortSignal.timeout(10_000),
    })
    assert(response.ok)
    const decoder = new TextDecoder()
    let events = ''
    while (!events.includes('notifications/tools/list_changed')) {
      const { done, value } = await reader.read()
      assert(
        !done,
        'help gate changed without a tools/list_changed notification',
      )
      events += decoder.decode(value, { stream: true })
    }
  } finally {
    await reader.cancel()
  }
}

export const helpCases: ContractCase[] = [
  {
    name: 'help: selecting a different task cannot authorize host calls on its page',
    async run(ctx) {
      const owner = await ctx.openSession('help-owner')
      const other = await ctx.openSession('help-other')
      const tab = await openHostPage(owner, ctx.fixture('/links.html'))
      await openHostPage(other, ctx.fixture('/form.html'))
      const task = await runValue(
        { mcp: other },
        `const foreign = context.pages().find(p => p.tabId === ${tab})
        return (await neo.task(foreign.taskId)).id`,
      )
      assert(typeof task === 'string')
      const attempts = await runValue(
        { mcp: other },
        `const foreign = context.pages().find(p => p.tabId === ${tab})
        const check = async f => {
          try { await f(); return 'accepted' } catch (e) { return e.code }
        }
        return [
          await check(() => neo.requestHelp({ page: foreign, reason: 'foreign' })),
          await check(() => neo.pursue({ page: foreign, goal: 'foreign' })),
          await check(() => neo.requestHelp({ page: ${tab}, reason: 'numeric id' })),
        ]`,
      )
      expect(attempts).toEqual([
        'page_not_in_task',
        'page_not_in_task',
        'invalid_input',
      ])
      expect(await openRequest(ctx.server, owner)).toBeUndefined()
      expect(await openRequest(ctx.server, other)).toBeUndefined()
    },
  },
  {
    name: 'help: an existing agent sees help disappear and catches both refusals inside run',
    async run(ctx) {
      const mcp = await ctx.openSession('help-switch')
      const tab = await openHostPage(mcp, ctx.fixture('/links.html'))
      const names = ['neo.requestHelp', 'neo.awaitHelp']
      const checkDescription = async (enabled: boolean) => {
        const tools = await mcp.listTools()
        expect(tools.map((tool) => tool.name)).toEqual(['run'])
        for (const name of names)
          expect(tools[0].description?.includes(name)).toBe(enabled)
      }
      await checkDescription(true)
      try {
        await setHelp(mcp, false)
        await checkDescription(false)
        const unsent = { owner: 'host', delivery: 'not_sent', retryable: true }
        const refusal = {
          ...unsent,
          message:
            'Human help is turned off in BrowserOS neo settings. Do not wait for a human here: stop and tell the user in your chat what you need.',
        }
        expect(
          await runValue(
            { mcp },
            `
          const attempt = async f => {
            try { return await f() }
            catch ({ owner, message, delivery, retryable }) {
              return { owner, message, delivery, retryable }
            }
          }
          return [
            await attempt(() => neo.requestHelp({ page, reason: 'no one' })),
            await attempt(() => neo.awaitHelp()),
            await attempt(() => neo.pursue({ page, goal: 'Open the form page' })),
            await attempt(() => neo.runSkill({ name: 'disabled-skill' })),
          ]`,
          ),
        ).toEqual([
          refusal,
          refusal,
          {
            ...unsent,
            message: expect.stringContaining(
              'fast browsing is not on this plan',
            ),
          },
          {
            ...unsent,
            message: expect.stringContaining('Ultrafast skills are off'),
          },
        ])
        expect(await openRequest(ctx.server, mcp)).toBeUndefined()
      } finally {
        await setHelp(mcp, true)
      }
      await checkDescription(true)
      expect(
        await runValue(
          { mcp },
          `const attempt = async f => {
             try { return await f() }
             catch (e) { return [e.delivery, e.retryable] }
           }
           return [
             await attempt(() => neo.requestHelp({ page, reason: ' ' })),
             await attempt(() => neo.markSkillRun({ name: 'never-saved' })),
             await attempt(() => neo.saveSkill({ name: 'missing-description' })),
             await attempt(() => neo.saveSkill({ name: '/', description: 'Invalid name' })),
           ]`,
        ),
      ).toEqual(Array(4).fill(['not_sent', true]))
      expect(await openRequest(ctx.server, mcp)).toBeUndefined()
      expect(await runValue({ mcp }, 'return page.tabId')).toBe(tab)
    },
  },
]
