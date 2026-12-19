/** The person and neo share the page until an explicit takeover. */
import { expect } from 'bun:test'
import type { CaseContext, ContractCase } from './cases'
import { expectOk, waitUntil } from './helpers'
import { textOf } from './mcp-client'
import { coverPageButton, exercisePage } from './overlay-input'
import { Person } from './person'

const HOST = 'browseros-agent-overlay'

function refFor(snapshot: string, needle: string): string {
  for (const line of snapshot.split('\n')) {
    if (line.includes(needle)) {
      const match = line.match(/\[ref=(e\d+)\]/)
      if (match) return match[1]
    }
  }
  throw new Error(`no ref for "${needle}" in:\n${snapshot.slice(0, 500)}`)
}

/** Opens the fixture on its own URL so the person can find its target, and acts once on it. */
async function workingPage(
  ctx: CaseContext,
): Promise<{ page: number; url: string; cart: string; person: Person }> {
  const url = ctx.fixture(`/overlay-hold.html?run=${crypto.randomUUID()}`)
  const page = await ctx.openPage(url)
  const snapshot = expectOk(
    await ctx.mcp.callTool('snapshot', { page }),
    'snapshot',
  )
  const cart = refFor(snapshot, 'Add to cart')
  expectOk(
    await ctx.mcp.callTool('act', { page, kind: 'click', ref: cart }),
    'neo clicks Add to cart',
  )
  const person = await Person.on(ctx, url)
  await waitUntil(
    async () =>
      await person.read<boolean>(`!!document.querySelector('${HOST}')`),
    'the overlay to be drawn',
  )
  return { page, url, cart, person }
}

export const overlayCases: ContractCase[] = [
  {
    name: 'overlay: every act kind works with the overlay visible',
    async run(ctx) {
      const page = await ctx.openPage(ctx.fixture('/form.html'))
      const snapshot = expectOk(
        await ctx.mcp.callTool('snapshot', { page }),
        'form snapshot',
      )
      const act = async (args: Record<string, unknown>) =>
        expectOk(
          await ctx.mcp.callTool('act', { page, diff: 'none', ...args }),
          `act ${JSON.stringify(args)}`,
        )
      await act({ kind: 'fill', ref: refFor(snapshot, 'Name'), value: 'Ada' })
      await act({ kind: 'click', ref: refFor(snapshot, 'Bio') })
      await act({ kind: 'type', text: 'Explorer' })
      await act({ kind: 'press', key: 'Tab' })
      await act({ kind: 'check', ref: refFor(snapshot, 'Subscribe') })
      await act({
        kind: 'select',
        ref: refFor(snapshot, 'Color'),
        value: 'blue',
      })
      await act({ kind: 'hover', ref: refFor(snapshot, 'Apply') })
      await act({ kind: 'scroll', direction: 'down', amount: 1 })
      const state = expectOk(
        await ctx.mcp.callTool('evaluate_in_page', {
          page,
          code: `return [document.getElementById('name').value, document.getElementById('bio').value, document.getElementById('subscribe').checked, document.getElementById('color').value, !!document.querySelector('${HOST}')].join('|')`,
        }),
        'read the form',
      )
      if (!state.includes('Ada|Explorer|true|blue|true')) {
        throw new Error(
          `the form did not take every action, or no overlay: ${state}`,
        )
      }
    },
  },
  {
    name: 'overlay: the first click, edit and scroll land and neo can continue',
    async run(ctx) {
      const { page, cart, person } = await workingPage(ctx)
      try {
        await exercisePage(person)
        expectOk(
          await ctx.mcp.callTool('act', { page, kind: 'click', ref: cart }),
        )
        expect(await person.read('window.clicks')).toBe(3)
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'overlay: catalog finds the page button and only the person can take over',
    async run(ctx) {
      const { page, person } = await workingPage(ctx)
      try {
        const bottom = await coverPageButton(person)
        const snapshot = expectOk(await ctx.mcp.callTool('snapshot', { page }))
        expect(snapshot.match(/button "Take over"/g)).toHaveLength(1)
        expectOk(
          await ctx.mcp.callTool('act', {
            page,
            kind: 'click',
            ref: refFor(snapshot, 'Take over'),
          }),
        )
        expect(await person.read('window.behind')).toBe(1)
        const top = await coverPageButton(person)
        expect(top.y).toBeLessThan(bottom.y)
        const before = await person.read('window.pageClicks')
        await person.click(top.x, top.y)
        expect(
          await person.read(
            `[window.behind, window.pageClicks, !!document.querySelector('${HOST}')]`,
          ),
        ).toEqual([1, before, false])
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'overlay: takeover after Shift down releases Shift without typing',
    async run(ctx) {
      const { page, person } = await workingPage(ctx)
      try {
        await person.read(`(() => {
          window.keys = []
          for (const t of ['keydown','keyup']) {
            window.addEventListener(t, e => window.keys.push([t,e.key]))
          }
        })()`)
        // Refuse the next dispatch synchronously after the modifier lands.
        await person.injectOverlayFault(`
          window.addEventListener('keydown', e => {
            if (e.key === 'Shift') api.yieldInput = () => 'person'
          })
        `)
        const response = await ctx.mcp.callTool('act', {
          page,
          kind: 'press',
          key: 'Shift+A',
          diff: 'none',
        })
        expect(response.isError).toBe(true)
        await waitUntil(
          () =>
            person.read<boolean>("window.keys.some(([t]) => t === 'keyup')"),
          'Shift released',
        )
        expect(await person.read('window.keys')).toEqual([
          ['keydown', 'Shift'],
          ['keyup', 'Shift'],
        ])
      } finally {
        person.close()
      }
    },
  },
  ...(
    [
      'fill',
      'drag to Search',
      'drag from Search',
      'fill with a new cover',
    ] as const
  ).map(
    (scenario): ContractCase => ({
      name: `overlay: a cross-origin frame ${scenario} checks the top-level control`,
      async run(ctx) {
        const { page, person } = await workingPage(ctx)
        try {
          const bottom = await coverPageButton(person)
          const src = new URL(ctx.fixture('/overlay-hold.html'))
          src.hostname = 'localhost'
          // Aim the Search center (one frame border plus local offsets) at
          // Take over. Leave the cart above it so drag has a clear source.
          await person.read(`(() => {
            for (const id of ['cart','search','behind']) document.getElementById(id).remove()
            const frame = document.createElement('iframe')
            frame.style = 'position:fixed;border:1px solid;left:${bottom.x - 144}px;top:${bottom.y - 238}px;width:330px;height:280px'
            frame.src = ${JSON.stringify(src.href)}
            document.body.append(frame)
          })()`)
          let tree = ''
          await waitUntil(async () => {
            tree = expectOk(await ctx.mcp.callTool('snapshot', { page }))
            return tree.includes('Search') && tree.includes('Add to cart')
          }, 'cross-origin controls')
          expect(
            await person.read(
              `document.elementFromPoint(${bottom.x},${bottom.y})?.localName`,
            ),
          ).toBe(HOST)
          const search = refFor(tree, 'Search')
          const cart = refFor(tree, 'Add to cart')
          const covered = scenario === 'fill with a new cover'
          if (covered) {
            // Install a foreign cover in the same turn the bar relocates.
            // Reusing the initial child or parent checks would type through it.
            await person.injectOverlayFault(`
              const prepare = api.prepare
              api.prepare = points => {
                const result = prepare(points)
                if (result === 'moved') {
                  const cover = document.createElement('div')
                  cover.style = 'position:fixed;inset:0;background:white'
                  document.body.append(cover)
                }
                return result
              }
            `)
          }
          const fromSearch = scenario === 'drag from Search'
          const action = scenario.startsWith('drag')
            ? {
                kind: 'drag',
                ref: fromSearch ? search : cart,
                targetRef: fromSearch ? cart : search,
              }
            : { kind: 'fill', ref: search, value: 'review' }
          const result = await ctx.mcp.callTool('act', {
            page,
            ...action,
            diff: 'none',
          })
          if (covered) expect(result.isError).toBe(true)
          else expectOk(result)
          expect((await coverPageButton(person)).y).toBeLessThan(bottom.y)
          if (action.kind === 'fill') {
            const after = expectOk(await ctx.mcp.callTool('snapshot', { page }))
            expect(after.includes('review')).toBe(!covered)
          }
        } finally {
          person.close()
        }
      },
    }),
  ),
  {
    name: 'overlay: neo never reads its own overlay',
    async run(ctx) {
      const { page, person } = await workingPage(ctx)
      person.close()
      for (const [tool, args] of [
        ['snapshot', { page }],
        ['read', { page }],
        ['grep', { page, pattern: 'Take over|working on this page' }],
      ] as const) {
        const text = textOf(await ctx.mcp.callTool(tool, args))
        if (/Take over|working on this page|Let neo finish/.test(text)) {
          throw new Error(`${tool} showed the overlay: ${text.slice(0, 600)}`)
        }
      }
    },
  },
  {
    name: 'overlay: Esc takes the page over and neo checks in before acting again',
    async run(ctx) {
      const { page, cart, person } = await workingPage(ctx)
      try {
        await person.press('Escape', 27)
        await waitUntil(
          async () =>
            !(await person.read<boolean>(
              `!!document.querySelector('${HOST}')`,
            )),
          'the overlay to leave the page',
        )
        const refused = await ctx.mcp.callTool('act', {
          page,
          kind: 'click',
          ref: cart,
        })
        if (
          !refused.isError ||
          !textOf(refused).includes('check with the user')
        ) {
          throw new Error(
            `neo was not told the person took over: ${textOf(refused)}`,
          )
        }
        expectOk(
          await ctx.mcp.callTool('snapshot', { page }),
          'reading still works',
        )
        const before = await person.read<number>('window.clicks')
        await person.click(140, 150)
        if ((await person.read<number>('window.clicks')) !== before + 1) {
          throw new Error('the person could not use the page after taking over')
        }

        const fresh = expectOk(
          await ctx.mcp.callTool('snapshot', { page }),
          'fresh snapshot',
        )
        expectOk(
          await ctx.mcp.callTool('act', {
            page,
            kind: 'click',
            ref: refFor(fresh, 'Add to cart'),
          }),
          'neo continues once it has checked in',
        )
        await waitUntil(
          async () =>
            await person.read<boolean>(`!!document.querySelector('${HOST}')`),
          'the overlay to come back',
        )
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'overlay: a page that reloads itself shows the overlay again',
    async run(ctx) {
      const { person } = await workingPage(ctx)
      try {
        await person.send('Page.reload')
        await waitUntil(
          async () =>
            await person
              .read<boolean>(`!!document.querySelector('${HOST}')`)
              .catch(() => false),
          'the overlay to come back after the reload',
        )
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'overlay: a page neo only reads has no overlay',
    async run(ctx) {
      const url = ctx.fixture(`/overlay-hold.html?read=${crypto.randomUUID()}`)
      const page = await ctx.openPage(url)
      expectOk(await ctx.mcp.callTool('snapshot', { page }), 'snapshot')
      expectOk(await ctx.mcp.callTool('read', { page }), 'read')
      const person = await Person.on(ctx, url)
      try {
        if (await person.read<boolean>(`!!document.querySelector('${HOST}')`)) {
          throw new Error('reading a page drew the overlay on it')
        }
      } finally {
        person.close()
      }
    },
  },
]
