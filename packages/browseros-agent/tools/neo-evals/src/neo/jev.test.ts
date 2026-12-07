import { afterEach, describe, expect, test } from 'bun:test'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  JEV_HELPERS,
  JEV_KEY_MOUNT,
  jevContainerArgs,
  jevProblem,
  LEGACY_JEV_HELPERS,
  usableJevKeyFile,
} from './jev'

// Shaped like Neo's own run description: with Jev live it leads with the helpers.
const ON =
  'Runs JavaScript in the browser.\n\nWhen you can name the next control, use the Jev helpers (`neo.jevFind`, `neo.jevFindAll`, `neo.jevCheck`, `neo.choose`, `neo.stop`).\n- `neo.jevFind(page, ask)` → Locator'
const LEGACY_ON =
  'Runs JavaScript in the browser.\n\nWhen you can name the next control, use the Jev helpers (`neo.find`, `neo.findAll`, `neo.check`, `neo.choose`, `neo.stop`).\n- `neo.find(page, ask)` → Locator'
const OFF =
  'Runs JavaScript in the browser.\n\nWork in a loop: look, act, look again.'

describe('jevProblem', () => {
  test('passes a description that matches the asked arm for current and legacy images', () => {
    expect(jevProblem(true, ON)).toBeNull()
    expect(jevProblem(true, LEGACY_ON)).toBeNull()
    expect(jevProblem(false, OFF)).toBeNull()
  })

  test('Jev on needs every helper offered; neo.jevFindAll alone is not neo.jevFind', () => {
    expect(jevProblem(true, OFF)).toMatch(
      /does not offer neo\.jevFind, neo\.jevFindAll, neo\.jevCheck, neo\.choose, neo\.stop/,
    )
    expect(
      jevProblem(
        true,
        'helpers: neo.jevFindAll, neo.jevCheck, neo.choose, neo.stop',
      ),
    ).toMatch(/does not offer neo\.jevFind:/)
    expect(
      jevProblem(true, 'helpers: neo.findAll, neo.check, neo.choose, neo.stop'),
    ).toMatch(/does not offer neo\.find:/)
    expect(
      jevProblem(
        true,
        'helpers: neo.jevFind, neo.findAll, neo.check, neo.choose, neo.stop',
      ),
    ).toMatch(/does not offer neo\.find:/)
  })

  test('Jev on rejects mixed canonical and legacy helper sets', () => {
    expect(jevProblem(true, `${ON}\nlegacy alias: neo.find`)).toMatch(
      /mixes current and legacy helpers: unexpected neo\.find/,
    )
    expect(jevProblem(true, `${LEGACY_ON}\nnew alias: neo.jevFind`)).toMatch(
      /mixes current and legacy helpers: unexpected neo\.jevFind/,
    )
    expect(jevProblem(true, `${ON}\n${LEGACY_ON}`)).toMatch(
      /mixes current and legacy helpers: unexpected neo\.find, neo\.findAll, neo\.check/,
    )

    const all = [...new Set<string>([...JEV_HELPERS, ...LEGACY_JEV_HELPERS])]
    const canonicalSet = new Set<string>(JEV_HELPERS)
    const legacySet = new Set<string>(LEGACY_JEV_HELPERS)
    let onAccepted = 0
    let offAccepted = 0
    for (let mask = 0; mask < 1 << all.length; mask++) {
      const subset = all.filter((_, index) => (mask & (1 << index)) !== 0)
      const desc = `helpers: ${subset.join(', ')}`
      const isCanonical =
        subset.length === canonicalSet.size &&
        subset.every((h) => canonicalSet.has(h))
      const isLegacy =
        subset.length === legacySet.size &&
        subset.every((h) => legacySet.has(h))
      const onResult = jevProblem(true, desc)
      const offResult = jevProblem(false, desc)
      if (onResult === null) onAccepted++
      if (offResult === null) offAccepted++
      expect(onResult === null).toBe(isCanonical || isLegacy)
      expect(offResult === null).toBe(subset.length === 0)
    }
    expect(onAccepted).toBe(2)
    expect(offAccepted).toBe(1)
  })

  test('Jev off refuses a container that offers any canonical or legacy helper', () => {
    expect(jevProblem(false, ON)).toMatch(
      /Jev is off, but .* offers neo\.jevFind/,
    )
    expect(jevProblem(false, LEGACY_ON)).toMatch(
      /Jev is off, but .* offers .*neo\.find/,
    )
    expect(jevProblem(false, 'leaked neo.find only')).toMatch(
      /Jev is off, but .* offers neo\.find/,
    )
    expect(jevProblem(false, 'leaked neo.jevCheck only')).toMatch(
      /Jev is off, but .* offers neo\.jevCheck/,
    )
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
