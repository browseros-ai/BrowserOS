/** Exercise the exact migration examples, including data that predates the run. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import type { CaseContext } from './cases'
import { checkHostChild, openHostPage, runValue } from './sdk-helpers'

export async function readMarkdown(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('read-markdown')
  await openHostPage(mcp, ctx.fixture('/links.html'))
  const result = await runValue({ mcp }, example)
  expect(result).toMatchObject({
    markdown: expect.stringContaining(
      `[Form page](${ctx.fixture('/form.html')})`,
    ),
    truncated: false,
  })
  expect(result).not.toHaveProperty('nextOffset')
  await checkHostChild(ctx.server, mcp, 'read', ['Plain paragraph text'], 'ok')
  expect(
    await runValue(
      { mcp },
      "return await neo.readMarkdown({ page, selector: 'nav a', includeLinks: false })",
    ),
  ).toEqual({ markdown: 'Form page', truncated: false })

  // Return each chunk separately so the SDK enforces its own result limit.
  await runValue(
    { mcp },
    `await page.evaluate(() => { document.body.textContent = 'a🍐'.repeat(60000) })
     return true`,
  )
  let joined = ''
  let offset = 0
  for (;;) {
    const part = await runValue(
      { mcp },
      `return await neo.readMarkdown({ page, offset: ${offset}, limit: 1000000 })`,
    )
    assert(part && typeof part === 'object' && 'markdown' in part)
    assert(typeof part.markdown === 'string' && part.markdown.length > 0)
    joined += part.markdown
    assert('truncated' in part)
    if (!part.truncated) {
      expect(part).not.toHaveProperty('nextOffset')
      break
    }
    assert('nextOffset' in part && typeof part.nextOffset === 'number')
    assert(part.nextOffset > offset && part.nextOffset < 120000)
    offset = part.nextOffset
  }
  expect(offset).toBeGreaterThan(0)
  expect(joined).toBe('a🍐'.repeat(60000))
}

export async function consoleHistory(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('read-console')
  await openHostPage(mcp, ctx.fixture('/console.html'))
  const history = await runValue({ mcp }, example)
  expect(history).toEqual([
    expect.stringContaining('warning: fixture warn one'),
    expect.stringContaining('error: fixture error one'),
  ])
  await checkHostChild(ctx.server, mcp, 'read', ['fixture error one'], 'ok')

  const listening = await runValue(
    { mcp },
    `const heard = new Promise(resolve => page.on('console', message => {
       if (message.text() === 'still listening') resolve(true)
     }))
     await page.title()
     const earlier = await neo.consoleHistory({ page })
     await page.evaluate(() => console.warn('still listening'))
     const quiet = await context.newPage()
     return [earlier, await heard, await neo.consoleHistory({ page: quiet })]`,
  )
  expect(listening).toEqual([history, true, []])
}
