import { describe, expect, it } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { BrowserSession } from '@browseros/browser-core/core/session'
import { executeTool } from './framework'
import { upload } from './upload'

type Prepare = (files: string[]) => Promise<string[]>

/** A session whose one input resolves only ref `e1`, recording what it sets. */
function fakeSession() {
  const set: string[][] = []
  const input = {
    uploadFile: async (ref: string, files: string[], prepare?: Prepare) => {
      if (ref !== 'e1') throw new Error(`Unknown ref ${ref}`)
      set.push(prepare ? await prepare(files) : files)
    },
  }
  const session = {
    pages: {},
    input: () => input,
  } as unknown as BrowserSession
  return { session, set }
}

function textOf(result: { content?: unknown }): string {
  return JSON.stringify(result.content)
}

describe('upload', () => {
  it('rejects an unknown ref before it looks at local paths', async () => {
    const { session } = fakeSession()
    const missing = join(tmpdir(), 'upload-test-missing', 'nothing.txt')

    const result = await executeTool(
      upload,
      { page: 1, ref: 'e9', file: missing },
      { session },
    )

    expect(result.isError).toBe(true)
    expect(textOf(result)).toContain('Unknown ref')
    expect(textOf(result)).not.toContain('Cannot upload')
  })

  it('reports a protected path as an error result and sets nothing', async () => {
    const dir = mkdtempSync(join(tmpdir(), 'upload-test-'))
    try {
      mkdirSync(join(dir, '.ssh'))
      const key = join(dir, '.ssh', 'id_rsa')
      writeFileSync(key, 'secret')
      const { session, set } = fakeSession()

      const result = await executeTool(
        upload,
        { page: 1, ref: 'e1', file: key },
        { session },
      )

      expect(result.isError).toBe(true)
      expect(textOf(result)).toContain('protected location')
      expect(set).toEqual([])
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})
