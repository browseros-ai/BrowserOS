import { expect, test } from 'bun:test'
import { catalogCases } from './cases'
import { nameSessionCases } from './cases-claw-layer'
import { ultrafastCases } from './cases-ultrafast'
import { catalogParityCases } from './cases-write-parity'
import { selectSurface, serverSurface, surfaceEnv } from './surface'

test('the runner defaults to Playwright and honors the desktop fallback', () => {
  expect(selectSurface([], {})).toBe('playwright')
  expect(selectSurface(['--smoke'], { CLAW_PLAYWRIGHT_RUN: '0' })).toBe(
    'catalog',
  )
  expect(surfaceEnv('catalog', {})).toEqual({
    BROWSERCLAW_HOSTED_MODE: '0',
    CLAW_PLAYWRIGHT_RUN: '0',
  })
})

test('explicit surfaces select matching servers and registries despite ambient settings', () => {
  const parent = {
    CLAW_PLAYWRIGHT_RUN: '0',
    BROWSERCLAW_HOSTED_MODE: '1',
    BROWSERCLAW_CONFIG_FILE: 'local.toml',
  }
  for (const surface of ['playwright', 'catalog', 'hosted'] as const) {
    const selected = selectSurface(['--smoke', `--surface=${surface}`], parent)
    const child = surfaceEnv(selected, parent)
    expect(selected).toBe(surface)
    expect(serverSurface(child)).toBe(surface)
    expect(child.CLAW_PLAYWRIGHT_RUN).toBe(
      surface === 'catalog' ? '0' : undefined,
    )
    expect(child.BROWSERCLAW_HOSTED_MODE).toBe(surface === 'hosted' ? '1' : '0')
  }
  expect(surfaceEnv('hosted', { ...parent, CLAW_PLAYWRIGHT_RUN: '1' })).toEqual(
    {
      BROWSERCLAW_HOSTED_MODE: '1',
    },
  )
})

test('a missing, unknown or repeated surface is rejected before launch', () => {
  for (const args of [
    ['--surface'],
    ['--surface='],
    ['--surface=other'],
    ['--surface=catalog', '--surface=hosted'],
  ]) {
    expect(() => selectSurface(args, {})).toThrow('--surface=hosted')
  }
})

test('hosted runs the catalog in order except for desktop-only cases', () => {
  const hosted = catalogCases('hosted')
  const desktop = catalogCases('catalog')
  const names = hosted.map((entry) => entry.name)
  expect(hosted[0]).toMatchObject({
    name: expect.stringContaining('tools/list'),
    smoke: true,
  })
  expect(names.at(-1)).toStartWith('browser-down:')
  // legacy-desktop-surface: the desktop fallback adds these families.
  const excluded = [
    ...ultrafastCases,
    ...nameSessionCases,
    ...catalogParityCases,
  ]
  for (const entry of excluded) {
    expect(desktop).toContain(entry)
    expect(names).not.toContain(entry.name)
  }
  expect(names.slice(1)).toEqual(
    desktop
      .slice(1)
      .filter((entry) => !excluded.includes(entry))
      .map((entry) => entry.name),
  )
})

test('only grouping and overlay cases opt in to hosted behavior overrides', () => {
  const cases = catalogCases('hosted')
  const configured = cases.filter((entry) => entry.hostedBehavior)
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
