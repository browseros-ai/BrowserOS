import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { apiGet, expectOk, waitUntil } from '../helpers'
import type { McpSession, McpToolResult } from '../mcp-client'
import { coverPageButton, exercisePage, waitForClose } from '../overlay-input'
import { Person } from '../person'
import type { CaseContext, ContractCase } from './cases'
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

function expectRefusal(result: McpToolResult, code = 'owner_has_control') {
  expect(result.isError).toBe(true)
  expect(result.structuredContent?.error).toMatchObject({
    owner: 'host',
    code,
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
              'overlay removed',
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
    (trial): ContractCase => ({
      name: `playwright overlay: a person can edit during a 60-step ${trial ? 'trial' : 'click'} approach`,
      async run(ctx) {
        const url = ctx.fixture(
          `/overlay-hold.html?move=${crypto.randomUUID()}`,
        )
        const tab = await ctx.openPage(url)
        const person = await Person.on(ctx, url)
        await person.read(
          `window.moves = 0; document.onmousemove = e => { if (e.isTrusted) window.moves++ }`,
        )
        // One locator call. A separate mouse.move would miss the interval when
        // Playwright used to intercept the first trusted press from either client.
        const pending = ctx.mcp.callTool('run', {
          code: `const p = ${target(tab)};
            await p.locator('#cart').click({ steps: 60, trial: ${trial} });
            await p.locator('#search').fill('continued');`,
        })
        try {
          await waitUntil(
            () => person.read<boolean>(`window.moves >= 3 && !!${overlay}`),
            'the approach',
            { intervalMs: 3 },
          )
          await person.click(140, 235)
          expect(
            await person.read('[document.activeElement.id, window.pageClicks]'),
          ).toEqual(['search', 1])
          await person.send('Input.insertText', { text: 'd' })
          expect(await person.read('document.activeElement.value')).toBe('d')
          expect(await person.read<number>('window.moves')).toBeLessThan(60)
          expectOk(await pending)
          expect(
            await person.read(
              '[window.clicks, window.pageClicks, document.querySelector("#search").value]',
            ),
          ).toEqual([trial ? 0 : 1, trial ? 1 : 2, 'continued'])
        } finally {
          person.close()
          await Promise.allSettled([pending])
        }
      },
    }),
  ),
  {
    name: 'playwright overlay: a nested action revealed during approach never gets the press',
    async run(ctx) {
      const url = ctx.fixture(
        `/overlay-hold.html?nested=${crypto.randomUUID()}`,
      )
      const tab = await ctx.openPage(url)
      const person = await Person.on(ctx, url)
      try {
        await person.read(`
          window.moves = 0
          window.otherClicks = 0
          document.onmousemove = () => {
            if (++window.moves !== 3) return
            const other = document.createElement('button')
            other.textContent = 'Buy now'
            other.style = 'position:absolute;inset:0'
            other.onclick = () => window.otherClicks++
            document.getElementById('cart').append(other)
          }`)
        const result = await ctx.mcp.callTool('run', {
          code: `await ${target(tab)}.locator('#cart').click({steps: 60, timeout: 3500})`,
        })
        // A safe retry may find another point on the cart, or report a cover.
        expect(
          await person.read('!!document.querySelector("#cart button")'),
        ).toBe(true)
        expect(
          await person.read('[window.otherClicks, window.clicks]'),
        ).toEqual([0, result.isError ? 0 : 1])
      } finally {
        person.close()
      }
    },
  },
  ...(
    [
      {
        method: 'dblclick',
        options: '',
        name: 'double-click after default movement',
      },
      {
        method: 'dblclick',
        options: 'steps: 60,',
        name: 'double-click after 60 moves',
      },
      {
        method: 'dblclick',
        options: 'trial: true,',
        name: 'trial double-click',
      },
      { method: 'click', options: 'trial: true,', name: 'trial click' },
    ] as const
  ).map(
    ({ method, options, name }): ContractCase => ({
      name: `playwright overlay: ${name} refuses a nested action`,
      async run(ctx) {
        const url = ctx.fixture(
          `/overlay-hold.html?card=${crypto.randomUUID()}`,
        )
        const tab = await ctx.openPage(url)
        const person = await Person.on(ctx, url)
        try {
          await person.read(`(() => {
            const card = document.createElement('div')
            card.id = 'cart'
            card.setAttribute('role', 'button')
            card.textContent = 'Open item'
            document.querySelector('#cart').replaceWith(card)
            window.presses = 0
            card.onmouseenter = () => {
              const other = document.createElement('button')
              other.style = 'position:absolute;inset:0'
              other.textContent = 'Other'
              other.onpointerdown = () => window.presses++
              card.append(other)
            }
          })()`)
          const result = await ctx.mcp.callTool('run', {
            code: `await ${target(tab)}.locator('#cart').${method}({${options} timeout: 2500})`,
          })
          expect(
            await person.read(
              '[!!document.querySelector("#cart button"), window.presses, window.pageClicks]',
            ),
          ).toEqual([true, 0, 0])
          expect(result.isError).toBe(true)
        } finally {
          person.close()
        }
      },
    }),
  ),
  {
    name: 'playwright overlay: input lands during active work and the same run continues',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?edit=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url)
      const person = await Person.on(ctx, url)
      await person.read(
        'window.moves = 0; document.onmousemove = () => window.moves++',
      )
      const pending = ctx.mcp.callTool('run', {
        code: `const p = ${target(tab)};
          await p.mouse.move(440, 250, {steps: 120});
          await p.waitForFunction(() => document.querySelector('#search').value === 'd');
          await p.locator('#cart').click();`,
      })
      try {
        await waitUntil(
          () => person.read<boolean>(`window.moves >= 3 && !!${overlay}`),
          'agent movement',
          { intervalMs: 5 },
        )
        await exercisePage(person)
        expectOk(await pending)
        expect(await person.read('window.clicks')).toBe(2)
        const response = await apiGet(
          ctx.server,
          '/api/v1/sessions?status=live',
        )
        const { items } = (await response.json()) as {
          items: Array<{ sessionId: string; live?: { helpRequest?: unknown } }>
        }
        const current = items.find((row) => row.sessionId === ctx.mcp.sessionId)
        assert(current && !current.live?.helpRequest)
      } finally {
        person.close()
        await Promise.allSettled([pending])
      }
    },
  },
  {
    name: 'playwright overlay: preparation failure blocks a direct click until absence is confirmed',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?fault=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url)
      const person = await Person.on(ctx, url)
      try {
        expectOk(await ctx.mcp.callTool('run', { code: click(tab) }))
        const { x, y } = await coverPageButton(person)
        const direct = () =>
          ctx.mcp.callTool('run', {
            code: `await ${target(tab)}.mouse.click(${x},${y})`,
          })
        await person.injectOverlayFault(
          "api.prepare = () => { throw Error('failed preparation') }",
        )
        expectRefusal(await direct(), 'overlay_blocked')
        expect(await person.read(`[!!${overlay}, window.behind]`)).toEqual([
          true,
          0,
        ])
        await person.injectOverlayFault(
          "api.prepare = () => { api.dispose(); throw Error('removed') }",
        )
        expectOk(await direct())
        expect(await person.read('window.behind')).toBe(1)
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'playwright overlay: locator and direct presses clear Take over, the person can still use it',
    async run(ctx) {
      const owner = await ctx.openSession('control')
      const url = ctx.fixture(
        `/overlay-hold.html?control=${crypto.randomUUID()}`,
      )
      const tab = await ctx.openPage(url, owner)
      const person = await Person.on(ctx, url)
      try {
        expectOk(await owner.callTool('run', { code: click(tab) }))
        const bottom = await coverPageButton(person)
        expectOk(
          await owner.callTool('run', {
            code: `await ${target(tab)}.locator('#behind').click()`,
          }),
        )
        const top = await coverPageButton(person)
        expect(top.y).toBeLessThan(bottom.y)
        expectOk(
          await owner.callTool('run', {
            code: `await ${target(tab)}.mouse.click(${top.x},${top.y})`,
          }),
        )
        expect(await coverPageButton(person)).toEqual(bottom)
        expect(await person.read('[window.behind, window.pageClicks]')).toEqual(
          [2, 3],
        )
        // A CDP move with buttons=0 can clear :active before the person lets
        // go. Even then the in-flight gesture owns this point through release.
        await person.whilePressed(bottom, async () => {
          const collision = await owner.callTool('run', {
            code: `await ${target(tab)}.mouse.click(${bottom.x},${bottom.y})`,
          })
          expectRefusal(collision, 'overlay_blocked')
          expect(await person.read(`!!${overlay}`)).toBe(true)
        })
        await waitForTakeover(ctx, owner, tab)
        expect(await person.read('[window.behind, window.pageClicks]')).toEqual(
          [2, 3],
        )
        expectRefusal(await owner.callTool('run', { code: click(tab) }))
      } finally {
        person.close()
        await owner.close()
      }
    },
  },
  {
    name: 'playwright overlay: delayed typing stops on explicit takeover',
    async run(ctx) {
      const owner = await ctx.openSession('typing')
      const url = ctx.fixture(`/overlay-hold.html?type=${crypto.randomUUID()}`)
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
        await person.press('Escape', 27)
        await waitForTakeover(ctx, owner, tab)
        const atTakeover = await person.read<string>(value)
        expect(atTakeover.length).toBeLessThan(10)
        expectRefusal(await pending)
        expect(await person.read(value)).toEqual(atTakeover)
        expectRefusal(await navigate(ctx, owner, tab))
      } finally {
        person.close()
        await owner.close()
        await Promise.allSettled([pending])
      }
    },
  },
  {
    name: 'playwright overlay: agent keys, clean captures and person input before and after grace',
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
           await p.keyboard.press('ArrowLeft');
           await p.keyboard.insertText('é');
           await p.keyboard.press('Escape');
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
        // The first frame after the agent's screenshot can still show the
        // hidden overlay. Wait for the edge to repaint before sampling it.
        // The independent post-grace capture below still checks both images.
        assert(result && typeof result === 'object' && 'corner' in result)
        let held: unknown
        await waitUntil(
          async () => {
            held = await corner()
            return held !== result.corner
          },
          'the working edge to repaint after capture',
          { timeoutMs: 3000 },
        )
        await person.press('ArrowLeft', 37)
        await person.click(140, 150)
        const state = () =>
          person.read(
            '[window.heldClicks, window.clicks, window.arrowKeys, document.querySelector("#search").value]',
          )
        expect(await state()).toEqual([2, 2, 2, 'bootés'])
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
        expect(await state()).toEqual([2, 3, 3, 'bootés'])
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'playwright overlay: a nested button permits card drag and external drop',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?drop=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url)
      const person = await Person.on(ctx, url)
      try {
        await person.read(`(() => {
          const card = document.createElement('div')
          card.setAttribute('role', 'button')
          card.id = 'cart'
          card.draggable = true
          document.querySelector('#cart').replaceWith(card)
          const button = document.createElement('button')
          button.id = 'nested'
          button.style = 'position:absolute;inset:0'
          card.append(button)
          window.gesture = []
          document.ondragover = event => event.preventDefault()
          for (const type of ['pointerdown','dragstart','drop','dragend']) {
            document.addEventListener(type, event => {
              window.gesture.push([type, event.target.id, event.isTrusted])
              if (type === 'drop') window.payload = event.dataTransfer.getData('text/plain')
            })
          }
        })()`)
        expectOk(
          await ctx.mcp.callTool('run', {
            code: `const p = ${target(tab)}
            await p.locator('#cart').dragTo(p.locator('#search'), {timeout: 3500})`,
          }),
        )
        expect(await person.read('window.gesture')).toEqual([
          ['pointerdown', 'nested', true],
          ['dragstart', 'cart', true],
          ['drop', 'search', true],
          ['dragend', 'cart', true],
        ])
        // External drop dispatches DataTransfer events on the pinned element.
        expectOk(
          await ctx.mcp.callTool('run', {
            code: `await ${target(tab)}.locator('#cart').drop({data:{'text/plain':'sample'}}, {timeout:3500})`,
          }),
        )
        expect(
          await person.read('[window.gesture.at(-1), window.payload]'),
        ).toEqual([['drop', 'cart', false], 'sample'])
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'playwright overlay: a drag reaches its target with the overlay visible',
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
          () => person.read<boolean>(`window.clicks === 1 && !!${overlay}`),
          'the first click with the overlay visible',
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
    name: 'playwright overlay: a press on the label still closes the bar when work finishes before release',
    async run(ctx) {
      const owner = await ctx.openSession('finish-on-press')
      const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
      const tab = await ctx.openPage(url, owner)
      const person = await Person.on(ctx, url)
      try {
        expectOk(await owner.callTool('run', { code: click(tab) }))
        const point = await coverPageButton(person)
        await person.whilePressed(point, async () => {
          assert((await owner.close()).ok)
          await waitForClose(person)
        })
        expect(
          await person.read(`[!!${overlay}, window.behind, window.pageClicks]`),
        ).toEqual([false, 0, 1])
      } finally {
        person.close()
      }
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
