import { CdpBackend } from '@browseros/browser-core/backends/cdp'
import { Browser } from '@browseros/browser-core/browser'
import { Mutex } from 'async-mutex'
import { spawnBrowser } from './browser'
import type { Fixture } from './fixture'
import { createTestRuntimePlan } from './test-runtime'

const mutex = new Mutex()
let cached: { fixture: Fixture; cdp: CdpBackend; browser: Browser } | undefined

async function disconnect(): Promise<void> {
  if (!cached) return
  const { cdp, fixture } = cached
  cached = undefined
  try {
    await cdp.disconnect()
  } finally {
    await fixture.stop()
  }
}

async function getOrCreateBrowser(): Promise<Browser> {
  if (cached?.fixture.isRunning() && cached.cdp.isConnected()) {
    const version = await cached.cdp.Browser.getVersion().catch(() => null)
    if (version) return cached.browser
  }

  await disconnect()
  const plan = await createTestRuntimePlan()
  const cdp = new CdpBackend({
    port: plan.ports.cdpPort,
    exitOnReconnectFailure: false,
  })
  const fixture = await spawnBrowser(plan)
  try {
    await cdp.connect()
    const browser = new Browser(cdp)
    cached = { fixture, cdp, browser }
    return browser
  } catch (error) {
    await cdp.disconnect().catch(() => {})
    await fixture.stop()
    throw error
  }
}

export function cleanupWithBrowser(): Promise<void> {
  return mutex.runExclusive(disconnect)
}

export interface WithBrowserContext {
  browser: Browser
}

export function withBrowser(
  cb: (ctx: WithBrowserContext) => Promise<void>,
): Promise<void> {
  return mutex.runExclusive(async () => {
    await cb({ browser: await getOrCreateBrowser() })
  })
}
