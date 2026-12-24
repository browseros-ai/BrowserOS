/** Run the ledger examples against a fresh task and inspect the cockpit and audit APIs. */
import { expect } from 'bun:test'
import { apiGet, expectError } from '../helpers'
import type { CaseContext } from './cases'
import { checkHostChild, runValue } from './sdk-helpers'

export async function describeCategory(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('task-category')
  expect((await mcp.listTools())[0].description).toContain('neo.describeTask')
  const refused = await mcp.callTool('run', {
    code: "return await neo.describeTask({ category: 'unknown' })",
  })
  expect(expectError(refused)).toContain('shopping, research')
  expect(await runValue({ mcp }, example)).toBe(true)
}

export async function describeSummary(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('task-summary')
  expect(await runValue({ mcp }, example)).toBe(true)
  await runValue({ mcp }, "return (await neo.createTask('compare optics')).id")
  await checkHostChild(ctx.server, mcp, 'name_session', ['telescope'], 'ok')
  for (const query of ['status=live', 'search=telescope']) {
    const response = await apiGet(ctx.server, `/api/v1/sessions?${query}`)
    expect(response.ok).toBe(true)
    expect(await response.json()).toMatchObject({
      items: expect.arrayContaining([
        expect.objectContaining({
          sessionId: mcp.sessionId,
          name: 'compare-optics',
          taskSummary: 'Compare telescope specifications',
        }),
      ]),
    })
  }
}
