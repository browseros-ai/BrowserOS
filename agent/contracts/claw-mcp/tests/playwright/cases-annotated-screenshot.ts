import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { expectOk } from '../helpers'
import type { CaseContext } from './cases'
import { runValue } from './sdk-helpers'

/** Record the numbers actually added to the document, then act from the MCP
 * reply in the next run. Scrolling puts the same control back in view. */
export async function annotatedScreenshot(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('annotated-screenshot')
  expect((await mcp.listTools())[0].description).toContain(
    'neo.annotatedScreenshot({ page })',
  )
  await runValue(
    { mcp },
    `await page.goto(${JSON.stringify(ctx.fixture('/form.html'))})
     await page.evaluate(() => {
       document.body.style.minHeight = '300vh'
       new MutationObserver(records => {
         for (const record of records) {
           for (const node of record.addedNodes) {
             if (node.matches?.('[data-browseros-screenshot-annotation]')) {
               window.drawn = Array.from(node.children, box => Number(box.textContent))
             }
           }
         }
       }).observe(document.documentElement, { childList: true })
     })
     return true`,
  )
  for (const offset of [0, 800]) {
    const scroll = await runValue(
      { mcp },
      `return await page.evaluate(() => {
         window.drawn = []
         document.querySelector('#result').textContent = ''
         document.body.style.paddingTop = '${offset}px'
         scrollTo(0, ${offset})
         return scrollY
       })`,
    )
    expect(scroll).toBe(offset)
    const reply = await mcp.callTool('run', { code: example })
    expectOk(reply, 'annotated viewport')
    const images = reply.content.filter((block) => block.type === 'image')
    expect(images).toHaveLength(1)
    expect(images[0].mimeType).toBe('image/png')
    expect(images[0].data).toStartWith('iVBORw0KGgo')
    const shot = reply.structuredContent?.value
    assert(
      shot &&
        typeof shot === 'object' &&
        'labels' in shot &&
        Array.isArray(shot.labels),
    )
    expect(shot).toMatchObject({
      image: `[image at content[${reply.content.indexOf(images[0])}] (image/png)]`,
    })
    const label = shot.labels.find(
      ({ role, name }) => role === 'button' && name === 'Apply',
    )
    assert(label)
    expect(Object.keys(label).sort()).toEqual([
      'height',
      'n',
      'name',
      'role',
      'width',
      'x',
      'y',
    ])
    const observed = await runValue(
      { mcp },
      `const { x, y, width, height } = ${JSON.stringify(label)}
       await page.mouse.click(x + width / 2, y + height / 2)
       return await page.evaluate(() => ({
         drawn: window.drawn,
         removed: !document.querySelector('[data-browseros-screenshot-annotation]'),
         result: document.querySelector('#result').textContent
       }))`,
    )
    expect(observed).toEqual({
      drawn: shot.labels.map(({ n }) => n),
      removed: true,
      result: 'applied',
    })
  }
}
