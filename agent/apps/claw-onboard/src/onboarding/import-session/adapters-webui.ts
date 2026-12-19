/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Production WebUI adapters at the browser boundary: Chromium `chrome.send` +
 * `window.browserosOnboarding` transport, browser clock adapter, `navigator`
 * platform fallback, and factory wiring with automatic synthetic mock fallback
 * when running outside Chromium (e.g. Vite dev/preview).
 */

import {
  createSyntheticMockTransport,
  type SyntheticMockTransportOptions,
} from './adapters-mock'
import type {
  OnboardingClockPort,
  OnboardingDiagnosticsPort,
  OnboardingSessionPorts,
  OnboardingTransportPort,
} from './session'
import {
  type BrowserOSOnboardingChrome,
  type BrowserOSOnboardingClient,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
  type HostPlatform,
  type OnboardingWireCommand,
} from './wire'

interface OnboardingHostWindow {
  browserosOnboarding?: BrowserOSOnboardingClient
}

function getHostWindow(): OnboardingHostWindow | undefined {
  if (typeof window === 'undefined') return undefined
  // Narrow explicitly at the WebUI boundary without augmenting global Window types.
  return window as unknown as OnboardingHostWindow
}

function resolveChromeBridge(
  chromeOverride: BrowserOSOnboardingChrome | null | undefined,
): BrowserOSOnboardingChrome | null {
  if (chromeOverride !== undefined) return chromeOverride
  const candidate = (
    globalThis as typeof globalThis & {
      chrome?: BrowserOSOnboardingChrome
    }
  ).chrome
  return typeof candidate?.send === 'function' ? candidate : null
}

function sendWireCommand(
  chromeBridge: BrowserOSOnboardingChrome,
  command: OnboardingWireCommand,
) {
  switch (command.kind) {
    case 'PAGE_READY':
      chromeBridge.send(BrowserOSOnboardingMessage.PAGE_READY)
      return
    case 'REFRESH_SOURCES':
      chromeBridge.send(BrowserOSOnboardingMessage.REFRESH_SOURCES)
      return
    case 'START_IMPORT':
      chromeBridge.send(BrowserOSOnboardingMessage.START_IMPORT, [
        command.request,
      ])
      return
    case 'START_BATCH_IMPORT':
      chromeBridge.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
        command.request,
      ])
      return
    case 'CANCEL_IMPORT':
      chromeBridge.send(BrowserOSOnboardingMessage.CANCEL_IMPORT)
      return
    case 'RETRY_IMPORT':
      chromeBridge.send(BrowserOSOnboardingMessage.RETRY_IMPORT, [
        command.request,
      ])
      return
    case 'COMPLETE':
      chromeBridge.send(BrowserOSOnboardingMessage.COMPLETE)
      return
    case 'RETRY_SETUP':
      chromeBridge.send(BrowserOSOnboardingMessage.RETRY_SETUP)
      return
    default: {
      const exhaustive: never = command
      throw new Error(`Unhandled wire command: ${String(exhaustive)}`)
    }
  }
}

export function createChromiumWebUITransport(
  chromeOverride: BrowserOSOnboardingChrome,
): OnboardingTransportPort
export function createChromiumWebUITransport(
  chromeOverride?: BrowserOSOnboardingChrome | null,
): OnboardingTransportPort | null
export function createChromiumWebUITransport(
  chromeOverride?: BrowserOSOnboardingChrome | null,
): OnboardingTransportPort | null {
  const chromeBridge = resolveChromeBridge(chromeOverride)
  if (!chromeBridge) return null

  return {
    kind: 'chromium',
    send(command) {
      sendWireCommand(chromeBridge, command)
    },
    subscribe(onSnapshot: (state: BrowserOSOnboardingState) => void) {
      const hostWindow = getHostWindow()
      if (!hostWindow) return () => undefined

      const previousClient = hostWindow.browserosOnboarding
      const client: BrowserOSOnboardingClient = {
        receiveState(state) {
          onSnapshot(state)
        },
      }
      hostWindow.browserosOnboarding = client

      return () => {
        if (hostWindow.browserosOnboarding !== client) return
        if (previousClient !== undefined) {
          hostWindow.browserosOnboarding = previousClient
          return
        }
        delete hostWindow.browserosOnboarding
      }
    },
  }
}

const browserClockAdapter: OnboardingClockPort = {
  setTimeout(fn, delayMs) {
    const handle = globalThis.setTimeout(fn, delayMs)
    return () => globalThis.clearTimeout(handle)
  },
}

/** Browser-side platform fallback used only when native snapshots omit `state.platform`. */
export function readBrowserPlatform(): HostPlatform {
  if (typeof navigator === 'undefined') return 'other'
  const client = navigator as Navigator & {
    userAgentData?: { platform?: string }
  }
  const platform = client.userAgentData?.platform || client.platform || ''
  if (/^(macOS|MacIntel|MacPPC|Mac68K)$/i.test(platform)) return 'mac'
  if (/^Win/i.test(platform)) return 'windows'
  if (/^Linux/i.test(platform)) return 'linux'
  return 'other'
}

export interface WebUIOnboardingPortsOptions {
  readonly chrome?: BrowserOSOnboardingChrome | null
  readonly clock?: OnboardingClockPort
  readonly fallbackPlatform?: HostPlatform
  readonly diagnostics?: OnboardingDiagnosticsPort
  readonly mockOptions?: SyntheticMockTransportOptions
}

/** Builds production WebUI ports, falling back cleanly to the synthetic mock when `chrome.send` is absent. */
export function createWebUIOnboardingPorts(
  options: WebUIOnboardingPortsOptions = {},
): OnboardingSessionPorts {
  const clock = options.clock ?? browserClockAdapter
  const fallbackPlatform = options.fallbackPlatform ?? readBrowserPlatform()
  const chromiumTransport = createChromiumWebUITransport(options.chrome)
  const transport =
    chromiumTransport ??
    createSyntheticMockTransport(clock, {
      platform: fallbackPlatform === 'other' ? 'mac' : fallbackPlatform,
      ...options.mockOptions,
    })

  return {
    transport,
    clock,
    fallbackPlatform,
    ...(options.diagnostics ? { diagnostics: options.diagnostics } : {}),
  }
}
