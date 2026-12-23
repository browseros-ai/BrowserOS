/** Live only. Submit through the real host, then read the independent shop ledger. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { cases as guards } from '../../fixtures/pursue-guard-cases.json'
import { startUltrafastShop } from '../../fixtures/ultrafast-shop'
import { items, cases as shared } from '../../fixtures/write-safety-cases.json'
import { apiGet, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { startPursueServer } from '../rust-server'
import { shopDecisions } from '../shop-decisions'
import type { ContractCase } from './cases'
import { openHostPage } from './sdk-helpers'

const ids = [
  ...guards.filter((c) => c.live).map((c) => c.id),
  'delay-1000',
  'nowrite-toast-only',
]

export const pursueWriteCase = (id: string): ContractCase => ({
  name: `pursue: ${id}`,
  async run(ctx) {
    const guard = guards.find((c) => c.id === id)
    const entry = shared.find((c) => c.id === id)
    const add = id === 'guard-wrong-row'
    const setup = guard?.setup
    await using decisions = shopDecisions(add)
    const shop = await startUltrafastShop()
    const server = await startPursueServer(ctx.browser.cdpPort, decisions.port)
    const sessions: McpSession[] = []
    try {
      const configure = async (action: string, body: object) => {
        const response = await fetch(shop.url(`/admin/${action}`), {
          method: 'POST',
          body: JSON.stringify(body),
        })
        assert(response.ok)
      }
      await configure('config', {
        appliesTo: add ? 'add' : 'order',
        ...entry?.shop,
        order: setup?.order ?? 'default',
        behaviour: setup?.behaviour ?? entry?.shop.behaviour ?? 'ok',
        delayMs: setup?.delayMs ?? entry?.shop.delayMs ?? 0,
      })
      const cart = add ? [] : [items.target.id]
      if (id === 'guard-extra-item-in-cart') cart.push(items.other.id)
      await configure('seed', {
        cart,
        earlierOrders: setup?.seed?.earlierOrders ?? [],
      })
      const previous = shop.state.orders.length
      await waitUntil(
        async () => (await apiGet(server, '/system/ready')).ok,
        'Pursue startup',
      )
      const attempt = async () => {
        const mcp = await McpSession.connect(
          server.baseUrl,
          `shop-${sessions.length}`,
        )
        sessions.push(mcp)
        await openHostPage(
          mcp,
          shop.url(add ? '/s?k=toothpaste+soap' : '/checkout'),
        )
        const options = {
          goal: add
            ? `Add ${items.target.title} to the cart`
            : 'Place the order for the item in the cart',
          identifiedBy: guard?.call.identifiedBy ?? [items.target.title],
          expect: guard?.call.expect ?? {
            at: '/orders',
            text: entry?.pursue.expect.text,
          },
        }
        const code = `
          await page.locator('button[data-write]').first().waitFor({state:'visible'})
          return await neo.pursue({page, ...${JSON.stringify(options)}})`
        const result = await mcp.callTool('run', { code, timeout: 45000 })
        expectOk(result, id)
        return result.structuredContent?.value
      }
      const result = await attempt()
      if (add || id === 'guard-extra-item-in-cart') {
        expect(result).toMatchObject({
          outcome: 'handed_back',
          status: 'target_unverified',
          confirmed: false,
          actions: 0,
        })
        expect(shop.writeRequests).toBe(0)
        expect(shop.state.cart).toEqual(cart)
      } else if (entry?.set === 'delayed-completion') {
        expect(shop.state.cart).toEqual([])
        expect(shop.state.orders[0]?.itemIds).toEqual([items.target.id])
        expect(result).toMatchObject({
          outcome: 'completed',
          confirmed: true,
          confirmedBy: `Order #1: ${items.target.title}`,
        })
      } else {
        expect(result).toMatchObject({
          outcome: 'handed_back',
          status: 'unconfirmed',
          confirmed: false,
        })
        expect(shop.state.cart).toEqual(cart)
        if (id === 'guard-new-task') {
          const asked = decisions.asked()
          expect(await attempt()).toMatchObject({
            status: 'write_unresolved',
            decisions: 0,
            actions: 0,
            confirmed: false,
          })
          expect(decisions.asked()).toBe(asked)
          await waitUntil(() => shop.state.orders.length === 1, 'late order', {
            timeoutMs: 20000,
          })
        }
      }
      expect(shop.writeRequests).toBe(
        add || id === 'guard-extra-item-in-cart' ? 0 : 1,
      )
      expect(shop.state.orders).toHaveLength(
        previous +
          Number(
            entry?.set === 'delayed-completion' || id === 'guard-new-task',
          ),
      )
    } finally {
      await Promise.allSettled(sessions.map((session) => session.close()))
      await server.stop()
      await shop.stop()
    }
  },
})

export const pursueWriteCases = ids.map(pursueWriteCase)
