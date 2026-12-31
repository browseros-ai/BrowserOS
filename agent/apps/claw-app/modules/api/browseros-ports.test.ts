import { afterEach, describe, expect, it } from 'bun:test'
import {
  resolveBrowserOSMcpBaseUrl,
  resolveBrowserOSServerBaseUrl,
} from './browseros-ports'

const fallback = 'http://127.0.0.1:9200'
const sources = {
  query: null,
  stored: null,
  launcher: null,
  fallback,
}
const originalChrome = globalThis.chrome
const originalNow = Date.now

afterEach(() => {
  Object.defineProperty(globalThis, 'chrome', {
    configurable: true,
    value: originalChrome,
  })
  Date.now = originalNow
})

function installPrefs(values: Record<string, unknown>) {
  let calls = 0
  const browserOS = {
    getPref(
      name: string,
      callback: (pref: chrome.browserOS.PrefObject) => void,
    ) {
      calls += 1
      callback({ key: name, type: typeof values[name], value: values[name] })
    },
  }
  Object.defineProperty(globalThis, 'chrome', {
    configurable: true,
    value: { runtime: {}, browserOS },
  })
  return { calls: () => calls, browserOS }
}

describe('BrowserOS port pref caching', () => {
  it('reuses one pref read across server and MCP resolution within the TTL', async () => {
    const values: Record<string, unknown> = {
      'browseros.server.server_port': 9511,
      'browseros.server.proxy_port': 9512,
    }
    const prefs = installPrefs(values)

    await expect(resolveBrowserOSServerBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9511',
    )
    await expect(resolveBrowserOSServerBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9511',
    )
    await expect(resolveBrowserOSMcpBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9512',
    )
    expect(prefs.calls()).toBe(2)

    const base = Date.now()
    Date.now = () => base + 6_000
    values['browseros.server.server_port'] = 9611
    await expect(resolveBrowserOSServerBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9611',
    )
    expect(prefs.calls()).toBe(3)
  })

  it('keys the cache on the browserOS object so a replaced shim is re-read', async () => {
    const first = installPrefs({ 'browseros.server.server_port': 9511 })
    await expect(resolveBrowserOSServerBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9511',
    )
    expect(first.calls()).toBe(1)

    const second = installPrefs({ 'browseros.server.server_port': 9611 })
    await expect(resolveBrowserOSServerBaseUrl(sources)).resolves.toBe(
      'http://127.0.0.1:9611',
    )
    expect(second.calls()).toBe(1)
  })
})
