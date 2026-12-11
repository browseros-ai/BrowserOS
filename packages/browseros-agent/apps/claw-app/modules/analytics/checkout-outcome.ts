/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * A started checkout is remembered in localStorage until it is paid, expires
 * or gets too old, so its result is reported once even when the reader leaves
 * the ultrafast page or reloads before paying. Whichever tab or screen sees the
 * payment first claims the checkout and reports it; the rest find nothing to
 * claim. A payment seen before PostHog can send is kept, marked paid, until it
 * can. Stripe's webhooks on the gateway stay the source of truth for revenue.
 */

import type { Plan } from '@browseros/claw-api'
import { isCardTrial, trialDaysLeft } from '@/modules/plan/trial.helpers'
import { AnalyticsEvent, track } from './events'
import { isCapturing } from './posthog'

export const PENDING_CHECKOUT_KEY = 'proPendingCheckout:v1'
// Every new tab page shares the stored checkout, so claiming it is one
// exclusive step across tabs; without it two tabs could both report a payment.
const LOCK_NAME = 'pro-pending-checkout'
/** Stripe's payment page closes after about 31 minutes, so a checkout older than this can't be paid. */
export const PENDING_CHECKOUT_TTL_MS = 2 * 60 * 60 * 1000

/** What a paid checkout reports, kept while PostHog can't send it yet. */
export interface PaidCheckout {
  trial: boolean
  daysLeft: number | null
  onProPage: boolean
}

export interface PendingCheckout {
  checkoutId: string
  startedAt: number
  /** Set once the payment was seen, so it is never polled or applied again. */
  paid?: PaidCheckout
}

// Where storage is refused or full, this tab still remembers its own checkout.
let inMemory: string | null = null
// A full storage can refuse writes and still serve reads, which would hand
// back the value from before the failed write.
let lastWriteFailed = false
let cachedRaw: string | null = null
let cachedPending: PendingCheckout | null = null
const listeners = new Set<() => void>()

function readRaw(): string | null {
  if (lastWriteFailed) return inMemory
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
    lastWriteFailed = false
  } catch {
    lastWriteFailed = true
  }
  for (const listener of listeners) listener()
}

function parsePaid(value: unknown): PaidCheckout | undefined {
  if (typeof value !== 'object' || value === null) return undefined
  const paid = value as Partial<PaidCheckout>
  if (
    typeof paid.trial !== 'boolean' ||
    typeof paid.onProPage !== 'boolean' ||
    (paid.daysLeft !== null && typeof paid.daysLeft !== 'number')
  ) {
    return undefined
  }
  return {
    trial: paid.trial,
    daysLeft: paid.daysLeft,
    onProPage: paid.onProPage,
  }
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
    const paid = parsePaid(value.paid)
    return {
      checkoutId: value.checkoutId,
      startedAt: value.startedAt,
      ...(paid ? { paid } : {}),
    }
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

function send(paid: PaidCheckout): void {
  track(AnalyticsEvent.ProCheckoutCompleted, {
    trial: paid.trial,
    on_pro_page: paid.onProPage,
  })
  if (paid.trial && paid.daysLeft !== null) {
    track(AnalyticsEvent.TrialStarted, { days_left: paid.daysLeft })
  }
}

/**
 * Reports `checkoutId`'s payment once if it is still waiting. Before PostHog
 * can send, the payment is only marked paid, and a later call sends it.
 */
async function claim(checkoutId: string, seen: PaidCheckout): Promise<void> {
  const run = () => {
    const pending = parse(readRaw())
    if (pending?.checkoutId !== checkoutId) return
    const paid = pending.paid ?? seen
    if (!isCapturing()) {
      if (!pending.paid) writeRaw(JSON.stringify({ ...pending, paid }))
      return
    }
    writeRaw(null)
    send(paid)
  }
  const locks = globalThis.navigator?.locks
  if (!locks) {
    run()
    return
  }
  try {
    await locks.request(LOCK_NAME, { mode: 'exclusive' }, run)
  } catch {
    // A browser that refuses the lock still gets this tab's answer.
    run()
  }
}

/**
 * Reports a paid checkout once: `pro_checkout_completed`, and
 * `ultrafast_trial_started` for a card trial. Only the caller that finds
 * `checkoutId` still waiting reports it, so a second screen or tab sends nothing.
 */
export function reportCheckoutPaid(
  checkoutId: string,
  plan: Plan,
  onProPage: boolean,
): Promise<void> {
  return claim(checkoutId, {
    trial: isCardTrial(plan),
    daysLeft: trialDaysLeft(plan, Date.now()),
    onProPage,
  })
}

/** Sends a payment that was marked paid before PostHog could send it. */
export function reportMarkedPayment(pending: PendingCheckout): Promise<void> {
  if (!pending.paid) return Promise.resolve()
  return claim(pending.checkoutId, pending.paid)
}
