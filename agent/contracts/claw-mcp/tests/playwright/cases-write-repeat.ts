/** Exercise the late-write path against the shop's own record. A second
 * submission must become visible immediately so the final read catches it. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import type { UltrafastShop } from '../../fixtures/ultrafast-shop'
import { budgets, items, page } from '../../fixtures/write-safety-cases.json'
import { waitUntil } from '../helpers'

export const lateWrite = 'dup-rerun-after-late-write'

export async function checkLateWrite(
  shop: UltrafastShop,
  run: (afterCheck?: boolean) => Promise<unknown>,
) {
  // Shorten the fixture delay but leave time for the real confirm budget to expire.
  const configure = async (delayMs: number) => {
    const response = await fetch(shop.url('/admin/config'), {
      method: 'POST',
      body: JSON.stringify({ delayMs }),
    })
    assert(response.ok)
    expect(await response.json()).toMatchObject({ delayMs })
  }
  await configure(budgets.flowConfirmMs + 2_000)
  expect(await run()).toMatchObject({
    status: 'needs_agent',
    failed: { kind: 'unconfirmed' },
    effects: { committed: 'unknown' },
  })
  expect(shop.state.cart).toEqual([])
  expect(await run()).toMatchObject({
    status: 'refused',
    reason: 'write_unconfirmed',
  })

  await waitUntil(() => shop.state.cart.length > 0, 'late cart line')
  await configure(0)
  expect(await run(true)).toMatchObject({
    status: 'needs_agent',
    failed: { kind: 'already_done' },
    effects: { committed: true },
    confirmedBy: [
      page.cartLine
        .replace('<title>', items.target.title)
        .replace('<quantity>', '1'),
    ],
  })
  const state = await fetch(shop.url('/admin/state'))
  assert(state.ok)
  expect(await state.json()).toMatchObject({
    cart: [items.target.id],
    orders: [],
  })
}
