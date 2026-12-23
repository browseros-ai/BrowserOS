/** Live only. Submit through the real host, then read the independent shop ledger. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { cases as guards } from '../../fixtures/pursue-guard-cases.json'
import { startUltrafastShop } from '../../fixtures/ultrafast-shop'
import { items, cases as shared } from '../../fixtures/write-safety-cases.json'
import { apiGet, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { startPursueServer } from '../rust-server'
import type { ContractCase } from './cases'
import { openHostPage } from './sdk-helpers'

function choice(id: string) {
  return {
    type: 'choice',
    choice: id,
    confidence: 1,
    probabilities: { [id]: 1, other: 0 },
  }
}

function worker(add: boolean) {
  let picked = false
  let questionsAsked = 0
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      if (new URL(request.url).pathname !== '/v1/jev/systemone')
        return new Response(null, { status: 404 })
      const { questions } = (await request.json()) as {
        questions: {
          worth_acting_on?: unknown
          target?: { criteria: Record<string, { control?: string }> }
        }
      }
      questionsAsked++
      const reply = (answers: object) =>
        Response.json({
          model: 'jev-1.13.0',
          answers,
          usage: { input_tokens: 10, output_tokens: 0 },
        })
      if (questions.worth_acting_on)
        return reply({ worth_acting_on: { type: 'noul', noul: 1 } })
      if (picked) return reply({ operation: choice('DONE') })
      const label = add ? 'Add to cart' : 'Place order'
      const buttons = Object.entries(questions.target?.criteria ?? {})
        .filter(([, desc]) => desc.control === `button "${label}"`)
        .map(([ref]) => ref)
        .sort((a, b) => a.localeCompare(b, 'en', { numeric: true }))
      // Pick yesterday's second row even after the rotation.
      const ref = buttons[add ? 1 : 0]
      assert(ref, `not offered ${label}`)
      picked = true
      return reply({
        operation: choice('ACT'),
        act_how: choice('CLICK'),
        target: choice(ref),
      })
    },
  })
  assert(server.port)
  return {
    port: server.port,
    asked: () => questionsAsked,
    async [Symbol.asyncDispose]() {
      await server.stop(true)
    },
  }
}

const ids = [
  ...guards.filter((c) => c.live).map((c) => c.id),
  'delay-1000',
  'nowrite-toast-only',
]

export const pursueWriteCases: ContractCase[] = ids.map((id) => ({
  name: `pursue: ${id}`,
  async run(ctx) {
    const guard = guards.find((c) => c.id === id)
    const entry = shared.find((c) => c.id === id)
    const add = id === 'guard-wrong-row'
    const setup = guard?.setup
    const shop = await startUltrafastShop()
    await using decisions = worker(add)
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
      } else if (id === 'delay-1000') {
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
        if (id === 'guard-new-task') {
          const asked = decisions.asked()
          expect(await attempt()).toMatchObject({
            status: 'write_unresolved',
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
        previous + Number(id === 'delay-1000' || id === 'guard-new-task'),
      )
    } finally {
      await Promise.allSettled(sessions.map((session) => session.close()))
      await server.stop()
      await shop.stop()
    }
  },
}))
