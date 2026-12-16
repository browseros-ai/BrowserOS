/**
 * Transport & session-plumbing cases (cross-cutting invariant [7]):
 * the `/mcp` endpoint itself — catalog exposure, browser-request
 * hygiene, session-id handling, DELETE teardown + audit tie-in.
 */

import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp } from 'node:fs/promises'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { Readable } from 'node:stream'
import { findFreePort } from '../browser'
import { apiGet, expectError, waitUntil } from '../helpers'
import { statelessRequest } from '../mcp-client'
import { RUST_BINARY, sandboxEnv, writeSidecar } from '../rust-server'
import type { ContractCase } from './cases'

const retired = [
  ['request_human_help', 'neo.requestHelp'],
  ['await_human_help', 'neo.awaitHelp'],
  ['pursue', 'neo.pursue'],
] as const

function checkList(result: unknown, pursue: boolean) {
  assert(result && typeof result === 'object' && 'tools' in result)
  assert(Array.isArray(result.tools))
  expect(result.tools.map((tool) => tool.name)).toEqual(['run'])
  const description = result.tools[0].description
  expect(description).toContain('neo.requestHelp')
  expect(description).toContain('neo.awaitHelp')
  expect(description.includes('neo.pursue')).toBe(pursue)
}

export const transportCases: ContractCase[] = [
  {
    name: 'transport: both HTTP revisions expose only run and refuse cached calls before starting a task',
    smoke: true,
    async run(ctx) {
      checkList({ tools: await ctx.mcp.listTools() }, false)
      const url = ctx.server.baseUrl
      let id = 1
      checkList(await statelessRequest(url, id++), false)
      for (const [name, method] of retired) {
        const args = { page: 1, reason: 'cached', goal: 'cached' }
        expect(expectError(await ctx.mcp.callTool(name, args))).toContain(
          method,
        )
        const reply = await statelessRequest(url, id++, {
          name,
          arguments: args,
        })
        expect(reply).toMatchObject({
          isError: true,
          content: [{ text: expect.stringContaining(method) }],
        })
        expect(reply).not.toHaveProperty('structuredContent.session')
        expect(JSON.stringify(reply)).not.toContain('com.browseros.neo/session')
      }
      expect(expectError(await ctx.mcp.callTool('snapshot', {}))).toMatch(
        /\brun\b/i,
      )
    },
  },
  {
    name: 'transport: stdio lists only run with Pursue enabled and refuses each retired name',
    async run(ctx) {
      const root = await mkdtemp(join(ctx.scratchDir, 'stdio-'))
      const sidecar = await writeSidecar(
        root,
        await findFreePort(),
        ctx.browser.cdpPort,
      )
      const child = Bun.spawn({
        cmd: [RUST_BINARY, '--config', sidecar, '--stdio'],
        env: {
          ...(await sandboxEnv(root)),
          CLAW_SERVER_ULTRAFAST: '1',
          CLAW_DECISIONS_URL: 'http://127.0.0.1:9',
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
      const request = async (id: number, method: string, params: object) => {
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
        await request(1, 'initialize', {
          protocolVersion: '2025-06-18',
          capabilities: {},
          clientInfo: { name: 'stdio-contract', version: '1' },
        })
        send({ method: 'notifications/initialized' })
        checkList(await request(2, 'tools/list', {}), true)
        for (const [i, [name, method]] of retired.entries()) {
          expect(
            await request(i + 3, 'tools/call', { name, arguments: {} }),
          ).toMatchObject({
            isError: true,
            content: [{ text: expect.stringContaining(method) }],
          })
        }
      } finally {
        child.stdin.end()
        await child.exited
        clearTimeout(timeout)
        lines.close()
      }
    },
  },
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
