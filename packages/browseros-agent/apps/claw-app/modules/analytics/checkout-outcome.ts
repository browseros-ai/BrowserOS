/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * A started checkout is remembered in localStorage until it is paid, expires
 * or gets too old, so its result is reported once even when the reader leaves
 * the ultrafast page or reloads before paying. Whichever tab or screen sees the
 * payment first claims the checkout and reports it; the rest find nothing to
 * claim. Stripe's webhooks on the gateway stay the source of truth for revenue.
 */

import type { Plan } from '@browseros/claw-api'
import { isCardTrial, trialDaysLeft } from '@/modules/plan/trial.helpers'
import { AnalyticsEvent, track } from './events'

export const PENDING_CHECKOUT_KEY = 'proPendingCheckout:v1'
// Every new tab page shares the stored checkout, so claiming it is one
// exclusive step across tabs; without it two tabs could both report a payment.
const LOCK_NAME = 'pro-pending-checkout'
/** Stripe's payment page closes after about 31 minutes, so a checkout older than this can't be paid. */
export const PENDING_CHECKOUT_TTL_MS = 2 * 60 * 60 * 1000

export interface PendingCheckout {
  checkoutId: string
  startedAt: number
}

// Where storage is refused, this tab still remembers its own checkout.
let inMemory: string | null = null
let cachedRaw: string | null = null
let cachedPending: PendingCheckout | null = null
const listeners = new Set<() => void>()

function readRaw(): string | null {
  try {
    return localStorage.getItem(PENDING_CHECKOUT_KEY)
  } catch {
    return inMemory
  }
}

function writeRaw(raw: string | null): void {
  inMemory = raw
  try {
    if (raw === null) localStorage.removeItem(PENDING_CHECKOUT_KEY)
    else localStorage.setItem(PENDING_CHECKOUT_KEY, raw)
  } catch {
    // The in-memory copy above is all this tab has.
  }
  for (const listener of listeners) listener()
}

function parse(raw: string | null): PendingCheckout | null {
  if (!raw) return null
  try {
    const value = JSON.parse(raw) as Partial<PendingCheckout>
    if (
      typeof value.checkoutId !== 'string' ||
      typeof value.startedAt !== 'number'
    ) {
      return null
    }
    return { checkoutId: value.checkoutId, startedAt: value.startedAt }
  } catch {
    return null
  }
}

/** The checkout this computer is waiting on, or null. The same object until it changes. */
export function pendingCheckout(now = Date.now()): PendingCheckout | null {
  const raw = readRaw()
  if (raw !== cachedRaw) {
    cachedRaw = raw
    cachedPending = parse(raw)
  }
  if (
    cachedPending &&
    now - cachedPending.startedAt > PENDING_CHECKOUT_TTL_MS
  ) {
    return null
  }
  return cachedPending
}

/** Calls `listener` when this tab or another one starts or settles a checkout. */
export function subscribeToPendingCheckout(listener: () => void): () => void {
  listeners.add(listener)
  const onStorage = (event: StorageEvent) => {
    if (event.key === PENDING_CHECKOUT_KEY) listener()
  }
  globalThis.window?.addEventListener('storage', onStorage)
  return () => {
    listeners.delete(listener)
    globalThis.window?.removeEventListener('storage', onStorage)
  }
}

/** Remembers a checkout that just opened, replacing any earlier one: the gateway closes those. */
export function rememberCheckout(checkoutId: string, now = Date.now()): void {
  writeRaw(JSON.stringify({ checkoutId, startedAt: now }))
}

/** Stops waiting on `checkoutId`, once it expired or can no longer be paid. */
export function forgetCheckout(checkoutId: string): void {
  if (parse(readRaw())?.checkoutId === checkoutId) writeRaw(null)
}

/**
 * Reports a paid checkout once: `pro_checkout_completed`, and
 * `ultrafast_trial_started` for a card trial. Only the caller that finds
 * `checkoutId` still waiting reports it, so a second screen or tab sends nothing.
 */
export async function reportCheckoutPaid(
  checkoutId: string,
  plan: Plan,
  onProPage: boolean,
): Promise<void> {
  const claim = () => {
    if (parse(readRaw())?.checkoutId !== checkoutId) return
    writeRaw(null)
    const trial = isCardTrial(plan)
    track(AnalyticsEvent.ProCheckoutCompleted, {
      trial,
      on_pro_page: onProPage,
    })
    const daysLeft = trialDaysLeft(plan, Date.now())
    if (trial && daysLeft !== null) {
      track(AnalyticsEvent.TrialStarted, { days_left: daysLeft })
    }
  }
  const locks = globalThis.navigator?.locks
  if (!locks) {
    claim()
    return
  }
  try {
    await locks.request(LOCK_NAME, { mode: 'exclusive' }, claim)
  } catch {
    // A browser that refuses the lock still gets this tab's answer.
    claim()
  }
}
