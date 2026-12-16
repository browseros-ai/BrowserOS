/** Drive help through the MCP script and the same HTTP routes the cockpit uses. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { apiGet, expectError, waitUntil } from '../helpers'
import type { McpSession } from '../mcp-client'
import type { ContractServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { checkHostChild, openHostPage, runValue } from './sdk-helpers'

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

async function handBack(mcp: McpSession) {
  const response = await fetch(
    `${mcp.baseUrl}/api/v1/sessions/${mcp.sessionId}/help/resolve`,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ note: 'private handback note' }),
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
  const pending = mcp.callTool('run', { code: example })
  await waitUntil(
    async () => !!(await openRequest(ctx.server, mcp)),
    'cockpit request',
  )
  const help = await openRequest(ctx.server, mcp)
  assert(help)
  expect(help.request).toMatchObject({
    reason: 'Sign in to continue',
    kind: 'login',
    browserTabId: tab,
  })
  await handBack(mcp)
  expect(await pending).toMatchObject({
    structuredContent: { value: { requestId: help.id, status: 'resolved' } },
  })
  await checkHostChild(ctx.server, mcp, 'request_human_help', [
    'Sign in to continue',
    help.id,
    'private handback note',
  ])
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
  const resumed = runValue({ mcp: first }, example)
  await handBack(first)
  expect(await resumed).toEqual({ requestId: a, status: 'resolved' })
  expect((await openRequest(ctx.server, second))?.id).toBe(b)
  await handBack(second)
  expect(
    await runValue(
      { mcp: second },
      `return await neo.awaitHelp(${JSON.stringify(b)})`,
    ),
  ).toEqual({ requestId: b, status: 'resolved' })
  for (const mcp of [first, second]) {
    await checkHostChild(ctx.server, mcp, 'await_human_help', [
      a,
      b,
      'private handback note',
    ])
  }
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
        const refusal = {
          owner: 'host',
          message:
            'Human help is turned off in BrowserOS neo settings. Do not wait for a human here: stop and tell the user in your chat what you need.',
        }
        expect(
          await runValue(
            { mcp },
            `
          const attempt = async f => {
            try { return await f() }
            catch (e) { return { owner: e.owner, message: e.message } }
          }
          return [
            await attempt(() => neo.requestHelp({ page, reason: 'no one' })),
            await attempt(() => neo.awaitHelp()),
            await attempt(() => neo.pursue({ page, goal: 'Open the form page' })),
          ]`,
          ),
        ).toEqual([
          refusal,
          refusal,
          {
            owner: 'host',
            message: expect.stringContaining(
              'fast browsing is not on this plan',
            ),
          },
        ])
        expect(await openRequest(ctx.server, mcp)).toBeUndefined()
      } finally {
        await setHelp(mcp, true)
      }
      await checkDescription(true)
      expect(await runValue({ mcp }, 'return page.tabId')).toBe(tab)
    },
  },
]
