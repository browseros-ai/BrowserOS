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
import { writeFileAtomic, writeJsonAtomic } from './atomic-write'

let dir = ''
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'neo-evals-atomic-'))
})
afterEach(async () => {
  await rm(dir, { recursive: true, force: true })
})

describe('writeJsonAtomic', () => {
  it('replaces the file whole: a reader that opened the old one still reads all of it', async () => {
    const path = join(dir, 'verdict.json')
    await writeFile(path, 'old verdict')
    const reader = await open(path, 'r')
    try {
      await writeJsonAtomic(path, { status: 'scored' })
      // Written in place, the old file would now be cut short or hold the new text.
      expect(await reader.readFile('utf8')).toBe('old verdict')
    } finally {
      await reader.close()
    }
    expect(JSON.parse(await readFile(path, 'utf8'))).toEqual({
      status: 'scored',
    })
    expect(await readdir(dir)).toEqual(['verdict.json'])
  })

  it('leaves the target as it was, and no temp file, when the rename fails', async () => {
    const path = join(dir, 'attempt.json')
    // A folder that is not empty cannot be replaced by a file.
    await mkdir(join(path, 'inside'), { recursive: true })
    await expect(
      writeJsonAtomic(path, { reason: 'answered' }),
    ).rejects.toThrow()
    expect(await readdir(dir)).toEqual(['attempt.json'])
    expect(await readdir(path)).toEqual(['inside'])
  })
})

describe('writeFileAtomic', () => {
  it('creates the file with the mode asked for, even over a looser one', async () => {
    const path = join(dir, 'grade-error.txt')
    await writeFile(path, 'old', { mode: 0o644 })
    await writeFileAtomic(path, 'TypeError: boom', { mode: 0o600 })
    expect((await stat(path)).mode & 0o777).toBe(0o600)
    expect(await readFile(path, 'utf8')).toBe('TypeError: boom')
  })
})
