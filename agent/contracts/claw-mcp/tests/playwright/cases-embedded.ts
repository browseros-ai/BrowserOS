/** Exercise the embedded executor through the real server and its private browser. */

import { Database } from 'bun:sqlite'
import assert from 'node:assert/strict'
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { apiGet, expectError, expectOk, waitUntil } from '../helpers'
import { McpSession, readRpcResponse } from '../mcp-client'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { checkTrace } from './sdk-helpers'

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
    code: `${input} const password = secret; return Buffer.from(password.repeat(5000))`,
  })
  expectOk(large)
  assert(!large.structuredContent?.output)
  assert(
    String(large.structuredContent?.outputError).includes('Sensitive runs'),
  )
  assert(!JSON.stringify(large).includes(runtime))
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

function sessionPictures(ctx: EmbeddedContext, path: string) {
  return async () => {
    const response = await apiGet(ctx.server, path)
    assert(response.ok)
    const detail: unknown = await response.json()
    assert(detail && typeof detail === 'object' && 'dispatches' in detail)
    assert(Array.isArray(detail.dispatches))
    const shots = new Map<number, string>()
    for (const row of detail.dispatches) {
      if (row.screenshotId === undefined) continue
      assert.equal(row.screenshotId, row.dispatchId)
      shots.set(row.screenshotId, row.toolName)
    }
    return shots
  }
}

function sdkRunId(reply: object) {
  assert('_meta' in reply && reply._meta && typeof reply._meta === 'object')
  assert('com.browseros.neo/run' in reply._meta)
  const run = reply._meta['com.browseros.neo/run']
  assert(
    run && typeof run === 'object' && 'id' in run && typeof run.id === 'string',
  )
  return run.id
}

export const embeddedCases: ContractCase[] = [
  {
    name: 'embedded: replay pictures follow the steps and skip password input',
    async run(ctx) {
      const session = await ctx.openSession('replay')
      const url = JSON.stringify(ctx.fixture('/form.html'))
      expectOk(
        await session.callTool('run', {
          code: `await page.goto(${url});
          await page.locator('#name').fill('synthetic-text');
          await page.locator('#apply').click()`,
        }),
      )
      const path = `/api/v1/sessions/${session.sessionId}`
      const pictures = sessionPictures(ctx, path)
      const steps = ['nav.goto', 'input.fill', 'input.click']
      await waitUntil(async () => {
        const names = new Set((await pictures()).values())
        return steps.every((step) => names.has(step))
      }, 'a picture per navigation, fill and click')
      const shots = await pictures()
      for (const [id, name] of shots) {
        assert.notEqual(name, 'run')
        const response = await apiGet(ctx.server, `${path}/screenshots/${id}`)
        assert(response.ok)
        assert.equal(response.headers.get('content-type'), 'image/jpeg')
        assert.deepEqual(
          [...new Uint8Array(await response.arrayBuffer()).slice(0, 3)],
          [255, 216, 255],
        )
      }
      const reply = await session.callTool('run', {
        code: `await page.evaluate(() => document.querySelector('#name').type = 'password');
        await page.locator('#name').fill('synthetic-password')`,
      })
      expectOk(reply)
      const runId = sdkRunId(reply)
      using db = new Database(
        resolve(ctx.server.homeDir, '../browserclaw/claw-sdk/trace.db'),
        { readonly: true },
      )
      const fills = db.query<
        { complete: number; screenshot: string | null },
        [string]
      >(
        `SELECT r.complete, o.screenshot FROM runs r JOIN operations o ON r.id = o.run_id
         WHERE r.id = ? AND o.name = 'locator.fill'`,
      )
      await waitUntil(
        () => fills.get(runId)?.complete === 1,
        'password camera decision',
      )
      assert.equal(fills.get(runId)?.screenshot, 'withheld')
      await checkTrace(ctx, ['synthetic-password', 'synthetic-text'])
      assert.equal(
        [...(await pictures()).values()].filter((name) => name === 'input.fill')
          .length,
        1,
      )
    },
  },
  {
    name: 'embedded: replay withholds unreadable and protected frames while the parent has focus',
    async run(ctx) {
      const page = '/replay-frame.html'
      const frame = (child: string, mode = '') =>
        ctx.fixture(`${page}?${new URLSearchParams({ child, mode })}`)
      const other = ctx.fixture2(page)
      using db = new Database(
        resolve(ctx.server.homeDir, '../browserclaw/claw-sdk/trace.db'),
        { readonly: true },
      )
      const decision = db.query<
        { screenshot: string | null },
        [string, string]
      >(
        `SELECT o.screenshot FROM runs r JOIN operations o ON r.id = o.run_id
         WHERE r.id = ? AND o.name = ? AND r.complete = 1`,
      )
      for (const [kind, url, allow] of [
        ['same-origin', frame(ctx.fixture(page)), false],
        ['cross-origin', frame(other), false],
        ['nested', frame(frame(other, 'open')), false],
        ['object', frame(other, 'object'), false],
        ['fallback', frame(other, 'fallback'), true],
        ['fraction', frame(other, 'fraction'), false],
        ['hidden', frame(other, 'hidden'), true],
        ['invisible', frame(other, 'invisible'), true],
        ['empty', frame(other, 'empty'), true],
        ['safe', frame(ctx.fixture('/form.html'), 'open'), true],
      ] as const) {
        const session = await ctx.openSession(`replay-${kind}`)
        const pictures = sessionPictures(
          ctx,
          `/api/v1/sessions/${session.sessionId}`,
        )
        const nav = await session.callTool('run', {
          code: `await page.goto(${JSON.stringify(url)});
          return [page.tabId, await page.evaluate(() => document.activeElement.tagName)]`,
        })
        expectOk(nav)
        const value = nav.structuredContent?.value
        assert(Array.isArray(value) && typeof value[0] === 'number')
        assert.equal(value[1], 'BUTTON', kind)
        const later = await session.callTool('run', {
          code: 'return await page.title()',
        })
        expectOk(later)
        assert.equal(later.structuredContent?.value, 'Replay frame', kind)
        const expectPictures = () =>
          waitUntil(async () => {
            const steps = new Set((await pictures()).values())
            return steps.has('nav.goto') && steps.has('read')
          }, `${kind} navigation and read pictures`)
        if (allow) {
          await expectPictures()
          continue
        }
        for (const [run, op] of [
          [sdkRunId(nav), 'page.goto'],
          [sdkRunId(later), 'page.title'],
        ] as const) {
          await waitUntil(
            () => !!decision.get(run, op),
            `${kind} ${op} capture`,
          )
          assert.equal(decision.get(run, op)?.screenshot, 'withheld', kind)
        }
        assert.equal((await pictures()).size, 0, kind)
        if (kind === 'cross-origin') {
          const next = await session.callTool('run', {
            code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))});
            return page.tabId`,
          })
          expectOk(next)
          assert.equal(next.structuredContent?.value, value[0])
          expectOk(
            await session.callTool('run', {
              code: 'return await page.title()',
            }),
          )
          await expectPictures()
        }
      }
    },
  },
  {
    name: 'embedded: replay keeps ordinary pictures across runs after Escape',
    async run(ctx) {
      const session = await ctx.openSession('replay-escape')
      const url = JSON.stringify(ctx.fixture('/form.html'))
      const pictures = sessionPictures(
        ctx,
        `/api/v1/sessions/${session.sessionId}`,
      )
      expectOk(
        await session.callTool('run', {
          code: `await page.goto(${url});
        await page.keyboard.press('Escape');
        await page.locator('#name').fill('synthetic-text');
        await page.locator('#apply').click()`,
        }),
      )
      expectOk(
        await session.callTool('run', {
          code: `await page.goto(${url});
        await page.locator('#subscribe').click()`,
        }),
      )
      await waitUntil(async () => {
        const steps = [...(await pictures()).values()]
        return (
          steps.filter((name) => name === 'nav.goto').length === 2 &&
          steps.includes('input.fill') &&
          steps.filter((name) => name === 'input.click').length === 2
        )
      }, 'both navigations, ordinary fill and both clicks after Escape')
    },
  },
  {
    name: 'embedded: replay withholds a replaced OTP even after Escape',
    async run(ctx) {
      using db = new Database(
        resolve(ctx.server.homeDir, '../browserclaw/claw-sdk/trace.db'),
        { readonly: true },
      )
      const decisions = db.query<
        { name: string; screenshot: string | null },
        [string]
      >(
        `SELECT o.name, o.screenshot FROM runs r JOIN operations o ON r.id = o.run_id
         WHERE r.id = ? AND r.complete = 1 AND o.name IN ('locator.fill', 'keyboard.insertText', 'keyboard.press', 'locator.click')`,
      )
      for (const [op, input] of [
        ['locator.fill', "await page.locator('#name').fill('123456')"],
        ['keyboard.insertText', "await page.keyboard.insertText('123456')"],
        ['keyboard.press', "await page.keyboard.press('1')"],
      ] as const) {
        const session = await ctx.openSession(op)
        const reply = await session.callTool('run', {
          code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))});
          await page.evaluate(() => {
            const field = document.querySelector('#name');
            field.autocomplete = 'one-time-code';
            field.focus();
            field.addEventListener('input', () => field.replaceWith(field.value));
          });
          ${input};
          await page.locator('#apply').click()`,
        })
        expectOk(reply)
        const id = sdkRunId(reply)
        await waitUntil(
          () => decisions.all(id).length === 2,
          'completed OTP run',
        )
        const shots = new Map(
          decisions.all(id).map((row) => [row.name, row.screenshot]),
        )
        assert.equal(shots.get(op), 'withheld')
        assert.equal(shots.get('locator.click'), 'withheld')

        const later = await session.callTool('run', {
          code: `await page.keyboard.press('Escape');
          await page.locator('#subscribe').click()`,
        })
        expectOk(later)
        const nextId = sdkRunId(later)
        await waitUntil(
          () => decisions.all(nextId).length === 2,
          'Escape and click on the protected tab',
        )
        for (const row of decisions.all(nextId)) {
          assert.equal(row.screenshot, 'withheld', row.name)
        }
      }
    },
  },
  {
    name: 'embedded: replay retains the first steps of a long run',
    async run(ctx) {
      const session = await ctx.openSession('long-replay')
      expectOk(
        await session.callTool('run', {
          code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))});
        await page.locator('#name').fill('synthetic-text');
        for (let i = 0; i < 65; i++) await page.locator('#subscribe').click()`,
        }),
      )
      const pictures = sessionPictures(
        ctx,
        `/api/v1/sessions/${session.sessionId}`,
      )
      await waitUntil(
        async () => (await pictures()).size === 67,
        'all 67 replay pictures',
      )
      const names = [...(await pictures()).values()]
      assert(names.includes('nav.goto'))
      assert(names.includes('input.fill'))
      assert.equal(names.filter((name) => name === 'input.click').length, 65)
    },
  },
  {
    name: 'embedded: one redacted report for a script failure',
    async run(ctx) {
      // Force the local file sink even if the binary has a Sentry DSN.
      await withServer(ctx, { CLAW_SENTRY_DSN: 'disabled' }, async (host) => {
        const session = await host.openSession('reports')
        expectOk(await session.callTool('run', { code: 'return 42' }))
        const reply = await session.callTool('run', {
          code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))});
            await page.locator('#name').fill('synthetic-typed-value');
            console.log('synthetic-console');
            throw new TypeError('synthetic-message: ' + await page.title())`,
        })
        assert.match(expectError(reply), /synthetic-message: Form fixture/)
        const logs = resolve(host.server.homeDir, '../browserclaw/logs')
        const files = (await readdir(logs)).filter((name) =>
          name.startsWith('run-failures.log'),
        )
        const reports = (
          await Promise.all(
            files.map((name) => readFile(join(logs, name), 'utf8')),
          )
        ).join('')
        assert.equal(reports.match(/script_fingerprint:/g)?.length, 1)
        assert(reports.includes('error_label: engine:TypeError'))
        assert(reports.includes('fill(<str>)'))
        assert(!/synthetic-|Form fixture|form\.html|#name/.test(reports))
        await checkTrace(host, ['synthetic-', 'Form fixture', 'form.html'])
      })
    },
  },
  {
    name: 'embedded: private input stays out of trace files and audit',
    run: (ctx) =>
      withServer(ctx, { CLAW_SENTRY_DSN: 'disabled' }, privateTrace),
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
          const tools = await session.listTools()
          assert.deepEqual(
            tools.map((tool) => tool.name),
            ['run'],
          )
          assert(tools[0]?.description?.includes('neo.solveCaptcha(page)'))
          const stale = await session.callTool('solve_captcha', { page: 1 })
          assert.match(expectError(stale), /run/)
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
