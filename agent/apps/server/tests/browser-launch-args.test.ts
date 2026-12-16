/**
 * @license
 * Copyright 2025 BrowserOS
 */

import { afterEach, beforeEach, expect, it } from 'bun:test'
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { spawnBrowser } from './__helpers__/browser'
import { cleanupBrowserOS, ensureBrowserOS } from './__helpers__/setup'
import {
  createTestRuntimePlan,
  resolveRuntimePorts,
} from './__helpers__/test-runtime'
import { cleanupWithBrowser, withBrowser } from './__helpers__/with-browser'

let root: string
let binary: string
const original = { ...process.env }
const overrides = [
  'TMPDIR',
  'PATH',
  'BROWSEROS_BINARY',
  'BROWSEROS_TEST_EXTRA_ARGS',
  'BROWSEROS_TEST_CDP_PORT',
  'BROWSEROS_TEST_SERVER_PORT',
  'BROWSEROS_TEST_EXTENSION_PORT',
  'BROWSEROS_TEST_USE_ENV_PORTS',
]

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), 'browseros-launch-args-'))
  binary = join(root, 'bun')
  const script = join(import.meta.dir, '__fixtures__/fixture-child.ts')
  writeFileSync(
    binary,
    `#!/bin/sh\nexec "${process.execPath}" "${script}" "$@"\n`,
    { mode: 0o700 },
  )
  for (const key of overrides) delete process.env[key]
  process.env.TMPDIR = root
  process.env.PATH = root
  process.env.BROWSEROS_BINARY = binary
})

afterEach(async () => {
  await Promise.all([cleanupBrowserOS(), cleanupWithBrowser()])
  for (const key of overrides) {
    if (original[key] === undefined) delete process.env[key]
    else process.env[key] = original[key]
  }
  rmSync(root, { recursive: true, force: true })
})

async function argsAt(port: number): Promise<string[]> {
  const response = await fetch(`http://127.0.0.1:${port}/json/version`)
  return response.json()
}

async function profileAt(port: number) {
  const args = await argsAt(port)
  const path = args
    .find((arg) => arg.startsWith('--user-data-dir='))
    ?.split('=')[1]
  if (!path || !existsSync(path)) throw new Error('Missing test profile')
  return path
}

for (const headless of [false, true]) {
  it(`uses the dev dock icon and respects headless=${headless}`, async () => {
    const plan = await createTestRuntimePlan()
    const fixture = await spawnBrowser({ ...plan, headless })
    try {
      const args = await argsAt(plan.ports.cdpPort)
      expect(args).toContain('--browseros-dock-icon=dev')
      expect(args.includes('--headless=new')).toBe(headless)
    } finally {
      await fixture.stop()
    }
  })
}

it('preserves a parallel browser through restart and repeated teardown', async () => {
  const peer = await createTestRuntimePlan()
  const browser = await spawnBrowser(peer)
  try {
    const peerProfile = await profileAt(peer.ports.cdpPort)
    const first = await ensureBrowserOS()
    expect(await ensureBrowserOS()).toEqual(first)
    const profile = await profileAt(first.cdpPort)
    const args = await argsAt(first.serverPort)
    const config = args[args.indexOf('--config') + 1]
    expect(existsSync(config)).toBe(true)
    const second = await ensureBrowserOS(await resolveRuntimePorts())
    expect(existsSync(config)).toBe(false)
    expect(existsSync(profile)).toBe(false)
    const nextProfile = await profileAt(second.cdpPort)
    await cleanupBrowserOS()
    await cleanupBrowserOS()
    expect(existsSync(nextProfile)).toBe(false)
    expect(await resolveRuntimePorts(second)).toEqual(second)
    expect(await profileAt(peer.ports.cdpPort)).toBe(peerProfile)
  } finally {
    await browser.stop()
  }
}, 15_000)

it('removes only its own files if browser spawn fails', async () => {
  mkdirSync(join(root, 'browseros-test-foreign'))
  process.env.BROWSEROS_BINARY = join(root, 'missing')
  await expect(ensureBrowserOS()).rejects.toThrow(/ENOENT/)
  expect(readdirSync(root).sort()).toEqual(['browseros-test-foreign', 'bun'])
})

it('unwinds both fixtures if the server exits during startup', async () => {
  process.env.BROWSEROS_BINARY = join(root, 'browser')
  copyFileSync(binary, process.env.BROWSEROS_BINARY)
  writeFileSync(binary, '#!/bin/sh\nexit 23\n')
  const ports = await resolveRuntimePorts()
  await expect(ensureBrowserOS(ports)).rejects.toThrow(/Process exited \(23\)/)
  expect(await resolveRuntimePorts(ports)).toEqual(ports)
  expect(readdirSync(root).sort()).toEqual(['browser', 'bun'])
})

it('stops a wrapped browser that ignores TERM before removing its profile on rollback', async () => {
  const ports = await resolveRuntimePorts()
  const child = join(root, 'child.ts')
  const wrapper = join(root, 'wrapper')
  writeFileSync(
    child,
    `import { existsSync, writeFileSync } from 'node:fs'
    const profile = process.argv.find(arg => arg.startsWith('--user-data-dir=')).slice('--user-data-dir='.length)
    process.on('SIGTERM', () => {})
    Bun.serve({ hostname: '127.0.0.1', port: ${ports.cdpPort}, fetch: () => new Response('ready') })
    setInterval(() => {
      if (!existsSync(profile) && existsSync(import.meta.dir)) {
        writeFileSync(import.meta.dir + '/removed-early', profile)
        process.exit(1)
      }
    }, 10)
    setTimeout(() => {
      if (existsSync(import.meta.dir)) writeFileSync(import.meta.dir + '/expired', profile)
      process.exit(1)
    }, 6_000)`,
  )
  writeFileSync(
    wrapper,
    `#!/bin/sh\n"${process.execPath}" "${child}" "$@" &\nwait\n`,
    { mode: 0o700 },
  )
  process.env.BROWSEROS_BINARY = wrapper
  writeFileSync(binary, '#!/bin/sh\nexit 23\n')

  await expect(ensureBrowserOS(ports)).rejects.toThrow(/Process exited \(23\)/)
  expect(await resolveRuntimePorts(ports)).toEqual(ports)
  expect(readdirSync(root).sort()).toEqual(['bun', 'child.ts', 'wrapper'])
}, 10_000)

it('cleans up the browser when CDP cannot connect', async () => {
  await expect(withBrowser(async () => {})).rejects.toThrow(
    /CDP connection failed/,
  )
  expect(readdirSync(root)).toEqual(['bun'])
}, 10_000)

it('refuses busy port overrides before launching either fixture', async () => {
  const listener = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: () => new Response('owned by peer'),
  })
  try {
    for (const key of ['cdpPort', 'serverPort', 'extensionPort']) {
      await expect(ensureBrowserOS({ [key]: listener.port })).rejects.toThrow(
        /in use/,
      )
    }
    await expect(ensureBrowserOS({ cdpPort: 0 })).rejects.toThrow(/invalid/i)
    process.env.BROWSEROS_TEST_CDP_PORT = String(listener.port)
    await expect(withBrowser(async () => {})).rejects.toThrow(/in use/)
    expect(await fetch(listener.url).then((r) => r.text())).toBe(
      'owned by peer',
    )
    expect(readdirSync(root)).toEqual(['bun'])
  } finally {
    await listener.stop(true)
  }
})

it('prevents extra arguments from selecting a different profile', async () => {
  process.env.BROWSEROS_TEST_EXTRA_ARGS =
    '--user-data-dir=browseros-test-foreign'
  await expect(ensureBrowserOS()).rejects.toThrow(/profile/)
})
