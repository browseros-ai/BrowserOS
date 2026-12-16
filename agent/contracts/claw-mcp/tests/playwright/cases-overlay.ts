import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { apiGet, expectOk, waitUntil } from '../helpers'
import type { McpSession, McpToolResult } from '../mcp-client'
import { Person } from '../person'
import type { CaseContext, ContractCase } from './cases'
import { runValue } from './sdk-helpers'

const overlay = "document.querySelector('browseros-agent-overlay')"
const target = (tab: number) => `context.pages().find(p => p.tabId === ${tab})`
const click = (tab: number) => `await ${target(tab)}.locator('#cart').click()`

async function waitForTakeover(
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

export const overlayCases: ContractCase[] = [
  {
    name: 'playwright overlay: script input lands, captures omit the shield, human input resumes after grace',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url)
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
        const held = await corner()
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
      const helping = owner.callTool('request_human_help', {
        page: tab,
        reason: 'Choose an item',
      })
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
