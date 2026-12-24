import { expect, test } from 'bun:test'
import { hostedCases } from './cases'
import { selectSurface, serverSurface, surfaceEnv } from './surface'

test('the runner defaults to Playwright for the full suite and smoke tests', () => {
  expect(selectSurface([])).toBe('playwright')
  expect(selectSurface(['--smoke'])).toBe('playwright')
  expect(serverSurface({})).toBe('playwright')
})

test('explicit surfaces select matching servers and registries despite ambient settings', () => {
  const parent = {
    BROWSERCLAW_HOSTED_MODE: '1',
    BROWSERCLAW_CONFIG_FILE: 'local.toml',
  }
  for (const surface of ['playwright', 'hosted'] as const) {
    const selected = selectSurface(['--smoke', `--surface=${surface}`])
    const child = surfaceEnv(selected, parent)
    expect(selected).toBe(surface)
    expect(serverSurface(child)).toBe(surface)
    expect(child.BROWSERCLAW_HOSTED_MODE).toBe(surface === 'hosted' ? '1' : '0')
  }
  expect(surfaceEnv('hosted', parent)).toEqual({ BROWSERCLAW_HOSTED_MODE: '1' })
  expect(surfaceEnv('playwright', parent).BROWSERCLAW_CONFIG_FILE).toBe(
    'local.toml',
  )
})

test('a missing, unknown or repeated surface is rejected before launch', () => {
  for (const args of [
    ['--surface'],
    ['--surface='],
    ['--surface=other'],
    ['--surface=playwright', '--surface=hosted'],
  ]) {
    expect(() => selectSurface(args)).toThrow('--surface=hosted')
  }
})

test('hosted starts with tools/list and leaves the browser shutdown case last', () => {
  expect(hostedCases[0]).toMatchObject({
    name: expect.stringContaining('tools/list'),
    smoke: true,
  })
  expect(hostedCases.at(-1)?.name).toStartWith('browser-down:')
})

test('only grouping and overlay cases opt in to hosted behavior overrides', () => {
  const configured = hostedCases.filter((entry) => entry.hostedBehavior)
  expect(configured).toHaveLength(7)
  for (const { name, hostedBehavior } of configured) {
    const behavior = Bun.TOML.parse(hostedBehavior ?? '')
    if (name.startsWith('overlay:')) {
      expect(behavior).toEqual({ pages: { working_overlay: true } })
    } else {
      expect(name).toBe('tab_groups: tabs new auto-creates the session group')
      expect(behavior).toEqual({ tabs: { grouping: 'auto' } })
    }
  }
})
