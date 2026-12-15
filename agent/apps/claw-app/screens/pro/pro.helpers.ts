/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type {
  Plan,
  PlanCheckoutStatus,
  PlanComputer,
  PlanPrice,
  PlanPricing,
} from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'
import { Gauge, type LucideIcon, UserRoundCheck, Zap } from 'lucide-react'

export interface UltrafastStep {
  icon: LucideIcon
  /** The feature's name, shown above the picture in the tour and read after "Show me". */
  name: string
  title: string
  line: string
  /** The words of `line` set in bold blue, on the feature card and in the tour. */
  highlight?: string
}

/** What ultrafast adds, one picture each, in the order the welcome shows them. */
export const ULTRAFAST_STEPS: readonly UltrafastStep[] = [
  {
    icon: Gauge,
    name: 'Fewer steps',
    title: 'Save your tokens',
    line: 'Whenever possible, a small model built into the browser takes steps for your agent. Fewer steps, fewer tokens.',
  },
  {
    icon: Zap,
    name: 'ultrafast skills',
    title: 'Skills run in seconds',
    line: 'Turn a task in History into a skill in one click. On compatible websites, it becomes an ultrafast skill that uses NO tokens and runs the full task in seconds.',
    highlight: 'ultrafast skill',
  },
  {
    icon: UserRoundCheck,
    name: 'Browser profiles',
    title: 'Multi-profile mode',
    line: 'Keep separate profiles for personal and work, each with its own logins. Tell your agent “use my personal profile” and it does.',
  },
]

/** What a plan pays for, as approved: one line on the plan picker, before buying. */
export const BACKING_LINE =
  'Thank you for supporting the future development of BrowserOS neo! 💙'

/** The same, as thanks, once someone pays or cancels. */
export const BACKING_THANKS =
  'Thanks for helping with long-term development of BrowserOS core features.'

/** Shown when the plan or its prices can't be read right now. */
export const PLAN_UNCHECKED =
  'Couldn’t check your plan. Connect to the internet and neo checks again.'

export type BillingPeriod = 'month' | 'year'

/** The plan on sale, with its one-month and one-year prices when it has them. */
export interface ProPrices {
  plan: string
  month?: PlanPrice
  year?: PlanPrice
}

export function proPrices(pricing: PlanPricing): ProPrices | null {
  const sold =
    pricing.plans.find((plan) => plan.plan === 'ultrafast') ?? pricing.plans[0]
  if (!sold) return null
  const single = (interval: BillingPeriod) =>
    sold.prices.find(
      (price) => price.interval === interval && price.intervalCount === 1,
    )
  const prices = {
    plan: sold.plan,
    month: single('month'),
    year: single('year'),
  }
  return prices.month || prices.year ? prices : null
}

/** The periods that can be bought, monthly first. */
export function billingPeriods(prices: ProPrices): BillingPeriod[] {
  const periods: BillingPeriod[] = []
  if (prices.month) periods.push('month')
  if (prices.year) periods.push('year')
  return periods
}

/** The period to show: the one picked when it is on sale, else the first that is. */
export function pickPeriod(
  prices: ProPrices,
  wanted: BillingPeriod,
): BillingPeriod {
  return prices[wanted] ? wanted : (billingPeriods(prices)[0] ?? 'month')
}

export function isBillingPeriod(value: string): value is BillingPeriod {
  return value === 'month' || value === 'year'
}

const priceFormats = new Map<string, Intl.NumberFormat>()

/** One formatter per currency and precision, since prices are formatted on every render. */
function priceFormat(currency: string, digits?: number): Intl.NumberFormat {
  const id = `${currency}:${digits ?? 'default'}`
  let format = priceFormats.get(id)
  if (!format) {
    format = new Intl.NumberFormat(undefined, {
      style: 'currency',
      currency,
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
    })
    priceFormats.set(id, format)
  }
  return format
}

/** "$20" for a whole amount, "$16.67" otherwise, from the currency's smallest unit. */
export function formatPrice(price: Pick<PlanPrice, 'amount' | 'currency'>) {
  const currency = price.currency.toUpperCase()
  const digits =
    priceFormat(currency).resolvedOptions().maximumFractionDigits ?? 2
  const value = price.amount / 10 ** digits
  return priceFormat(currency, Number.isInteger(value) ? 0 : digits).format(
    value,
  )
}

/** How many months a year saves against paying monthly, when it saves any. */
export function monthsFree(prices: ProPrices): number | null {
  if (!prices.month || !prices.year || prices.month.amount === 0) return null
  const months = Math.round(12 - prices.year.amount / prices.month.amount)
  return months > 0 ? months : null
}

export function monthsFreeLabel(months: number): string {
  return months === 1 ? '1 month free' : `${months} months free`
}

export function perPeriod(period: BillingPeriod): string {
  return period === 'year' ? 'a year' : 'a month'
}

export function isPro(plan: Plan): boolean {
  return plan.status !== 'none'
}

/** A key this computer is on, whose Pro has ended. */
export function keyHasEnded(plan: Plan): boolean {
  return plan.onKey && plan.status === 'none'
}

const DATE_FORMAT = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
// Apart from the date, because a combined format joins them with "at".
const TIME_FORMAT = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' })
const RELATIVE_FORMAT = new Intl.RelativeTimeFormat(undefined, {
  numeric: 'auto',
})

/** "Nov 27, 2026", in the reader's own locale. */
export function formatDate(epochMs: number): string {
  return DATE_FORMAT.format(epochMs)
}

/** "Oct 27, 2026, 9:41 AM": exact, so two computers with one name can be told apart. */
export function formatAdded(epochMs: number): string {
  return `${formatDate(epochMs)}, ${TIME_FORMAT.format(epochMs)}`
}

const DAY_MS = 86_400_000

function startOfDay(epochMs: number): number {
  const day = new Date(epochMs)
  day.setHours(0, 0, 0, 0)
  return day.getTime()
}

/** "Last used today", "Last used 3 days ago", counted in calendar days. */
export function lastUsedLine(lastSeenAt: number, now: number): string {
  const days = Math.max(
    0,
    Math.round((startOfDay(now) - startOfDay(lastSeenAt)) / DAY_MS),
  )
  const relative = RELATIVE_FORMAT
  const when =
    days < 7
      ? relative.format(-days, 'day')
      : days < 30
        ? relative.format(-Math.round(days / 7), 'week')
        : days < 365
          ? relative.format(-Math.round(days / 30), 'month')
          : relative.format(-Math.round(days / 365), 'year')
  return `Last used ${when}`
}

const PLATFORM_NAMES: Record<string, string> = {
  macos: 'macOS',
  windows: 'Windows',
  linux: 'Linux',
}

/** The computer's name, or its system when it has none yet. */
export function computerName(computer: PlanComputer): string {
  const label = computer.label?.trim()
  if (label) return label
  return PLATFORM_NAMES[computer.platform] ?? computer.platform
}

export const COMPUTER_NAME_MAX = 40

const KEY_LETTERS = 25

/** A pasted key has NEO and then 25 letters and numbers, in any grouping. */
export function keyLooksWhole(value: string): boolean {
  const compact = value.toUpperCase().replace(/[^0-9A-Z]/g, '')
  return compact.startsWith('NEO') && compact.length === 3 + KEY_LETTERS
}

export function normalizeKey(value: string): string {
  return value.trim().toUpperCase()
}

export function keyHint(hint: string): string {
  return `NEO-${hint}`
}

export function apiErrorCode(error: unknown): string | undefined {
  return error instanceof ApiResponseError ? error.code : undefined
}

export function apiErrorMessage(error: unknown): string | undefined {
  return error instanceof ApiResponseError ? error.apiMessage : undefined
}

function isPlanComputer(value: unknown): value is PlanComputer {
  if (typeof value !== 'object' || value === null) return false
  const { installId, activatedAt, lastSeenAt } = value as Record<
    string,
    unknown
  >
  return (
    typeof installId === 'string' &&
    typeof activatedAt === 'number' &&
    typeof lastSeenAt === 'number'
  )
}

/** The computers a `key_full` refusal lists, to pick one to make room. */
export function keyFullComputers(error: unknown): PlanComputer[] {
  if (apiErrorCode(error) !== 'key_full') return []
  const computers = (error as ApiResponseError).details?.computers
  return Array.isArray(computers) ? computers.filter(isPlanComputer) : []
}

/** How long a checkout is watched before neo stops waiting for it. */
export const CHECKOUT_GIVE_UP_MS = 30 * 60_000

export type CheckoutPhase =
  | 'idle'
  | 'waiting'
  | 'confirming'
  | 'complete'
  | 'abandoned'

export interface CheckoutProgress {
  /** A checkout was started and not yet put away. */
  started: boolean
  /** The person said they would not pay. */
  cancelled: boolean
  status?: PlanCheckoutStatus
  startedAt: number
  /** When the poll last answered, with data or an error. */
  lastCheckedAt: number
}

export function checkoutPhase(progress: CheckoutProgress): CheckoutPhase {
  if (progress.cancelled) return 'abandoned'
  if (!progress.started) return 'idle'
  const status = progress.status
  if (status?.status === 'expired') return 'abandoned'
  if (status?.status === 'complete') {
    return status.plan ? 'complete' : 'confirming'
  }
  if (progress.lastCheckedAt - progress.startedAt > CHECKOUT_GIVE_UP_MS) {
    return 'abandoned'
  }
  return 'waiting'
}

/** Time neo worked in total: "40 sec", "8 min", then "1 hr 12 min". */
export function savingsTime(durationMs: number): string {
  const seconds = Math.round(Math.max(0, durationMs) / 1_000)
  if (seconds < 60) return `${seconds} sec`
  const minutes = Math.round(seconds / 60)
  if (minutes < 60) return `${minutes} min`
  const hours = Math.floor(minutes / 60)
  const rest = minutes % 60
  return rest === 0 ? `${hours} hr` : `${hours} hr ${rest} min`
}

/** What the reader did on the ultrafast page before leaving it. */
export interface ProVisit {
  startedAt: number
  maxScrollPercent: number
  period: boolean
  tour: boolean
  question: boolean
  buy: boolean
}

export type ProVisitAction = 'period' | 'tour' | 'question' | 'buy'

export function newProVisit(now: number): ProVisit {
  return {
    startedAt: now,
    maxScrollPercent: 0,
    period: false,
    tour: false,
    question: false,
    buy: false,
  }
}

/** How far down the page the reader's view reaches, 0 to 100 in steps of 10. */
export function scrollPercent(
  scrollTop: number,
  viewportHeight: number,
  pageHeight: number,
): number {
  if (!(pageHeight > 0) || !Number.isFinite(scrollTop + viewportHeight)) {
    return 0
  }
  const seen = Math.min(
    1,
    Math.max(0, (scrollTop + viewportHeight) / pageHeight),
  )
  return Math.round(seen * 10) * 10
}

/** The `pro_page_left` properties for a visit that ends at `now`. */
export function proVisitProperties(
  visit: ProVisit,
  now: number,
): Record<string, boolean | number> {
  return {
    seconds_on_page: Math.max(0, Math.round((now - visit.startedAt) / 1000)),
    max_scroll_pct: visit.maxScrollPercent,
    toggled_period: visit.period,
    opened_tour: visit.tour,
    opened_question: visit.question,
    clicked_buy: visit.buy,
  }
}
