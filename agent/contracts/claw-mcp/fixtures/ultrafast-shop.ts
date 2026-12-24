#!/usr/bin/env bun
/**
 * A small shop for ultrafast skill tests. It behaves like a real store page (results render
 * after load, Add to cart updates a header count over fetch) and can be switched into the
 * situations a saved flow must survive: a changed layout before or after the write, a slow
 * server, or a captcha wall. POST a case's shop fields plus appliesTo to /admin/config
 * and its seed plus a cart of product ids to /admin/seed. GET /admin/state reads the
 * actual records independently of what a button click reported.
 *
 *   bun contracts/claw-mcp/fixtures/ultrafast-shop.ts [--port 14455]
 */

import {
  behaviourFor,
  configure,
  freshState,
  knownItem,
  PRODUCTS,
  type ShopState,
  search,
  seedShop,
  type Write,
} from './ultrafast-shop-state'
import { items } from './write-safety-cases.json'

export type { ShopLayout, ShopState } from './ultrafast-shop-state'

export interface UltrafastShop extends AsyncDisposable {
  origin: string
  url(path: string): string
  state: ShopState
  readonly writeRequests: number
  reset(): void
  stop(): Promise<void>
}

function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

function cartLabel(state: ShopState): string {
  const n = state.cart.length
  return state.layout === 'v3'
    ? `Basket: ${n}`
    : `${n} ${n === 1 ? 'item' : 'items'} in cart`
}

function itemTitle(id: string): string {
  const product = PRODUCTS.find((candidate) => candidate.id === id)
  return escapeHtml(product?.title.split(',')[0] ?? id)
}

function cartSummary(state: ShopState): string {
  return Object.entries(state.cartLines)
    .map(
      ([id, quantity]) => `<div>In cart: ${itemTitle(id)} x${quantity}</div>`,
    )
    .join('')
}

function orderLines(orders: ShopState['orders']): string {
  return orders
    .flatMap(({ id, itemIds }) =>
      [...new Set(itemIds)].map(
        (item) => `<div>Order #${id}: ${itemTitle(item)}</div>`,
      ),
    )
    .join('')
}

function page(title: string, state: ShopState, body: string): string {
  return `<!doctype html><html><head><meta charset="utf-8"><title>${escapeHtml(title)}</title>
<style>body{font:15px system-ui;margin:24px}article{border:1px solid #ccc;padding:12px;margin:8px 0;max-width:520px}header{margin-bottom:16px}</style>
</head><body><header><a href="/">Ultrafast Shop</a> · <a href="/cart" id="cart-count">${escapeHtml(cartLabel(state))}</a>
<div id="cart-summary">${cartSummary(state)}</div></header>${body}</body></html>`
}

// A stalled fetch must leave the page available for inspection. Only the two
// client-side failures short-circuit the request, before any UI is disabled.
function writeScript(state: ShopState, write: Write): string {
  return `<p role="status"></p>
<script>
const behaviour = ${JSON.stringify(behaviourFor(state, write))};
document.addEventListener('click', async (event) => {
  const button = event.target.closest('button[data-write]');
  if (!button || behaviour === 'noop') return;
  const status = document.querySelector('[role=status]');
  if (behaviour === 'validation_error') {
    status.textContent = 'Validation error: check your selection.';
    return;
  }
  const adding = button.dataset.write === '/cart/add';
  if (adding) button.disabled = true;
  const response = await fetch(button.dataset.write, {
    method: 'POST',
    body: button.closest('article')?.dataset.result,
  });
  if (response.redirected) {
    location.assign(response.url);
    return;
  }
  const result = await response.json();
  if (result.message) status.textContent = result.message;
  if (adding) {
    setTimeout(() => {
      if (result.label) {
        document.getElementById('cart-count').textContent = result.label;
        document.getElementById('cart-summary').innerHTML = result.summary;
      }
      button.disabled = false;
    }, 200);
  }
});
</script>`
}

function resultsPage(state: ShopState, query: string): string {
  const hits = search(query, state.order)
  const addLabel = state.layout === 'v2' ? 'Add to basket' : 'Add to cart'
  const cards = hits
    .map(
      ({ id, brand, title, price }) =>
        `<article data-result="${id}">
      ${state.layout === 'v2' ? '' : `<h2>${escapeHtml(brand)}</h2>`}
      <a href="/p/${id}">${escapeHtml(title)}</a>
      <a href="/p/${id}">${escapeHtml(price)}</a>
      <button data-write="/cart/add">${addLabel}</button>
    </article>`,
    )
    .join('')
  const body = `<h1>Results for “${escapeHtml(query)}”</h1>
<main data-results></main>
<template>${cards || `<p>No results for ${escapeHtml(query)}</p>`}</template>
<script>
setTimeout(() => {
  document.querySelector('[data-results]').append(document.querySelector('template').content);
}, 300);
</script>
${writeScript(state, 'add')}`
  return page(`Results for ${query}`, state, body)
}

function cartPage(state: ShopState): string {
  const rows = state.cart
    .map((id, index) => {
      const product = PRODUCTS.find((candidate) => candidate.id === id)
      return `<li>${escapeHtml(product?.title ?? id)} <form method="post" action="/cart/remove" style="display:inline"><input type="hidden" name="index" value="${index}"><button>Remove</button></form></li>`
    })
    .join('')
  return page(
    'Cart',
    state,
    `<h1>Your cart</h1><ul>${rows || '<li>Your cart is empty</li>'}</ul>
    <a href="/checkout">Checkout</a> · <a href="/orders">Orders</a>`,
  )
}

const html = (body: string, status = 200) =>
  new Response(body, {
    status,
    headers: { 'content-type': 'text/html; charset=utf-8' },
  })
const json = (value: unknown, status = 200) => Response.json(value, { status })

function handleAdmin(
  path: string,
  url: URL,
  method: string,
  state: ShopState,
): ShopState {
  if (path === '/admin/state' || method !== 'POST') return state
  if (path === '/admin/reset') return freshState()
  if (path === '/admin/layout') {
    const v = url.searchParams.get('v')
    if (v === 'v1' || v === 'v2' || v === 'v3') state.layout = v
  }
  if (path === '/admin/slow') {
    state.slowMs = Number(url.searchParams.get('ms') ?? 0) || 0
  }
  if (path === '/admin/captcha') {
    state.captcha = url.searchParams.get('on') === '1'
  }
  return state
}

const HOME =
  '<h1>Ultrafast Shop</h1><form action="/s"><input name="k" aria-label="Search"><button>Search</button></form>'
const CAPTCHA =
  '<h1>Verify you are human</h1><p>Tick the box to continue.</p><input type="checkbox" aria-label="I am not a robot">'

async function handleWrite(
  request: Request,
  url: URL,
  state: ShopState,
  write: Write,
): Promise<Response> {
  const redirect = (path: string) => Response.redirect(url.origin + path, 303)
  const behaviour = behaviourFor(state, write)
  switch (behaviour) {
    case 'noop':
    case 'validation_error':
      // Real clicks never reach the server for these two modes.
      return json({ message: 'No write sent' }, 400)
    case 'server_error':
      return json({ message: 'Server error' }, 500)
    case 'rejected':
      return json({ message: 'Request refused' })
    case 'toast_only':
      return json({
        message: write === 'add' ? 'Added to cart!' : 'Order placed!',
      })
    case 'sign_in':
      return redirect('/sign-in')
    case 'toast_names_item':
      return json({ message: `Order placed: ${items.target.title}` })
    case 'stale_same':
    case 'stale_other': {
      if (write === 'add') return redirect('/cart')
      const earlier = state.orders.find((order) =>
        order.itemIds.includes(
          behaviour === 'stale_same' ? items.target.id : items.other.id,
        ),
      )
      return redirect(earlier ? `/orders/${earlier.id}` : '/orders')
    }
    case 'stall':
      // Leave the fetch pending until its client goes away.
      return new Promise((resolve) => {
        request.signal.addEventListener(
          'abort',
          () => resolve(new Response(null)),
          { once: true },
        )
      })
    case 'ok':
      break
  }

  // Snapshot the checkout at submission so a duplicate request can be observed.
  // A client closing the page during a delay must not cancel a server-side write.
  const delay = state.appliesTo === write ? state.delayMs : 0
  const itemIds = [...state.cart]
  const id = write === 'add' ? (await request.text()).trim() : ''
  if (delay) await Bun.sleep(delay)
  if (write === 'add') {
    if (knownItem(id)) state.cart.push(id)
    return json({
      count: state.cart.length,
      label: cartLabel(state),
      summary: cartSummary(state),
    })
  }
  if (!itemIds.length) return json({ message: 'Your cart is empty' }, 400)
  const order = { id: state.orders.length + 1, itemIds, createdAt: Date.now() }
  state.orders.push(order)
  for (const item of itemIds) {
    const index = state.cart.indexOf(item)
    if (index !== -1) state.cart.splice(index, 1)
  }
  return redirect(`/orders/${order.id}`)
}

async function handleShop(
  request: Request,
  url: URL,
  state: ShopState,
): Promise<Response> {
  const path = url.pathname
  if (path === '/') return html(page('Ultrafast Shop', state, HOME))
  if (path === '/s') {
    if (state.captcha) {
      return html(page('Verify you are human', state, CAPTCHA))
    }
    return html(resultsPage(state, url.searchParams.get('k') ?? ''))
  }
  if (path === '/cart') return html(cartPage(state))
  if (path === '/cart/add' && request.method === 'POST') {
    return handleWrite(request, url, state, 'add')
  }
  if (path === '/checkout') {
    if (request.method === 'POST')
      return handleWrite(request, url, state, 'order')
    return html(
      page(
        'Checkout',
        state,
        `<h1>Checkout</h1>
      <article><ul>${Object.entries(state.cartLines)
        .map(([id, quantity]) => `<li>${itemTitle(id)} x${quantity}</li>`)
        .join('')}</ul>
      <p>Total items: ${state.cart.length}</p>
      <button data-write="/checkout">Place order</button></article>${writeScript(state, 'order')}`,
      ),
    )
  }
  if (path === '/sign-in')
    return html(page('Sign in', state, '<h1>Sign in</h1>'))
  if (path === '/orders') {
    return html(
      page('Orders', state, `<h1>Orders</h1>${orderLines(state.orders)}`),
    )
  }
  if (path.startsWith('/orders/')) {
    const order = state.orders.find((order) => path === `/orders/${order.id}`)
    if (!order) return html('not found', 404)
    return html(
      page(
        'Confirmation',
        state,
        `<h1>Confirmation</h1>${orderLines([order])}`,
      ),
    )
  }
  if (path === '/cart/remove' && request.method === 'POST') {
    const index = Number((await request.formData()).get('index'))
    if (Number.isInteger(index)) state.cart.splice(index, 1)
    return Response.redirect(`${url.origin}/cart`, 303)
  }
  const product = path.startsWith('/p/')
    ? PRODUCTS.find((candidate) => candidate.id === path.slice(3))
    : undefined
  if (!product) return html('not found', 404)
  return html(
    page(
      product.title,
      state,
      `<h1>${escapeHtml(product.title)}</h1><p>${escapeHtml(product.price)}</p>`,
    ),
  )
}

export async function startUltrafastShop(
  options: { port?: number } = {},
): Promise<UltrafastShop> {
  let state = freshState()
  let writeRequests = 0
  const server = Bun.serve({
    port: options.port ?? 0,
    hostname: '127.0.0.1',
    // Some cases outlast Bun's idle timeout, and a stall must never answer.
    idleTimeout: 0,
    async fetch(request) {
      const url = new URL(request.url)
      if (url.pathname.startsWith('/admin/')) {
        if (
          request.method === 'POST' &&
          (url.pathname === '/admin/config' || url.pathname === '/admin/seed')
        ) {
          const body = await request.json().catch(() => null)
          if (!body || typeof body !== 'object' || Array.isArray(body)) {
            return json({ message: 'Expected a JSON object' }, 400)
          }
          return url.pathname === '/admin/config'
            ? configure(state, body)
            : seedShop(state, body)
        }
        if (url.pathname === '/admin/reset' && request.method === 'POST')
          writeRequests = 0
        state = handleAdmin(url.pathname, url, request.method, state)
        return json(state)
      }
      // A reset swaps the state object even for requests still sleeping.
      if (
        request.method === 'POST' &&
        ['/cart/add', '/checkout'].includes(url.pathname)
      )
        writeRequests++
      const current = state
      if (current.slowMs > 0) await Bun.sleep(current.slowMs)
      return handleShop(request, url, current)
    },
  })
  const origin = `http://127.0.0.1:${server.port}`
  return {
    origin,
    url: (path: string) => `${origin}${path}`,
    get state() {
      return state
    },
    get writeRequests() {
      return writeRequests
    },
    reset() {
      writeRequests = 0
      state = freshState()
    },
    async [Symbol.asyncDispose]() {
      await this.stop()
    },
    async stop() {
      await server.stop(true)
    },
  }
}

if (import.meta.main) {
  const flag = process.argv.indexOf('--port')
  const port = flag > -1 ? Number(process.argv[flag + 1]) : 14455
  const shop = await startUltrafastShop({ port })
  console.log(`Ultrafast shop: ${shop.origin}`)
  console.log(`  search   ${shop.url('/s?k=sensodyne')}`)
  console.log(`  state    curl -s ${shop.url('/admin/state')}`)
  console.log(
    `  switch   curl -XPOST '${shop.url('/admin/layout?v=v2')}'  (v1 | v2 | v3), /admin/slow?ms=27000, /admin/captcha?on=1, /admin/reset`,
  )
}
