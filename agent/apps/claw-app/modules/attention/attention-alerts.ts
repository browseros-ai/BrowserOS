/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The only place that touches the browser to get the person's attention: the
 * system notification, the dock bounce, and the toolbar badge.
 */

import {
  type AttentionItem,
  badgeText,
  isConnectAsk,
} from './attention.helpers'

export const HELP_NOTIFICATION_BUTTONS = {
  helpNow: 0,
  stopTask: 1,
} as const

/** Neither button touches the agent's task: Not now only declines the ask. */
export const CONNECT_NOTIFICATION_BUTTONS = {
  openConnectors: 0,
  notNow: 1,
} as const

export const TEST_NOTIFICATION_ID = 'claw-attention-test'

// The amber the app uses for "waiting for you".
const BADGE_COLOR = '#B45309'

export interface AttentionAlerts {
  show: (item: AttentionItem) => Promise<void>
  /** A connect ask belongs to no tab, so it is cleared without one. */
  clear: (requestId: string, browserTabId?: number) => Promise<void>
  setCount: (count: number) => Promise<void>
}

function iconUrl(): string {
  return chrome.runtime.getURL('icon/128.png')
}

/** The window to flash: the tab's own, or the last one used when no tab is involved. */
async function windowToFlash(browserTabId?: number): Promise<number | null> {
  try {
    const windowId =
      browserTabId === undefined
        ? (await chrome.windows.getLastFocused({ windowTypes: ['normal'] })).id
        : (await chrome.tabs.get(browserTabId)).windowId
    return windowId ?? null
  } catch {
    return null
  }
}

/**
 * BrowserOS's own attention API, when this build has it: a dock bounce that
 * keeps going until the person looks, and a count on the dock icon. Older
 * builds fall back to the single bounce from `drawAttention`.
 */
function nativeAttention(): typeof chrome.browserOS | null {
  const api = typeof chrome === 'undefined' ? undefined : chrome.browserOS
  return typeof api?.requestAttention === 'function' ? api : null
}

function callNative<T = void>(
  run: (done: (value?: T) => void) => void,
): Promise<T | undefined> {
  return new Promise((resolve) => {
    try {
      run((value) => {
        // Reading lastError keeps Chrome from logging an unchecked error.
        void chrome.runtime.lastError
        resolve(value)
      })
    } catch {
      resolve(undefined)
    }
  })
}

/** Bounces the dock icon (macOS) or flashes the taskbar for one window. */
async function drawAttention(
  browserTabId: number | undefined,
  on: boolean,
): Promise<void> {
  const windowId = await windowToFlash(browserTabId)
  if (windowId === null) return
  try {
    await chrome.windows.update(windowId, { drawAttention: on })
  } catch {}
}

export function createAttentionAlerts(): AttentionAlerts {
  return {
    async show(item) {
      const ask = isConnectAsk(item)
      try {
        await chrome.notifications.create(item.requestId, {
          type: 'basic',
          iconUrl: iconUrl(),
          title: item.title,
          message: item.message,
          buttons: ask
            ? [{ title: 'Open Connectors' }, { title: 'Not now' }]
            : [{ title: 'Help now' }, { title: 'Stop task' }],
          requireInteraction: true,
          priority: 2,
        })
      } catch {}
      const native = nativeAttention()
      // The native request only works on macOS; elsewhere it answers false
      // and the window's own attention flash (the Windows taskbar) takes over.
      const requested = native
        ? await callNative<boolean>((done) =>
            native.requestAttention({ critical: true }, done),
          )
        : false
      if (!requested) {
        await drawAttention(ask ? undefined : item.browserTabId, true)
      }
    },
    async clear(requestId, browserTabId) {
      try {
        await chrome.notifications.clear(requestId)
      } catch {}
      await drawAttention(browserTabId, false)
    },
    async setCount(count) {
      const native = nativeAttention()
      if (native) {
        await callNative<boolean>((done) =>
          native.setDockBadge(badgeText(count), done),
        )
        if (count === 0)
          await callNative((done) => native.cancelAttention(done))
      }
      try {
        await chrome.action.setBadgeBackgroundColor({ color: BADGE_COLOR })
        await chrome.action.setBadgeTextColor?.({ color: '#FFFFFF' })
        await chrome.action.setBadgeText({ text: badgeText(count) })
        await chrome.action.setTitle({
          title:
            count === 0
              ? 'BrowserOS neo'
              : `${count} ${count === 1 ? 'agent needs' : 'agents need'} you`,
        })
      } catch {}
    },
  }
}

/** A sample notification, so the person can see what an alert looks like. */
export async function showTestNotification(): Promise<void> {
  // Reusing a visible notification's ID can silently replace it on macOS.
  await chrome.notifications.clear(TEST_NOTIFICATION_ID).catch(() => {})
  await chrome.notifications.create(TEST_NOTIFICATION_ID, {
    type: 'basic',
    iconUrl: iconUrl(),
    title: 'Your AI agent needs you',
    message:
      'This is how neo tells you an agent is stuck on a sign-in, a code or a captcha.',
    requireInteraction: true,
    priority: 2,
  })
}

/** Chromium reports the extension's permission. The OS decides what appears. */
export function notificationPermission(): Promise<
  'granted' | 'denied' | 'unavailable'
> {
  return new Promise((resolve) => {
    try {
      chrome.notifications.getPermissionLevel((level) => {
        resolve(chrome.runtime.lastError ? 'unavailable' : level)
      })
    } catch {
      resolve('unavailable')
    }
  })
}
