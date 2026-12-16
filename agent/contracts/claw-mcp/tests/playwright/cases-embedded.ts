/** Exercise the embedded executor through the real server and its private browser. */

import { Database } from 'bun:sqlite'
import assert from 'node:assert/strict'
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { apiGet, expectError, expectOk, waitUntil } from '../helpers'
import { McpSession, readRpcResponse } from '../mcp-client'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'

// The suite runs one case at a time. Wait for the script's first operation to finish
// before testing concurrency or cancellation, then follow that same SDK run id.
function trace(ctx: Pick<CaseContext, 'server'>) {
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

type EmbeddedContext = Pick<CaseContext, 'server' | 'openSession' | 'fixture'>

async function checkTrace(ctx: EmbeddedContext, markers: string[]) {
  const root = resolve(ctx.server.homeDir, '../browserclaw/claw-sdk')
  const files = await readdir(root, { recursive: true, withFileTypes: true })
  assert(files.some((file) => file.name === 'trace.db'))
  assert(files.some((file) => file.name === 'trace.db-wal'))
  for (const file of files) {
    if (!file.isFile()) continue
    const bytes = await readFile(join(file.parentPath, file.name))
    assert(
      !markers.some((marker) => bytes.includes(marker)),
      'private content reached a trace file',
    )
  }
}

async function privateTrace(ctx: EmbeddedContext) {
  const session = await ctx.openSession('private-trace')
  const literal = crypto.randomUUID()
  const parts = [crypto.randomUUID(), crypto.randomUUID()]
  const runtime = parts.join('')
  const input = `const secret = ${JSON.stringify(parts)}.join('');`
  const reply = await session.callTool('run', {
    code: `${input}
      await page.goto(${JSON.stringify(ctx.fixture('/fill.html'))})
      await page.fill('#text', 'ordinary')
      await page.fill('#password', secret)
      await page.keyboard.insertText('${literal}')
      const echo = await page.locator('#password').inputValue()
      await page.evaluate(text => document.title = text, echo)
      try { await __neo.invoke(secret, {}) } catch {}
      console.log(echo)
      return [echo, await page.title(), await page.locator('#text').inputValue()]`,
  })
  const value = reply.structuredContent?.value
  assert(Array.isArray(value))
  assert(value[0] === runtime + literal && value[1] === value[0])
  assert.equal(value[2], 'ordinary')
  assert(reply.content.some((block) => block.text?.includes(runtime)))
  const failed = await session.callTool('run', {
    code: `${input} throw new Error(secret)`,
  })
  assert(failed.isError && JSON.stringify(failed).includes(runtime))
  const large = await session.callTool('run', {
    code: `${input} return Buffer.from(secret.repeat(5000))`,
  })
  assert(JSON.stringify(large.structuredContent).includes('"$neo":"blob"'))
  const download = await session.callTool('run', {
    code: `${input}
      const waiting = page.waitForEvent('download', { timeout: 10000 })
      await page.evaluate(text => {
        const link = document.createElement('a')
        link.href = 'data:text/plain,' + text
        link.download = 'fixture.txt'
        link.click()
      }, secret)
      return Boolean(await (await waiting).path())`,
  })
  assert(download.structuredContent?.value === true)
  const audit = await apiGet(
    ctx.server,
    `/api/v1/sessions/${session.sessionId}`,
  )
  assert(audit.ok)
  const text = await audit.text()
  assert(text.includes('input.fill') && text.includes('[redacted]'))
  assert(!text.includes(runtime) && !text.includes(literal))
  await checkTrace(ctx, [runtime, literal])
}

async function withServer(
  ctx: CaseContext,
  env: NodeJS.ProcessEnv,
  run: (context: EmbeddedContext) => Promise<void>,
) {
  const server = await startRustServer(ctx.browser.cdpPort, { env })
  const sessions: McpSession[] = []
  try {
    await waitUntil(
      async () => (await apiGet(server, '/system/ready')).ok,
      'embedded SDK',
    )
    await run({
      server,
      fixture: ctx.fixture,
      async openSession(name = 'embedded') {
        const session = await McpSession.connect(server.baseUrl, name)
        sessions.push(session)
        return session
      },
    })
  } finally {
    await Promise.allSettled(sessions.map((session) => session.close()))
    await server.stop()
  }
}

async function concurrentSessions(ctx: EmbeddedContext) {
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
  assert.equal(reply.structuredContent?.value, second.structuredContent?.value)
  assert(cockpit.ok)
  assert((await cockpit.text()).includes(String(busy.sessionId)))
  assert.equal(status(), 'running')
  assert.match(expectError(await pending), /run_timeout/)
  assert.equal(status(), 'timeout')
}

export const embeddedCases: ContractCase[] = [
  {
    name: 'embedded: private input stays out of trace files and audit',
    run: (ctx) => withServer(ctx, {}, privateTrace),
  },
  {
    name: 'embedded: another session and the cockpit respond during a JS loop',
    run: concurrentSessions,
  },
  {
    name: 'embedded: one-worker host still serves concurrent sessions and the cockpit',
    run: (ctx) =>
      withServer(ctx, { TOKIO_WORKER_THREADS: '1' }, concurrentSessions),
  },
  {
    name: 'embedded: padded profile override protects the trimmed directory',
    async run(ctx) {
      const profile = join(ctx.scratchDir, 'synthetic profile')
      await mkdir(profile)
      const target = join(profile, 'capture.png')
      const control = join(ctx.scratchDir, 'control.png')
      await withServer(
        ctx,
        { CLAW_PROFILE_DIR: `  ${profile}  ` },
        async ({ openSession }) => {
          const session = await openSession('profile')
          const save = (path: string) =>
            session.callTool('run', {
              code: `await page.screenshot({path: ${JSON.stringify(path)}})`,
            })
          expectOk(await save(control))
          assert(await Bun.file(control).exists())
          assert.match(
            expectError(await save(target)),
            /cannot read or write Neo's own files/,
          )
          assert.equal(await Bun.file(target).exists(), false)
        },
      )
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
        const marker = crypto.randomUUID()
        const pending = post({
          id,
          method: 'tools/call',
          params: {
            name: 'run',
            arguments: {
              code: `await page.title(); await new Promise(() => {}) // ${marker}`,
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
        await checkTrace(ctx, [marker])
      },
    }),
  ),
  {
    name: 'embedded: a configured solver runs on a challenge-free fixture',
    async run(ctx) {
      const key = join(ctx.scratchDir, 'test-provider.key')
      await writeFile(key, 'fixture-key')
      await withServer(
        ctx,
        {
          BROWSEROS_CAPSOLVER_API_KEY_FILE: key,
          BROWSEROS_CAPSOLVER_API_URL: ctx.fixture('/'),
          BROWSEROS_2CAPTCHA_API_KEY_FILE: '',
          CLAW_HOST_TCP: 'invalid standalone listener address',
        },
        async ({ openSession }) => {
          const session = await openSession('solver')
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
        },
      )
    },
  },
]
