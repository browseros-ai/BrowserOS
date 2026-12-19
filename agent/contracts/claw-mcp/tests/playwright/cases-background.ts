/** Tab selection comes from the native browser. Only the Claw transport goes
 * through the observer, so intentional human switches are excluded. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { Person } from '../person'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { expectSelected, selectTab } from './native-tabs'
import { openHostPage, runValue } from './sdk-helpers'

export const backgroundCases: ContractCase[] = [
  {
    name: 'browser: background work preserves the user’s latest tab',
    smoke: true,
    async run(ctx) {
      await using observer = await observeAgent(ctx, 'background')
      const { mcp } = observer
      const first = await ctx.openPage(ctx.fixture('/links.html'))
      const second = await ctx.openPage(ctx.fixture('/form.html?second'))
      await selectTab(ctx, first)
      const worker = await runValue(
        { mcp },
        'return (await context.newPage()).tabId',
      )
      assert(
        typeof worker === 'number' && worker !== first && worker !== second,
      )
      const work = (code: string) =>
        runValue(
          { mcp },
          `const p = context.pages().find(p => p.tabId === ${worker}); ${code}`,
        )
      await expectSelected(ctx, first)
      const url = ctx.fixture('/form.html?background')
      expect(
        await work(
          `await p.goto(${JSON.stringify(url)}); return await p.title()`,
        ),
      ).toBe('Form fixture')
      await expectSelected(ctx, first)
      expect(
        await work(`const name = p.locator('#name')
        await name.focus()
        return await name.evaluate(e => e.ownerDocument.activeElement === e)`),
      ).toBe(true)
      await expectSelected(ctx, first)
      expect(
        await work(`const name = p.locator('#name')
        await name.fill('Ada')
        return await name.inputValue()`),
      ).toBe('Ada')
      await expectSelected(ctx, first)
      expect(
        await work(`await p.keyboard.type('!')
        return await p.locator('#name').inputValue()`),
      ).toBe('Ada!')
      await expectSelected(ctx, first)
      expect(await work('return (await p.screenshot()).length > 0')).toBe(true)
      await expectSelected(ctx, first)

      expect(
        await work(
          "return (await p.locator('#apply').screenshot()).length > 0",
        ),
      ).toBe(true)
      await expectSelected(ctx, first)

      // Hold a real click until the independent client changes selection. Restoring
      // the tab seen at run start would overwrite this more recent user choice.
      const person = await Person.on(ctx, url)
      try {
        const switchAndRelease = async () => {
          await waitUntil(
            () => person.read<boolean>("document.title === 'waiting'"),
            'click to start',
          )
          await selectTab(ctx, second)
          await person.read("document.querySelector('#apply').id = 'ready'")
        }
        // Observe both failures immediately and drain both clients before
        // teardown. A late rejection can otherwise fail the next test.
        const [click, selection] = await Promise.allSettled([
          work(`await p.evaluate(() => { document.title = 'waiting' })
            await p.locator('#ready').click({ timeout: 10000 })
            return await p.locator('#result').innerText()`),
          switchAndRelease(),
        ])
        if (selection.status === 'rejected') throw selection.reason
        if (click.status === 'rejected') throw click.reason
        expect(click.value).toBe('applied')
        await expectSelected(ctx, second)
        expect(
          await work(`if (typeof neo.focusTab !== 'undefined') return false
          try { await neo.focusTab(p); return false } catch { return true }`),
        ).toBe(true)
        await expectSelected(ctx, second)
        observer.assertBackground()
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'browser: background PDF opens and repeated captures respect human selection',
    async run(ctx) {
      await using observer = await observeAgent(ctx, 'background-pdf')
      const { mcp } = observer
      const owner = await ctx.openPage(ctx.fixture('/form.html'))
      await selectTab(ctx, owner)
      const worker = await openHostPage(mcp, ctx.fixture('/links.html'))
      // Generate the PDF from the local fixture so this exercises the native
      // inline viewer, including its renderer, without shipping a binary file.
      const data = await runValue(
        { mcp },
        "return (await page.pdf()).toString('base64')",
      )
      assert(typeof data === 'string')
      const pdf = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        fetch: () =>
          new Response(Buffer.from(data, 'base64'), {
            headers: { 'Content-Type': 'application/pdf' },
          }),
      })
      try {
        const url = `http://127.0.0.1:${pdf.port}/sample.pdf`
        expect(
          await runValue(
            { mcp },
            `
          await page.evaluate(url => {
            const link = document.createElement('a')
            link.id = 'pdf'
            link.href = url
            link.textContent = 'Open PDF'
            document.body.prepend(link)
          }, ${JSON.stringify(url)})
          await page.locator('#pdf').click()
          await page.waitForURL(${JSON.stringify(url)})
          return await page.evaluate(() => document.contentType)`,
          ),
        ).toBe('application/pdf')
        await expectSelected(ctx, owner)
        await runValue({ mcp }, 'await page.mouse.wheel(0, 380); return true')
        await expectSelected(ctx, owner)
        await runValue(
          { mcp },
          "await page.keyboard.press('PageDown'); return true",
        )
        await expectSelected(ctx, owner)
        for (let i = 0; i < 2; i++) {
          await selectTab(ctx, worker)
          await selectTab(ctx, owner)
          expect(
            await runValue(
              { mcp },
              'return (await page.screenshot()).length > 0',
            ),
          ).toBe(true)
          await expectSelected(ctx, owner)
        }
        // A known URL can be opened directly, even from a selected source.
        // A site's own popup has a separate browser-controlled disposition.
        await selectTab(ctx, worker)
        const opened = await runValue(
          { mcp },
          `
          const pdf = await context.newPage()
          await pdf.goto(${JSON.stringify(url)})
          return { tab: pdf.tabId, type: await pdf.evaluate(() => document.contentType) }`,
        )
        expect(opened).toMatchObject({
          type: 'application/pdf',
          tab: expect.any(Number),
        })
        await expectSelected(ctx, worker)
        observer.assertBackground()
      } finally {
        await pdf.stop(true)
      }
    },
  },
]

/** A transparent relay catches even a switch immediately followed by a restore.
 * Keep only method names, never script contents, input or screenshot data. */
async function observeAgent(ctx: CaseContext, name: string) {
  const version = await fetch(
    `http://127.0.0.1:${ctx.browser.cdpPort}/json/version`,
  )
  assert(version.ok)
  const info: unknown = await version.json()
  assert(info && typeof info === 'object' && 'webSocketDebuggerUrl' in info)
  const endpoint = info.webSocketDebuggerUrl
  assert(
    typeof endpoint === 'string' &&
      endpoint.startsWith(`ws://127.0.0.1:${ctx.browser.cdpPort}/`),
  )
  const methods = new Set<string>()
  const route = `/devtools/browser/${crypto.randomUUID()}`
  const relay = Bun.serve<WebSocket>({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request, server) {
      const path = new URL(request.url).pathname
      if (path === '/json/version') {
        return Response.json({
          ...info,
          webSocketDebuggerUrl: `ws://127.0.0.1:${server.port}${route}`,
        })
      }
      if (path !== route || request.headers.has('origin'))
        return new Response(null, { status: 404 })
      const browser = new WebSocket(endpoint)
      const connected = await new Promise<boolean>((resolve) => {
        browser.onopen = () => resolve(true)
        browser.onerror = browser.onclose = () => resolve(false)
      })
      if (connected && server.upgrade(request, { data: browser })) return
      browser.close()
      return new Response(null, { status: 502 })
    },
    websocket: {
      open(client) {
        client.data.onmessage = (event) => client.send(event.data)
        client.data.onclose = client.data.onerror = () => client.close()
      },
      message(client, message) {
        const command: unknown = JSON.parse(String(message))
        assert(
          command &&
            typeof command === 'object' &&
            'method' in command &&
            typeof command.method === 'string',
        )
        methods.add(command.method)
        client.data.send(message)
      },
      close(client) {
        client.data.close()
      },
    },
  })
  let server: Awaited<ReturnType<typeof startRustServer>> | undefined
  let session: McpSession | undefined
  async function close() {
    try {
      await session?.close()
    } finally {
      try {
        await server?.stop()
      } finally {
        await relay.stop(true)
      }
    }
  }
  try {
    assert(relay.port)
    server = await startRustServer(relay.port)
    const mcp = await McpSession.connect(server.baseUrl, name)
    session = mcp
    await waitUntil(async () => {
      const reply = await mcp.callTool('run', { code: 'return true' })
      return reply.structuredContent?.value === true
    }, 'agent browser attachment')
    return {
      mcp,
      assertBackground() {
        // Prove traffic crossed this relay before asserting a command never did.
        expect(methods.has('Page.captureScreenshot')).toBe(true)
        expect(methods.has('Input.dispatchMouseEvent')).toBe(true)
        for (const method of [
          'Browser.activateTab',
          'Browser.activateWindow',
          'Target.activateTarget',
          'Page.bringToFront',
        ]) {
          expect(methods.has(method), method).toBe(false)
        }
      },
      [Symbol.asyncDispose]: close,
    }
  } catch (error) {
    await close()
    throw error
  }
}
