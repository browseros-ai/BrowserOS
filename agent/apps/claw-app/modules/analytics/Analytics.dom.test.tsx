/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  mock,
} from 'bun:test'
import type {
  Plan,
  PlanCheckoutStatus,
  TelemetryState,
} from '@browseros/claw-api'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter } from 'react-router'

const api = await import('@/modules/api/client')
const posthog = await import('./posthog')

const captured: { event: string; properties: Record<string, unknown> }[] = []
let capturing = true
mock.module('./posthog', () => ({
  ...posthog,
  applyTelemetry: () => {},
  isCapturing: () => capturing,
  // The real sanitizer adds the plan the way a sent event carries it.
  capture: (event: string, properties?: Record<string, unknown>) => {
    if (!capturing) return
    captured.push({
      event,
      properties: posthog.sanitizeProperties(properties ?? {}),
    })
  },
}))

let resolvePlan: (plan: Plan) => void = () => {}

mock.module('@/modules/api/client', () => ({
  ...api,
  apiClient: async () => ({
    getTelemetry: async (): Promise<TelemetryState> => ({
      distinctId: 'install-1',
      enabled: true,
      consent: true,
    }),
    getPlan: () =>
      new Promise<Plan>((resolve) => {
        resolvePlan = resolve
      }),
    getPlanCheckout: async (): Promise<PlanCheckoutStatus> => {
      checkoutAsks += 1
      return checkoutStatus
    },
  }),
}))

let checkoutStatus: PlanCheckoutStatus = { status: 'open', plan: null }
let checkoutAsks = 0

const { Analytics } = await import('./Analytics')
const { pendingCheckout, rememberCheckout, reportCheckoutPaid } = await import(
  './checkout-outcome'
)
const { usePlan } = await import('@/modules/api/plan.hooks')

afterAll(() => mock.restore())

const ULTRAFAST: Plan = {
  available: true,
  plan: 'ultrafast',
  planName: 'ultrafast',
  features: ['claw.ultrafast'],
  status: 'active',
  periodEnd: null,
  endsAt: null,
  graceUntil: null,
  onKey: true,
  checkedAt: null,
  stale: false,
}

const globalNames = ['window', 'document', 'navigator', 'HTMLElement'] as const
const globalDescriptors = new Map(
  globalNames.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

let root: Root

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

async function settle() {
  for (let tick = 0; tick < 5; tick += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

beforeEach(async () => {
  captured.length = 0
  capturing = true
  checkoutAsks = 0
  posthog.setPlanContext(null)
  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  define('window', dom.window)
  define('document', dom.document)
  define('navigator', { userAgent: 'test' })
  define('HTMLElement', dom.window.HTMLElement)
  define('IS_REACT_ACT_ENVIRONMENT', true)
  const { createRoot } = await import('react-dom/client')
  root = createRoot(
    dom.document.getElementById('root') as unknown as HTMLElement,
  )
})

afterEach(async () => {
  await act(async () => root.unmount())
  posthog.setPlanContext(null)
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

describe('the first events of an app load', () => {
  it('tests that a cold open sends app_opened and the first view once the plan is known, with that plan', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    await act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={['/pro']}>
            <Analytics />
          </MemoryRouter>
        </QueryClientProvider>,
      )
    })
    await settle()
    expect(captured).toEqual([])

    await act(async () => resolvePlan(ULTRAFAST))
    await settle()

    expect(captured).toEqual([
      { event: 'app_opened', properties: { plan: 'ultrafast' } },
      { event: 'pro_page_viewed', properties: { plan: 'ultrafast' } },
    ])
  })
})

describe('a checkout paid away from the ultrafast page', () => {
  it('tests that it is reported once from wherever the reader is', async () => {
    checkoutStatus = { status: 'complete', plan: ULTRAFAST }
    rememberCheckout('checkout-1')
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    await act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={['/skills']}>
            <Analytics />
          </MemoryRouter>
        </QueryClientProvider>,
      )
    })
    await settle()
    await act(async () => resolvePlan(ULTRAFAST))
    await settle()

    const completed = captured.filter(
      (entry) => entry.event === 'pro_checkout_completed',
    )
    expect(completed).toHaveLength(1)
    expect(completed[0]?.properties).toMatchObject({
      trial: false,
      on_pro_page: false,
    })
    expect(pendingCheckout()).toBeNull()
  })

  it('tests that an expired checkout is dropped without a report', async () => {
    checkoutStatus = { status: 'expired', plan: null }
    rememberCheckout('checkout-2')
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    await act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={['/']}>
            <Analytics />
          </MemoryRouter>
        </QueryClientProvider>,
      )
    })
    await settle()

    expect(
      captured.filter((entry) => entry.event === 'pro_checkout_completed'),
    ).toHaveLength(0)
    expect(pendingCheckout()).toBeNull()
  })

  it('tests that after a reload a payment already seen is sent without asking again or touching the plan', async () => {
    // Paid on the ultrafast page before PostHog could send, then reloaded.
    capturing = false
    rememberCheckout('checkout-3')
    await reportCheckoutPaid('checkout-3', ULTRAFAST, true)
    capturing = true
    // The checkout's old answer no longer matches this computer's plan.
    checkoutStatus = { status: 'complete', plan: ULTRAFAST }
    const now: Plan = { ...ULTRAFAST, status: 'ending', endsAt: 1 }
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    await act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={['/skills']}>
            <Analytics />
          </MemoryRouter>
        </QueryClientProvider>,
      )
    })
    await settle()
    await act(async () => resolvePlan(now))
    await settle()

    expect(checkoutAsks).toBe(0)
    const cached: unknown = client.getQueryData(usePlan.getKey())
    expect(cached).toEqual(now)
    const completed = captured.filter(
      (entry) => entry.event === 'pro_checkout_completed',
    )
    expect(completed).toHaveLength(1)
    expect(completed[0]?.properties).toMatchObject({ on_pro_page: true })
    expect(pendingCheckout()).toBeNull()
  })
})
