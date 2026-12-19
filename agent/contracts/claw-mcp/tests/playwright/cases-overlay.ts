import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { apiGet, expectOk, waitUntil } from '../helpers'
import type { McpSession, McpToolResult } from '../mcp-client'
import { Person } from '../person'
import type { CaseContext, ContractCase } from './cases'
import { selectTab } from './native-tabs'
import { runValue } from './sdk-helpers'

const overlay = "document.querySelector('browseros-agent-overlay')"
const target = (tab: number) => `context.pages().find(p => p.tabId === ${tab})`
const requestHelp = (tab: number) => ({
  code: `return await neo.requestHelp({ page: ${target(tab)}, reason: 'Choose an item' })`,
})
const click = (tab: number) => `await ${target(tab)}.locator('#cart').click()`

export async function waitForTakeover(
  ctx: CaseContext,
  owner: McpSession,
  tab: number,
) {
  await waitUntil(async () => {
    const response = await apiGet(ctx.server, '/api/v1/sessions?status=live')
    assert(response.ok)
    const body: unknown = await response.json()
    assert(body && typeof body === 'object' && 'items' in body)
    assert(Array.isArray(body.items))
    return body.items.some(
      (row) =>
        row.sessionId === owner.sessionId &&
        row.live?.helpRequest?.browserTabId === tab,
    )
  }, 'the cockpit to show the held tab')
}

function expectRefusal(result: McpToolResult) {
  expect(result.isError).toBe(true)
  expect(result.structuredContent?.error).toMatchObject({
    owner: 'host',
    code: 'owner_has_control',
  })
}

function navigate(ctx: CaseContext, session: McpSession, tab: number) {
  const url = ctx.fixture('/overlay-hold.html?moved')
  return session.callTool('run', {
    code: `await ${target(tab)}.goto(${JSON.stringify(url)})`,
  })
}

export const overlayCases: ContractCase[] = [
  ...(['hand-back', 'Stop', 'session close'] as const).map(
    (release): ContractCase => ({
      name: `playwright overlay: shared help protects both tabs until ${release}`,
      async run(ctx) {
        const owner = await ctx.openSession('two-tabs')
        const other = await ctx.openSession('navigation')
        const pages: { tab: number; person: Person }[] = []
        try {
          for (let i = 0; i < 2; i++) {
            const url = ctx.fixture(
              `/overlay-hold.html?multi=${crypto.randomUUID()}`,
            )
            const tab = await ctx.openPage(url, owner)
            pages.push({ tab, person: await Person.on(ctx, url) })
            expectOk(await owner.callTool('run', { code: click(tab) }))
          }
          for (const { tab, person } of pages) {
            await person.press('Escape', 27)
            await waitUntil(
              () => person.read<boolean>(`!${overlay}`),
              'shield removed',
            )
            if (tab === pages[0].tab) await waitForTakeover(ctx, owner, tab)
          }
          for (const { tab } of pages) {
            expectRefusal(await navigate(ctx, owner, tab))
            expectRefusal(await navigate(ctx, other, tab))
          }
          if (release === 'session close') {
            assert((await owner.close()).ok)
          } else {
            const path = release === 'Stop' ? 'cancel' : 'help/resolve'
            const response = await fetch(
              `${owner.baseUrl}/api/v1/sessions/${owner.sessionId}/${path}`,
              { method: 'POST' },
            )
            assert(response.ok)
          }
          for (const { tab } of pages) {
            expectOk(await navigate(ctx, other, tab))
          }
        } finally {
          for (const { person } of pages) person.close()
          if (release !== 'session close') await owner.close()
        }
      },
    }),
  ),
  {
    name: 'playwright overlay: help and takeover survive an interrupted run callback',
    async run(ctx) {
      const owner = await ctx.openSession('interrupted-help')
      const sessionId = owner.sessionId
      assert(sessionId)
      const tab = await ctx.openPage(ctx.fixture('/overlay-hold.html'), owner)
      const url = ctx.fixture(
        `/overlay-hold.html?takeover=${crypto.randomUUID()}`,
      )
      const second = await ctx.openPage(url, owner)
      expectOk(await owner.callTool('run', { code: click(second) }))
      const person = await Person.on(ctx, url)
      const post = (message: object) =>
        fetch(`${owner.baseUrl}/mcp`, {
          method: 'POST',
          headers: {
            'mcp-session-id': sessionId,
            'content-type': 'application/json',
            accept: 'application/json, text/event-stream',
          },
          body: JSON.stringify({ jsonrpc: '2.0', ...message }),
          signal: AbortSignal.timeout(15_000),
        })
      const id = 8001
      const pending = post({
        id,
        method: 'tools/call',
        params: {
          name: 'run',
          arguments: requestHelp(tab),
        },
      })
      try {
        await waitForTakeover(ctx, owner, tab)
        expectRefusal(await navigate(ctx, ctx.mcp, tab))
        await person.press('Escape', 27)
        await waitUntil(
          () => person.read<boolean>(`!${overlay}`),
          'second takeover',
        )
        expectRefusal(await navigate(ctx, ctx.mcp, second))
        assert(
          (
            await post({
              method: 'notifications/cancelled',
              params: { requestId: id },
            })
          ).ok,
        )
        const response = await pending
        assert(response.ok)
        await response.text()
        await waitForTakeover(ctx, owner, tab)
        expectRefusal(await navigate(ctx, ctx.mcp, tab))
        expectRefusal(await navigate(ctx, ctx.mcp, second))
      } finally {
        person.close()
        const result = await fetch(
          `${owner.baseUrl}/api/v1/sessions/${sessionId}/help/resolve`,
          { method: 'POST' },
        )
        assert(result.ok)
      }
      expectOk(await navigate(ctx, ctx.mcp, tab))
      expectOk(await navigate(ctx, ctx.mcp, second))
    },
  },
  ...([false, true] as const).map(
    (takeover): ContractCase => ({
      name: `playwright overlay: delayed typing ${takeover ? 'stops on takeover' : 'holds trusted clicks and keys'}`,
      async run(ctx) {
        const owner = await ctx.openSession('typing')
        const url = ctx.fixture(
          `/overlay-hold.html?type=${crypto.randomUUID()}`,
        )
        const tab = await ctx.openPage(url, owner)
        const person = await Person.on(ctx, url)
        const value = "document.querySelector('#search').value"
        const pending = owner.callTool('run', {
          code: `const p=${target(tab)};
            await p.locator('#search').click();
            await p.keyboard.type('abcdefghij', {delay: 250});`,
        })
        try {
          await waitUntil(
            () => person.read<boolean>(`${value}.length > 0`),
            'first character',
          )
          await person.press('ArrowLeft', 37)
          await person.click(140, 150)
          const partial = await person.read<string>(value)
          expect(partial.length).toBeLessThan(10)
          expect(
            await person.read('[window.arrowKeys, window.clicks]'),
          ).toEqual([0, 0])
          if (takeover) {
            await person.press('Escape', 27)
            await waitForTakeover(ctx, owner, tab)
            const atTakeover = await person.read<string>(value)
            expect(atTakeover.length).toBeLessThan(10)
            expectRefusal(await pending)
            expect(await person.read(value)).toEqual(atTakeover)
            expectRefusal(await navigate(ctx, owner, tab))
          } else {
            expectOk(await pending)
            expect(await person.read(value)).toBe('abcdefghij')
            expect(await person.read('window.shieldedKeys')).toBe(10)
            expectOk(
              await owner.callTool('run', {
                code: `const p = ${target(tab)};
                await p.keyboard.press('ArrowLeft');
                await p.keyboard.insertText('é');
                await p.keyboard.press('Escape');`,
              }),
            )
            expect(
              await person.read(`[window.arrowKeys, ${value}, !!${overlay}]`),
            ).toEqual([1, 'abcdefghiéj', true])
          }
        } finally {
          person.close()
          await owner.close()
          await Promise.allSettled([pending])
        }
      },
    }),
  ),
  {
    name: 'playwright overlay: script input lands, captures omit the shield, human input resumes after grace',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url)
      // This case compares the person's visible pixels with Claw's capture.
      // Background input no longer selects the tab or drives its CSS transitions.
      await selectTab(ctx, tab)
      const person = await Person.on(ctx, url)
      try {
        const overlayEdge = { x: 0, y: 0, width: 12, height: 12 }
        const corner = async () =>
          (
            await person.send('Page.captureScreenshot', {
              format: 'png',
              clip: { ...overlayEdge, scale: 1 },
            })
          ).data
        const start = performance.now()
        const result = await runValue(
          ctx,
          `const p = ${target(tab)};
           const cart = p.locator('#cart');
           await cart.hover();
           const hovered = await p.evaluate(() => window.hovered);
           await cart.click();
           await p.locator('#search').click();
           await p.keyboard.type('boots');
           const snapshot = await p.ariaSnapshot();
           const png = await p.screenshot({ clip: ${JSON.stringify(overlayEdge)} });
           return { hovered, snapshot, corner: png.toString('base64') };`,
        )
        expect(result).toMatchObject({
          hovered: true,
          snapshot: expect.stringContaining('Add to cart'),
        })
        expect(JSON.stringify(result)).not.toMatch(
          /Take over|working on this page|Let neo finish|browseros-agent-overlay/i,
        )
        assert(result && typeof result === 'object' && 'corner' in result)
        // Restoring the overlay after capture precedes its next composited frame.
        // Wait for that frame while the hold is active, before sending human input.
        let held: unknown
        await waitUntil(async () => {
          held = await corner()
          return (
            typeof held === 'string' &&
            held.length > 0 &&
            held !== result.corner
          )
        }, 'the person to see the shield after the agent capture')
        await person.press('ArrowLeft', 37)
        await person.click(140, 150)
        const state = () =>
          person.read(
            '[window.heldClicks, window.clicks, window.arrowKeys, document.querySelector("#search").value]',
          )
        expect(await state()).toEqual([1, 1, 0, 'boots'])
        await waitUntil(
          () => person.read<boolean>(`!${overlay}`),
          'the hold to expire',
          {
            timeoutMs: 27_000,
          },
        )
        expect(performance.now() - start).toBeGreaterThanOrEqual(20_000)
        const clear = await corner()
        expect(held).not.toEqual(clear)
        expect(result).toMatchObject({ corner: clear })
        await person.press('ArrowLeft', 37)
        await person.click(140, 150)
        expect(await state()).toEqual([1, 2, 1, 'boots'])
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'playwright overlay: a drag reaches its target under the shield',
    async run(ctx) {
      expect(
        await runValue(
          ctx,
          `await page.goto(${JSON.stringify(ctx.fixture('/sdk-drag.html'))});
           await page.locator('#script-source').dragTo(page.locator('#script-target'));
           return await page.evaluate(() => [!!window.scriptDrag.drop, !!${overlay}]);`,
        ),
      ).toEqual([true, true])
    },
  },
  {
    name: 'playwright overlay: Escape stops the next write in a running script until cockpit hand-back',
    async run(ctx) {
      const owner = await ctx.openSession('overlay-owner')
      const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url, owner)
      const person = await Person.on(ctx, url)
      const other = await ctx.openSession('overlay-other')
      const pending = owner.callTool('run', {
        code: `${click(tab)};
          await ${target(tab)}.locator('#search').waitFor({state:'hidden', timeout:20000});
          ${click(tab)};`,
      })
      let handBack: Response
      try {
        await waitUntil(
          () =>
            person.read<boolean>(
              `window.clicks === 1 && document.elementFromPoint(140, 150) === ${overlay}`,
            ),
          'the shield to cover the button after the first click',
        )
        await person.press('Escape', 27)
        await waitForTakeover(ctx, owner, tab)
        await person.click(140, 150)
        await person.read('document.querySelector("#search").hidden = true')
        expectRefusal(await pending)
        expectRefusal(await other.callTool('run', { code: click(tab) }))
        expect(await person.read('window.clicks')).toBe(2)
      } finally {
        person.close()
        handBack = await fetch(
          `${ctx.server.baseUrl}/api/v1/sessions/${owner.sessionId}/help/resolve`,
          { method: 'POST' },
        )
      }
      expect(await handBack.json()).toMatchObject({ resolved: true })
      expectOk(await owner.callTool('run', { code: click(tab) }))
      const borrowed = await other.callTool('run', { code: click(tab) })
      expect(expectOk(borrowed)).toContain('tabs that are not yours')
    },
  },
  {
    name: 'playwright overlay: closing a session hands back its tab without a waiting help call',
    async run(ctx) {
      const owner = await ctx.openSession('takeover-close')
      const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url, owner)
      const person = await Person.on(ctx, url)
      try {
        expectOk(await owner.callTool('run', { code: click(tab) }))
        await person.press('Escape', 27)
        await waitForTakeover(ctx, owner, tab)
        expectRefusal(await ctx.mcp.callTool('run', { code: click(tab) }))
      } finally {
        person.close()
        assert((await owner.close()).ok)
      }
      expectOk(await ctx.mcp.callTool('run', { code: click(tab) }))
    },
  },
  {
    name: 'playwright overlay: help locks only its tab until cockpit Stop',
    async run(ctx) {
      const owner = await ctx.openSession('help-owner')
      const tab = await ctx.openPage(ctx.fixture('/overlay-hold.html'), owner)
      const other = await ctx.openSession('help-other')
      const helping = owner.callTool('run', requestHelp(tab))
      try {
        await waitForTakeover(ctx, owner, tab)
        expectRefusal(await other.callTool('run', { code: click(tab) }))
        const separate = await runValue(
          { mcp: other },
          `await page.goto(${JSON.stringify(ctx.fixture('/overlay-hold.html'))});
           await page.locator('#cart').click();
           return page.tabId;`,
        )
        assert(typeof separate === 'number')
        expect(separate).not.toEqual(tab)
      } finally {
        const stop = await fetch(
          `${ctx.server.baseUrl}/api/v1/sessions/${owner.sessionId}/cancel`,
          { method: 'POST' },
        )
        assert(stop.ok)
        await helping
      }
      expectOk(await other.callTool('run', { code: click(tab) }))
    },
  },
]
