/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type {
  PlanCheckoutStatus,
  PlanPortalFlow,
  PriceInterval,
} from '@browseros/claw-api'
import { skipToken, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'
import {
  rememberCheckout,
  reportCheckoutPaid,
} from '@/modules/analytics/checkout-outcome'
import { AnalyticsEvent, track } from '@/modules/analytics/events'
import {
  useOpenPortal,
  usePlan,
  usePlanCheckout,
  usePlanPricing,
  useRefreshPlan,
  useStartCheckout,
} from '@/modules/api/plan.hooks'
import { toast, toastApiError } from '@/modules/toast/toast'
import {
  apiErrorCode,
  type CheckoutPhase,
  checkoutPhase,
  newProVisit,
  type ProVisitAction,
  proVisitProperties,
  scrollPercent,
} from './pro.helpers'

const CHECKOUT_POLL_MS = 2000
const PORTAL_REFRESH_MS = 30_000
const REFUSALS = new Set(['already_subscribed', 'unknown_plan'])
const FIRST_LOOK_MS = 2000

function openInNewTab(url: string): void {
  void chrome.tabs.create({ url })
}

/** `trial_days` for checkout events, left out when the gateway didn't say. */
function trialDaysProperty(
  trialDays: number | undefined,
): Record<string, number> {
  return trialDays === undefined ? {} : { trial_days: trialDays }
}

export interface StartProCheckout {
  plan: string
  interval: PriceInterval
  /** The free trial the page offered for this price, to tell when the gateway refuses it. */
  offeredTrialDays?: number
}

export interface ProCheckout {
  phase: Exclude<CheckoutPhase, 'complete'>
  start: (checkout: StartProCheckout) => void
  isStarting: boolean
  /**
   * The free trial days the started checkout actually has: 0 when a trial was
   * offered but the gateway refused it this time. Undefined before a checkout
   * starts, or when the gateway doesn't say.
   */
  trialDays: number | undefined
  /** The billing period of the started checkout, which `trialDays` belongs to. */
  interval: PriceInterval | undefined
  /** Opens the payment page again, for a tab that was closed. */
  reopen: () => void
  /** The person says they won't pay this time. */
  cancel: () => void
  /** Paid just now: the welcome is open until it's closed. */
  welcoming: boolean
  closeWelcome: () => void
}

/**
 * Buying Pro: open Stripe's page in a new tab, then poll the checkout every
 * 2 s until it completes or expires. After 30 minutes neo stops waiting.
 */
export function useProCheckout(): ProCheckout {
  const queryClient = useQueryClient()
  const [cancelled, setCancelled] = useState(false)
  const [welcomeClosed, setWelcomeClosed] = useState(false)
  const settled = useRef<string | null>(null)
  const offered = useRef(0)

  const start = useStartCheckout({
    onSuccess: (checkout, { interval }) => {
      rememberCheckout(checkout.checkoutId)
      openInNewTab(checkout.url)
      track(AnalyticsEvent.ProCheckoutStarted, {
        interval,
        ...trialDaysProperty(checkout.trialDays),
      })
      if (offered.current > 0 && checkout.trialDays === 0) {
        track(AnalyticsEvent.TrialUnavailableShown, { interval })
      }
    },
    onError: (error) => {
      const code = apiErrorCode(error)
      if (code && REFUSALS.has(code)) {
        track(AnalyticsEvent.ProCheckoutRefused, { reason: code })
      }
      if (code === 'unknown_plan') {
        void queryClient.invalidateQueries({
          queryKey: usePlanPricing.getKey(),
        })
        toast({
          title: 'That price changed. Check the new one and try again.',
          status: 'error',
        })
        return
      }
      toastApiError('Couldn’t open the payment page', error)
    },
  })

  const checkoutId = start.data?.checkoutId
  const trialDays = start.data?.trialDays
  const progressOf = (
    lastCheckedAt: number,
    status: PlanCheckoutStatus | undefined,
  ) =>
    checkoutPhase({
      started: checkoutId !== undefined,
      cancelled,
      status,
      startedAt: start.submittedAt,
      lastCheckedAt,
    })
  const poll = usePlanCheckout({
    variables: checkoutId && !cancelled ? { checkoutId } : skipToken,
    refetchInterval: (query) => {
      const phase = progressOf(
        Math.max(query.state.dataUpdatedAt, query.state.errorUpdatedAt),
        query.state.data,
      )
      return phase === 'waiting' || phase === 'confirming'
        ? CHECKOUT_POLL_MS
        : false
    },
  })
  const phase = progressOf(
    Math.max(poll.dataUpdatedAt, poll.errorUpdatedAt),
    poll.data,
  )
  const paidPlan = phase === 'complete' ? poll.data?.plan : null

  // A query has no success callback, so the poll's outcome is acted on here,
  // once per checkout: the paid plan goes into the cache for every screen.
  useEffect(() => {
    if (!checkoutId || settled.current === checkoutId) return
    if (paidPlan) {
      settled.current = checkoutId
      queryClient.setQueryData(usePlan.getKey(), paidPlan)
      // Reported once: the app-wide watch may have seen the payment first.
      void reportCheckoutPaid(checkoutId, paidPlan, true)
    } else if (phase === 'abandoned' && !cancelled) {
      settled.current = checkoutId
      track(AnalyticsEvent.ProCheckoutAbandoned, trialDaysProperty(trialDays))
    }
  }, [checkoutId, paidPlan, phase, cancelled, queryClient, trialDays])

  return {
    phase: phase === 'complete' ? 'idle' : phase,
    start: (checkout) => {
      setCancelled(false)
      setWelcomeClosed(false)
      offered.current = checkout.offeredTrialDays ?? 0
      start.mutate({ plan: checkout.plan, interval: checkout.interval })
    },
    isStarting: start.isPending,
    trialDays,
    interval: start.variables?.interval,
    reopen: () => {
      if (start.data) openInNewTab(start.data.url)
    },
    cancel: () => {
      setCancelled(true)
      track(AnalyticsEvent.ProCheckoutAbandoned, trialDaysProperty(trialDays))
    },
    welcoming: Boolean(paidPlan) && !welcomeClosed,
    closeWelcome: () => setWelcomeClosed(true),
  }
}

export interface ProPortal {
  open: (flow: PlanPortalFlow) => void
  isOpening: boolean
}

/**
 * Billing and receipts, and Update card, live on Stripe's portal in another
 * tab. Coming back to neo, and 30 s later, the plan is fetched fresh.
 */
export function useProPortal(): ProPortal {
  const queryClient = useQueryClient()
  const refresh = useRefreshPlan({
    onSuccess: (plan) => queryClient.setQueryData(usePlan.getKey(), plan),
  })
  const portal = useOpenPortal({
    onSuccess: ({ url }) => {
      openInNewTab(url)
      track(AnalyticsEvent.ProBillingOpened)
      window.addEventListener('focus', () => refresh.mutate(), { once: true })
      setTimeout(() => refresh.mutate(), PORTAL_REFRESH_MS)
    },
    onError: (error) => toastApiError('Couldn’t open the billing page', error),
  })
  return {
    open: (flow) => portal.mutate({ flow }),
    isOpening: portal.isPending,
  }
}

function pageScrollPercent(): number {
  const page = document.documentElement
  return scrollPercent(window.scrollY, window.innerHeight, page.scrollHeight)
}

function noteScroll(visit: { maxScrollPercent: number }): void {
  const percent = pageScrollPercent()
  if (percent > visit.maxScrollPercent) visit.maxScrollPercent = percent
}

/**
 * One `pro_page_left` per visit to the ultrafast page: how long it stayed open,
 * how far down it was read, and what was tried. `loaded` says the page shows
 * its content rather than a placeholder. Returns the call that notes an action
 * as it happens.
 */
export function useProVisit(loaded: boolean): (action: ProVisitAction) => void {
  const visit = useRef(newProVisit(Date.now()))
  const leaving = useRef<ReturnType<typeof setTimeout> | null>(null)

  // Window scroll and the tab closing are outside React; the visit is
  // reported when the page unmounts or the tab goes away, whichever is first.
  useEffect(() => {
    // StrictMode remounts at once in development: the same visit goes on.
    if (leaving.current) clearTimeout(leaving.current)
    else visit.current = newProVisit(Date.now())
    leaving.current = null
    let reported = false
    const measure = () => noteScroll(visit.current)
    const report = () => {
      if (reported) return
      reported = true
      track(
        AnalyticsEvent.ProPageLeft,
        proVisitProperties(visit.current, Date.now()),
      )
    }
    const closeTab = () => {
      measure()
      report()
    }
    window.addEventListener('scroll', measure, { passive: true })
    window.addEventListener('pagehide', closeTab)
    return () => {
      window.removeEventListener('scroll', measure)
      window.removeEventListener('pagehide', closeTab)
      // By now the page has left the DOM, so the depth reached so far stands.
      leaving.current = setTimeout(report, 0)
    }
  }, [])

  // The first screenful counts once the content shows: a short placeholder
  // fits the window and would read as the whole page seen.
  useEffect(() => {
    if (!loaded) return
    const firstLook = setTimeout(() => noteScroll(visit.current), FIRST_LOOK_MS)
    return () => clearTimeout(firstLook)
  }, [loaded])

  return (action) => {
    visit.current[action] = true
  }
}
