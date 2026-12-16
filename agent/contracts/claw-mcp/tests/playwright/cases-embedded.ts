/** Exercise the embedded executor through the real server and its private browser. */

import { Database } from 'bun:sqlite'
import assert from 'node:assert/strict'
import { writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { apiGet, expectError, expectOk, waitUntil } from '../helpers'
import { McpSession, readRpcResponse } from '../mcp-client'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'

// The suite runs one case at a time. Wait for the script's first operation to finish
// before testing concurrency or cancellation, then follow that same SDK run id.
function trace(ctx: CaseContext) {
  const db = new Database(
    resolve(ctx.server.homeDir, '../browserclaw/claw-sdk/trace.db'),
    { readonly: true },
  )
  const active = db.query<{ id: string }, []>(
    `SELECT r.id FROM runs r JOIN operations o ON r.id = o.run_id
     WHERE r.status = 'running' AND o.name = 'page.title' AND o.outcome = 'ok'`,
  )
  const status = db.query<{ status: string }, [string]>(
    'SELECT status FROM runs WHERE id = ?',
  )
  return {
    async started() {
      await waitUntil(() => !!active.get(), 'page.title in the pending run', {
        intervalMs: 25,
      })
      const row = active.get()
      assert(row)
      return () => status.get(row.id)?.status
    },
    [Symbol.dispose]() {
      db.close()
    },
  }
}

export const embeddedCases: ContractCase[] = [
  {
    name: 'embedded: another session and the cockpit respond during a JS loop',
    async run(ctx) {
      const busy = await ctx.openSession('busy')
      const other = await ctx.openSession('other')
      const open = {
        code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))}); return page.tabId`,
      }
      const first = await busy.callTool('run', open)
      const second = await other.callTool('run', open)
      expectOk(first)
      expectOk(second)
      assert.equal(typeof first.structuredContent?.value, 'number')
      assert.equal(typeof second.structuredContent?.value, 'number')
      assert.notEqual(
        first.structuredContent?.value,
        second.structuredContent?.value,
      )
      using runs = trace(ctx)
      const pending = busy.callTool('run', {
        code: 'await page.title(); for (;;) {}',
        timeout: 4000,
      })
      const status = await runs.started()
      const [reply, cockpit] = await Promise.all([
        other.callTool('run', { code: 'return page.tabId' }),
        apiGet(ctx.server, '/api/v1/sessions?status=live'),
      ])
      expectOk(reply)
      assert.equal(
        reply.structuredContent?.value,
        second.structuredContent?.value,
      )
      assert(cockpit.ok)
      assert((await cockpit.text()).includes(String(busy.sessionId)))
      assert.equal(status(), 'running')
      assert.match(expectError(await pending), /run_timeout/)
      assert.equal(status(), 'timeout')
    },
  },
  ...(['MCP', 'cockpit'] as const).map(
    (source): ContractCase => ({
      name: `embedded: ${source} cancellation reaches the SDK`,
      async run(ctx) {
        const session = await ctx.openSession('cancel')
        const sessionId = session.sessionId
        assert(sessionId)
        expectOk(await session.callTool('run', { code: 'return 1' }))
        using runs = trace(ctx)
        const post = (message: object) =>
          fetch(`${session.baseUrl}/mcp`, {
            method: 'POST',
            headers: {
              'mcp-session-id': sessionId,
              'content-type': 'application/json',
              accept: 'application/json, text/event-stream',
            },
            body: JSON.stringify({ jsonrpc: '2.0', ...message }),
            signal: AbortSignal.timeout(15_000),
          })
        const id = 9001
        const pending = post({
          id,
          method: 'tools/call',
          params: {
            name: 'run',
            arguments: {
              code: 'await page.title(); await new Promise(() => {})',
              timeout: 60_000,
            },
          },
        }).then(async (response) => {
          assert(response.ok)
          // On notifications/cancelled rmcp closes the event stream without a reply.
          if (source === 'MCP') {
            await response.text()
            return
          }
          const message = await readRpcResponse(response, id)
          assert(
            message.error || (message.result as { isError?: boolean })?.isError,
          )
        })
        const status = await runs.started()
        const stop =
          source === 'MCP'
            ? await post({
                method: 'notifications/cancelled',
                params: { requestId: id },
              })
            : await fetch(
                `${session.baseUrl}/api/v1/sessions/${sessionId}/cancel`,
                { method: 'POST' },
              )
        assert(stop.ok)
        await waitUntil(() => status() === 'cancelled', 'SDK cancellation', {
          timeoutMs: 8000,
        })
        await pending
      },
    }),
  ),
  {
    name: 'embedded: a configured solver runs on a challenge-free fixture',
    async run(ctx) {
      const key = join(ctx.scratchDir, 'test-provider.key')
      await writeFile(key, 'fixture-key')
      const server = await startRustServer(ctx.browser.cdpPort, {
        env: {
          BROWSEROS_CAPSOLVER_API_KEY_FILE: key,
          BROWSEROS_CAPSOLVER_API_URL: ctx.fixture('/'),
          BROWSEROS_2CAPTCHA_API_KEY_FILE: '',
          CLAW_HOST_TCP: 'invalid standalone listener address',
        },
      })
      try {
        const session = await McpSession.connect(server.baseUrl, 'solver')
        try {
          await waitUntil(
            async () => (await apiGet(server, '/system/ready')).ok,
            'embedded SDK',
          )
          const tool = (await session.listTools()).find(
            (tool) => tool.name === 'run',
          )
          assert(tool?.description?.includes('neo.solveCaptcha(page)'))
          const result = await session.callTool('run', {
            code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))}); return await neo.solveCaptcha(page)`,
          })
          expectOk(result)
          assert.match(
            JSON.stringify(result.structuredContent?.value),
            /"reason":"no_captcha"/,
          )
        } finally {
          await session.close()
        }
      } finally {
        await server.stop()
      }
    },
  },
]
