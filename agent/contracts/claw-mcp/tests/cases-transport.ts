/**
 * Transport & session-plumbing cases (cross-cutting invariant [7]):
 * the `/mcp` endpoint itself — catalog exposure, browser-request
 * hygiene, session-id handling, DELETE teardown + audit tie-in.
 */

import { expect } from 'bun:test'
import type { ContractCase } from './cases'
import { apiGet, expectError, waitUntil } from './helpers'

// The harness sidecar carries no instance.browseros_version, so claw-server treats the
// browser as an unknown native and does not offer tools gated on a BrowserOS release
// (browser_profiles and browser_target need profile targeting, BrowserOS 0.51.1.3+).
const BROWSER_TOOLS = [
  'act',
  'diff',
  'download',
  'evaluate_in_page',
  'grep',
  'history',
  'navigate',
  'pdf',
  'read',
  'read_output',
  'run',
  'screenshot',
  'snapshot',
  'tab_groups',
  'tabs',
  'upload',
  'wait',
  'windows',
]

export function catalogToolsCase(surface: 'catalog' | 'hosted'): ContractCase {
  const expected = [...BROWSER_TOOLS]
  // legacy-desktop-surface: only the desktop fallback lists local skills, naming and help.
  if (surface === 'catalog') {
    expected.push(
      'await_human_help',
      'mark_skill_run',
      'name_session',
      'request_human_help',
      'save_skill',
    )
  } else {
    expected.push('setViewport')
  }
  expected.sort()
  return {
    name: `transport: tools/list exposes the ${surface === 'hosted' ? 'hosted ' : ''}catalog for an unknown native, including run`,
    smoke: true,
    async run(ctx) {
      const tools = await ctx.mcp.listTools()
      const names = tools.map((tool) => tool.name).sort()
      expect(names).toEqual(expected)
      if (surface === 'hosted') {
        for (const tool of tools) {
          expect(tool.inputSchema?.properties).toHaveProperty('taskName')
        }
      }
    },
  }
}

export const transportCases: ContractCase[] = [
  {
    name: 'transport: a cached call to a hidden native-gated tool is refused',
    smoke: true,
    async run(ctx) {
      const text = expectError(
        await ctx.mcp.callTool('browser_profiles', {}),
        'browser_profiles on an unknown native',
      )
      if (!text.includes('native_feature_unavailable: profile targeting')) {
        throw new Error(`unexpected refusal: ${text.slice(0, 300)}`)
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
