/** The real fixture and the adapter's DOM reader, with no running browser. */
import { expect, test } from 'bun:test'
import assert from 'node:assert/strict'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'
import {
  type LocatorOptions,
  withLocatorOptions,
} from '../../../crates/neo-sdk/neo-playwright-js/src/prelude/selectors'
import layoutsWithPeers from '../fixtures/item-identity.json'
import { startUltrafastShop } from '../fixtures/ultrafast-shop'
import { items } from '../fixtures/write-safety-cases.json'

const describeControl = await Bun.file(
  new URL(
    '../../../apps/claw-server/src/api/mcp/pursue/control.js',
    import.meta.url,
  ),
).text()

function inspect(html: string, selector = 'button') {
  const { document, HTMLButtonElement, HTMLInputElement } = parseHTML(html)
  for (const el of document.querySelectorAll('*')) {
    Object.defineProperty(el, 'getClientRects', { value: () => [{}] })
  }
  const button = document.querySelector<HTMLElement>(selector)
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

const prelude = await Bun.file(
  new URL(
    '../../../apps/claw-server/src/services/flow/playwright-prelude.js',
    import.meta.url,
  ),
).text()

// Linkedom supplies the same DOM to both adapters. Implement only the
// handle reads the flow uses for buttons inside this set of item layouts.
function handle(node: HTMLElement) {
  return {
    innerText: () => node.innerText,
    getAttribute: (name: string) => node.getAttribute(name),
    click: () => node.click(),
    $(selector: string): unknown {
      const containers = 'form,article,tr,li'
      if (selector.startsWith('xpath=ancestor-or-self::')) {
        const item = node.closest<HTMLElement>(containers)
        return item && handle(item)
      }
      if (selector === 'xpath=..')
        return node.parentElement && handle(node.parentElement)
      if (selector.startsWith('xpath=self::*[self::td')) {
        return node.matches('td,th') ||
          node.parentElement?.children.length === 1
          ? this
          : null
      }
      if (selector.startsWith('xpath=self::*[count(')) {
        const peer = node.previousElementSibling ?? node.nextElementSibling
        return node.parentElement?.children.length === 2 &&
          peer?.matches('ul,ol,[role=list]')
          ? this
          : null
      }
      if (selector.startsWith('xpath=self::')) {
        return node.matches(
          selector.includes('self::button') ? 'button' : containers,
        )
          ? this
          : null
      }
      throw new Error(selector)
    },
    $$(selector: string): unknown[] {
      assert(
        selector.includes('preceding-sibling::') &&
          selector.includes('following-sibling::'),
      )
      assert(selector.includes('self::button'))
      return Array.from(node.parentElement?.children ?? [])
        .filter(
          (el) =>
            el !== node && (el.matches('button') || el.querySelector('button')),
        )
        .map((el) => handle(el as HTMLElement))
    },
  }
}

async function selectItem(html: string, foreign = false, identity = ['Book']) {
  const { document } = parseHTML(html)
  const button = document.querySelector<HTMLElement>('#target')
  assert(button)
  let clicks = 0
  button.addEventListener('click', () => clicks++)
  const frame = {}
  function locator(selector: string, options?: LocatorOptions) {
    const local = foreign && selector === 'sold' ? {} : frame
    const built = withLocatorOptions('locator', local, selector, options)
    return {
      _frame: local,
      _selector: built,
      filter: (opts: LocatorOptions) => locator(built, opts),
      elementHandles: () => [handle(button)],
    }
  }
  const run = runInNewContext(`(${prelude})`, { setTimeout, clearTimeout })
  const outcome = await run(
    { page: { locator }, neo: {}, setTimeout, clearTimeout },
    {
      mode: 'live',
      deadlineMs: 2000,
      steps: [
        {
          n: 1,
          commit: true,
          src: `({page,commit}) => commit(
        page.locator('#target', {has:page.locator('label')}).filter({hasNot:page.locator('sold')}),
        {identifiedBy:${JSON.stringify(identity)}})`,
        },
      ],
    },
  )
  return { outcome, clicks }
}

const layouts = [
  [
    'two matching buttons',
    '<form id="f"><div>Book<button>Add</button></div><div>Extra<button id="target">Add</button></div></form>',
    false,
  ],
  [
    'adjacent cells',
    '<table><tr><td>Book</td><td><button id="target">Add</button></td></tr></table>',
    true,
  ],
  [
    'single item',
    '<article>Book<button id="target">Add</button></article>',
    true,
  ],
  [
    'sibling cancel',
    '<form id="f">Book<button id="target">Save</button><button>Cancel</button></form>',
    true,
  ],
  [
    'checkout',
    '<form id="f"><ul><li>Book</li></ul><button id="target">Order</button></form>',
    true,
  ],
  [
    'checkout with a wrapped button',
    '<form id="f"><ul><li>Book</li></ul><footer><button id="target">Order</button></footer></form>',
    true,
  ],
] as const
for (const [name, html, allowed] of layouts) {
  test(`flow and Pursue associate the same item with the button in ${name}`, async () => {
    const { item, peerRows } = inspect(html, '#target')
    expect(item.text).toContain(allowed ? 'Book' : 'Extra')
    expect(
      peerRows.some(
        (c: { text: string; role: string }) =>
          c.role === 'button' && c.text.includes('Book'),
      ),
    ).toBe(!allowed)
    const { outcome, clicks } = await selectItem(html)
    expect(allowed ? outcome.status : outcome.kind).toBe(
      allowed ? 'submitted' : 'target_ambiguous',
    )
    expect(clicks).toBe(Number(allowed))
  })
}

for (const [name, first, identity] of [
  ['shared heading', 'Book<button>Add</button>', ['Store', 'Book']],
  ['sold-out sibling', 'Book (sold out)', ['Book']],
  ['heading alone', 'Book (sold out)', ['Store']],
] as const) {
  test(`the selected row must prove identity with a ${name}`, async () => {
    const html = `<form id="f"><h2>Store</h2><div>${first}</div><div>Extra<button id="target">Add</button></div></form>`
    const { outcome, clicks } = await selectItem(html, false, [...identity])
    expect(clicks).toBe(0)
    expect(outcome.kind).toBe('target_ambiguous')
    const { item } = inspect(html, '#target')
    expect(item.text).toContain('Extra')
    expect(item.text).not.toContain('Book')
    expect(item.text).not.toContain('Store')
  })
}

for (const [name, rows] of [
  [
    'custom elements',
    '<shop-row>Book (sold out)</shop-row><shop-row>Extra<button id="target">Add</button></shop-row>',
  ],
  [
    'different wrappers',
    '<article>Book (sold out)</article><aside>Extra<button id="target">Add</button></aside>',
  ],
  [
    'a list and another product',
    '<ul><li>Book (sold out)</li></ul><aside>Extra<button id="target">Add</button></aside>',
  ],
]) {
  test(`a sold-out item cannot supply identity across ${name}`, async () => {
    const html = `<form id="f">${rows}</form>`
    const { clicks } = await selectItem(html)
    expect(clicks).toBe(0)
    const { item } = inspect(html, '#target')
    expect(item.text).toContain('Extra')
    expect(item.text).not.toContain('Book')
  })
}

// The decision loop consumes these same descriptor facts in write_safety.rs.
for (const fixture of layoutsWithPeers) {
  test(`shared form identity with ${fixture.name}`, async () => {
    const { html, identity, sends } = fixture
    const { clicks, outcome } = await selectItem(html, false, identity)
    expect(clicks).toBe(sends)
    expect(sends ? outcome.status : outcome.kind).toBe(
      sends ? 'submitted' : 'target_ambiguous',
    )
    const facts = inspect(html, '#target')
    expect(facts.item).toEqual(fixture.item)
    expect(facts.peerRows).toEqual(fixture.peerRows)
  })
}

test('a selected row can prove every term with its own text', async () => {
  const html =
    '<form id="f"><div>Extra (sold out)</div><div>Blue Book<button id="target">Add</button></div></form>'
  const { item } = inspect(html, '#target')
  expect(item.text).toContain('Blue Book')
  expect(item.text).not.toContain('Extra')
  const { outcome, clicks } = await selectItem(html, false, ['Blue', 'Book'])
  expect(outcome.status).toBe('submitted')
  expect(clicks).toBe(1)
})

test('nested hasNot still enforces the SDK frame boundary before clicking', async () => {
  const { outcome, clicks } = await selectItem(layouts[2][1], true)
  expect(outcome.data.message).toContain('same frame')
  expect(clicks).toBe(0)
})
