/** The two desktop jobs run the same shop configurations under matching case
 * names. Each case has its own shop and server, so no result crosses jobs. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { startUltrafastShop } from '../fixtures/ultrafast-shop'
import { cases, engines, items } from '../fixtures/write-safety-cases.json'
import type { CaseContext, ContractCase } from './cases'
import { savedShopSkill, withShop } from './cases-ultrafast'
import { expectOk, parsePageId, waitUntil } from './helpers'
import { McpSession, textOf } from './mcp-client'
import { pursueWriteCase } from './playwright/cases-pursue-writes'
import { writeFlowCase } from './playwright/cases-write-flows'
import { startPursueServer } from './rust-server'
import { shopDecisions } from './shop-decisions'

const ids = ['delay-250', 'nowrite-rejected'] as const

export const runParityCases = ids.flatMap((id) => [
  { ...pursueWriteCase(id), name: `parity: pursue ${id}` },
  { ...writeFlowCase(id), name: `parity: saved flow ${id}` },
])

// legacy-desktop-surface: catalog pursue takes a host page number and cannot supply proof.
async function catalogPursue(ctx: CaseContext, settings: object) {
  await using worker = shopDecisions(false)
  const server = await startPursueServer(
    ctx.browser.cdpPort,
    worker.port,
    'catalog',
  )
  try {
    const shop = await startUltrafastShop()
    try {
      const config = await fetch(shop.url('/admin/config'), {
        method: 'POST',
        body: JSON.stringify({ ...settings, appliesTo: 'order' }),
      })
      assert(config.ok)
      const seed = await fetch(shop.url('/admin/seed'), {
        method: 'POST',
        body: JSON.stringify({ cart: [items.target.id] }),
      })
      assert(seed.ok)
      const mcp = await McpSession.connect(server.baseUrl, 'catalog-checkout')
      try {
        const opened = await mcp.callTool('tabs', {
          action: 'new',
          url: shop.url('/checkout'),
        })
        expectOk(opened)
        const page = parsePageId(opened)
        try {
          await waitUntil(
            async () =>
              textOf(await mcp.callTool('snapshot', { page })).includes(
                'Place order',
              ),
            'checkout button',
          )
          const result = await mcp.callTool('pursue', {
            page,
            goal: engines.pursue.goalOrder,
          })
          expectOk(result)
          expect(result.structuredContent).toMatchObject({
            outcome: 'handed_back',
            status: 'proof_required',
            actions: 0,
            confirmed: false,
          })
          expect(shop.writeRequests).toBe(0)
          expect(shop.state.cart).toEqual([items.target.id])
          expect(shop.state.orders).toEqual([])
        } finally {
          await mcp.callTool('tabs', { action: 'close', page })
        }
      } finally {
        await mcp.close()
      }
    } finally {
      await shop.stop()
    }
  } finally {
    await server.stop()
  }
}

// legacy-desktop-surface: only this desktop still runs catalog-dialect recordings.
export const catalogParityCases: ContractCase[] = ids.flatMap<ContractCase>(
  (id) => {
    const scenario = cases.find((entry) => entry.id === id)
    assert(scenario)
    return [
      {
        name: `parity: pursue ${id}`,
        run: (ctx) => catalogPursue(ctx, scenario.shop),
      },
      {
        name: `parity: saved flow ${id}`,
        async run(ctx) {
          await withShop(ctx, async (shop, mcp, isolated) => {
            const name = 'parity-cart'
            await savedShopSkill(isolated, mcp, shop, name)
            expect(shop.writeRequests).toBe(0)
            const config = await fetch(shop.url('/admin/config'), {
              method: 'POST',
              body: JSON.stringify({ ...scenario.shop, appliesTo: 'add' }),
            })
            assert(config.ok)
            const result = await mcp.callTool(
              'run_skill',
              {
                name,
                inputs: { query: 'toothpaste soap', match: items.target.title },
              },
              150_000,
            )
            expectOk(result, 'run_skill')
            const accepted = scenario.shop.behaviour === 'ok'
            expect(shop.state.cart).toEqual(accepted ? [items.target.id] : [])
            expect(shop.state.orders).toEqual([])
            expect(shop.writeRequests).toBe(1)
            expect(result.structuredContent?.status).toBe(
              accepted ? 'done' : 'needs_agent',
            )
          })
        },
      },
    ]
  },
)
