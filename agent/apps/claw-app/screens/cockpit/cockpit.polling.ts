/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Poll cadences for the new-tab Home screen. Live sessions stay fast while
 * agents are running (and while the tab is visible), then back off once the
 * screen is idle or hidden so a parked Home tab does not wake the worker and
 * sidecar dozens of times a minute. The tab title still follows help and
 * connect asks while hidden through the slower background cadence.
 */

import { useSyncExternalStore } from 'react'

export const LIVE_POLL_VISIBLE_ACTIVE_MS = 1_500
export const LIVE_POLL_VISIBLE_IDLE_MS = 5_000
export const LIVE_POLL_HIDDEN_ACTIVE_MS = 5_000
export const LIVE_POLL_HIDDEN_IDLE_MS = 15_000
export const RECENT_ACTIVITY_POLL_LIVE_MS = 3_000
export const RECENT_ACTIVITY_POLL_IDLE_MS = 15_000
export const COCKPIT_CONNECTIONS_POLL_MS = 10_000

export function liveSessionsPollInterval(
  visible: boolean,
  hasLiveSessions: boolean,
): number {
  if (hasLiveSessions) {
    return visible ? LIVE_POLL_VISIBLE_ACTIVE_MS : LIVE_POLL_HIDDEN_ACTIVE_MS
  }
  return visible ? LIVE_POLL_VISIBLE_IDLE_MS : LIVE_POLL_HIDDEN_IDLE_MS
}

export function recentActivityPollInterval(hasLiveSessions: boolean): number {
  return hasLiveSessions
    ? RECENT_ACTIVITY_POLL_LIVE_MS
    : RECENT_ACTIVITY_POLL_IDLE_MS
}

function subscribeVisibility(onChange: () => void): () => void {
  if (typeof document === 'undefined') return () => {}
  document.addEventListener('visibilitychange', onChange)
  return () => document.removeEventListener('visibilitychange', onChange)
}

function pageIsVisible(): boolean {
  return (
    typeof document === 'undefined' || document.visibilityState !== 'hidden'
  )
}

/** Whether the tab is in the foreground, updating on visibility changes. */
export function usePageVisible(): boolean {
  return useSyncExternalStore(subscribeVisibility, pageIsVisible, () => true)
}
