import { afterEach, beforeEach, expect, test } from 'bun:test'
import {
  mkdir,
  mkdtemp,
  open,
  readdir,
  rm,
  stat,
  symlink,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { writeWhole } from '../write-whole'
import { openSealedDir } from './sealed'

let root: string
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-sealed-'))
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

test('a sealed file is replaced whole: who opened the old one still reads all of it', async () => {
  const dir = join(root, 'sealed')
  const file = join(dir, 'judge-verdict.json')
  const seal = await openSealedDir(dir)
  await seal('judge-verdict.json', { pass: 'first' })
  const reader = await open(file)
  try {
    await seal('judge-verdict.json', { pass: 'second' })
    expect(await reader.readFile('utf8')).toContain('first')
  } finally {
    await reader.close()
  }
  expect(await Bun.file(file).json()).toEqual({ pass: 'second' })
  expect((await stat(file)).mode & 0o777).toBe(0o600)
  expect(await readdir(dir)).toEqual(['judge-verdict.json'])
})

test('nothing is sealed through a link: the rubric stays in the folder that was handed over', async () => {
  const elsewhere = join(root, 'elsewhere')
  await mkdir(elsewhere, { mode: 0o755 })
  await symlink(elsewhere, join(root, 'sealed'))
  await expect(openSealedDir(join(root, 'sealed'))).rejects.toThrow('is a link')
  expect((await stat(elsewhere)).mode & 0o777).toBe(0o755)
})

test('a write that fails leaves no half file behind', async () => {
  // A folder with something in it cannot be replaced, so the rename is what fails.
  await mkdir(join(root, 'scores.csv', 'in-the-way'), { recursive: true })
  await expect(writeWhole(join(root, 'scores.csv'), 'row')).rejects.toThrow()
  expect(await readdir(root)).toEqual(['scores.csv'])
})
