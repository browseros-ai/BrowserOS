/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Poll timing for the in-page takeover bar. The background pushes updates the
 * moment a tab becomes blocked or is released, so an idle page only needs a
 * rare safety poll; an active takeover polls faster for server-side expiry.
 */

export const TAKEOVER_POLL_ACTIVE_MS = 5_000
export const TAKEOVER_POLL_IDLE_DELAYS_MS = [15_000, 30_000, 60_000] as const

export function takeoverPollDelayMs(active: boolean, idleAttempt = 0): number {
  if (active) return TAKEOVER_POLL_ACTIVE_MS
  const index = Math.max(
    0,
    Math.min(idleAttempt, TAKEOVER_POLL_IDLE_DELAYS_MS.length - 1),
  )
  return TAKEOVER_POLL_IDLE_DELAYS_MS[index] ?? 60_000
}

export function nextIdleAttempt(active: boolean, idleAttempt: number): number {
  return active
    ? 0
    : Math.min(idleAttempt + 1, TAKEOVER_POLL_IDLE_DELAYS_MS.length - 1)
}
