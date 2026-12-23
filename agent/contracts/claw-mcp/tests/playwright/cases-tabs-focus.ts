/** The cockpit offers the agent's Page for review while the person keeps
 * control of the active tab. Only the independent client chooses a tab. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { waitUntil } from '../helpers'
import type { CaseContext } from './cases'
import { handBack, openRequest } from './cases-help'
import { expectSelected, selectTab } from './native-tabs'
import { openHostPage, runValue } from './sdk-helpers'

export async function tabsFocus(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('tabs-focus')
  expect((await mcp.listTools())[0].description).toContain('neo.requestHelp')
  const owner = await ctx.openPage(ctx.fixture('/links.html'))
  await selectTab(ctx, owner)
  const page = await openHostPage(mcp, ctx.fixture('/form.html'))
  expect(page).not.toBe(owner)
  await expectSelected(ctx, owner)

  const review = async () => {
    await waitUntil(
      async () => !!(await openRequest(ctx.server, mcp)),
      'background page offered in the cockpit',
    )
    const help = await openRequest(ctx.server, mcp)
    assert(help)
    try {
      await expectSelected(ctx, owner)
      expect(help.request).toMatchObject({
        browserTabId: page,
        reason: 'Please review this page',
      })
      return help.id
    } finally {
      await handBack(mcp)
    }
  }
  const [result, requestId] = await Promise.all([
    runValue({ mcp }, example),
    review(),
  ])
  expect(result).toEqual({ requestId, status: 'resolved' })
  await expectSelected(ctx, owner)
}
