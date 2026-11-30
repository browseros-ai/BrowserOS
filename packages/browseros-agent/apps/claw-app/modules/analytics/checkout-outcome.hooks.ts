/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { PlanCheckoutStatus } from '@browseros/claw-api'
import { skipToken, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useSyncExternalStore } from 'react'
import { useLocation } from 'react-router'
import { usePlan, usePlanCheckout } from '@/modules/api/plan.hooks'
import { useCaptureReady } from './capture.hooks'
import {
  forgetCheckout,
  type PendingCheckout,
  pendingCheckout,
  reportCheckoutPaid,
  subscribeToPendingCheckout,
} from './checkout-outcome'

/** How often to ask while Stripe's payment page can still be paid, about 31 minutes. */
const OPEN_POLL_MS = 10_000
const OPEN_WINDOW_MS = 35 * 60 * 1000
const LATE_POLL_MS = 60_000

/** When to ask about the waiting checkout again, or false once there is nothing left to learn. */
export function checkoutWatchInterval(
  pending: PendingCheckout | null,
  status: PlanCheckoutStatus | undefined,
  now: number,
): number | false {
  if (!pending) return false
  if (status?.status === 'expired') return false
  if (status?.status === 'complete' && status.plan) return false
  return now - pending.startedAt < OPEN_WINDOW_MS ? OPEN_POLL_MS : LATE_POLL_MS
}

/**
 * Follows a started checkout from anywhere in the app, so a payment made after
 * the reader left the ultrafast page, or reloaded, still turns ultrafast on here
 * and is reported once. The ultrafast page polls faster on its own while open.
 */
export function useCheckoutWatch(): void {
  const queryClient = useQueryClient()
  const capturing = useCaptureReady()
  const { pathname } = useLocation()
  const pending = useSyncExternalStore(
    subscribeToPendingCheckout,
    pendingCheckout,
    () => null,
  )
  const poll = usePlanCheckout({
    variables: pending ? { checkoutId: pending.checkoutId } : skipToken,
    refetchInterval: (query) =>
      checkoutWatchInterval(pending, query.state.data, Date.now()),
  })
  const status = pending ? poll.data : undefined
  const checkoutId = pending?.checkoutId
  const onProPage = pathname === '/pro'
  const applied = useRef<string | null>(null)

  // A query has no success callback, so the poll's outcome is acted on here.
  // A payment waits for PostHog to be ready, so its report isn't lost.
  useEffect(() => {
    if (!checkoutId || !status) return
    if (status.status === 'expired') {
      forgetCheckout(checkoutId)
      return
    }
    if (status.status !== 'complete' || !status.plan) return
    // Once per checkout, so a later plan change isn't overwritten by this one.
    if (applied.current !== checkoutId) {
      applied.current = checkoutId
      queryClient.setQueryData(usePlan.getKey(), status.plan)
    }
    if (capturing) void reportCheckoutPaid(checkoutId, status.plan, onProPage)
  }, [checkoutId, status, capturing, onProPage, queryClient])
}
