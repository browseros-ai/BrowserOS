/**
 * Transport & session-plumbing cases (cross-cutting invariant [7]):
 * the `/mcp` endpoint itself — catalog exposure, browser-request
 * hygiene, session-id handling, DELETE teardown + audit tie-in.
 */

import { Database } from 'bun:sqlite'
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { Readable } from 'node:stream'
import { findFreePort } from '../browser'
import { apiGet, expectError, waitUntil } from '../helpers'
import { McpSession, statelessRequest } from '../mcp-client'
import {
  RUST_BINARY,
  sandboxEnv,
  startRustServer,
  writeSidecar,
} from '../rust-server'
import type { CaseContext, ContractCase } from './cases'

interface DesktopGates {
  native: string | undefined
  worker: boolean
  ultrafast: boolean
  help: boolean
}

const retired = [
  ['request_human_help', 'neo.requestHelp', { page: 7, reason: 'Sign in' }],
  ['await_human_help', 'neo.awaitHelp', {}],
  ['pursue', 'neo.pursue', { page: 7, goal: 'Find the cart' }],
  ['tab_groups', 'neo.listTabGroups', {}],
  ['windows', 'neo.listWindows', {}],
  ['browser_profiles', 'neo.listProfiles', {}],
  ['history', 'neo.recentHistory', {}],
  ['save_skill', 'neo.saveSkill', { name: 'test', description: 'Test' }],
  ['mark_skill_run', 'neo.markSkillRun', { name: 'test' }],
  ['run_skill', 'neo.runSkill(', { name: 'test' }],
] as const

async function checkDiscovery(
  gates: DesktopGates,
  request: (call?: {
    name: string
    arguments: Record<string, unknown>
  }) => Promise<unknown>,
) {
  const result = await request()
  assert(result && typeof result === 'object' && 'tools' in result)
  assert(Array.isArray(result.tools))
  expect(result.tools.map((tool) => tool.name)).toEqual(['run'])
  const description = result.tools[0].description
  assert(typeof description === 'string')
  expect(description).not.toContain('neo.cdp')
  expect(description).not.toContain('focusTab')
  const lines = description.split('\n')
  for (const method of [
    'listTabGroups',
    'createTabGroup',
    'updateTabGroup',
    'addToTabGroup',
    'removeFromTabGroup',
    'closeTabGroup',
    'listWindows',
    'openWindow',
    'closeWindow',
    'openTabInWindow',
    'listProfiles',
    'loadProfile',
    'recentHistory',
    'activeTab',
  ]) {
    expect(
      lines.filter((line) => line.startsWith(`- neo.${method}(`)),
    ).toHaveLength(1)
  }
  expect(description.includes('neo.requestHelp(')).toBe(gates.help)
  expect(description.includes('neo.awaitHelp(')).toBe(gates.help)
  expect(description.includes('neo.pursue(')).toBe(
    gates.ultrafast && gates.worker,
  )
  expect(description).toContain('neo.saveSkill(')
  expect(description).toContain('neo.markSkillRun(')
  expect(description.includes('neo.runSkill(')).toBe(gates.ultrafast)

  for (const [name, method, args] of retired) {
    const reply = await request({ name, arguments: args })
    expect(reply).toMatchObject({
      isError: true,
      content: [{ text: expect.stringContaining(method) }],
    })
    expect(reply).not.toHaveProperty('structuredContent.session')
    expect(JSON.stringify(reply)).not.toContain('com.browseros.neo/session')
  }
}

async function checkStdio(
  ctx: CaseContext,
  gates: DesktopGates,
  root: string,
  env: NodeJS.ProcessEnv,
) {
  const sidecar = await writeSidecar(
    root,
    await findFreePort(),
    ctx.browser.cdpPort,
  )
  const child = Bun.spawn({
    cmd: [RUST_BINARY, '--config', sidecar, '--stdio'],
    env: {
      ...(await sandboxEnv(root)),
      ...env,
      CLAW_LOG: 'error',
    },
    stdin: 'pipe',
    stdout: 'pipe',
    stderr: 'inherit',
  })
  const timeout = setTimeout(() => child.kill(9), 30_000)
  const lines = createInterface({ input: Readable.from(child.stdout) })
  const replies = lines[Symbol.asyncIterator]()
  const send = (message: object) => {
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`)
    child.stdin.flush()
  }
  let nextId = 1
  const request = async (method: string, params: object) => {
    const id = nextId++
    send({ id, method, params })
    for (;;) {
      const line = await replies.next()
      assert(!line.done, 'stdio closed without a reply')
      const reply: unknown = JSON.parse(line.value)
      assert(reply && typeof reply === 'object')
      if ('id' in reply && reply.id === id) {
        assert('result' in reply, line.value)
        return reply.result
      }
    }
  }
  try {
    await request('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'stdio-contract', version: '1' },
    })
    send({ method: 'notifications/initialized' })
    await checkDiscovery(gates, (call) =>
      call ? request('tools/call', call) : request('tools/list', {}),
    )
  } finally {
    child.stdin.end()
    await child.exited
    clearTimeout(timeout)
    lines.close()
  }
  expect(child.exitCode).toBe(0)
}

async function checkDesktop(ctx: CaseContext, gates: DesktopGates) {
  const root = await mkdtemp(join(ctx.scratchDir, 'discovery-'))
  const profile = await mkdtemp(join(root, 'browserclaw-'))
  await writeFile(
    join(profile, 'agent-settings.json'),
    JSON.stringify({ humanHelpEnabled: gates.help }),
  )

  let workerCalls = 0
  using worker = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch() {
      workerCalls++
      return new Response(null, { status: 500 })
    },
  })
  const env = {
    BROWSERCLAW_DIR: profile,
    CLAW_NATIVE_BROWSEROS_VERSION: gates.native,
    // The debug switch pins Ultrafast on whenever the variable is present.
    CLAW_SERVER_ULTRAFAST: gates.ultrafast ? '1' : undefined,
    // An empty value selects production. A non-URL leaves the worker unconfigured.
    CLAW_DECISIONS_URL: gates.worker ? worker.url.origin : 'disabled',
  }

  // Start HTTP only after stdio exits. Both use this row's settings and audit log.
  await checkStdio(ctx, gates, root, env)
  const server = await startRustServer(ctx.browser.cdpPort, { env })
  try {
    let id = 1
    await checkDiscovery(gates, (call) =>
      statelessRequest(server.baseUrl, id++, call),
    )
    // History hides zero-dispatch tasks. Only the legacy handshake may start one.
    using db = new Database(join(profile, 'browserclaw.sqlite'), {
      readonly: true,
    })
    const tasks = db.query('SELECT session_id, dispatch_count FROM tasks')
    expect(tasks.all()).toEqual([])
    const legacy = await McpSession.connect(server.baseUrl)
    try {
      const { sessionId } = legacy
      assert(sessionId)
      // The initialized notification returns before the server records the session.
      await waitUntil(() => tasks.get() !== null, 'the legacy HTTP handshake', {
        intervalMs: 10,
      })
      const handshake = [{ session_id: sessionId, dispatch_count: 0 }]
      expect(tasks.all()).toEqual(handshake)
      await checkDiscovery(gates, (call) =>
        call
          ? legacy.callTool(call.name, call.arguments)
          : legacy.request('tools/list', {}),
      )
      expect(expectError(await legacy.callTool('snapshot', {}))).toMatch(
        /\brun\b/i,
      )
      expect(tasks.all()).toEqual(handshake)
    } finally {
      await legacy.close()
    }
  } finally {
    await server.stop()
  }

  expect(workerCalls).toBe(0)
}

function discoveryCases(): ContractCase[] {
  const cases: ContractCase[] = []
  for (const native of [undefined, '0.51.1.2', '0.51.1.3']) {
    for (const worker of [false, true]) {
      for (const ultrafast of [false, true]) {
        for (const help of [false, true]) {
          cases.push({
            name: `transport: only run on both HTTP revisions and stdio (native=${native ?? 'unknown'}, worker=${worker}, ultrafast=${ultrafast}, help=${help})`,
            smoke: !native && worker && !ultrafast && help,
            run: (ctx) =>
              checkDesktop(ctx, { native, worker, ultrafast, help }),
          })
        }
      }
    }
  }
  return cases
}

export const transportCases: ContractCase[] = [
  ...discoveryCases(),
  {
    name: 'transport: browser-shaped requests are rejected with 403',
    smoke: true,
    async run(ctx) {
      const body = JSON.stringify({
        jsonrpc: '2.0',
        id: 99,
        method: 'tools/list',
        params: {},
      })
      const withOrigin = await fetch(`${ctx.server.baseUrl}/mcp`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json, text/event-stream',
          origin: 'http://evil.example',
        },
        body,
      })
      const withSecFetch = await fetch(`${ctx.server.baseUrl}/mcp`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json, text/event-stream',
          'sec-fetch-site': 'cross-site',
        },
        body,
      })
      if (withOrigin.status !== 403 || withSecFetch.status !== 403) {
        throw new Error(
          `expected 403 for browser-shaped requests, got ${withOrigin.status}/${withSecFetch.status}`,
        )
      }
    },
  },
  {
    name: 'transport: unknown mcp-session-id is rejected',
    async run(ctx) {
      const response = await fetch(`${ctx.server.baseUrl}/mcp`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json, text/event-stream',
          'mcp-session-id': 'bogus-session-id-123',
        },
        body: JSON.stringify({
          jsonrpc: '2.0',
          id: 1,
          method: 'tools/list',
          params: {},
        }),
      })
      if (response.status < 400) {
        throw new Error(
          `expected an unknown session id to be rejected, got ${response.status}`,
        )
      }
    },
  },
  {
    name: 'transport: DELETE /mcp ends the session and audit records it',
    async run(ctx) {
      // Bodyless teardown does not require a JSON content type.
      const probe = await ctx.openSession('claw-contract-bare-delete')
      const bare = await fetch(`${ctx.server.baseUrl}/mcp`, {
        method: 'DELETE',
        headers: probe.sessionId ? { 'mcp-session-id': probe.sessionId } : {},
      })
      if (bare.status >= 400) {
        throw new Error(`bare DELETE /mcp failed with ${bare.status}`)
      }

      const session = await ctx.openSession('claw-contract-teardown')
      await ctx.openPage(ctx.fixture('/links.html'), session)
      const sessionId = session.sessionId
      if (!sessionId) throw new Error('session id missing after initialize')

      const teardown = await session.close()
      if (teardown.status >= 400) {
        throw new Error(`DELETE /mcp failed with ${teardown.status}`)
      }

      await waitUntil(
        async () => {
          const detail = await apiGet(
            ctx.server,
            `/api/v1/sessions/${sessionId}`,
          )
          if (!detail.ok) return false
          const payload = (await detail.json()) as {
            session?: { status?: string }
            summary?: { status?: string }
          }
          const status = payload.session?.status ?? payload.summary?.status
          return status !== undefined && status !== 'live'
        },
        'audit to record the session end',
        { timeoutMs: 20_000 },
      )
    },
  },
]
