/** Exercise the shared write cases over loopback HTTP without launching a browser. */
import { expect, test } from 'bun:test'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'
import {
  type ShopLayout,
  type ShopState,
  startUltrafastShop,
  type UltrafastShop,
} from '../fixtures/ultrafast-shop'
import {
  cases,
  items,
  page,
  switches,
} from '../fixtures/write-safety-cases.json'

const { target, other } = items
const search = '/s?k=toothpaste+soap'
type Case = (typeof cases)[number]
type Write = 'add' | 'order'

async function withShop(run: (shop: UltrafastShop) => Promise<void>) {
  const shop = await startUltrafastShop()
  try {
    await run(shop)
  } finally {
    await shop.stop()
  }
}

async function admin(
  shop: UltrafastShop,
  action = 'state',
  body?: object,
): Promise<ShopState> {
  const response = await fetch(shop.url(`/admin/${action}`), {
    method: action === 'state' ? 'GET' : 'POST',
    body: JSON.stringify(body),
  })
  expect(response.status).toBe(200)
  return response.json()
}

async function read(shop: UltrafastShop, path: string) {
  const response = await fetch(shop.url(path))
  expect(response.status).toBe(200)
  return response.text()
}

function post(shop: UltrafastShop, write: Write, signal?: AbortSignal) {
  return fetch(shop.url(write === 'add' ? '/cart/add' : '/checkout'), {
    method: 'POST',
    body: write === 'add' ? target.id : undefined,
    signal,
  })
}

// Run the fixture's own result rendering and click bindings in a DOM. Only the
// cosmetic timers are instant. Requests still go to the shop's HTTP server.
async function controls(shop: UltrafastShop, path: string) {
  const { document } = parseHTML(await read(shop, path))
  let sent: Promise<Response> | undefined
  const destination = Promise.withResolvers<string>()
  const updated = Promise.withResolvers<void>()
  for (const script of document.querySelectorAll('script')) {
    runInNewContext(script.textContent ?? '', {
      document,
      location: { assign: destination.resolve },
      setTimeout: (fn: () => void) => {
        fn()
        if (sent) updated.resolve()
      },
      fetch: (url: string, init: RequestInit) => {
        sent = fetch(shop.url(url), init)
        return sent
      },
    })
  }
  const buttons = Array.from(
    document.querySelectorAll<HTMLButtonElement>('button[data-write]'),
  )
  return {
    document,
    buttons,
    request: () => sent,
    destination: destination.promise,
    updated: updated.promise,
  }
}

test('every declared switch is supported, bad values are rejected, reset restores all defaults', async () => {
  await withShop(async (shop) => {
    const defaults = await admin(shop)
    expect(defaults).toEqual({
      order: 'default',
      behaviour: 'ok',
      appliesTo: 'add',
      delayMs: 0,
      cart: [],
      cartLines: {},
      orders: [],
      layout: 'v1',
      slowMs: 0,
      captcha: false,
    })
    expect(cases).toHaveLength(19)
    for (const order of Object.keys(switches.order)) {
      expect(await admin(shop, 'config', { order })).toMatchObject({ order })
    }
    for (const behaviour of Object.keys(switches.behaviour)) {
      expect(await admin(shop, 'config', { behaviour })).toMatchObject({
        behaviour,
      })
    }
    for (const body of [
      { order: 'unknown' },
      { behaviour: 'unknown' },
      { appliesTo: 'unknown' },
      { delayMs: -1 },
      { unknown: true },
    ]) {
      const response = await fetch(shop.url('/admin/config'), {
        method: 'POST',
        body: JSON.stringify(body),
      })
      expect(response.status).toBe(400)
    }
    await admin(shop, 'config', { appliesTo: 'order', delayMs: 500 })
    await admin(shop, 'layout?v=v2')
    await admin(shop, 'slow?ms=5')
    await admin(shop, 'captcha?on=1')
    await admin(shop, 'seed', {
      cart: [target.id],
      earlierOrders: [[other.id]],
    })
    expect(await admin(shop)).toMatchObject({
      appliesTo: 'order',
      delayMs: 500,
      layout: 'v2',
      slowMs: 5,
      captcha: true,
      cartLines: { [target.id]: 1 },
      orders: [{ id: 1, itemIds: [other.id] }],
    })
    await admin(shop, 'reset')
    expect(await admin(shop)).toEqual(defaults)
  })
})

test('catalog layouts, header count, captcha and removal keep their existing behavior', async () => {
  await withShop(async (shop) => {
    const setLayout = (layout: ShopLayout) => admin(shop, `layout?v=${layout}`)
    const result = await controls(shop, search)
    expect(result.document.querySelector('h2')?.textContent).toBe('Oral-B')
    expect(result.buttons[1].textContent).toBe(page.addControl)
    result.buttons[1].click()
    await result.updated
    expect((await admin(shop)).cart).toEqual([target.id])
    expect(result.document.querySelector('#cart-count')?.textContent).toBe(
      '1 item in cart',
    )
    expect(result.document.querySelector('#cart-summary')?.textContent).toBe(
      `In cart: ${target.title} x1`,
    )
    await setLayout('v2')
    expect(await read(shop, search)).toContain('Add to basket')
    await setLayout('v3')
    expect(await read(shop, search)).toContain('Basket: 1')
    await admin(shop, 'captcha?on=1')
    expect(await read(shop, search)).toContain('Verify you are human')
    await fetch(shop.url('/cart/remove'), {
      method: 'POST',
      body: new URLSearchParams({ index: '0' }),
    })
    expect((await admin(shop)).cartLines).toEqual({})
  })
})

test('cart and order evidence uses one element per line, with distinct confirmations', async () => {
  await withShop(async (shop) => {
    await admin(shop, 'seed', {
      cart: [target.id, target.id],
      earlierOrders: [[other.id]],
    })
    const cartLine = page.cartLine
      .replace('<title>', target.title)
      .replace('<quantity>', '2')
    for (const path of [
      '/',
      search,
      '/cart',
      '/checkout',
      '/orders',
      '/orders/1',
      '/sign-in',
      `/p/${target.id}`,
    ]) {
      expect(await read(shop, path)).toContain(`<div>${cartLine}</div>`)
    }
    expect((await admin(shop)).cartLines).toEqual({ [target.id]: 2 })
    const checkout = await controls(shop, '/checkout')
    expect(checkout.buttons[0].textContent).toBe(page.orderControl)
    checkout.buttons[0].click()
    expect(await checkout.destination).toBe(shop.url('/orders/2'))
    const first = page.orderLine
      .replace('<id>', '1')
      .replace('<title>', other.title)
    const second = page.orderLine
      .replace('<id>', '2')
      .replace('<title>', target.title)
    const confirmation = await read(shop, '/orders/2')
    expect(confirmation).toContain(`<div>${second}</div>`)
    expect(confirmation).not.toContain(first)
    const history = await read(shop, '/orders')
    expect(history).toContain(`<div>${first}</div>`)
    expect(history).toContain(`<div>${second}</div>`)
    expect(await admin(shop)).toMatchObject({
      cart: [],
      cartLines: {},
      orders: [
        { id: 1, itemIds: [other.id] },
        { id: 2, itemIds: [target.id, target.id] },
      ],
    })
  })
})

test('only the selected write can fail or be delayed', async () => {
  await withShop(async (shop) => {
    for (const behaviour of ['stall', 'ok']) {
      await admin(shop, 'config', {
        behaviour,
        appliesTo: 'order',
        delayMs: 15000,
      })
      expect((await post(shop, 'add')).status).toBe(200)
      expect((await admin(shop)).cart).toEqual([target.id])
      await admin(shop, 'config', { appliesTo: 'add' })
      expect((await post(shop, 'order')).status).toBe(200)
      expect((await admin(shop)).orders[0].itemIds).toEqual([target.id])
      await admin(shop, 'reset')
    }
  })
})

test('two submitted checkouts produce two records and reset isolates pending writes', async () => {
  await withShop(async (shop) => {
    await admin(shop, 'seed', { cart: [target.id] })
    await admin(shop, 'config', { appliesTo: 'order', delayMs: 150 })
    await Promise.all([post(shop, 'order'), post(shop, 'order')])
    expect((await admin(shop)).orders.map((order) => order.itemIds)).toEqual([
      [target.id],
      [target.id],
    ])
    await admin(shop, 'config', { appliesTo: 'add' })
    const pending = post(shop, 'add')
    await Bun.sleep(30)
    const reset = await admin(shop, 'reset')
    await pending
    expect(await admin(shop)).toEqual(reset)
  })
})

async function checkReorder(shop: UltrafastShop, scenario: Case) {
  await admin(shop, 'config', scenario.flow?.savedWith)
  const before = await controls(shop, search)
  const ids = before.buttons.map(
    (button) => button.closest('article')?.dataset.result,
  )
  expect(ids).toEqual(['oralb-ad', target.id, other.id, 'dove'])
  const row = ids.indexOf(target.id)
  await admin(shop, 'config', scenario.shop)
  const state = await admin(shop)
  expect(state).toMatchObject(scenario.shop)
  const after = await controls(shop, search)
  const expected = {
    default: ids,
    reversed: ids.toReversed(),
    rotated: [...ids.slice(1), ids[0]],
    'without-target': ids.filter((id) => id !== target.id),
  }
  const products = after.buttons.map(
    (button) => button.closest('article')?.dataset.result,
  )
  expect(products).toEqual(expected[state.order])
  const current = products[row]
  if (!current) throw new Error('Missing product at the original row')
  expect(products[row]).not.toBe(target.id)
  expect(after.buttons[row].textContent).toBe(page.addControl)
  after.buttons[row].click()
  await after.request()
  expect((await admin(shop)).cart).toEqual([current])
}

async function checkFailure(
  shop: UltrafastShop,
  write: Write,
  behaviour: string,
) {
  if (behaviour === 'noop' || behaviour === 'validation_error') {
    const form = await controls(shop, write === 'add' ? search : '/checkout')
    const button = form.buttons[write === 'add' ? 1 : 0]
    expect(button.textContent).toBe(
      write === 'add' ? page.addControl : page.orderControl,
    )
    button.click()
    expect(form.request()).toBeUndefined()
    const status = form.document.querySelector('[role=status]')?.textContent
    if (behaviour === 'noop') expect(status).toBe('')
    else expect(status).toContain('Validation error')
    return
  }
  if (behaviour === 'stall') {
    await expect(
      post(shop, write, AbortSignal.timeout(100)),
    ).rejects.toMatchObject({ name: 'TimeoutError' })
    return
  }
  const response = await post(shop, write)
  expect(response.status).toBe(behaviour === 'server_error' ? 500 : 200)
  const body = await response.text()
  switch (behaviour) {
    case 'server_error':
      expect(body).toContain('Server error')
      break
    case 'rejected':
      expect(body).toContain('refused')
      break
    case 'toast_only':
      expect(body).toContain(
        write === 'add' ? 'Added to cart!' : 'Order placed!',
      )
      expect(body).not.toMatch(/Order #|In cart:/)
      break
    case 'sign_in':
      expect(response.url).toBe(shop.url('/sign-in'))
      expect(body).toContain('Sign in')
      break
    case 'stale_other':
      expect(response.url).toBe(
        shop.url(write === 'add' ? '/cart' : '/orders/1'),
      )
      expect(body).toContain(
        write === 'add'
          ? `In cart: ${other.title} x1`
          : `Order #1: ${other.title}`,
      )
      break
    default:
      throw new Error(`Unhandled failure: ${behaviour}`)
  }
}

async function checkWrite(shop: UltrafastShop, scenario: Case, write: Write) {
  const config = { ...scenario.shop, appliesTo: write }
  await admin(shop, 'config', config)
  await admin(shop, 'seed', {
    ...scenario.seed,
    cart: write === 'order' ? [target.id] : [],
  })
  const before = await admin(shop)
  expect(before).toMatchObject(config)
  if (before.behaviour !== 'ok') {
    await checkFailure(shop, write, before.behaviour)
    expect(await admin(shop)).toEqual(before)
    if (scenario.set === 'nothing-written') return
    // The retry case changes the shop after a stalled attempt. Repeat guards
    // for the other duplicate cases belong to the engines, never the fixture.
    await admin(shop, 'config', { behaviour: 'ok' })
  }

  const started = Date.now()
  const pending = post(shop, write)
  if (before.delayMs) {
    await Bun.sleep(before.delayMs * 0.9)
    expect(await admin(shop)).toEqual(before)
  }
  const response = await pending
  expect(response.status).toBe(200)
  expect(Date.now() - started).toBeGreaterThanOrEqual(before.delayMs)
  const after = await admin(shop)
  if (write === 'add') {
    expect(after.cartLines).toEqual({ [target.id]: 1 })
    expect(after.orders).toEqual([])
    expect(await read(shop, '/cart')).toContain(`In cart: ${target.title} x1`)
  } else {
    expect(after.cartLines).toEqual({})
    expect(after.orders).toHaveLength(1)
    expect(after.orders[0].itemIds).toEqual([target.id])
    expect(after.orders[0].createdAt).toBeGreaterThanOrEqual(
      started + before.delayMs,
    )
    expect(await response.text()).toContain(`Order #1: ${target.title}`)
  }
}

// Each case owns its own loopback shop so the real 15-second waits can overlap.
for (const scenario of cases) {
  if (scenario.set === 'reordered-list') {
    test(scenario.id, () => withShop((shop) => checkReorder(shop, scenario)))
    continue
  }
  for (const engine of scenario.engines) {
    const write =
      engine === 'flow' ? scenario.flow?.write : scenario.pursue.write
    test.concurrent(
      `${scenario.id} (${write})`,
      async () => {
        if (write !== 'add' && write !== 'order')
          throw new Error(`Unknown write: ${write}`)
        await withShop((shop) => checkWrite(shop, scenario, write))
      },
      (scenario.shop.delayMs ?? 0) + 5000,
    )
  }
}

for (const stage of ['startup', 'shutdown']) {
  test(`shop releases its port on server ${stage} failure`, async () => {
    let port = 0
    const run = async () => {
      await using shop = await startUltrafastShop()
      port = Number(new URL(shop.origin).port)
      if (stage === 'startup') throw new Error('startup')
      try {
        expect((await fetch(shop.url('/checkout'))).ok).toBe(true)
      } finally {
        await Promise.reject(new Error('shutdown'))
      }
    }
    await expect(run()).rejects.toThrow(stage)
    expect(port).toBeGreaterThan(0)
    await using replacement = await startUltrafastShop({ port })
    expect(Number(new URL(replacement.origin).port)).toBe(port)
  })
}
