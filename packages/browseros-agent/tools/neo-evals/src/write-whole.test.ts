import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import {
  mkdir,
  mkdtemp,
  open,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { writeJsonWhole, writeWhole } from './write-whole'

let dir = ''
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'neo-evals-whole-'))
})
afterEach(async () => {
  await rm(dir, { recursive: true, force: true })
})

describe('writeJsonWhole', () => {
  it('replaces the file whole: a reader that opened the old one still reads all of it', async () => {
    const path = join(dir, 'verdict.json')
    await writeFile(path, 'old verdict')
    const reader = await open(path, 'r')
    try {
      await writeJsonWhole(path, { status: 'scored' })
      // Written in place, the old file would now be cut short or hold the new text.
      expect(await reader.readFile('utf8')).toBe('old verdict')
    } finally {
      await reader.close()
    }
    expect(await readFile(path, 'utf8')).toBe('{\n  "status": "scored"\n}\n')
    expect(await readdir(dir)).toEqual(['verdict.json'])
  })

  it('leaves the target as it was, and no temporary file, when the rename fails', async () => {
    const path = join(dir, 'attempt.json')
    // A folder that is not empty cannot be replaced by a file.
    await mkdir(join(path, 'inside'), { recursive: true })
    await expect(writeJsonWhole(path, { reason: 'answered' })).rejects.toThrow()
    expect(await readdir(dir)).toEqual(['attempt.json'])
    expect(await readdir(path)).toEqual(['inside'])
  })
})

describe('writeWhole', () => {
  it('creates the file with the mode asked for, even over a looser one', async () => {
    const path = join(dir, 'grade-error.txt')
    await writeFile(path, 'old', { mode: 0o644 })
    await writeWhole(path, 'TypeError: boom', 0o600)
    expect((await stat(path)).mode & 0o777).toBe(0o600)
    expect(await readFile(path, 'utf8')).toBe('TypeError: boom')
  })
})
