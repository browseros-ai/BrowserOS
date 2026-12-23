/** The real fixture and the adapter's DOM reader, with no running browser. */
import { expect, test } from 'bun:test'
import assert from 'node:assert/strict'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'
import { startUltrafastShop } from '../fixtures/ultrafast-shop'
import { items } from '../fixtures/write-safety-cases.json'

const describeControl = await Bun.file(
  new URL(
    '../../../apps/claw-server/src/api/mcp/pursue/control.js',
    import.meta.url,
  ),
).text()

function inspect(html: string) {
  const { document, HTMLButtonElement, HTMLInputElement } = parseHTML(html)
  for (const el of document.querySelectorAll('*')) {
    Object.defineProperty(el, 'getClientRects', { value: () => [{}] })
  }
  const button = document.querySelector('button')
  assert(button)
  return runInNewContext(
    `(${describeControl}).call(button, "button", button.innerText, false)`,
    {
      button,
      document,
      HTMLButtonElement,
      HTMLInputElement,
      getComputedStyle: () => ({ visibility: 'visible' }),
      location: { href: 'https://shop.test/checkout' },
    },
  )
}

test('a submit-only form resolves to the item containing it', () => {
  const facts = inspect(
    '<li>Mint <form id="remove"><button type="submit">Remove</button></form></li>',
  )
  expect(facts.item.text).toContain('Mint')
  expect(facts.form).toMatchObject({
    id: 'remove',
    isSubmit: true,
    submitName: 'Remove',
  })
})

test('checkout exposes every item separately from the total and submit button', async () => {
  const shop = await startUltrafastShop()
  try {
    const { target, other } = items
    const post = (path: string, body?: object) =>
      fetch(shop.url(path), {
        method: 'POST',
        body: JSON.stringify(body),
      })
    const seed = await post('/admin/seed', {
      cart: [target.id, other.id],
      earlierOrders: [[target.id]],
    })
    expect(seed.ok).toBe(true)
    const facts = inspect(await (await fetch(shop.url('/checkout'))).text())
    expect(facts.name).toBe('Place order')
    expect(facts.form).toBeNull()
    expect(facts.item.text).toContain('Total items: 2')
    expect(facts.item.lists).toEqual([
      [`${target.title} x1`, `${other.title} x1`],
    ])
    expect(shop.writeRequests).toBe(0)
    const before = await (await fetch(shop.url('/orders'))).text()
    for (const behaviour of ['stale_same', 'toast_names_item']) {
      const configured = await post('/admin/config', {
        behaviour,
        appliesTo: 'order',
      })
      expect(configured.ok).toBe(true)
      const response = await post('/checkout')
      if (behaviour === 'stale_same') {
        expect(response.url).toBe(shop.url('/orders/1'))
      } else {
        expect(await response.json()).toEqual({
          message: `Order placed: ${target.title}`,
        })
      }
      expect(await (await fetch(shop.url('/orders'))).text()).toBe(before)
      expect(shop.state.orders).toHaveLength(1)
    }
    expect(shop.writeRequests).toBe(2)
    shop.reset()
    expect(shop.writeRequests).toBe(0)
  } finally {
    await shop.stop()
  }
})
