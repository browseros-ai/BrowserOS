/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterAll, beforeEach, describe, expect, it, mock } from 'bun:test'
import type { Plan } from '@browseros/claw-api'
import * as posthog from './posthog'

const captured: { event: string; properties?: Record<string, unknown> }[] = []
let capturing = true
mock.module('./posthog', () => ({
  ...posthog,
  isCapturing: () => capturing,
  capture: (event: string, properties?: Record<string, unknown>) => {
    if (!capturing) return
    captured.push({ event, properties })
  },
}))

const storage: Record<string, string> = {}
let storageRefused = false
// A full storage still reads, but refuses to save.
let storageFull = false
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: {
    getItem: (key: string) => {
      if (storageRefused) throw new Error('refused')
      return storage[key] ?? null
    },
    setItem: (key: string, value: string) => {
      if (storageRefused || storageFull) throw new Error('refused')
      storage[key] = value
    },
    removeItem: (key: string) => {
      if (storageRefused) throw new Error('refused')
      delete storage[key]
    },
  },
})

const {
  forgetCheckout,
  PENDING_CHECKOUT_KEY,
  PENDING_CHECKOUT_TTL_MS,
  pendingCheckout,
  rememberCheckout,
  reportCheckoutPaid,
  reportMarkedPayment,
} = await import('./checkout-outcome')
const { checkoutWatchInterval } = await import('./checkout-outcome.hooks')

afterAll(() => mock.restore())

const PAID: Plan = {
  available: true,
  plan: 'ultrafast',
  planName: 'ultrafast',
  features: ['claw.ultrafast'],
  status: 'active',
  periodEnd: null,
  endsAt: null,
  graceUntil: null,
  onKey: true,
  checkedAt: 1,
  stale: false,
}
const CARD_TRIAL: Plan = {
  ...PAID,
  trial: true,
  trialKind: 'card',
  trialEndsAt: Date.now() + 7 * 86_400_000,
}

beforeEach(() => {
  storageRefused = false
  storageFull = false
  capturing = true
  captured.length = 0
  for (const key of Object.keys(storage)) delete storage[key]
})

const names = () => captured.map((entry) => entry.event)

/** A Web Locks stand-in that runs one holder at a time, a tick apart, like two tabs. */
function exclusiveLocks() {
  let queue: Promise<unknown> = Promise.resolve()
  return {
    request: (
      _name: string,
      _options: { mode?: string },
      run: () => unknown,
    ): Promise<unknown> => {
      const turn = queue.then(
        () => new Promise((resolve) => setTimeout(() => resolve(run()), 0)),
      )
      queue = turn.catch(() => undefined)
      return turn
    },
  }
}

describe('a started checkout', () => {
  it('tests that a paid card trial is reported once, with the trial started', async () => {
    rememberCheckout('checkout-1')
    await reportCheckoutPaid('checkout-1', CARD_TRIAL, false)
    await reportCheckoutPaid('checkout-1', CARD_TRIAL, true)

    expect(captured).toEqual([
      {
        event: 'pro_checkout_completed',
        properties: { trial: true, on_pro_page: false },
      },
      { event: 'ultrafast_trial_started', properties: { days_left: 7 } },
    ])
    expect(storage[PENDING_CHECKOUT_KEY]).toBeUndefined()
    expect(pendingCheckout()).toBeNull()
  })

  it('tests that a checkout replaced by a newer one is not reported', async () => {
    rememberCheckout('checkout-1')
    rememberCheckout('checkout-2')
    await reportCheckoutPaid('checkout-1', PAID, true)
    expect(names()).toEqual([])

    await reportCheckoutPaid('checkout-2', PAID, true)
    expect(captured).toEqual([
      {
        event: 'pro_checkout_completed',
        properties: { trial: false, on_pro_page: true },
      },
    ])
  })

  it('tests that an expired checkout is forgotten and never reported', async () => {
    rememberCheckout('checkout-1')
    forgetCheckout('checkout-1')
    await reportCheckoutPaid('checkout-1', PAID, true)
    expect(names()).toEqual([])
    expect(pendingCheckout()).toBeNull()
  })

  it('tests that a checkout too old to pay is no longer waited on', () => {
    const startedAt = 1_000
    rememberCheckout('checkout-1', startedAt)
    expect(pendingCheckout(startedAt + 1)?.checkoutId).toBe('checkout-1')
    expect(pendingCheckout(startedAt + PENDING_CHECKOUT_TTL_MS + 1)).toBeNull()
  })

  it('tests that a tab without storage still reports its own checkout once', async () => {
    storageRefused = true
    rememberCheckout('checkout-1')
    expect(pendingCheckout()?.checkoutId).toBe('checkout-1')

    await reportCheckoutPaid('checkout-1', PAID, true)
    await reportCheckoutPaid('checkout-1', PAID, true)
    expect(names()).toEqual(['pro_checkout_completed'])
  })

  it('tests that a tab whose storage is full still reports its new checkout', async () => {
    rememberCheckout('checkout-1')
    storageFull = true
    rememberCheckout('checkout-2')
    expect(pendingCheckout()?.checkoutId).toBe('checkout-2')

    await reportCheckoutPaid('checkout-2', PAID, true)
    expect(names()).toEqual(['pro_checkout_completed'])
    expect(pendingCheckout()).toBeNull()
  })
})

describe('a payment seen before PostHog can send', () => {
  it('tests that it is kept, marked paid, and sent once PostHog is ready', async () => {
    capturing = false
    rememberCheckout('checkout-1')
    await reportCheckoutPaid('checkout-1', CARD_TRIAL, true)

    expect(captured).toEqual([])
    const kept = pendingCheckout()
    expect(kept?.checkoutId).toBe('checkout-1')
    expect(kept?.paid).toEqual({ trial: true, daysLeft: 7, onProPage: true })

    // Another screen seeing the same payment later doesn't change what is sent.
    await reportCheckoutPaid('checkout-1', CARD_TRIAL, false)
    capturing = true
    if (kept) await reportMarkedPayment(kept)
    if (kept) await reportMarkedPayment(kept)

    expect(captured).toEqual([
      {
        event: 'pro_checkout_completed',
        properties: { trial: true, on_pro_page: true },
      },
      { event: 'ultrafast_trial_started', properties: { days_left: 7 } },
    ])
    expect(pendingCheckout()).toBeNull()
  })
})

describe('two tabs seeing the payment at once', () => {
  it('tests that only one of them reports it', async () => {
    const previous = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: { locks: exclusiveLocks() },
    })
    try {
      rememberCheckout('checkout-1')
      await Promise.all([
        reportCheckoutPaid('checkout-1', PAID, true),
        reportCheckoutPaid('checkout-1', PAID, false),
      ])
    } finally {
      if (previous) Object.defineProperty(globalThis, 'navigator', previous)
      else Reflect.deleteProperty(globalThis, 'navigator')
    }

    expect(names()).toEqual(['pro_checkout_completed'])
  })
})

describe('how often the app asks about a waiting checkout', () => {
  const pending = { checkoutId: 'checkout-1', startedAt: 0 }

  it('tests that it asks every 10 s while the payment page is open, then each minute', () => {
    expect(checkoutWatchInterval(pending, undefined, 60_000)).toBe(10_000)
    expect(
      checkoutWatchInterval(pending, { status: 'open', plan: null }, 60_000),
    ).toBe(10_000)
    expect(
      checkoutWatchInterval(
        pending,
        { status: 'open', plan: null },
        36 * 60_000,
      ),
    ).toBe(60_000)
  })

  it('tests that it stops once paid, expired, or with nothing waiting', () => {
    expect(checkoutWatchInterval(null, undefined, 0)).toBe(false)
    expect(
      checkoutWatchInterval(pending, { status: 'expired', plan: null }, 0),
    ).toBe(false)
    expect(
      checkoutWatchInterval(pending, { status: 'complete', plan: PAID }, 0),
    ).toBe(false)
    expect(
      checkoutWatchInterval(pending, { status: 'complete', plan: null }, 0),
    ).toBe(10_000)
  })

  it('tests that it stops once the checkout is too old to pay', () => {
    expect(
      checkoutWatchInterval(
        pending,
        { status: 'open', plan: null },
        PENDING_CHECKOUT_TTL_MS + 1,
      ),
    ).toBe(false)
  })

  it('tests that it never asks again about a payment already seen', () => {
    const paid = {
      ...pending,
      paid: { trial: false, daysLeft: null, onProPage: false },
    }
    expect(checkoutWatchInterval(paid, undefined, 60_000)).toBe(false)
  })
})
