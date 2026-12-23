/** Run each migration example against bytes returned by a previous script. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { expectError, expectOk } from '../helpers'
import type { CaseContext } from './cases'
import { runValue } from './sdk-helpers'

type OutputCheck = (ctx: CaseContext, example: string) => Promise<void>

async function read(ctx: CaseContext, source: string, example: string) {
  const saved = await ctx.mcp.callTool('run', { code: source })
  expectOk(saved)
  expect(JSON.stringify(saved)).not.toContain('Blob bytes are not available')
  const output = saved.structuredContent?.output
  assert(output && typeof output === 'object' && 'outputId' in output)
  assert(typeof output.outputId === 'string')
  assert('parts' in output && Array.isArray(output.parts))
  const part = output.parts[0].name
  assert(typeof part === 'string')
  const refs = JSON.stringify({ outputId: output.outputId, part })
  const code = `const { outputId, part } = ${refs}; ${example}`
  const result = await ctx.mcp.callTool('run', { code })
  expectOk(result)
  return { result, refs, code }
}

export const outputScenarios = new Map<string, OutputCheck>([
  [
    'read-output-text',
    async (ctx, example) => {
      const { result, refs, code } = await read(
        ctx,
        "return Buffer.from('界'.repeat(100000))",
        example,
      )
      expect(result.structuredContent?.value).toMatchObject({
        text: '界'.repeat(5461),
        nextOffset: 16383,
        totalBytes: 300000,
      })
      expect(
        await runValue(
          ctx,
          `return await neo.readOutput({ ...${refs}, offset: 16383, limit: 5 })`,
        ),
      ).toMatchObject({ text: '界', nextOffset: 16386 })
      const other = await ctx.openSession('other-output-reader')
      expectError(await other.callTool('run', { code }))
    },
  ],
  [
    'read-output-base64',
    async (ctx, example) => {
      const { result } = await read(
        ctx,
        'return Buffer.from([0, 255, 128, 42])',
        example,
      )
      expect(result.structuredContent?.value).toMatchObject({
        data: 'AP+AKg==',
        nextOffset: null,
      })
    },
  ],
  [
    'read-output-image',
    async (ctx, example) => {
      // A noisy canvas keeps the PNG above the inline JSON budget.
      const { result } = await read(
        ctx,
        `await page.setContent('<canvas width="400" height="300"></canvas>')
         await page.evaluate(() => {
           const ctx = document.querySelector('canvas').getContext('2d')
           const data = ctx.createImageData(400, 300)
           let seed = 123
           for (let i = 0; i < data.data.length; i++) {
             seed = (1664525 * seed + 1013904223) >>> 0
             data.data[i] = i % 4 === 3 ? 255 : seed >>> 24
           }
           ctx.putImageData(data, 0, 0)
         })
         return await page.locator('canvas').screenshot()`,
        example,
      )
      const image = result.content.find((block) => block.type === 'image')
      expect(image?.mimeType).toBe('image/png')
      expect(image?.data).toStartWith('iVBORw0KGgo')
    },
  ],
])
