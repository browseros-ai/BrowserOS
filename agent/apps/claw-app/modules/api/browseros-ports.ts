/// <reference path="./chrome-browser-os.d.ts" />

import { CLAW_API_PORT_DEFAULT } from '@browseros/shared/constants/ports'
import {
  API_URL_STORAGE_KEY,
  type ApiBaseUrlSources,
  normalizeLoopbackApiRootUrl,
  resolveApiBaseUrlFromSources,
} from './client.helpers'

const BROWSEROS_SERVER_PORT_PREF = 'browseros.server.server_port'
const BROWSEROS_PROXY_PORT_PREF = 'browseros.server.proxy_port'

export function fallbackClawApiBaseUrl(): string {
  return `http://127.0.0.1:${CLAW_API_PORT_DEFAULT}`
}

/** Builds trusted fallback sources from the current extension window. */
export function apiBaseUrlSourcesFromWindow(
  fallback = fallbackClawApiBaseUrl(),
): ApiBaseUrlSources {
  if (typeof window === 'undefined') {
    return {
      query: null,
      stored: null,
      launcher: null,
      fallback,
    }
  }

  const query = new URLSearchParams(window.location.search).get('apiUrl')
  const queryBaseUrl = normalizeLoopbackApiRootUrl(query)
  if (queryBaseUrl) {
    try {
      window.sessionStorage.setItem(API_URL_STORAGE_KEY, queryBaseUrl)
    } catch {}
  }

  let stored: string | null = null
  try {
    stored = window.sessionStorage.getItem(API_URL_STORAGE_KEY)
  } catch {}

  return {
    query,
    stored,
    launcher: import.meta.env.VITE_BROWSEROS_CLAW_API_URL,
    fallback,
  }
}

/** Watch cannot use an API URL supplied by a launcher, query string or page storage. */
export async function managedCockpitUrl(
  requireActive = false,
): Promise<string | null> {
  if (
    typeof chrome === 'undefined' ||
    chrome.runtime?.id !== 'pjimfkbpehlcllblajnpfamdfjhhlgkc' ||
    chrome.extension?.inIncognitoContext !== false
  )
    return null
  const port = await readBrowserOSPort(BROWSEROS_SERVER_PORT_PREF)
  if (!port) return null
  const caller = await chrome.tabs.getCurrent()
  if (caller?.incognito !== false || (requireActive && !caller.active))
    return null
  return loopbackBaseUrl(port)
}

/** Resolves the BrowserOS-managed sidecar server base URL. */
export async function resolveBrowserOSServerBaseUrl(
  sources = apiBaseUrlSourcesFromWindow(),
): Promise<string> {
  const port = await readBrowserOSPort(BROWSEROS_SERVER_PORT_PREF)
  return port ? loopbackBaseUrl(port) : resolveApiBaseUrlFromSources(sources)
}

/** Resolves the BrowserOS-managed MCP proxy base URL. */
export async function resolveBrowserOSMcpBaseUrl(
  sources = apiBaseUrlSourcesFromWindow(),
): Promise<string> {
  const port = await readBrowserOSPort(BROWSEROS_PROXY_PORT_PREF)
  return port ? loopbackBaseUrl(port) : resolveApiBaseUrlFromSources(sources)
}

const PORT_CACHE_TTL_MS = 5_000
const portCache = new WeakMap<object, Map<string, PortCacheEntry>>()

interface PortCacheEntry {
  value: Promise<number | null>
  expiresAt: number
}

function browserOSPrefApi(): object | null {
  if (
    typeof chrome === 'undefined' ||
    typeof chrome.browserOS?.getPref !== 'function'
  ) {
    return null
  }
  return chrome.browserOS as unknown as object
}

async function readBrowserOSPort(prefName: string): Promise<number | null> {
  const key = browserOSPrefApi()
  if (!key) return null

  const now = Date.now()
  let entries = portCache.get(key)
  if (!entries) {
    entries = new Map()
    portCache.set(key, entries)
  }
  const cached = entries.get(prefName)
  if (cached && now < cached.expiresAt) return cached.value

  // Share the in-flight pref query between callers and cache the result for a
  // short TTL; the port changes only on a sidecar restart. Keying on the
  // browserOS object keeps fresh test/global chrome shims isolated.
  const value = queryBrowserOSPort(prefName).catch(() => null)
  entries.set(prefName, { value, expiresAt: now + PORT_CACHE_TTL_MS })
  return value
}

function queryBrowserOSPort(prefName: string): Promise<number | null> {
  return new Promise<chrome.browserOS.PrefObject>((resolve, reject) => {
    chrome.browserOS.getPref(prefName, (value) => {
      const message = chrome.runtime?.lastError?.message
      if (message) {
        reject(new Error(message))
        return
      }
      resolve(value)
    })
  }).then((pref) => validPort(pref.value))
}

function validPort(value: unknown): number | null {
  if (typeof value !== 'number') return null
  return Number.isInteger(value) && value > 0 && value <= 65535 ? value : null
}

function loopbackBaseUrl(port: number): string {
  return `http://127.0.0.1:${port}`
}
