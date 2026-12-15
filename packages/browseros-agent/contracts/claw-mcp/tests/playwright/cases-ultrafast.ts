/**
 * Ultrafast skills on the Playwright run: a flow saved here is verified without writing, runs
 * in the SDK and hands back a tab the agent's next run can use; a flow saved for the old run
 * keeps running behind the scenes and asks to be moved; and a Playwright flow is refused where
 * the Playwright run is not served. Each case starts its own servers with ultrafast on, and a
 * case that needs two servers shares one data folder between them.
 */

import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  startUltrafastShop,
  type UltrafastShop,
} from '../../fixtures/ultrafast-shop'
import { api, savedShopSkill, structured } from '../cases-ultrafast'
import { expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { startRustServer } from '../rust-server'
import {
  playwrightShopSteps,
  SHOP_EXAMPLES,
  SHOP_PROSE,
  SHOP_TYPES,
} from '../ultrafast-flows'
import type { CaseContext, ContractCase } from './cases'

type Surface = 'playwright' | 'catalog'

/** Read through a call, so a check after a run never reuses a count read before it. */
function cartSize(shop: UltrafastShop): number {
  return shop.state.cart.length
}

/** A server of its own with ultrafast on, on the given surface and data folder. */
async function withServer(
  ctx: CaseContext,
  surface: Surface,
  dataDir: string,
  body: (session: McpSession, ctx: CaseContext) => Promise<void>,
): Promise<void> {
  const server = await startRustServer(ctx.browser.cdpPort, {
    env: {
      CLAW_SERVER_ULTRAFAST: '1',
      CLAW_PLAYWRIGHT_RUN: surface === 'playwright' ? '1' : '0',
      BROWSERCLAW_DIR: dataDir,
    },
  })
  try {
    const session = await McpSession.connect(
      server.baseUrl,
      `ultrafast-${surface}-contract`,
    )
    try {
      await waitUntil(
        async () => {
          const probe =
            surface === 'playwright'
              ? await session.callTool('run', {
                  code: 'return context.pages().length',
                })
              : await session.callTool('tabs', { action: 'list' })
          return !probe.isError
        },
        `ultrafast ${surface} server to attach`,
        { timeoutMs: 30_000, intervalMs: 500 },
      )
      await body(session, { ...ctx, server })
    } finally {
      if (surface === 'playwright') {
        await session
          .callTool('run', {
            code: 'for (const p of context.pages()) await p.close(); return true',
          })
          .catch(() => {})
      }
      await session.close().catch(() => {})
    }
  } finally {
    await server.stop()
  }
}

async function withShopAndData(
  body: (shop: UltrafastShop, dataDir: string) => Promise<void>,
): Promise<void> {
  const dataDir = await mkdtemp(join(tmpdir(), 'ultrafast-contract-data-'))
  const shop = await startUltrafastShop()
  try {
    await body(shop, dataDir)
  } finally {
    await shop.stop()
    await rm(dataDir, { recursive: true, force: true })
  }
}

/** Answers "without you" for a verified write flow that asks the user. */
async function allowWithoutAgent(
  session: McpSession,
  name: string,
  verified: Awaited<ReturnType<typeof structured>>,
): Promise<void> {
  if (verified.ultrafast !== 'needs_consent' || !verified.consent?.token) {
    throw new Error(
      `a verified write flow should ask the user: ${JSON.stringify(verified)}`,
    )
  }
  const answered = await structured(session, 'save_skill', {
    name,
    consent: {
      token: verified.consent.token,
      allow: true,
      answer: 'without you is fine',
    },
  })
  if (answered.runs !== 'without_agent') {
    throw new Error(`the answer was not recorded: ${JSON.stringify(answered)}`)
  }
}

/** Saves the shop skill with a Playwright flow and answers "without you" for its click. */
async function savedPlaywrightShopSkill(
  ctx: CaseContext,
  session: McpSession,
  shop: UltrafastShop,
  name: string,
): Promise<void> {
  await api(ctx, 'DELETE', `/api/v1/skills/neo-${name}`)
  await structured(session, 'save_skill', {
    name,
    description: 'Add a product to the test shop cart',
    steps: SHOP_PROSE,
  })
  const verified = await structured(session, 'save_skill', {
    name,
    flow: playwrightShopSteps(shop.origin),
    effects: 'write',
    examples: SHOP_EXAMPLES,
    ...SHOP_TYPES,
  })
  await allowWithoutAgent(session, name, verified)
}

export const ultrafastCases: ContractCase[] = [
  {
    name: 'ultrafast playwright: a saved flow verifies without writing, runs, and hands back a tab the next run can use',
    async run(ctx) {
      await withShopAndData(async (shop, dataDir) => {
        await withServer(ctx, 'playwright', dataDir, async (session) => {
          const tools = (await session.listTools()).map((tool) => tool.name)
          for (const tool of ['run_skill', 'save_skill', 'mark_skill_run']) {
            if (!tools.includes(tool)) throw new Error(`${tool} is not listed`)
          }
          expectOk(
            await session.callTool('run', {
              code: `const p = await context.newPage(); await p.goto('${shop.url('/s?k=sensodyne')}'); await p.locator('[data-result]').first().waitFor(); return await p.ariaSnapshot()`,
            }),
            'the run a skill is saved from',
          )
          const name = 'contract-pw-shop'
          const first = await structured(session, 'save_skill', {
            name,
            description: 'Add a product to the test shop cart',
            steps: SHOP_PROSE,
          })
          if (first.ultrafast !== 'pending' || !first.brief?.runs?.length) {
            throw new Error(
              `call 1 should return a brief built from the run: ${JSON.stringify(first)}`,
            )
          }
          const before = cartSize(shop)
          const verified = await structured(session, 'save_skill', {
            name,
            flow: playwrightShopSteps(shop.origin),
            effects: 'write',
            examples: SHOP_EXAMPLES,
            ...SHOP_TYPES,
          })
          if (cartSize(shop) !== before) {
            throw new Error('verification wrote to the cart')
          }
          await allowWithoutAgent(session, name, verified)

          shop.reset()
          const done = await structured(session, 'run_skill', {
            name,
            inputs: { query: 'colgate', match: 'colgate' },
          })
          if (done.status !== 'done' || cartSize(shop) !== 1) {
            throw new Error(
              `expected done with one item: ${JSON.stringify(done)}`,
            )
          }
          if (done.port) {
            throw new Error('a Playwright flow should not be offered a port')
          }

          shop.reset()
          shop.state.layout = 'v3'
          const handed = await structured(session, 'run_skill', {
            name,
            inputs: { query: 'dove', match: 'dove' },
          })
          const tabId = (handed.page as { tabId?: unknown } | undefined)?.tabId
          if (
            handed.status !== 'needs_agent' ||
            handed.effects?.committed !== true ||
            handed.failed?.step !== 4 ||
            cartSize(shop) !== 1 ||
            typeof tabId !== 'number'
          ) {
            throw new Error(
              `v3 should hand back after one write with its tab: ${JSON.stringify(handed)}`,
            )
          }
          const reached = await session.callTool('run', {
            code: `const p = context.pages().find((p) => p.tabId === ${tabId}); return p ? await p.locator('#cart-count').innerText() : null`,
          })
          expectOk(reached, 'the next run on the handed-back tab')
          if (reached.structuredContent?.value !== 'Basket: 1') {
            throw new Error(
              `the next run should read the handed-back tab: ${JSON.stringify(reached.structuredContent)}`,
            )
          }

          expectOk(
            await session.callTool('mark_skill_run', { name }),
            'mark_skill_run',
          )
        })
      })
    },
  },
  {
    name: 'ultrafast playwright: a flow saved for the old run keeps running and is moved on use',
    async run(ctx) {
      await withShopAndData(async (shop, dataDir) => {
        const name = 'contract-legacy-shop'
        await withServer(ctx, 'catalog', dataDir, async (session, ctx) => {
          await savedShopSkill(ctx, session, shop, name)
        })
        await withServer(ctx, 'playwright', dataDir, async (session) => {
          shop.reset()
          const done = await structured(session, 'run_skill', {
            name,
            inputs: { query: 'colgate', match: 'colgate' },
          })
          const port = done.port as
            | { oldSteps?: Record<string, string>; instructions?: string }
            | undefined
          if (done.status !== 'done' || cartSize(shop) !== 1) {
            throw new Error(
              `the old flow should still run: ${JSON.stringify(done)}`,
            )
          }
          if (!port?.oldSteps?.['3'] || !port.instructions) {
            throw new Error(
              `a finished old flow should offer a port: ${JSON.stringify(done)}`,
            )
          }

          shop.reset()
          const ported = await structured(session, 'save_skill', {
            name,
            flow: playwrightShopSteps(shop.origin),
            effects: 'write',
            examples: SHOP_EXAMPLES,
            ...SHOP_TYPES,
          })
          if (cartSize(shop) !== 0) {
            throw new Error('verifying the port wrote to the cart')
          }
          if (ported.ultrafast === 'needs_consent') {
            await allowWithoutAgent(session, name, ported)
          } else if (ported.ultrafast !== 'verified') {
            throw new Error(`the port should verify: ${JSON.stringify(ported)}`)
          }

          shop.reset()
          const after = await structured(session, 'run_skill', {
            name,
            inputs: { query: 'dove', match: 'dove' },
          })
          if (after.status !== 'done' || cartSize(shop) !== 1 || after.port) {
            throw new Error(
              `the ported flow should run with no further offer: ${JSON.stringify(after)}`,
            )
          }
        })
      })
    },
  },
  {
    name: 'ultrafast playwright: a Playwright flow is refused where the Playwright run is not served',
    async run(ctx) {
      await withShopAndData(async (shop, dataDir) => {
        const name = 'contract-pw-mismatch'
        await withServer(ctx, 'playwright', dataDir, async (session, ctx) => {
          await savedPlaywrightShopSkill(ctx, session, shop, name)
        })
        await withServer(ctx, 'catalog', dataDir, async (session) => {
          shop.reset()
          const refused = await structured(session, 'run_skill', {
            name,
            inputs: { query: 'colgate', match: 'colgate' },
          })
          if (
            refused.status !== 'refused' ||
            refused.reason !== 'engine_mismatch' ||
            cartSize(shop) !== 0
          ) {
            throw new Error(
              `expected an engine_mismatch refusal: ${JSON.stringify(refused)}`,
            )
          }
        })
      })
    },
  },
]
