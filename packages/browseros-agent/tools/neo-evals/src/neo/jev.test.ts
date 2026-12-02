import { afterEach, describe, expect, test } from 'bun:test'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  JEV_KEY_MOUNT,
  jevContainerArgs,
  jevProblem,
  usableJevKeyFile,
} from './jev'

// Shaped like Neo's own run description: with Jev live it leads with the helpers.
const ON =
  'Runs JavaScript in the browser.\n\nWhen you can name the next control, use the Jev helpers (`neo.find`, `neo.findAll`, `neo.check`, `neo.choose`, `neo.stop`).\n- `neo.find(page, ask)` → Locator'
const OFF =
  'Runs JavaScript in the browser.\n\nWork in a loop: look, act, look again.'

describe('jevProblem', () => {
  test('passes a description that matches the asked arm', () => {
    expect(jevProblem(true, ON)).toBeNull()
    expect(jevProblem(false, OFF)).toBeNull()
  })

  test('Jev on needs every helper offered; neo.findAll alone is not neo.find', () => {
    expect(jevProblem(true, OFF)).toMatch(
      /does not offer neo\.find, neo\.findAll, neo\.check, neo\.choose, neo\.stop/,
    )
    expect(
      jevProblem(true, 'helpers: neo.findAll, neo.check, neo.choose, neo.stop'),
    ).toMatch(/does not offer neo\.find:/)
  })

  test('Jev off refuses a container that offers any helper', () => {
    expect(jevProblem(false, ON)).toMatch(/Jev is off, but .* offers neo\.find/)
  })
})

describe('jevContainerArgs', () => {
  test('on mounts the key read-only outside /home/neo and enables Jev', () => {
    expect(jevContainerArgs('/keys/jev-api-key')).toEqual([
      '-v',
      `/keys/jev-api-key:${JEV_KEY_MOUNT}:ro`,
      '-e',
      'NEO_JEV_ENABLED=1',
      '-e',
      `NEO_JEV_KEY_FILE=${JEV_KEY_MOUNT}`,
    ])
    expect(JEV_KEY_MOUNT).not.toStartWith('/home/neo')
  })

  test('off mounts nothing', () => {
    expect(jevContainerArgs(null)).toEqual(['-e', 'NEO_JEV_ENABLED=0'])
  })
})

describe('usableJevKeyFile', () => {
  const dirs: string[] = []
  afterEach(async () => {
    for (const dir of dirs.splice(0))
      await rm(dir, { recursive: true, force: true })
  })

  test('takes a readable non-empty file and refuses a missing or empty one', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'neo-jev-'))
    dirs.push(dir)
    const key = join(dir, 'jev-api-key')
    await writeFile(key, 'k', { mode: 0o600 })
    expect(await usableJevKeyFile(key)).toBe(key)
    await expect(usableJevKeyFile(join(dir, 'absent'))).rejects.toThrow(
      /is not readable; set NEO_EVALS_JEV_KEY_FILE/,
    )
    await writeFile(key, '')
    await expect(usableJevKeyFile(key)).rejects.toThrow(/is empty/)
    await expect(usableJevKeyFile(dir)).rejects.toThrow(/is not a file/)
  })
})
