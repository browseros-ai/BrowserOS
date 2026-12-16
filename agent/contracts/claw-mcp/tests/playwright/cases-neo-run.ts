/** Verifies the embedded SDK, session tab ownership and grouping, and browser recovery. */

import { Database } from 'bun:sqlite'
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { once } from 'node:events'
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import { connect, createServer, type Socket } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { describeSteps } from '../../../../apps/claw-app/lib/step-sentences'
import { findFreePort } from '../browser'
import { apiGet, expectOk, waitUntil } from '../helpers'
import { McpSession, readRpcResponse, textOf } from '../mcp-client'
import { RUST_BINARY, startRustServer } from '../rust-server'
import type { ContractCase } from './cases'

// Only this server goes through the relay. Chromium uses the discovery request's
// Host header to advertise the same port for the CDP WebSocket.
async function cdpRelay(browserPort: number) {
  const sockets = new Set<Socket>()
  let online = true
  const relay = createServer((client) => {
    if (!online) {
      client.destroy()
      return
    }
    const browser = connect(browserPort, '127.0.0.1')
    const close = () => {
      client.destroy()
      browser.destroy()
      sockets.delete(client)
    }
    sockets.add(client)
    for (const socket of [client, browser]) {
      socket.once('error', close)
      socket.once('close', close)
    }
    client.pipe(browser).pipe(client)
  })
  relay.listen(0, '127.0.0.1')
  await once(relay, 'listening')
  const address = relay.address()
  assert(address && typeof address !== 'string')
  const disconnect = () => {
    online = false
    for (const socket of sockets) socket.destroy()
  }
  return {
    port: address.port,
    disconnect,
    reconnect() {
      online = true
    },
    [Symbol.dispose]() {
      disconnect()
      relay.close()
    },
  }
}

function assertToolName(row: unknown): asserts row is { toolName: string } {
  assert(row !== null && typeof row === 'object')
  assert('toolName' in row && typeof row.toolName === 'string')
}

function processExists(pid: number): boolean {
  const result = Bun.spawnSync({ cmd: ['ps', '-p', String(pid), '-o', 'pid='] })
  return result.exitCode === 0 && result.stdout.toString().trim() !== ''
}

async function pageTargetIds(cdpPort: number): Promise<Set<string>> {
  const response = await fetch(`http://127.0.0.1:${cdpPort}/json/list`, {
    signal: AbortSignal.timeout(2_000),
  })
  if (!response.ok) {
    throw new Error(
      `could not list private browser targets: ${response.status}`,
    )
  }
  const targets: unknown = await response.json()
  if (!Array.isArray(targets)) {
    throw new Error('private browser target list was not an array')
  }
  const ids = new Set<string>()
  targets.forEach((target: unknown) => {
    if (
      target !== null &&
      typeof target === 'object' &&
      'type' in target &&
      target.type === 'page' &&
      'id' in target &&
      typeof target.id === 'string'
    ) {
      ids.add(target.id)
    }
  })
  return ids
}

/** The serial case owns only page targets absent before its extra server started. */
async function closeCreatedPages(
  cdpPort: number,
  existingTargets: ReadonlySet<string>,
): Promise<void> {
  const created = [...(await pageTargetIds(cdpPort))].filter(
    (id) => !existingTargets.has(id),
  )
  for (const id of created) {
    const response = await fetch(
      `http://127.0.0.1:${cdpPort}/json/close/${encodeURIComponent(id)}`,
      { signal: AbortSignal.timeout(2_000) },
    )
    if (!response.ok && response.status !== 404) {
      throw new Error(`could not close case target ${id}: ${response.status}`)
    }
  }
  await waitUntil(
    async () => {
      const remaining = await pageTargetIds(cdpPort)
      return [...remaining].every((id) => existingTargets.has(id))
    },
    'the case-created browser targets to close',
    { timeoutMs: 5_000, intervalMs: 25 },
  )
  const remaining = await pageTargetIds(cdpPort)
  if ([...existingTargets].some((id) => !remaining.has(id))) {
    throw new Error('the case removed a pre-existing browser page target')
  }
}

/** Each modern request has no transport session; only the echoed tool handle joins runs. */
async function statelessRun(
  baseUrl: string,
  id: number,
  args: {
    code: string
    session?: string
    agentName?: string
    taskName?: string
  },
) {
  const response = await fetch(`${baseUrl}/mcp?structured=1`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json, text/event-stream',
      'mcp-protocol-version': '2026-07-28',
      'mcp-method': 'tools/call',
      'mcp-name': 'run',
    },
    body: JSON.stringify({
      jsonrpc: '2.0',
      id,
      method: 'tools/call',
      params: {
        name: 'run',
        arguments: args,
        _meta: {
          'io.modelcontextprotocol/protocolVersion': '2026-07-28',
          'io.modelcontextprotocol/clientCapabilities': {},
          'io.modelcontextprotocol/clientInfo': {
            name: 'neo-run-stateless-contract',
            version: '1.0',
          },
        },
      },
    }),
    signal: AbortSignal.timeout(120_000),
  })
  if (!response.ok) {
    throw new Error(
      `stateless run failed: ${response.status} ${await response.text()}`,
    )
  }
  if (response.headers.has('mcp-session-id')) {
    throw new Error('stateless run unexpectedly minted a transport session')
  }
  const message = await readRpcResponse(response, id)
  if (message.error) {
    throw new Error(
      `stateless run RPC failed: ${JSON.stringify(message.error)}`,
    )
  }
  const result = message.result
  if (
    result === null ||
    typeof result !== 'object' ||
    ('isError' in result && result.isError === true) ||
    !('structuredContent' in result)
  ) {
    throw new Error(
      `stateless run returned no successful value: ${JSON.stringify(result)}`,
    )
  }
  const structured = result.structuredContent
  if (
    structured === null ||
    typeof structured !== 'object' ||
    !('value' in structured) ||
    !('session' in structured) ||
    typeof structured.session !== 'string' ||
    structured.session.length === 0
  ) {
    throw new Error(
      `stateless run returned no session handle: ${JSON.stringify(result)}`,
    )
  }
  return { value: structured.value, session: structured.session }
}

export const neoRunCases: ContractCase[] = [
  {
    name: 'neo run: playwright drives a real tab',
    smoke: true,
    async run(ctx) {
      await waitUntil(
        async () =>
          !(
            await ctx.mcp.callTool('run', {
              code: 'return context.pages().map(p => p.tabId)',
            })
          ).isError,
        'the suite SDK to finish its initial tab census',
        { timeoutMs: 30_000 },
      )
      // The suite's own SDK may already hold a blank tab. Preserve every target
      // present after its read-only census, including that blank tab.
      const existingTargets = await pageTargetIds(ctx.browser.cdpPort)
      // Use a private server so we can inspect the exact PID that handled run.
      const root = await mkdtemp(join(tmpdir(), 'claw-mcp-neo-run-'))
      const homeDir = join(root, 'home')
      const resources = join(root, 'resources')
      await mkdir(join(homeDir, '.config'), { recursive: true })
      await mkdir(resources, { recursive: true })
      const serverPort = await findFreePort()
      const sidecar = join(root, 'sidecar.json')
      await writeFile(
        sidecar,
        JSON.stringify({
          ports: { server: serverPort, cdp: ctx.browser.cdpPort },
          directories: { resources },
          flags: { devMode: false },
        }),
      )
      const parent = Bun.spawn({
        cmd: [RUST_BINARY, '--config', sidecar],
        cwd: resolve(import.meta.dir, '../../../..'),
        env: {
          ...process.env,
          HOME: homeDir,
          TMPDIR: root,
          CLAW_LOG: 'info',
          USERPROFILE: homeDir,
          XDG_CONFIG_HOME: join(homeDir, '.config'),
          CLAUDE_CONFIG_DIR: homeDir,
          APPDATA: join(homeDir, 'AppData', 'Roaming'),
          LOCALAPPDATA: join(homeDir, 'AppData', 'Local'),
          BROWSERCLAW_DIR: join(root, 'browserclaw'),
          BROWSEROS_DIR: join(root, 'browseros'),
          BROWSEROS_OUTPUT_DIR: join(root, 'browseros', 'tool-output'),
          BROWSERCLAW_HOSTED_MODE: '0',
          CLAW_ANALYTICS_ENABLED: 'false',
        },
        stdin: 'ignore',
        stdout: 'ignore',
        stderr: 'inherit',
      })
      const failures: unknown[] = []
      try {
        const baseUrl = `http://127.0.0.1:${serverPort}`
        await waitUntil(
          async () => {
            if (parent.exitCode !== null) {
              throw new Error(`private claw server exited (${parent.exitCode})`)
            }
            try {
              return (
                await fetch(`${baseUrl}/system/health`, {
                  signal: AbortSignal.timeout(1_000),
                })
              ).ok
            } catch {
              return false
            }
          },
          'private claw server health',
          { timeoutMs: 30_000 },
        )
        const mcp = await McpSession.connect(baseUrl, 'neo-run-contract')
        // Until its engine answers, claw-server lists its own fallback, "run is unavailable: …".
        // Wait for that to go rather than for the SDK's opening words: the SDK owns its
        // description and rewords it, and this suite pins claw-server's text only.
        await waitUntil(
          async () => {
            const description = (await mcp.listTools()).find(
              (tool) => tool.name === 'run',
            )?.description
            return (
              description !== undefined &&
              !description.startsWith('run is unavailable')
            )
          },
          'the SDK run definition',
          { timeoutMs: 30_000 },
        )
        const url = ctx.fixture('/form.html')
        const first = await mcp.callTool('run', {
          code: `await page.goto(${JSON.stringify(url)}); return await page.title()`,
        })
        expectOk(first, 'Playwright navigation')
        if (first.structuredContent?.value !== 'Form fixture') {
          throw new Error(`unexpected title: ${JSON.stringify(first)}`)
        }
        const second = await mcp.callTool('run', { code: 'return page.url()' })
        expectOk(second, 'the session task keeps its page')
        if (second.structuredContent?.value !== url) {
          throw new Error(
            `the second run lost its page: ${JSON.stringify(second)}`,
          )
        }
        // The SDK refuses unknown arguments. Successful runs with these host
        // fields prove the MCP boundary removes them before forwarding.
        const modernFirst = await statelessRun(baseUrl, 101, {
          code: `await page.goto(${JSON.stringify(url)}); return await page.title()`,
          agentName: 'neo-stateless-agent',
          taskName: 'Stateless Playwright continuity',
        })
        if (modernFirst.value !== 'Form fixture') {
          throw new Error(
            `unexpected stateless title: ${JSON.stringify(modernFirst)}`,
          )
        }
        const modernSecond = await statelessRun(baseUrl, 102, {
          code: 'return page.url()',
          session: modernFirst.session,
        })
        if (
          modernSecond.value !== url ||
          modernSecond.session !== modernFirst.session
        ) {
          throw new Error(
            `stateless run lost its page or handle: ${JSON.stringify(modernSecond)}`,
          )
        }
        const plain = await fetch(`${baseUrl}/mcp`, {
          method: 'POST',
          headers: {
            'mcp-session-id': String(mcp.sessionId),
            'content-type': 'application/json',
            accept: 'application/json, text/event-stream',
          },
          body: JSON.stringify({
            jsonrpc: '2.0',
            id: 103,
            method: 'tools/call',
            params: {
              name: 'run',
              arguments: { code: 'return 42', timeout: 1000 },
            },
          }),
          signal: AbortSignal.timeout(10_000),
        })
        assert(plain.ok)
        const { result } = await readRpcResponse(plain, 103)
        assert(result && typeof result === 'object' && 'content' in result)
        assert(!('structuredContent' in result))
        assert(Array.isArray(result.content))
        assert.equal(result.content[0].text, '42')
        assert.equal(parent.exitCode, null)
        const children = Bun.spawnSync({
          cmd: ['pgrep', '-P', String(parent.pid)],
        })
        // pgrep exits 1 when there are no matches.
        assert.equal(
          children.exitCode,
          1,
          `expected no child processes after run: ${children.stdout} ${children.stderr}`,
        )
        const state = join(root, 'browserclaw')
        const files = await readdir(join(state, 'claw-sdk'))
        assert(
          !files.some((name) =>
            /^(neo-.*|run-tool|settings)\.json$/.test(name),
          ),
        )
        assert(
          !(await readdir(root)).some((name) => name.startsWith('neo-host-')),
        )
        assert(!(await readdir(state)).includes('host.sock'))
        const logs = join(state, 'logs')
        await waitUntil(async () => {
          for (const name of await readdir(logs)) {
            if (!name.startsWith('claw-server.log')) continue
            const log = await readFile(join(logs, name), 'utf8')
            if (log.includes('connected to the browser over CDP')) return true
          }
          return false
        }, 'the SDK connection in claw-server logs')
        await mcp.close()
      } catch (error) {
        failures.push(error)
      }
      try {
        if (parent.exitCode === null) parent.kill(9)
        await parent.exited
      } catch (error) {
        failures.push(error)
      }
      try {
        if (await ctx.browser.isRunning()) {
          await closeCreatedPages(ctx.browser.cdpPort, existingTargets)
        }
      } catch (error) {
        failures.push(error)
      }
      try {
        await rm(root, { recursive: true, force: true })
      } catch (error) {
        failures.push(error)
      }
      if (failures.length === 1) throw failures[0]
      if (failures.length > 1) {
        throw new AggregateError(failures, 'Neo run case and cleanup failed')
      }
    },
  },
  {
    name: "neo run: a session's tabs are claimed and grouped",
    async run(ctx) {
      const session = await ctx.openSession('codex')
      await waitUntil(
        async () =>
          !(
            await session.callTool('run', {
              code: 'return context.pages().map(p => p.tabId)',
            })
          ).isError,
        'the SDK browser link',
        { timeoutMs: 30_000 },
      )
      const existingTargets = await pageTargetIds(ctx.browser.cdpPort)
      const failures: unknown[] = []
      try {
        // Use the implicit host task so tasks=[] replies must still project its tabs.
        const opened = await session.callTool('run', {
          code: `const first = await context.newPage();
const second = await context.newPage();
await first.goto(${JSON.stringify(ctx.fixture('/form.html'))});
await second.goto(${JSON.stringify(ctx.fixture('/dynamic.html'))});
return [first.tabId, second.tabId]`,
        })
        expectOk(opened, 'opening two session tabs')
        const ids = opened.structuredContent?.value
        assert(Array.isArray(ids), 'run must return the two native tab ids')
        assert.equal(ids.length, 2)
        const tabIds = ids.map((id: unknown) => {
          assert(typeof id === 'number' && Number.isSafeInteger(id))
          return id
        })
        const firstTabId = tabIds[0]
        assert(firstTabId !== undefined)
        assert.notEqual(firstTabId, tabIds[1])

        const readGroups = async () => {
          const result = await privateBrowserCommand(
            ctx.browser.cdpPort,
            'Browser.getTabGroups',
          )
          assert(result !== null && typeof result === 'object')
          assert('groups' in result && Array.isArray(result.groups))
          return result.groups.map((group: unknown) => {
            assert(group !== null && typeof group === 'object')
            assert('groupId' in group && typeof group.groupId === 'string')
            assert('title' in group && typeof group.title === 'string')
            assert('tabIds' in group && Array.isArray(group.tabIds))
            const members = group.tabIds.map((id: unknown) => {
              assert(typeof id === 'number' && Number.isSafeInteger(id))
              return id
            })
            return {
              groupId: group.groupId,
              title: group.title,
              tabIds: members,
            }
          })
        }
        await waitUntil(async () => {
          const groups = await readGroups()
          const matching = groups.filter((group) =>
            tabIds.some((id) => group.tabIds.includes(id)),
          )
          return (
            matching.length === 1 &&
            matching[0]?.title.startsWith('codex/') === true &&
            tabIds.every((id) => matching[0]?.tabIds.includes(id))
          )
        }, 'both session tabs in one codex/task group')

        await waitUntil(async () => {
          const response = await apiGet(
            ctx.server,
            '/api/v1/sessions?status=live',
          )
          assert(
            response.ok,
            `cockpit session list failed (${response.status})`,
          )
          const result: unknown = await response.json()
          assert(result !== null && typeof result === 'object')
          assert('items' in result && Array.isArray(result.items))
          const own: unknown = result.items.find(
            (item: unknown) =>
              item !== null &&
              typeof item === 'object' &&
              'sessionId' in item &&
              item.sessionId === session.sessionId,
          )
          if (own === undefined) return false
          assert(own !== null && typeof own === 'object')
          assert(
            'live' in own && own.live !== null && typeof own.live === 'object',
          )
          assert(
            'browserTabs' in own.live && Array.isArray(own.live.browserTabs),
          )
          const claimed = own.live.browserTabs.map((tab: unknown) => {
            assert(tab !== null && typeof tab === 'object')
            assert(
              'browserTabId' in tab && typeof tab.browserTabId === 'number',
            )
            if (tabIds.includes(tab.browserTabId)) {
              assert('toolCount' in tab)
              assert.equal(
                tab.toolCount,
                1,
                'one run counted twice for a new tab',
              )
            }
            return tab.browserTabId
          })
          return tabIds.every((id) => claimed.includes(id))
        }, 'the cockpit to list both tabs for the session')

        // A second CDP client represents an agent's explicit placement. Future
        // host reconciliation must leave an already-claimed tab in that group.
        const regrouped = await privateBrowserCommand(
          ctx.browser.cdpPort,
          'Browser.createTabGroup',
          { tabIds: [firstTabId], title: 'agent placement' },
        )
        assert(regrouped !== null && typeof regrouped === 'object')
        assert('group' in regrouped && regrouped.group !== null)
        assert(
          typeof regrouped.group === 'object' && 'groupId' in regrouped.group,
        )
        const explicitGroupId = regrouped.group.groupId
        assert(typeof explicitGroupId === 'string')
        const later = await session.callTool('run', {
          code: 'return context.pages().map(p => p.tabId)',
        })
        expectOk(later, 'a later run after explicit regrouping')
        const groups = await readGroups()
        assert(
          groups.some(
            (group) =>
              group.groupId === explicitGroupId &&
              group.title === 'agent placement' &&
              group.tabIds.includes(firstTabId),
          ),
          'a later run moved or renamed the explicitly grouped tab',
        )
      } catch (error) {
        failures.push(error)
      }
      try {
        if (await ctx.browser.isRunning()) {
          await closeCreatedPages(ctx.browser.cdpPort, existingTargets)
        }
      } catch (error) {
        failures.push(error)
      }
      if (failures.length === 1) throw failures[0]
      if (failures.length > 1) {
        throw new AggregateError(
          failures,
          'Neo grouping case and cleanup failed',
        )
      }
    },
  },
  {
    name: 'neo run: three steps reach the cockpit with redacted values',
    async run(ctx) {
      const session = await ctx.openSession('neo-steps-contract')
      // Resolve the lazy implicit page before counting this run's three calls.
      await waitUntil(
        async () =>
          !(
            await session.callTool('run', { code: 'return await page.title()' })
          ).isError,
        'the SDK browser link',
        { timeoutMs: 30_000 },
      )
      const secret = 'c8-private-typed-value'
      const result = await session.callTool('run', {
        code: `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))});
await page.locator('input').first().fill(${JSON.stringify(secret)});
return await page.title()`,
      })
      expectOk(result, 'a three-step run')
      assert(
        '_meta' in result &&
          result._meta !== null &&
          typeof result._meta === 'object',
      )
      assert('com.browseros.neo/run' in result._meta)
      const sdkRun = result._meta['com.browseros.neo/run']
      assert(
        sdkRun !== null &&
          typeof sdkRun === 'object' &&
          'id' in sdkRun &&
          typeof sdkRun.id === 'string',
      )
      await waitUntil(async () => {
        const response = await apiGet(
          ctx.server,
          `/api/v1/sessions/${session.sessionId}`,
        )
        assert(response.ok)
        const detail: unknown = await response.json()
        assert(detail !== null && typeof detail === 'object')
        assert('session' in detail && detail.session !== null)
        assert(typeof detail.session === 'object')
        assert(
          'tokenUsage' in detail.session,
          'child rows disabled token accounting',
        )
        assert('dispatches' in detail && Array.isArray(detail.dispatches))
        const rows = detail.dispatches.map((row: unknown) => {
          assertToolName(row)
          assert('dispatchKey' in row && typeof row.dispatchKey === 'string')
          return row
        })
        // Match this run explicitly while waiting for async audit persistence.
        // Every visible child must already have its actual parent in the route.
        for (const row of rows) {
          if (
            'parentDispatchId' in row &&
            typeof row.parentDispatchId === 'string'
          ) {
            assert(
              rows.some(
                (parent) => parent.dispatchKey === row.parentDispatchId,
              ),
              'a child appeared before its parent',
            )
          }
        }
        const parent = rows.find((row) => {
          if (
            row.toolName !== 'run' ||
            !('resultMeta' in row) ||
            typeof row.resultMeta !== 'string'
          )
            return false
          const metadata: unknown = JSON.parse(row.resultMeta)
          return (
            metadata !== null &&
            typeof metadata === 'object' &&
            'sdkRunId' in metadata &&
            metadata.sdkRunId === sdkRun.id
          )
        })
        if (!parent) return false
        const children = rows.filter(
          (row) =>
            'parentDispatchId' in row &&
            row.parentDispatchId === parent.dispatchKey,
        )
        if (children.length < 3) return false
        assert(
          'site' in detail.session &&
            detail.session.site === new URL(ctx.fixture('/form.html')).hostname,
          'SDK task must retain only the site host for skill drafting',
        )
        assert.equal(
          children.length,
          3,
          JSON.stringify(
            rows.map((row) => ({
              tool: row.toolName,
              key: row.dispatchKey,
              parent: 'parentDispatchId' in row ? row.parentDispatchId : null,
            })),
          ),
        )
        assert.deepEqual(children.map((row) => row.toolName).sort(), [
          'input.fill',
          'nav.goto',
          'read',
        ])
        assert(!JSON.stringify([parent, ...children]).includes(secret))
        for (const row of [parent, ...children]) {
          assert('argsJson' in row && typeof row.argsJson === 'string')
          assert(row.argsJson.includes('[redacted]'))
          assert(!('url' in row) || row.url === null)
          assert(!('title' in row) || row.title === null)
        }
        const displayed = describeSteps(
          [parent, ...children].map((row) => {
            assert('dispatchId' in row && typeof row.dispatchId === 'number')
            assert('createdAt' in row && typeof row.createdAt === 'number')
            assert('slug' in row && typeof row.slug === 'string')
            assert('label' in row && typeof row.label === 'string')
            assert('sessionId' in row && typeof row.sessionId === 'string')
            assert('argsJson' in row && typeof row.argsJson === 'string')
            return {
              dispatchId: row.dispatchId,
              createdAt: row.createdAt,
              slug: row.slug,
              label: row.label,
              sessionId: row.sessionId,
              toolName: row.toolName,
              argsJson: row.argsJson,
            }
          }),
        )
        assert.deepEqual(
          displayed.steps.map((step) => step.sentence),
          ['Opened a new page', 'Typed into the page', 'Read the page'],
        )
        return true
      }, 'one run parent and three redacted child steps in the cockpit session')
      expectOk(
        await session.callTool('run', {
          code: `try { await __neo.invoke(${JSON.stringify(secret)}, {}); } catch {} return 1`,
        }),
      )
      await waitUntil(async () => {
        const response = await apiGet(
          ctx.server,
          `/api/v1/sessions/${session.sessionId}`,
        )
        const detail: unknown = await response.json()
        assert(
          !JSON.stringify(detail).includes(secret),
          'unknown operation name escaped redaction',
        )
        assert(detail !== null && typeof detail === 'object')
        assert('dispatches' in detail && Array.isArray(detail.dispatches))
        return detail.dispatches.some(
          (row: unknown) =>
            row !== null &&
            typeof row === 'object' &&
            'toolName' in row &&
            row.toolName === 'sdk.operation',
        )
      }, 'a redacted unknown operation row')
    },
  },
  {
    name: 'neo run: a large screenshot is an MCP image',
    async run(ctx) {
      const session = await ctx.openSession('neo-large-picture')
      await waitUntil(
        async () =>
          !(
            await session.callTool('run', { code: 'return await page.title()' })
          ).isError,
        'the SDK browser link',
        { timeoutMs: 30_000 },
      )
      const result = await session.callTool('run', {
        code: `await page.setViewportSize({width:1000,height:800});
await page.setContent("<canvas id=c width=900 height=700></canvas><script>const g=document.querySelector('#c').getContext('2d');const d=g.createImageData(900,700);let seed=123;for(let i=0;i<d.data.length;i++){seed=(1664525*seed+1013904223)>>>0;d.data[i]=i%4===3?255:seed>>>24;}g.putImageData(d,0,0);</script>");
return await page.screenshot({clip: {x:0,y:0,width:900,height:700}})`,
      })
      expectOk(result, 'large screenshot')
      const image = result.content.find((block) => block.type === 'image')
      assert(image, 'the SDK blob was not returned as an MCP image')
      assert.equal(image.mimeType, 'image/png')
      assert(typeof image.data === 'string')
      const bytes = Buffer.from(image.data, 'base64')
      assert(
        bytes.length >= 700_000,
        `expected at least 700 KB, got ${bytes.length}`,
      )
      assert(
        bytes
          .subarray(0, 8)
          .equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])),
      )
      assert.equal(
        result.structuredContent?.value,
        `[image at content[${result.content.indexOf(image)}] (image/png)]`,
      )
      assert(
        !result.content.some((block) =>
          block.text?.includes('Blob bytes are not available'),
        ),
      )
      const missing = await session.callTool('run', {
        code: 'return {"$neo":"blob", id:"b99", size:700000}',
      })
      expectOk(missing, 'a missing output blob must not fail the run')
      assert.deepEqual(missing.structuredContent?.value, {
        $neo: 'blob',
        id: 'b99',
        size: 700000,
      })
      assert(
        missing.content.some((block) =>
          block.text?.includes('Blob bytes are not available'),
        ),
      )
    },
  },
  // Only macOS keeps a browser running with no windows. On Linux the last
  // window closes the browser, so the state this recovery tests cannot exist.
  ...(process.platform === 'darwin'
    ? [
        {
          name: 'neo run: reopens one inactive Default window after all windows close',
          headless: false,
          async run(ctx) {
            const windows = async () => {
              const result = await privateBrowserCommand(
                ctx.browser.cdpPort,
                'Browser.getWindows',
              )
              assert(result !== null && typeof result === 'object')
              assert('windows' in result && Array.isArray(result.windows))
              return result.windows.map((window: unknown) => {
                assert(window !== null && typeof window === 'object')
                assert(
                  'windowId' in window && typeof window.windowId === 'number',
                )
                assert(
                  'windowType' in window &&
                    typeof window.windowType === 'string',
                )
                assert(
                  'isActive' in window && typeof window.isActive === 'boolean',
                )
                assert('browserContextId' in window)
                return {
                  id: window.windowId,
                  type: window.windowType,
                  active: window.isActive,
                  profile: window.browserContextId,
                }
              })
            }
            const closeWindows = async () => {
              // The launcher gives this case its own headed profile and CDP port.
              // Closing every window models macOS without touching a signed-in browser.
              for (const window of await windows()) {
                await privateBrowserCommand(
                  ctx.browser.cdpPort,
                  'Browser.closeWindow',
                  { windowId: window.id },
                )
              }
              await waitUntil(
                async () => (await windows()).length === 0,
                'all private windows to close',
              )
            }
            const openPage = async (session: McpSession) => {
              const result = await session.callTool('run', {
                code: 'const p = await context.newPage(); return p.tabId',
              })
              expectOk(result, 'opening a page with no browser window')
              const id = result.structuredContent?.value
              assert(typeof id === 'number' && Number.isSafeInteger(id))
              return id
            }

            // The generic suite sidecar has no native version. This case exercises
            // profile-routed recovery on a browser that supports profile targeting.
            const server = await startRustServer(ctx.browser.cdpPort, {
              env: { CLAW_NATIVE_BROWSEROS_VERSION: '0.51.1.3' },
            })
            const sessions: McpSession[] = []
            try {
              const primary = await McpSession.connect(
                server.baseUrl,
                'neo-window',
              )
              sessions.push(primary)
              await waitUntil(
                async () => {
                  const result = await primary.callTool('run', {
                    code: 'return (await context.pages()).map(p => p.tabId)',
                  })
                  return (
                    !result.isError &&
                    Array.isArray(result.structuredContent?.value)
                  )
                },
                'the private SDK to attach before closing its windows',
                { timeoutMs: 30_000, intervalMs: 100 },
              )
              await closeWindows()
              await openPage(primary)
              const reopened = await windows()
              assert.equal(
                reopened.length,
                1,
                'run must reopen exactly one window',
              )
              const window = reopened[0]
              assert(window)
              assert.equal(window.type, 'normal')
              assert.equal(window.profile, 'Default')
              assert.equal(
                window.active,
                false,
                'recovery must not activate the window',
              )
              await openPage(primary)
              assert.deepEqual(
                (await windows()).map((item) => item.id),
                [window.id],
                'a run with a window must reuse it',
              )

              const second = await McpSession.connect(
                server.baseUrl,
                'neo-window-concurrent',
              )
              sessions.push(second)
              await closeWindows()
              const ids = await Promise.all([
                openPage(primary),
                openPage(second),
              ])
              assert.notEqual(ids[0], ids[1])
              assert.equal(
                (await windows()).length,
                1,
                'concurrent runs must reopen one window',
              )
            } finally {
              try {
                for (const session of sessions) await session.close()
              } finally {
                await server.stop()
              }
            }
          },
        } satisfies ContractCase,
      ]
    : []),
  {
    name: 'neo run: readiness follows browser recovery while health stays live',
    async run(ctx) {
      const existingTargets = await pageTargetIds(ctx.browser.cdpPort)
      const root = await mkdtemp(join(tmpdir(), 'claw-mcp-neo-ready-'))
      const homeDir = join(root, 'home')
      const resources = join(root, 'resources')
      await mkdir(join(homeDir, '.config'), { recursive: true })
      await mkdir(resources, { recursive: true })
      using relay = await cdpRelay(ctx.browser.cdpPort)
      const serverPort = await findFreePort()
      const sidecar = join(root, 'sidecar.json')
      await writeFile(
        sidecar,
        JSON.stringify({
          ports: { server: serverPort, cdp: relay.port },
          directories: { resources },
          flags: { devMode: false },
        }),
      )
      const parent = Bun.spawn({
        cmd: [RUST_BINARY, '--config', sidecar],
        cwd: resolve(import.meta.dir, '../../../..'),
        env: {
          ...process.env,
          HOME: homeDir,
          USERPROFILE: homeDir,
          XDG_CONFIG_HOME: join(homeDir, '.config'),
          CLAUDE_CONFIG_DIR: homeDir,
          APPDATA: join(homeDir, 'AppData', 'Roaming'),
          LOCALAPPDATA: join(homeDir, 'AppData', 'Local'),
          BROWSERCLAW_DIR: join(root, 'browserclaw'),
          BROWSEROS_DIR: join(root, 'browseros'),
          BROWSEROS_OUTPUT_DIR: join(root, 'browseros', 'tool-output'),
          BROWSERCLAW_HOSTED_MODE: '0',
          CLAW_ANALYTICS_ENABLED: 'false',
        },
        stdin: 'ignore',
        stdout: 'ignore',
        stderr: 'inherit',
      })
      const baseUrl = `http://127.0.0.1:${serverPort}`
      const get = (path: string) =>
        fetch(`${baseUrl}${path}`, { signal: AbortSignal.timeout(1_000) })
      const failures: unknown[] = []
      let mcp: McpSession | undefined
      try {
        await waitUntil(
          async () => {
            assert.equal(parent.exitCode, null, 'private claw server exited')
            try {
              return (await get('/system/ready')).ok
            } catch {
              return false
            }
          },
          'the private server to be ready',
          { timeoutMs: 30_000 },
        )
        const session = await McpSession.connect(baseUrl, 'neo-ready-contract')
        mcp = session
        await waitUntil(
          async () =>
            !(await session.callTool('run', { code: 'return 1' })).isError,
          'the private engine to execute run',
          { timeoutMs: 30_000 },
        )
        const run = (await session.listTools()).find(
          (tool) => tool.name === 'run',
        )
        assert(run)
        const assertLive = async () => {
          assert.equal(
            parent.exitCode,
            null,
            'browser recovery replaced the host',
          )
          assert(
            processExists(parent.pid),
            'the recorded host PID must stay live',
          )
          const response = await get('/system/health')
          assert.equal(response.status, 200)
          const body: unknown = await response.json()
          assert(body && typeof body === 'object' && 'status' in body)
          assert.equal(body.status, 'ok')
        }
        await assertLive()
        relay.disconnect()
        await waitUntil(
          async () => {
            await assertLive()
            const result = await session.callTool('run', { code: 'return 1' })
            return (
              result.isError === true &&
              /run is unavailable: .*(?:browser|cdp)/i.test(textOf(result))
            )
          },
          'run to report the browser link is down',
          { timeoutMs: 5_000, intervalMs: 25 },
        )
        const script = { code: 'console.log("script started"); return 1' }
        const outage = await session.callTool('run', script)
        const error = {
          code: 'browser_unavailable',
          owner: 'neo',
          retryable: true,
          message: 'the browser is not connected yet; retry in a few seconds',
        }
        expect(outage).toMatchObject({
          isError: true,
          structuredContent: { error },
          _meta: {
            'com.browseros.neo/run': {
              id: expect.stringMatching(
                /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
              ),
              status: 'error',
              effects: 'none',
              error,
            },
          },
        })
        assert.match(textOf(outage), /run is unavailable: .*browser/i)
        assert.match(textOf(outage), /retry in a few seconds/i)
        assert.doesNotMatch(textOf(outage), /script started/)
        assert.deepEqual(
          (await session.listTools()).find((tool) => tool.name === 'run'),
          run,
          'a browser outage must preserve the run definition',
        )
        assert.equal(
          (await get('/system/ready')).status,
          503,
          'readiness must fail while the browser is disconnected',
        )
        relay.reconnect()
        await waitUntil(
          async () => {
            await assertLive()
            const result = await session.callTool('run', script)
            if (result.isError) return false
            assert.match(textOf(result), /script started/)
            assert.equal(result.structuredContent?.value, 1)
            return (await get('/system/ready')).status === 200
          },
          'the same MCP session and readiness to recover',
          { timeoutMs: 30_000, intervalMs: 25 },
        )
      } catch (error) {
        failures.push(error)
      }
      try {
        await mcp?.close()
      } catch (error) {
        failures.push(error)
      }
      try {
        if (parent.exitCode === null) parent.kill(9)
        await parent.exited
      } catch (error) {
        failures.push(error)
      }
      try {
        if (await ctx.browser.isRunning()) {
          await closeCreatedPages(ctx.browser.cdpPort, existingTargets)
        }
      } catch (error) {
        failures.push(error)
      }
      try {
        await rm(root, { recursive: true, force: true })
      } catch (error) {
        failures.push(error)
      }
      if (failures.length === 1) throw failures[0]
      if (failures.length > 1) {
        throw new AggregateError(failures, 'Readiness case and cleanup failed')
      }
    },
  },
  {
    name: 'neo run: writes to foreign tabs carry an advisory notice',
    async run(ctx) {
      const session = await ctx.openSession('neo-ownership-caller')
      const url = ctx.fixture('/form.html')
      await waitUntil(
        async () =>
          !(
            await session.callTool('run', {
              code: `await page.goto(${JSON.stringify(url)}); return 1`,
            })
          ).isError,
        'the SDK browser link',
        { timeoutMs: 30_000 },
      )
      const userUrl = `${url}?user-tab=${crypto.randomUUID()}`
      // Native creation bypasses the SDK's task holder, just as a user tab does.
      const target = await privateBrowserCommand(
        ctx.browser.cdpPort,
        'Target.createTarget',
        { url: userUrl },
      )
      assert(target !== null && typeof target === 'object')
      assert('targetId' in target && typeof target.targetId === 'string')
      try {
        let userTab: number | undefined
        await waitUntil(async () => {
          const result = await session.callTool('run', {
            code: `return context.pages().find(p => p.url() === ${JSON.stringify(userUrl)})?.tabId`,
          })
          if (typeof result.structuredContent?.value !== 'number') return false
          userTab = result.structuredContent.value
          return true
        }, 'the SDK census of the user-created tab')
        assert(userTab !== undefined)
        const userPage = `context.pages().find(p => p.tabId === ${userTab})`
        const read = await session.callTool('run', {
          code: `return await ${userPage}.title()`,
        })
        expectOk(read, 'reading a user tab')
        assert(!textOf(read).includes('not yours'))
        const clicked = await session.callTool('run', {
          code: `const p = ${userPage}; await p.getByRole('button', {name:'Apply',exact:true}).click(); await p.getByRole('button', {name:'Apply',exact:true}).click(); return 1`,
        })
        expectOk(clicked, 'clicking a user tab remains allowed')
        assert(textOf(clicked).includes('tabs that are not yours'))
        assert(textOf(clicked).includes('the user'))
        assert(textOf(clicked).includes('You are allowed to use'))
        assert.equal(
          textOf(clicked).split(`tab ${userTab} belongs`).length - 1,
          1,
        )
        const own = await session.callTool('run', {
          code: "await page.getByRole('button', {name:'Apply',exact:true}).click(); return 1",
        })
        expectOk(own, 'clicking an owned tab')
        assert(!textOf(own).includes('not yours'))
        const other = await ctx.openSession('neo-other-agent')
        const opened = await other.callTool('run', {
          code: `await page.goto(${JSON.stringify(url)}); return page.tabId`,
        })
        expectOk(opened, 'another agent opening its own tab')
        const otherTab = opened.structuredContent?.value
        assert(typeof otherTab === 'number')
        const otherPage = `context.pages().find(p => p.tabId === ${otherTab})`
        const borrowed = await session.callTool('run', {
          code: `await ${otherPage}.getByRole('button', {name:'Apply',exact:true}).click(); return 1`,
        })
        expectOk(borrowed, 'clicking another agent tab remains allowed')
        assert(textOf(borrowed).includes('tabs that are not yours'))
        assert(textOf(borrowed).includes('another agent'))
        const unsent = await session.callTool('run', {
          code: `await ${otherPage}.locator('#missing-c8-element').click({timeout:50})`,
        })
        assert(unsent.isError)
        assert(
          !textOf(unsent).includes('not yours'),
          'an unsent write produced an ownership notice',
        )
      } finally {
        await privateBrowserCommand(ctx.browser.cdpPort, 'Target.closeTarget', {
          targetId: target.targetId,
        })
      }
    },
  },
  {
    name: 'neo run: replay retains the created tab checkpoint across two runs',
    async run(ctx) {
      const recorderScript = resolve(
        Bun.resolveSync(
          'rrweb',
          resolve(import.meta.dir, '../../../../apps/claw-app'),
        ),
        '../rrweb.umd.min.cjs',
      )
      // The launcher disables extensions. Capture real rrweb events in its
      // private page, then deliver them through the recorder's production route.
      const scripts = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        fetch: () =>
          new Response(Bun.file(recorderScript), {
            headers: { 'content-type': 'text/javascript' },
          }),
      })
      const recorderUrl = JSON.stringify(
        `http://127.0.0.1:${scripts.port}/rrweb.js`,
      )
      const startRecorder = `await p.addScriptTag({url: ${recorderUrl}});
await p.evaluate(() => {
  window.__replayEvents = [];
  window.__stopReplay = rrweb.record({
    emit: event => window.__replayEvents.push(event),
    maskAllInputs: true
  });
});`
      const database = new Database(
        resolve(ctx.server.homeDir, '../browserclaw/browserclaw.sqlite'),
        { readonly: true },
      )
      function recordingBatch(value: unknown) {
        assert(Array.isArray(value))
        return value.map((event: unknown) => {
          assert(event !== null && typeof event === 'object')
          assert('timestamp' in event && typeof event.timestamp === 'number')
          assert('type' in event && typeof event.type === 'number')
          assert('data' in event)
          return { ts: event.timestamp, type: event.type, data: event.data }
        })
      }
      async function ingest(
        tabId: number,
        documentId: string,
        batch: ReturnType<typeof recordingBatch>,
      ) {
        assert(batch.length > 0, 'the browser recorder captured no events')
        const response = await fetch(
          `${ctx.server.baseUrl}/api/v1/recordings/events`,
          {
            method: 'POST',
            headers: {
              'content-type': 'application/x-ndjson',
              'x-recording-tab-id': String(tabId),
              'x-recording-document-id': documentId,
              'x-recording-batch-id': crypto.randomUUID(),
            },
            body: batch.map((event) => JSON.stringify(event)).join('\n'),
            signal: AbortSignal.timeout(10_000),
          },
        )
        assert(response.ok, `recording ingest failed (${response.status})`)
      }
      async function exportedEvents(session: McpSession) {
        const response = await apiGet(
          ctx.server,
          `/api/v1/sessions/${session.sessionId}/recording/events`,
        )
        assert(response.ok)
        return (await response.text())
          .split('\n')
          .filter(Boolean)
          .map((line) => {
            const event: unknown = JSON.parse(line)
            assert(event !== null && typeof event === 'object')
            assert('type' in event && typeof event.type === 'number')
            assert('ts' in event && typeof event.ts === 'number')
            assert('tabId' in event && typeof event.tabId === 'number')
            return event
          })
      }
      try {
        for (const opener of ['explicit', 'default']) {
          const session = await ctx.openSession(`neo-replay-${opener}`)
          const documentId = crypto.randomUUID().replaceAll('-', '')
          const events: ReturnType<typeof recordingBatch> = []
          let tabId: number | undefined
          for (let run = 0; run < 2; run += 1) {
            const setup =
              run === 0
                ? `${opener === 'explicit' ? 'const p = await context.newPage();' : 'const p = page;'}
await p.goto(${JSON.stringify(ctx.fixture('/form.html'))});
${startRecorder}`
                : `const p = context.pages().find(p => p.tabId === ${tabId});`
            const result = await session.callTool('run', {
              code: `${setup}
await p.locator('#name').fill('Replay run ${run + 1}');
await p.getByRole('button', {name: 'Submit', exact: true}).click();
return { tabId: p.tabId, events: await p.evaluate(() => window.__replayEvents.splice(0)) };`,
            })
            expectOk(result, `${opener} page replay run ${run + 1}`)
            const value = result.structuredContent?.value
            assert(value !== null && typeof value === 'object')
            assert('tabId' in value && typeof value.tabId === 'number')
            assert('events' in value)
            tabId = value.tabId
            const batch = recordingBatch(value.events)
            events.push(...batch)
            await ingest(tabId, documentId, batch)
          }
          await session.close()
          await waitUntil(async () => {
            const response = await apiGet(
              ctx.server,
              `/api/v1/sessions/${session.sessionId}/recording`,
            )
            assert(response.ok)
            const metadata: unknown = await response.json()
            assert(metadata !== null && typeof metadata === 'object')
            return 'hasData' in metadata && metadata.hasData === true
          }, `the closed ${opener} page session recording metadata`)
          const exported = await exportedEvents(session)
          assert(exported.length > 0, 'the session exported an empty replay')
          assert.deepEqual(
            exported.slice(0, 2).map((event) => event.type),
            [4, 2],
            `${opener} page replay must start with metadata and a full snapshot`,
          )
          assert.deepEqual(
            exported.map((event) => event.ts),
            events.map((event) => event.ts),
            'the two-run replay must retain every event from the task-created tab',
          )
          assert(session.sessionId !== undefined && tabId !== undefined)
          const claim = database
            .query<{ claimed_at: number }, [string, number]>(
              'SELECT claimed_at FROM session_tabs WHERE session_id = ? AND tab_id = ?',
            )
            .get(session.sessionId, tabId)
          const run = database
            .query<{ created_at: number | null }, [string]>(
              "SELECT MIN(created_at) AS created_at FROM tool_dispatches WHERE session_id = ? AND tool_name = 'run'",
            )
            .get(session.sessionId)
          const checkpoint = events.find((event) => event.type === 2)
          assert(claim && run && checkpoint)
          assert(run.created_at !== null)
          assert(run.created_at <= claim.claimed_at)
          assert(claim.claimed_at <= checkpoint.ts)
        }

        const session = await ctx.openSession('neo-replay-privacy')
        const userUrl = `${ctx.fixture('/form.html')}?private=${crypto.randomUUID()}`
        // Native creation and typing precede every SDK write, so this page has
        // no task holder whose provenance could admit it into a session replay.
        const target = await privateBrowserCommand(
          ctx.browser.cdpPort,
          'Target.createTarget',
          { url: userUrl },
        )
        assert(target !== null && typeof target === 'object')
        assert('targetId' in target && typeof target.targetId === 'string')
        try {
          const targetId = target.targetId
          await waitUntil(async () => {
            const readiness = await privateBrowserCommand(
              ctx.browser.cdpPort,
              'Runtime.evaluate',
              {
                expression:
                  "document.readyState !== 'loading' && !!document.querySelector('#name')",
                returnByValue: true,
              },
              targetId,
            )
            assert(readiness !== null && typeof readiness === 'object')
            assert('result' in readiness && readiness.result !== null)
            assert(typeof readiness.result === 'object')
            return (
              'value' in readiness.result && readiness.result.value === true
            )
          }, 'the native user tab form')
          const started = await privateBrowserCommand(
            ctx.browser.cdpPort,
            'Runtime.evaluate',
            {
              expression: `(async () => {
  await new Promise((resolve, reject) => {
    const script = document.createElement('script');
    script.src = ${recorderUrl};
    script.onload = resolve;
    script.onerror = reject;
    document.head.append(script);
  });
  window.__replayEvents = [];
  window.__stopReplay = rrweb.record({emit: event => window.__replayEvents.push(event)});
  document.querySelector('#name').focus();
})()`,
              awaitPromise: true,
            },
            targetId,
          )
          assert(started !== null && typeof started === 'object')
          assert(!('exceptionDetails' in started), JSON.stringify(started))
          await privateBrowserCommand(
            ctx.browser.cdpPort,
            'Input.insertText',
            { text: 'private user text' },
            targetId,
          )
          const result = await session.callTool('run', {
            code: `const p = context.pages().find(p => p.url() === ${JSON.stringify(userUrl)});
await p.locator('#name').fill('session write');
return p.tabId;`,
          })
          expectOk(result, 'writing a pre-existing user tab')
          const tabId = result.structuredContent?.value
          assert(typeof tabId === 'number')
          const captured = await privateBrowserCommand(
            ctx.browser.cdpPort,
            'Runtime.evaluate',
            {
              expression: 'window.__stopReplay(); window.__replayEvents',
              returnByValue: true,
            },
            targetId,
          )
          assert(captured !== null && typeof captured === 'object')
          assert('result' in captured && captured.result !== null)
          assert(
            typeof captured.result === 'object' && 'value' in captured.result,
          )
          const batch = recordingBatch(captured.result.value)
          assert(JSON.stringify(batch).includes('private user text'))
          await ingest(tabId, crypto.randomUUID().replaceAll('-', ''), batch)
          await session.close()
          assert(session.sessionId !== undefined)
          assert.equal(
            database
              .query<{ count: number }, [string, number]>(
                'SELECT COUNT(*) AS count FROM session_tabs WHERE session_id = ? AND tab_id = ?',
              )
              .get(session.sessionId, tabId)?.count,
            0,
            'writing a user tab must not create a session ownership window',
          )
          assert.deepEqual(
            await exportedEvents(session),
            [],
            'a session replay must not expose any event from the user tab',
          )
        } finally {
          await privateBrowserCommand(
            ctx.browser.cdpPort,
            'Target.closeTarget',
            {
              targetId: target.targetId,
            },
          )
        }
      } finally {
        database.close()
        await scripts.stop(true)
      }
    },
  },
  {
    name: 'neo run: history keeps a declared task name after disconnect',
    async run(ctx) {
      for (const named of [true, false]) {
        const session = await ctx.openSession('neo-history-contract')
        expectOk(
          await session.callTool('run', {
            code: named
              ? "await neo.createTask('Submit Local Request!'); return await page.title()"
              : 'return await page.title()',
          }),
          'history task run',
        )
        const liveResponse = await apiGet(
          ctx.server,
          `/api/v1/sessions/${session.sessionId}`,
        )
        assert(liveResponse.ok)
        const live: unknown = await liveResponse.json()
        assert(live !== null && typeof live === 'object')
        assert('session' in live && live.session !== null)
        assert(typeof live.session === 'object')
        if (named) {
          assert('name' in live.session)
          assert.equal(live.session.name, 'submit-local-request')
        }
        assert((await session.close()).ok, 'MCP session DELETE failed')
        // Transport teardown and its audit write complete asynchronously. Check
        // both History routes only after they stop projecting the live label.
        await waitUntil(async () => {
          const response = await apiGet(ctx.server, '/api/v1/sessions')
          assert(response.ok)
          const history: unknown = await response.json()
          assert(history !== null && typeof history === 'object')
          assert('items' in history && Array.isArray(history.items))
          const item: unknown = history.items.find(
            (row: unknown) =>
              row !== null &&
              typeof row === 'object' &&
              'sessionId' in row &&
              row.sessionId === session.sessionId,
          )
          if (item === undefined) return false
          assert(item !== null && typeof item === 'object')
          assert('status' in item)
          if (item.status === 'live') return false
          assert('name' in item)
          assert.equal(
            item.name,
            named ? 'submit-local-request' : 'Session on neo-history-contract',
          )
          const detailResponse = await apiGet(
            ctx.server,
            `/api/v1/sessions/${session.sessionId}`,
          )
          assert(detailResponse.ok)
          const detail: unknown = await detailResponse.json()
          assert(detail !== null && typeof detail === 'object')
          assert('session' in detail && detail.session !== null)
          assert(typeof detail.session === 'object' && 'name' in detail.session)
          assert.equal(detail.session.name, item.name)
          return true
        }, 'the closed task name in History')
      }
    },
  },
  {
    name: 'neo run: history shows each page opening once',
    async run(ctx) {
      const session = await ctx.openSession('neo-page-opening-history')
      expectOk(
        await session.callTool('run', {
          code: "await neo.createTask('page opening history'); await page.title(); const second = await context.newPage(); return await second.title()",
        }),
        'two page openings',
      )
      await waitUntil(async () => {
        const response = await apiGet(
          ctx.server,
          `/api/v1/sessions/${session.sessionId}`,
        )
        assert(response.ok)
        const detail: unknown = await response.json()
        assert(detail !== null && typeof detail === 'object')
        assert('dispatches' in detail && Array.isArray(detail.dispatches))
        const toolNames = detail.dispatches.map((row: unknown) => {
          assertToolName(row)
          return row.toolName
        })
        if (toolNames.filter((name) => name === 'read').length < 2) return false
        assert.equal(
          toolNames.filter((name) => name === 'pages.newPage').length,
          2,
        )
        assert.equal(toolNames.filter((name) => name === 'read').length, 2)
        return true
      }, 'two distinct page openings and their reads in History')
    },
  },
]

/** Reads the launcher's private browser independently of the server under test. */
async function privateBrowserCommand(
  cdpPort: number,
  method: string,
  params: Record<string, unknown> = {},
  targetId?: string,
): Promise<unknown> {
  const response = await fetch(`http://127.0.0.1:${cdpPort}/json/version`, {
    signal: AbortSignal.timeout(2_000),
  })
  assert(response.ok, `private browser version failed (${response.status})`)
  const version: unknown = await response.json()
  assert(version !== null && typeof version === 'object')
  assert('webSocketDebuggerUrl' in version)
  assert(typeof version.webSocketDebuggerUrl === 'string')
  let websocketUrl = version.webSocketDebuggerUrl
  if (targetId) {
    const targetsResponse = await fetch(
      `http://127.0.0.1:${cdpPort}/json/list`,
      {
        signal: AbortSignal.timeout(2_000),
      },
    )
    assert(targetsResponse.ok)
    const targets: unknown = await targetsResponse.json()
    assert(Array.isArray(targets))
    const target: unknown = targets.find(
      (candidate: unknown) =>
        candidate !== null &&
        typeof candidate === 'object' &&
        'id' in candidate &&
        candidate.id === targetId,
    )
    assert(target !== null && typeof target === 'object')
    assert('webSocketDebuggerUrl' in target)
    assert(typeof target.webSocketDebuggerUrl === 'string')
    websocketUrl = target.webSocketDebuggerUrl
  }
  const socket = new WebSocket(websocketUrl)
  let deadline: ReturnType<typeof setTimeout> | undefined
  try {
    return await new Promise<unknown>((resolve, reject) => {
      deadline = setTimeout(
        () => reject(new Error(`CDP ${method} timed out`)),
        10_000,
      )
      socket.addEventListener('open', () => {
        socket.send(JSON.stringify({ id: 1, method, params }))
      })
      socket.addEventListener('error', () =>
        reject(new Error('private CDP socket failed')),
      )
      socket.addEventListener('close', () =>
        reject(new Error('private CDP socket closed')),
      )
      socket.addEventListener('message', (event) => {
        try {
          const message: unknown = JSON.parse(String(event.data))
          assert(message !== null && typeof message === 'object')
          if (!('id' in message) || message.id !== 1) return
          if ('error' in message) {
            reject(
              new Error(
                `CDP ${method} failed ${JSON.stringify(message.error)}`,
              ),
            )
          } else {
            assert('result' in message, `CDP ${method} returned no result`)
            resolve(message.result)
          }
        } catch (error) {
          reject(error)
        }
      })
    })
  } finally {
    clearTimeout(deadline)
    socket.close()
  }
}
