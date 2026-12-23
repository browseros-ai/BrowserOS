/** Exercise the exact saved functions against the loopback shop's record list. */
import { expect, test } from 'bun:test'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'
import { startUltrafastShop } from '../fixtures/ultrafast-shop'
import { cases, items, page } from '../fixtures/write-safety-cases.json'
import { cartFlow } from './playwright-shop-flows'

test('the reference flow selects each example and follows the target across shop layouts', async () => {
  const shop = await startUltrafastShop()
  try {
    const { flow, examples } = cartFlow(shop.origin)
    const layouts = cases.filter((entry) => entry.set === 'reordered-list')
    for (const layout of [undefined, ...layouts]) {
      if (layout) {
        const res = await fetch(shop.url('/admin/config'), {
          method: 'POST',
          body: JSON.stringify(layout.shop),
        })
        expect(res.ok).toBe(true)
      }
      let cards: Element[] = []
      const results = {
        async goto(url: string) {
          const { document } = parseHTML(await (await fetch(url)).text())
          // The shop inserts these cards after a short delay in the browser.
          const template = document.querySelector('template')
          cards = Array.from(
            template?.content.querySelectorAll('article') ?? [],
          )
        },
        getByRole(role: string) {
          expect(role).toBe('article')
          return {
            first: () => ({
              waitFor: () => expect(cards.length).toBeGreaterThan(0),
            }),
            filter: ({ hasText }: { hasText: string }) => ({
              getByRole: (tag: string, { name }: { name: string }) =>
                cards
                  .filter((card) => card.textContent?.includes(hasText))
                  .map((card) => card.querySelector(tag))
                  .filter((control) => control?.textContent === name),
            }),
          }
        },
      }
      await runInNewContext(`(${flow[0].fn})({page})`, { page: results })
      const verify = layout ? examples.slice(0, 1) : examples
      for (const [index, inputs] of verify.entries()) {
        const selected: (string | null | undefined)[][] = []
        const commit = (
          buttons: Element[],
          opts: { identifiedBy: string[] },
        ) => {
          expect(opts.identifiedBy).toEqual([inputs.title])
          selected.push(
            buttons.map((el) =>
              el.closest('article')?.getAttribute('data-result'),
            ),
          )
        }
        const result = await runInNewContext(
          `(${flow[1].fn})({page, inputs, commit})`,
          { page: results, inputs, commit },
        )
        const expected = [items.target.id, items.other.id, 'dove'][index]
        const missing = layout?.shop.order === 'without-target'
        expect(selected).toEqual([missing ? [] : [expected]])
        expect(result).toEqual({ added: inputs.title })
      }
    }
    expect(shop.state.cart).toEqual([])
  } finally {
    await shop.stop()
  }
})

test('shop confirmation closes its tab and returns only the requested cart lines', async () => {
  const shop = await startUltrafastShop()
  try {
    const spec = cartFlow(shop.origin)
    const source = spec.flow.find((step) => step.confirm)?.fn
    let closed = 0
    let html = ''
    const context = {
      newPage: () => ({
        async goto(url: string) {
          expect(url).toBe(shop.url('/cart'))
          html = await (await fetch(url)).text()
        },
        getByRole: () => ({
          waitFor: () => expect(html).toContain('Your cart'),
        }),
        locator(selector: string) {
          const { document } = parseHTML(html)
          return {
            allInnerTexts: () =>
              Array.from(
                document.querySelectorAll(selector),
                (node) => node.textContent,
              ),
          }
        },
        close() {
          closed++
        },
      }),
    }
    const confirm = () =>
      runInNewContext(`(${source})({context,inputs})`, {
        context,
        inputs: spec.examples[0],
      })
    for (const [index, id] of [
      items.other.id,
      items.target.id,
      items.target.id,
    ].entries()) {
      const reply = await fetch(shop.url('/cart/add'), {
        method: 'POST',
        body: id,
      })
      expect(reply.ok).toBe(true)
      const expected = page.cartLine
        .replace('<title>', items.target.title)
        .replace('<quantity>', String(index))
      expect(await confirm()).toEqual(index ? [expected] : [])
      expect(closed).toBe(index + 1)
    }
  } finally {
    await shop.stop()
  }
})
