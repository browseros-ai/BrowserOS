/**
 * Real-BrowserOS runtime for the claw-mcp contract suite, distilled
 * from `apps/server/tests/__helpers__/{browser,test-runtime}.ts` with
 * one deliberate change: there is NO default binary path. The suite is
 * opt-in — it runs only when `BROWSEROS_BINARY` is explicitly set and
 * skips cleanly everywhere else, so `bun run test` stays green on
 * machines and CI runners without a browser build.
 */

import assert from 'node:assert/strict'
import { rmSync } from 'node:fs'
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const CDP_POLL_ATTEMPTS = 60
const CDP_POLL_INTERVAL_MS = 500
const EXIT_GRACE_MS = 1_500

export interface BrowserHandle {
  cdpPort: number
  userDataDir: string
  isRunning(): Promise<boolean>
  kill(): Promise<void>
}

export interface BrowserProtocol {
  domains: { domain: string; commands?: { name: string }[] }[]
}

export async function browserProtocol(
  cdpPort: number,
): Promise<BrowserProtocol> {
  const response = await fetch(`http://127.0.0.1:${cdpPort}/json/protocol`, {
    signal: AbortSignal.timeout(5_000),
  })
  assert(response.ok, `private browser protocol failed (${response.status})`)
  return response.json()
}

export function isSuiteEnabled(): boolean {
  return Boolean(process.env.BROWSEROS_BINARY)
}

function browserBinary(): string {
  const binary = process.env.BROWSEROS_BINARY
  if (!binary) {
    throw new Error(
      'BROWSEROS_BINARY is not set; the claw-mcp contract suite should have been skipped',
    )
  }
  return binary
}

export async function findFreePort(): Promise<number> {
  return await new Promise((resolvePort, reject) => {
    const probe = createServer()
    probe.once('error', reject)
    probe.listen(0, '127.0.0.1', () => {
      const address = probe.address()
      if (address === null || typeof address === 'string') {
        probe.close(() => reject(new Error('port probe returned no address')))
        return
      }
      const { port } = address
      probe.close(() => resolvePort(port))
    })
  })
}

async function isBrowserRunning(cdpPort: number): Promise<boolean> {
  try {
    const response = await fetch(`http://127.0.0.1:${cdpPort}/json/version`, {
      signal: AbortSignal.timeout(1_000),
    })
    return response.ok
  } catch {
    return false
  }
}

function launchArgs(
  cdpPort: number,
  userDataDir: string,
  extraArgs: string[],
  headless: boolean,
): string[] {
  const args = [
    '--no-first-run',
    '--no-default-browser-check',
    '--use-mock-keychain',
    '--show-component-extension-options',
    // Keep bundled extensions out of the contract profile.
    '--disable-browseros-extensions',
    '--browseros-dock-icon=dev',
    '--enable-logging=stderr',
  ]
  if (headless) {
    args.push('--headless=new')
  }
  const extra = process.env.BROWSEROS_TEST_EXTRA_ARGS
  if (extra) {
    args.push(...extra.split(' ').filter(Boolean))
  }
  args.push(...extraArgs)
  args.push(
    `--user-data-dir=${userDataDir}`,
    `--remote-debugging-port=${cdpPort}`,
    '--disable-browseros-server',
  )
  return args
}

/**
 * Playwright uses the browser's configured download destination. Chromium
 * does not derive it from HOME on every platform, so set the preference to keep
 * even the initial download inside the private profile.
 */
async function seedDownloadDirectory(userDataDir: string): Promise<void> {
  const downloadDir = join(userDataDir, 'Downloads')
  await mkdir(downloadDir, { recursive: true })
  const profile = join(userDataDir, 'Default')
  await mkdir(profile, { recursive: true })
  await writeFile(
    join(profile, 'Preferences'),
    JSON.stringify({
      download: { default_directory: downloadDir, prompt_for_download: false },
    }),
  )
}

/** Launch an isolated profile and CDP port, using the requested display mode. */
export async function launchBrowser(
  extraArgs: string[] = [],
  headless = process.env.BROWSEROS_TEST_HEADLESS !== 'false',
): Promise<BrowserHandle> {
  const binary = browserBinary()
  const userDataDir = await mkdtemp(
    join(tmpdir(), 'browseros-contract-browser-'),
  )
  await seedDownloadDirectory(userDataDir)
  const cdpPort = await findFreePort()
  const child = Bun.spawn({
    cmd: [binary, ...launchArgs(cdpPort, userDataDir, extraArgs, headless)],
    // CI's wrapper starts Xvfb from this same value. Keep its display setup and
    // the browser's actual --headless flag in agreement for per-case overrides.
    env: { ...process.env, BROWSEROS_TEST_HEADLESS: String(headless) },
    stdout: process.env.BROWSEROS_TEST_DEBUG === 'true' ? 'inherit' : 'ignore',
    stderr: process.env.BROWSEROS_TEST_DEBUG === 'true' ? 'inherit' : 'ignore',
    detached: process.platform !== 'win32',
  })

  const signalBrowserTree = (signal: NodeJS.Signals): void => {
    if (process.platform === 'win32') {
      child.kill(signal)
      return
    }
    try {
      // AppImage launchers spawn the actual browser beneath the direct child.
      // The detached process group lets teardown reach that whole tree.
      process.kill(-child.pid, signal)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error
    }
  }

  const abandon = (message: string): never => {
    signalBrowserTree('SIGKILL')
    rmSync(userDataDir, { recursive: true, force: true })
    throw new Error(message)
  }
  for (let attempt = 0; attempt < CDP_POLL_ATTEMPTS; attempt += 1) {
    if (child.exitCode !== null) {
      abandon(`BrowserOS exited during startup (${child.exitCode})`)
    }
    if (await isBrowserRunning(cdpPort)) break
    if (attempt === CDP_POLL_ATTEMPTS - 1) {
      abandon(`BrowserOS CDP endpoint never came up on ${cdpPort}`)
    }
    await Bun.sleep(CDP_POLL_INTERVAL_MS)
  }

  let killed = false
  return {
    cdpPort,
    userDataDir,
    isRunning: () => isBrowserRunning(cdpPort),
    kill: async () => {
      if (killed) return
      killed = true
      signalBrowserTree('SIGTERM')
      const forceKill = setTimeout(
        () => signalBrowserTree('SIGKILL'),
        EXIT_GRACE_MS,
      )
      await child.exited
      if (await isBrowserRunning(cdpPort)) signalBrowserTree('SIGKILL')
      clearTimeout(forceKill)
      rmSync(userDataDir, { recursive: true, force: true })
    },
  }
}
