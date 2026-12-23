/** Check verified writes against the shop itself as soon as runSkill replies. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp } from 'node:fs/promises'
import { join } from 'node:path'
import { startUltrafastShop } from '../../fixtures/ultrafast-shop'
import { cases, items, page } from '../../fixtures/write-safety-cases.json'
import { cartFlow, cartSkill } from '../playwright-shop-flows'
import type { ContractCase } from './cases'
import { skillServer } from './cases-skills'
import { approve } from './cases-ultrafast'
import { checkLateWrite, lateWrite } from './cases-write-repeat'
import { runValue } from './sdk-helpers'

export const writeFlowCase = (id: string): ContractCase => ({
  name: `skills: verify the cart write for ${id}`,
  async run(ctx) {
    const scenario = cases.find((entry) => entry.id === id)
    assert(scenario)
    const root = await mkdtemp(join(ctx.scratchDir, 'cart-flow-'))
    const shop = await startUltrafastShop()
    try {
      await skillServer(
        ctx,
        root,
        true,
      )('playwright', async (mcp) => {
        const save = (args: object) =>
          runValue(
            { mcp },
            `return await neo.saveSkill(${JSON.stringify(args)})`,
          )
        const flow = cartFlow(shop.origin)
        const { name } = flow
        const run = (afterCheck?: boolean) =>
          runValue(
            { mcp },
            `return await neo.runSkill(${JSON.stringify({ name, inputs: flow.examples[0], afterCheck })})`,
          )
        expect(await save(cartSkill)).toContain('saved skill')
        expect(await save(flow)).toContain('verified on')
        const question = await run()
        expect(question).toMatchObject({
          status: 'refused',
          reason: 'needs_consent',
        })
        expect(await save({ name, consent: approve(question) })).toContain(
          'without_agent',
        )
        expect(shop.state.cart).toEqual([])

        const config = await fetch(shop.url('/admin/config'), {
          method: 'POST',
          body: JSON.stringify({ ...scenario.shop, appliesTo: 'add' }),
        })
        assert(config.ok)
        expect(await config.json()).toMatchObject(scenario.shop)
        if (id === lateWrite) return checkLateWrite(shop, run)
        const reply = await run()
        const state = await fetch(shop.url('/admin/state'))
        assert(state.ok)
        const truth = await state.json()
        expect(shop.writeRequests).toBe(1)
        if (scenario.set === 'nothing-written') {
          expect(truth).toMatchObject({ cart: [], orders: [] })
          expect(reply).toMatchObject({
            status: 'needs_agent',
            failed: { kind: 'unconfirmed' },
            effects: { committed: 'unknown' },
          })
        } else {
          expect(truth).toMatchObject({ cart: [items.target.id], orders: [] })
          expect(reply).toMatchObject({
            status: 'done',
            effects: { committed: true },
            confirmedBy: [
              page.cartLine
                .replace('<title>', items.target.title)
                .replace('<quantity>', '1'),
            ],
          })
        }
      })
    } finally {
      await shop.stop()
    }
  },
})

export const writeFlowCases: ContractCase[] = [
  'reorder-rotated',
  'nowrite-toast-only',
  'delay-1000',
  lateWrite,
].map(writeFlowCase)
