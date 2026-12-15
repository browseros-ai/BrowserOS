/**
 * The ultrafast page against a stubbed claw-server. The real react-query hooks
 * run; only the HTTP client, the analytics transport, the new-tab call and
 * the animated modals are replaced.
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
  ActivatePlanKeyRequest,
  CancelPlanRequest,
  Plan,
  PlanCheckoutStatus,
  PlanComputer,
  PlanKey,
  PlanKeyChange,
  PlanPortalRequest,
  PlanPricing,
  PlanSavings,
  SessionSummary,
  StartPlanCheckoutRequest,
} from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import {
  act,
  cloneElement,
  createContext,
  type InputHTMLAttributes,
  type ReactElement,
  type ReactNode,
  type Ref,
  useContext,
} from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter, Route, Routes } from 'react-router'
import type { ToastInput } from '@/components/motion/animated-toast-stack'
import * as posthog from '@/modules/analytics/posthog'
import * as api from '@/modules/api/client'
import { connectToastHost } from '@/modules/toast/toast'

const FULL_KEY = /NEO(-[0-9A-Z]{5}){5}/
const PASTED = 'NEO-7K2QM-R4X9B-T6WZP-3HDVN-8CJYF'
const PERIOD_END = new Date(2026, 10, 27, 12).getTime()
const GRACE_UNTIL = new Date(2026, 11, 4, 12).getTime()

const planOf = (overrides: Partial<Plan> = {}): Plan => ({
  available: true,
  plan: null,
  planName: null,
  features: [],
  status: 'none',
  periodEnd: null,
  endsAt: null,
  graceUntil: null,
  onKey: false,
  checkedAt: 1,
  stale: false,
  ...overrides,
})

const PRO = planOf({
  plan: 'ultrafast',
  planName: 'ultrafast',
  features: ['claw.ultrafast'],
  status: 'active',
  periodEnd: PERIOD_END,
  onKey: true,
})

const PRICING: PlanPricing = {
  plans: [
    {
      plan: 'ultrafast',
      name: 'ultrafast',
      description: null,
      features: ['claw.ultrafast'],
      prices: [
        { interval: 'month', intervalCount: 1, amount: 2000, currency: 'usd' },
        { interval: 'year', intervalCount: 1, amount: 20000, currency: 'usd' },
      ],
    },
  ],
}

const computer = (overrides: Partial<PlanComputer>): PlanComputer => ({
  installId: 'this-computer',
  label: 'Sam’s MacBook Air',
  platform: 'macos',
  lastSeenAt: Date.now(),
  activatedAt: new Date(2026, 9, 27, 9, 41).getTime(),
  thisComputer: true,
  ...overrides,
})

const THIS = computer({})
const OTHER = computer({
  installId: 'other-computer',
  label: 'DESKTOP-4FQ7K2L',
  platform: 'windows',
  thisComputer: false,
})
const KEY: PlanKey = { hint: '7K2QM', cap: 5, computers: [THIS, OTHER] }

const NO_SAVINGS: PlanSavings = {
  totals: { durationMs: 0, pagesRead: 0, tokensSaved: 0 },
  tasks: 0,
  latest: [],
}

const ranOn = (
  sessionId: string,
  name: string,
  ultrafast: SessionSummary['ultrafast'],
  pursue?: SessionSummary['pursue'],
): SessionSummary =>
  ({
    sessionId,
    name,
    slug: 'claude',
    label: 'Claude Code',
    status: 'done',
    startedAt: new Date(2026, 10, 13, 9, 5).getTime(),
    durationMs: 30_000,
    dispatchCount: 6,
    errorCount: 0,
    ultrafast,
    pursue,
  }) as SessionSummary

const emptyPeriod = {
  tokensSaved: 0,
  runs: 0,
  pagesRead: 0,
  durationMs: 0,
  siteTasks: 0,
  siteTasksFinished: 0,
  topSites: [],
  timeSavedMs: 0,
  tasksFinished: 0,
  runTimes: [],
}

const SAVINGS: PlanSavings = {
  totals: { durationMs: 468_000, pagesRead: 141, tokensSaved: 972_900 },
  tasks: 23,
  latest: [
    ranOn('pursue-1', 'Search flights to Singapore', undefined, {
      outcome: 'handed_back',
      durationMs: 5_662,
      steps: [
        { action: 'click' },
        { action: 'click' },
        { action: 'type', text: 'Singapore' },
      ],
    }),
    ranOn(
      'pursue-2',
      'Search amazon.in for Colgate',
      { durationMs: 7_317, pagesRead: 5, tokensSaved: 18_204 },
      { outcome: 'completed', durationMs: 7_317, steps: [] },
    ),
    ranOn('skill-1', 'Today’s phone deals on Flipkart', {
      durationMs: 15_354,
      pagesRead: 9,
      tokensSaved: 61_942,
    }),
  ],
  meter: {
    since: 1,
    tokensSaved: 3_240_000,
    runTimes: [],
    neoStepShare: 64,
    fastestRunMs: 3_095,
    periods: {
      since: emptyPeriod,
      last30Days: emptyPeriod,
      last7Days: emptyPeriod,
    },
  },
}

function apiError(status: number, body: Record<string, unknown>) {
  return new ApiResponseError(new Response(null, { status }), body)
}

interface Server {
  plan: () => Promise<Plan>
  pricing: () => Promise<PlanPricing>
  key: () => Promise<PlanKey>
  savings: () => Promise<PlanSavings>
  startCheckout: (body: StartPlanCheckoutRequest) => Promise<unknown>
  checkout: () => Promise<PlanCheckoutStatus>
  activate: (body: ActivatePlanKeyRequest) => Promise<PlanKeyChange>
  remove: (installId: string) => Promise<PlanKeyChange>
  rename: (installId: string, name: string) => Promise<PlanKey>
  reset: () => Promise<PlanKeyChange>
  cancel: (body: CancelPlanRequest) => Promise<Plan>
  resume: () => Promise<Plan>
  portal: (body: PlanPortalRequest) => Promise<{ url: string }>
  calls: { name: string; body?: unknown }[]
}

const server = {} as Server

function resetServer() {
  Object.assign(server, {
    plan: async () => planOf(),
    pricing: async () => PRICING,
    key: async () => KEY,
    savings: async () => NO_SAVINGS,
    startCheckout: async () => ({
      checkoutId: 'checkout-1',
      url: 'https://checkout.stripe.com/c/pay/cs_test_1',
    }),
    checkout: async () => ({ status: 'open', plan: null }),
    activate: async () => ({ plan: PRO, key: KEY }),
    remove: async () => ({ plan: PRO, key: { ...KEY, computers: [THIS] } }),
    rename: async (_installId: string, name: string) => ({
      ...KEY,
      computers: [THIS, { ...OTHER, label: name }],
    }),
    reset: async () => ({ plan: PRO, key: { ...KEY, hint: 'Q3VTM' } }),
    cancel: async () =>
      ({ ...PRO, status: 'ending', endsAt: PERIOD_END }) satisfies Plan,
    resume: async () => PRO,
    portal: async () => ({ url: 'https://billing.stripe.com/p/session/1' }),
    calls: [],
  } satisfies Server)
}

const record = <T,>(name: string, body: unknown, run: () => Promise<T>) => {
  server.calls.push({ name, body })
  return run()
}

mock.module('@/modules/api/client', () => ({
  ...api,
  apiClient: async () => ({
    getPlan: () => record('getPlan', undefined, server.plan),
    getPlanPricing: () => record('getPlanPricing', undefined, server.pricing),
    getPlanKey: () => record('getPlanKey', undefined, server.key),
    getPlanSavings: () => record('getPlanSavings', undefined, server.savings),
    startPlanCheckout: (body: StartPlanCheckoutRequest) =>
      record('startPlanCheckout', body, () => server.startCheckout(body)),
    getPlanCheckout: () =>
      record('getPlanCheckout', undefined, server.checkout),
    activatePlanKey: (body: ActivatePlanKeyRequest) =>
      record('activatePlanKey', body, () => server.activate(body)),
    removePlanComputer: ({ installId }: { installId: string }) =>
      record('removePlanComputer', installId, () => server.remove(installId)),
    renamePlanComputer: ({
      installId,
      name,
    }: {
      installId: string
      name: string
    }) =>
      record('renamePlanComputer', { installId, name }, () =>
        server.rename(installId, name),
      ),
    resetPlanKey: () => record('resetPlanKey', undefined, server.reset),
    cancelPlan: (body: CancelPlanRequest) =>
      record('cancelPlan', body, () => server.cancel(body)),
    resumePlan: () => record('resumePlan', undefined, server.resume),
    openPlanPortal: (body: PlanPortalRequest) =>
      record('openPlanPortal', body, () => server.portal(body)),
    refreshPlan: () => record('refreshPlan', undefined, server.plan),
  }),
}))

const captured: { event: string; properties?: Record<string, unknown> }[] = []
mock.module('@/modules/analytics/posthog', () => ({
  ...posthog,
  // PostHog is ready: a payment seen on the page is sent at once.
  isCapturing: () => true,
  capture: (event: string, properties?: Record<string, unknown>) => {
    captured.push({ event, properties })
  },
}))

// The beUI modals animate through motion and measure the DOM, which linkedom
// cannot do. Plain dialogs keep the open state, the names and the close wiring.
mock.module('@/components/motion/morphing-modal', () => ({
  MorphingModal: ({
    viewId,
    children,
  }: {
    viewId: string | null
    children: ReactNode
  }) =>
    viewId ? (
      <div role="dialog" data-view={viewId}>
        {children}
      </div>
    ) : null,
}))

// The beUI field shakes on an error through motion's DOM animation, which
// linkedom cannot run. A plain field keeps its label, value, ref and error line.
mock.module('@/components/motion/input', () => ({
  Input: ({
    error,
    classNames: _classNames,
    defaultValue,
    ref,
    ...rest
  }: InputHTMLAttributes<HTMLInputElement> & {
    error?: string
    classNames?: unknown
    defaultValue?: string
    ref?: Ref<HTMLInputElement>
  }) => (
    <div>
      <input
        ref={ref}
        defaultValue={defaultValue}
        aria-invalid={error ? true : undefined}
        {...rest}
      />
      {error ? <p role="alert">{error}</p> : null}
    </div>
  ),
}))

const ModalOpen = createContext<{
  open: boolean
  setOpen: (open: boolean) => void
}>({ open: false, setOpen: () => undefined })

mock.module('@/components/motion/center-morph-modal', () => ({
  CenterMorphModal: ({
    open,
    onOpenChange,
    children,
  }: {
    open?: boolean
    onOpenChange?: (open: boolean) => void
    children: ReactNode
  }) => (
    <ModalOpen.Provider
      value={{
        open: Boolean(open),
        setOpen: (next) => onOpenChange?.(next),
      }}
    >
      {children}
    </ModalOpen.Provider>
  ),
  CenterMorphModalContent: ({
    ariaLabel,
    children,
  }: {
    ariaLabel: string
    children: ReactNode
  }) => {
    const modal = useContext(ModalOpen)
    return modal.open ? (
      <div role="dialog" aria-label={ariaLabel}>
        {children}
      </div>
    ) : null
  },
  CenterMorphModalClose: ({
    children,
  }: {
    children: ReactElement<{ onClick?: () => void }>
  }) => {
    const modal = useContext(ModalOpen)
    return cloneElement(children, {
      onClick: () => {
        children.props.onClick?.()
        modal.setOpen(false)
      },
    })
  },
}))

const opened: string[] = []
const toasts: ToastInput[] = []

const { Pro } = await import('./Pro')

afterAll(() => mock.restore())

const globalDescriptors = new Map(
  [
    'window',
    'document',
    'navigator',
    'HTMLElement',
    'HTMLInputElement',
    'Node',
    'Event',
    'ResizeObserver',
    'getComputedStyle',
    'requestAnimationFrame',
    'cancelAnimationFrame',
    'chrome',
  ].map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)]),
)

let root: Root
let container: HTMLElement
let client: QueryClient
let disconnectToasts: () => void

beforeEach(async () => {
  resetServer()
  captured.length = 0
  opened.length = 0
  toasts.length = 0
  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  const globals = {
    window: dom.window,
    document: dom.document,
    navigator: dom.window.navigator,
    HTMLElement: dom.window.HTMLElement,
    HTMLInputElement: dom.window.HTMLInputElement,
    Node: dom.window.Node,
    Event: dom.window.Event,
    // linkedom has no layout or frames; the period tabs and the FAQ measure.
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
    requestAnimationFrame: (run: FrameRequestCallback) =>
      setTimeout(() => run(0), 0),
    cancelAnimationFrame: (id: number) => clearTimeout(id),
    chrome: {
      tabs: {
        create: async ({ url }: { url: string }) => {
          opened.push(url)
        },
      },
    },
  }
  for (const [name, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      writable: true,
      value,
    })
  }
  Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', {
    configurable: true,
    writable: true,
    value: true,
  })
  // React checks for oninput once, when react-dom loads; without it, React
  // treats key presses as possible edits and trips over linkedom's events.
  Object.defineProperty(dom.document, 'oninput', {
    configurable: true,
    writable: true,
    value: null,
  })
  container = dom.document.getElementById('root') as unknown as HTMLElement
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  disconnectToasts = connectToastHost({
    show: (input) => {
      toasts.push(input)
      return String(toasts.length)
    },
    update: () => undefined,
  })
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  // The page reports its visit a tick after unmounting; let it land in this test.
  await new Promise((resolve) => setTimeout(resolve, 0))
  disconnectToasts()
  client.clear()
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

// react-query hands results to React on 0 ms timers; let them run in act.
async function settle() {
  for (let i = 0; i < 4; i++) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

async function mount() {
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={['/pro']}>
          <Routes>
            <Route path="/pro" element={<Pro />} />
            <Route path="/" element={<p>Home page</p>} />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    )
  })
  await settle()
}

function text(): string {
  return (container.textContent ?? '').replace(/\s/g, ' ')
}

/** The name a screen reader gives the element: its label, or its text minus hidden parts. */
function nameOf(element: Element): string {
  const label = element.getAttribute('aria-label')
  if (label) return label
  const copy = element.cloneNode(true) as Element
  for (const hidden of copy.querySelectorAll('[aria-hidden="true"]')) {
    hidden.remove()
  }
  return (copy.textContent ?? '').trim()
}

function button(label: string, within: Element = container): HTMLElement {
  const buttons = [...within.querySelectorAll('button')]
  const match = buttons.find((candidate) => nameOf(candidate) === label)
  if (!match) {
    throw new Error(
      `no "${label}" button among: ${buttons.map((b) => `"${nameOf(b)}"`).join(', ')}`,
    )
  }
  return match as unknown as HTMLElement
}

function dialog(): Element {
  const found = container.querySelector('[role="dialog"]')
  if (!found) throw new Error('no dialog open')
  return found
}

function features(): Element {
  const found = container.querySelector(
    '[aria-labelledby="ultrafast-features"]',
  )
  if (!found) throw new Error('no feature section')
  return found
}

/** Each feature box's headline and the line under it. */
function featureTitles(): string[] {
  return [...features().querySelectorAll('h3')].map((title) =>
    (title.textContent ?? '').trim(),
  )
}

const FEATURE_NAMES = ['Fewer steps', 'ultrafast skills', 'Browser profiles']

const FEATURE_LINES = [
  [
    'Save your tokens',
    'Whenever possible, a small model built into the browser takes steps for your agent. Fewer steps, fewer tokens.',
  ],
  [
    'Skills run in seconds',
    'Turn a task in History into a skill in one click. On compatible websites, it becomes an ultrafast skill that uses NO tokens and runs the full task in seconds.',
  ],
  [
    'Multi-profile mode',
    'Keep separate profiles for personal and work, each with its own logins. Tell your agent “use my personal profile” and it does.',
  ],
]

async function click(label: string, within?: Element) {
  const target = button(label, within)
  await act(async () => {
    target.dispatchEvent(new window.Event('click', { bubbles: true }))
  })
  await settle()
}

function field(label: string): HTMLInputElement {
  const byLabel = [...container.querySelectorAll('label')].find(
    (candidate) => candidate.textContent?.trim() === label,
  )
  const id = byLabel?.getAttribute('for')
  const input = id
    ? container.querySelector(`#${id}`)
    : container.querySelector(`[aria-label="${label}"]`)
  if (!input) throw new Error(`no "${label}" field`)
  return input as unknown as HTMLInputElement
}

// The field is a plain uncontrolled input here, so setting its value is all typing does.
async function type(input: HTMLInputElement, value: string) {
  input.value = value
}

async function pressKey(input: HTMLElement, key: string) {
  await act(async () => {
    const event = new window.Event('keydown', { bubbles: true })
    Object.defineProperty(event, 'key', { value: key })
    input.dispatchEvent(event)
  })
  await settle()
}

function callsTo(name: string) {
  return server.calls.filter((call) => call.name === name)
}

function events(name: string) {
  return captured.filter((entry) => entry.event === name)
}

function expectNoKeyAnywhere() {
  expect(text()).not.toMatch(FULL_KEY)
  for (const input of container.querySelectorAll('input')) {
    expect((input as unknown as HTMLInputElement).value).not.toMatch(FULL_KEY)
  }
  expect(JSON.stringify(captured)).not.toMatch(FULL_KEY)
}

describe('the ultrafast page', () => {
  it('tests that Free shows the monthly price, the way in with a key, and the questions', async () => {
    await mount()

    expect(text()).toContain('The pro plan to get more out of BrowserOS neo.')
    expect(text()).not.toContain('Illustration')
    expect(text()).toContain('Save your tokens')
    expect(text()).toContain('Skills run in seconds')
    expect(text()).toContain('Multi-profile mode')
    expect(button('Show me how, Fewer steps')).toBeTruthy()
    expect(text()).toContain('$20a month')
    expect(text()).toContain('Cancel any time.')
    expect(text()).toContain('2 months free')
    expect(button('Get ultrafast')).toBeTruthy()
    expect(button('Use a licence key')).toBeTruthy()
    expect(text()).toContain('Make your agents ultrafast')
    expect(text()).toContain('Questions')
    expect(button('Who sees my card?')).toBeTruthy()
    expect(button('Does neo change sites without asking?')).toBeTruthy()
    for (const question of container.querySelectorAll(
      '[aria-labelledby="ultrafast-questions"] button[aria-expanded]',
    )) {
      expect(question.getAttribute('aria-expanded')).toBe('false')
    }
    await click('What if I cancel?')
    expect(text()).toContain(
      'Your skills keep working, with your agent at normal speed.',
    )
    expect(text()).toContain(
      'Thank you for supporting the future development of BrowserOS neo! 💙',
    )
    expect(text()).not.toContain('Thanks for helping')
    await click('What does my plan pay for?')
    expect(text()).toContain(
      'ultrafast on up to 5 computers, and long-term development of BrowserOS core features.',
    )
  })

  it('tests that Free shows the heading, the intro and three boxes, each line one Show me away', async () => {
    await mount()

    const heading = features().querySelector('h2')
    expect(heading?.textContent).toBe('What’s in ultrafast')
    expect(heading?.getAttribute('class')).not.toContain('sr-only')
    expect(heading?.nextElementSibling?.textContent).toBe(
      'ultrafast is the new pro plan on BrowserOS, with three benefits.',
    )
    expect(featureTitles()).toEqual(FEATURE_LINES.map(([title]) => title))
    expect(features().querySelectorAll('figure')).toHaveLength(3)
    for (const [, line] of FEATURE_LINES) {
      expect(features().textContent).not.toContain(line)
    }

    for (const [index, name] of FEATURE_NAMES.entries()) {
      await click(`Show me how, ${name}`)
      expect(dialog().getAttribute('aria-label')).toBe(name)
      expect(dialog().textContent).toContain(FEATURE_LINES[index]?.[1] ?? '')
      expect(dialog().textContent).not.toContain('Start using ultrafast')
      await click('Skip', dialog())
      expect(container.querySelector('[role="dialog"]')).toBeNull()
    }
    await click('Show me how, Browser profiles')
    expect(
      [...dialog().querySelectorAll('mark')].map((mark) => mark.textContent),
    ).toEqual(['personal Twitter account'])
    expect(button('Done', dialog())).toBeTruthy()
  })

  it('tests that Yearly shows the yearly price and no monthly breakdown', async () => {
    await mount()
    const yearly = [...container.querySelectorAll('[role="tab"]')].find(
      (tab) => nameOf(tab) === 'Yearly2 months free',
    ) as unknown as HTMLElement
    await act(async () => {
      yearly.dispatchEvent(new window.Event('click', { bubbles: true }))
    })
    await settle()

    expect(text()).toContain('$200a year')
    expect(text()).not.toContain('Works out to')
  })

  it('tests that a build without billing sends the reader home', async () => {
    server.plan = async () => planOf({ available: false })
    await mount()
    expect(text()).toContain('Home page')
    expect(callsTo('getPlanPricing')).toHaveLength(0)
  })

  it('tests that a plan it can’t read says so', async () => {
    server.plan = async () => {
      throw new Error('offline')
    }
    await mount()
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      'Couldn’t check your plan. Connect to the internet and neo checks again.',
    )
  })

  it('tests that ultrafast shows the plan, the key’s first group and the computers, never the key', async () => {
    server.plan = async () => PRO
    await mount()

    expect(text()).toContain('You’re on ultrafast')
    expect(text()).toContain('Renews Nov 27, 2026')
    expect(text()).toContain(
      'Thanks for helping with long-term development of BrowserOS core features.',
    )
    expect(button('Billing')).toBeTruthy()
    expect(text()).toContain('Computers2 of 5')
    expect(text()).toContain(
      'It’s in the email we sent when you paid and starts NEO-7K2QM. Keep it private.',
    )
    expect(text()).toContain('Sam’s MacBook Air')
    expect(text()).not.toContain('You’re using it now')
    expect(text()).toContain('DESKTOP-4FQ7K2L')
    expect(text()).toContain('Last used today')
    expect(text()).toContain('This computer')
    expect(button('Rename Sam’s MacBook Air')).toBeTruthy()
    expect(button('Rename DESKTOP-4FQ7K2L')).toBeTruthy()
    expect(button('Cancel ultrafast')).toBeTruthy()
    expect(text()).toContain('What’s in ultrafast')
    expect(featureTitles()).toEqual(FEATURE_LINES.map(([title]) => title))
    for (const name of FEATURE_NAMES) {
      expect(button(`Show me how, ${name}`)).toBeTruthy()
    }
    expect(text()).toContain(
      'Next on Nov 27, 2026. Stripe emails you a receipt each time.',
    )
    expect(text()).not.toContain('Get ultrafast')
    expectNoKeyAnywhere()
  })

  it('tests that Ending offers Keep ultrafast and keeps it', async () => {
    server.plan = async () => ({ ...PRO, status: 'ending', endsAt: PERIOD_END })
    await mount()
    expect(text()).toContain('Ends Nov 27, 2026.No more charges.')
    expect(text()).not.toContain('When am I charged?')

    await click('Keep ultrafast')

    expect(callsTo('resumePlan')).toHaveLength(1)
    expect(toasts.at(-1)?.title).toBe(
      'ultrafast stays on. It renews on Nov 27, 2026',
    )
    expect(text()).toContain('You’re on ultrafast')
    expect(events('pro_resumed')).toHaveLength(1)
  })

  it('tests that a failed payment opens Stripe to update the card', async () => {
    server.plan = async () => ({
      ...PRO,
      status: 'paymentFailed',
      graceUntil: GRACE_UNTIL,
    })
    await mount()
    expect(text()).toContain('Your last payment didn’t go through.')
    expect(text()).toContain('ultrafast stays on until Dec 4, 2026.')

    await click('Update card')

    expect(callsTo('openPlanPortal')[0]?.body).toEqual({ flow: 'updateCard' })
    expect(opened).toEqual(['https://billing.stripe.com/p/session/1'])
    expect(events('pro_billing_opened')).toHaveLength(1)
  })

  it('tests that paused ultrafast offers the card and the billing page', async () => {
    server.plan = async () => ({ ...PRO, status: 'unpaid', features: [] })
    await mount()
    expect(text()).toContain('ultrafast is paused.')
    expect(text()).toContain('Update your card to turn it back on.')
    // The card message comes first on a paused plan, so no thanks here.
    expect(text()).not.toContain('Thanks for helping')

    await click('Billing')
    expect(callsTo('openPlanPortal')[0]?.body).toEqual({ flow: 'billing' })
  })

  it('tests that a plan it couldn’t refresh says so under the plan', async () => {
    server.plan = async () => ({ ...PRO, stale: true })
    await mount()
    expect(text()).toContain(
      'Couldn’t check your plan. Connect to the internet and neo checks again.',
    )
  })
})

describe('what ultrafast has saved', () => {
  it('tests that ultrafast shows the tokens saved, the totals and the latest runs', async () => {
    server.plan = async () => PRO
    server.savings = async () => SAVINGS
    await mount()

    // The same figure as Home's meter: everything neo saved since ultrafast, not ultrafast alone.
    expect(text()).toContain('3.2Mtokens saved since you got ultrafast')
    expect(text()).not.toContain('973k')
    expect(button('How tokens saved is counted')).toBeTruthy()
    expect(text()).toContain('pages neo accelerated141')
    expect(text()).toContain('ultrafast runs23')
    expect(text()).toContain('neo working8 min')
    expect(text()).toContain('Latest')
    expect(text()).toContain('Search flights to Singapore')
    expect(text()).toContain('ultrafastneo did 3 steps3 steps')
    expect(text()).toContain('Search amazon.in for Colgate')
    expect(text()).toContain(
      'ultrafastneo did it in 7 sec5 pages, 18k tokens saved',
    )
    expect(text()).toContain('ultrafastneo ran it in 15 sec')
    expect(text()).toContain('9 pages, 62k tokens saved')
    const links = [...container.querySelectorAll('a')].map((link) => [
      nameOf(link),
      link.getAttribute('href'),
    ])
    expect(links).toContainEqual(['See all', '/audit'])
    expect(links.find(([name]) => name?.startsWith('Search flights'))).toEqual([
      expect.stringContaining('Search flights to Singapore'),
      '/audit/pursue-1',
    ])
    expect(text()).not.toContain('Sample numbers')
  })

  it('tests that Show me opens the pictures at the one chosen, and Skip closes them', async () => {
    server.plan = async () => PRO
    await mount()
    expect(container.querySelector('[role="dialog"]')).toBeNull()

    await click('Show me how, ultrafast skills')
    expect(dialog().getAttribute('aria-label')).toBe('ultrafast skills')
    expect(dialog().textContent).toContain('Skills run in seconds')
    expect(dialog().textContent).not.toContain('Welcome to ultrafast')

    await click('Skip', dialog())
    expect(container.querySelector('[role="dialog"]')).toBeNull()

    await click('Show me how, Browser profiles')
    expect(dialog().textContent).toContain('Multi-profile mode')
    expect(button('Start using ultrafast', dialog())).toBeTruthy()
  })

  it('tests that before the first run it starts at zero and offers Show me how', async () => {
    server.plan = async () => PRO
    await mount()

    expect(text()).toContain('0tokens saved so far')
    expect(text()).toContain('Run a task with ultrafast to start.')
    expect(text()).not.toContain('Latest')

    await click('Show me how')
    expect(dialog().getAttribute('aria-label')).toBe('Fewer steps')
  })

  it('tests that without a meter yet the page keeps its empty state', async () => {
    server.plan = async () => PRO
    server.savings = async () => ({ ...SAVINGS, meter: undefined })
    await mount()

    expect(text()).toContain('0tokens saved so far')
    expect(text()).toContain('Run a task with ultrafast to start.')
  })

  it('tests that savings it can’t load say so and Try again asks again', async () => {
    server.plan = async () => PRO
    server.savings = async () => {
      throw new Error('offline')
    }
    await mount()

    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      'Couldn’t load what ultrafast has saved.',
    )
    expect(text()).toContain('You’re on ultrafast')
    server.savings = async () => SAVINGS
    await click('Try again')
    expect(text()).toContain('3.2Mtokens saved')
    expect(callsTo('getPlanSavings')).toHaveLength(2)
  })

  it('tests that savings show a placeholder while they load', async () => {
    server.plan = async () => PRO
    server.savings = () => new Promise<PlanSavings>(() => undefined)
    await mount()

    const section = container.querySelector(
      '[aria-label="What ultrafast has saved"]',
    )
    expect(section?.getAttribute('aria-busy')).toBe('true')
    expect(text()).not.toContain('tokens saved')
  })

  it('tests that Free never asks for savings', async () => {
    await mount()
    expect(callsTo('getPlanSavings')).toHaveLength(0)
  })
})

describe('what the reader does on the page', () => {
  it('tests that Show me how and a question each send what was opened', async () => {
    await mount()
    await click('Show me how, ultrafast skills')
    await click('Skip', dialog())
    await click('What if I cancel?')

    expect(events('pro_tour_opened').map((entry) => entry.properties)).toEqual([
      { step: 1, source: 'feature_tile' },
    ])
    expect(
      events('pro_question_opened').map((entry) => entry.properties),
    ).toEqual([{ question: 'cancel' }])
  })

  it('tests that the savings Show me how opens the tour from the savings', async () => {
    server.plan = async () => PRO
    await mount()
    await click('Show me how')

    expect(events('pro_tour_opened')[0]?.properties).toEqual({
      step: 0,
      source: 'savings_hero',
    })
  })

  it('tests that leaving the page sends one visit with what was tried', async () => {
    await mount()
    await act(async () => {
      tab('Yearly2 months free').dispatchEvent(
        new window.Event('click', { bubbles: true }),
      )
    })
    await settle()
    await click('Who sees my card?')
    expect(events('pro_page_left')).toHaveLength(0)

    await act(async () => root.unmount())
    await settle()

    expect(events('pro_page_left')).toHaveLength(1)
    expect(events('pro_page_left')[0]?.properties).toMatchObject({
      max_scroll_pct: 0,
      toggled_period: true,
      opened_tour: false,
      opened_question: true,
      clicked_buy: false,
    })
    expect(typeof events('pro_page_left')[0]?.properties?.seconds_on_page).toBe(
      'number',
    )
    const { createRoot } = await import('react-dom/client')
    root = createRoot(container)
  })

  it('tests that a page still loading is not counted as read, and the first screenful counts once it shows', async () => {
    // A window as tall as the page: whatever is showing is read to the end.
    Object.defineProperty(window, 'innerHeight', {
      configurable: true,
      value: 800,
    })
    Object.defineProperty(window, 'scrollY', { configurable: true, value: 0 })
    Object.defineProperty(document.documentElement, 'scrollHeight', {
      configurable: true,
      value: 800,
    })
    let resolvePlan: (plan: Plan) => void = () => {}
    server.plan = () =>
      new Promise<Plan>((resolve) => {
        resolvePlan = resolve
      })
    await mount()
    await new Promise((resolve) => setTimeout(resolve, 2_100))
    expect(text()).not.toContain('Get ultrafast')

    await act(async () => resolvePlan(planOf()))
    await settle()
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 2_100))
    })
    await act(async () => root.unmount())
    await settle()

    expect(events('pro_page_left')[0]?.properties).toMatchObject({
      max_scroll_pct: 100,
    })
    const { createRoot } = await import('react-dom/client')
    root = createRoot(container)
  }, 10_000)

  it('tests that leaving while the page still loads reads nothing', async () => {
    Object.defineProperty(window, 'innerHeight', {
      configurable: true,
      value: 800,
    })
    Object.defineProperty(window, 'scrollY', { configurable: true, value: 0 })
    Object.defineProperty(document.documentElement, 'scrollHeight', {
      configurable: true,
      value: 800,
    })
    server.plan = () => new Promise<Plan>(() => {})
    await mount()
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 2_100))
    })
    await act(async () => root.unmount())
    await settle()

    expect(events('pro_page_left')[0]?.properties).toMatchObject({
      max_scroll_pct: 0,
    })
    const { createRoot } = await import('react-dom/client')
    root = createRoot(container)
  }, 10_000)

  it('tests that a visit that started checkout says so', async () => {
    await mount()
    await click('Get ultrafast')
    await act(async () => root.unmount())
    await settle()

    expect(events('pro_page_left')[0]?.properties).toMatchObject({
      clicked_buy: true,
    })
    const { createRoot } = await import('react-dom/client')
    root = createRoot(container)
  })
})

describe('buying ultrafast', () => {
  it('tests that Get ultrafast opens Stripe and waits, and Cancel says nothing was paid', async () => {
    await mount()
    await click('Get ultrafast')

    expect(callsTo('startPlanCheckout')[0]?.body).toEqual({
      plan: 'ultrafast',
      interval: 'month',
    })
    expect(opened).toEqual(['https://checkout.stripe.com/c/pay/cs_test_1'])
    expect(text()).toContain('Finish in the payment tab')
    expect(text()).toContain('Pay $20 with Stripe')
    expect(events('pro_checkout_started')[0]?.properties).toEqual({
      interval: 'month',
    })

    expect(text()).toContain('Nothing is charged until you subscribe.')
    expect(text()).not.toContain('Make your agents ultrafast')

    await click('Open payment page')
    expect(opened).toHaveLength(2)

    await click('Cancel')
    expect(text()).toContain('No payment was made.')
    expect(text()).toContain('Make your agents ultrafast')
    expect(events('pro_checkout_abandoned')).toHaveLength(1)
  })

  it('tests that a finished payment welcomes the reader with three pictures, then ultrafast', async () => {
    server.checkout = async () => ({ status: 'complete', plan: PRO })
    await mount()
    await click('Get ultrafast')

    expect(dialog().getAttribute('aria-label')).toBe('Welcome to ultrafast')
    expect(dialog().textContent).toContain('Save your tokens')
    expect(dialog().textContent).not.toContain('licence key')
    expect(events('pro_checkout_completed')).toHaveLength(1)
    expectNoKeyAnywhere()

    await click('Next', dialog())
    expect(dialog().textContent).toContain('Skills run in seconds')
    await click('Next', dialog())
    expect(dialog().textContent).toContain('Multi-profile mode')

    await click('Start using ultrafast', dialog())
    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(text()).toContain('You’re on ultrafast')
  })

  it('tests that Skip on the welcome closes it for good', async () => {
    server.checkout = async () => ({ status: 'complete', plan: PRO })
    await mount()
    await click('Get ultrafast')

    await click('Skip', dialog())
    expect(container.querySelector('[role="dialog"]')).toBeNull()
    await settle()
    expect(container.querySelector('[role="dialog"]')).toBeNull()
  })

  it('tests that a payment still being confirmed says so', async () => {
    server.checkout = async () => ({ status: 'complete', plan: null })
    await mount()
    await click('Get ultrafast')
    expect(text()).toContain('Payment received')
    expect(text()).toContain('ultrafast turns on here')
    expect(text()).not.toContain('Open payment page')
  })

  it('tests that paying again on a key whose ultrafast ended welcomes the reader back', async () => {
    server.plan = async () => planOf({ onKey: true })
    server.checkout = async () => ({ status: 'complete', plan: PRO })
    await mount()
    expect(text()).toContain('Renew and your key works again.')
    expect(text()).toContain('Turn ultrafast back on')
    expect(text()).not.toContain('Use a licence key')

    await click('Renew ultrafast')

    expect(callsTo('startPlanCheckout')[0]?.body).toEqual({
      plan: 'ultrafast',
      interval: 'month',
    })
    expect(dialog().getAttribute('aria-label')).toBe('Welcome to ultrafast')
  })

  it('tests that an expired checkout says no payment was made', async () => {
    server.checkout = async () => ({ status: 'expired', plan: null })
    await mount()
    await click('Get ultrafast')
    expect(text()).toContain('No payment was made.')
    expect(events('pro_checkout_abandoned')).toHaveLength(1)
  })

  it('tests that a computer already paying sees the server’s reason', async () => {
    server.startCheckout = async () => {
      throw apiError(409, {
        code: 'already_subscribed',
        message: 'This computer already pays for ultrafast.',
      })
    }
    await mount()
    await click('Get ultrafast')
    expect(toasts.at(-1)).toMatchObject({
      title: 'Couldn’t open the payment page',
      description: 'This computer already pays for ultrafast.',
      status: 'error',
    })
    expect(events('pro_checkout_refused')[0]?.properties).toEqual({
      reason: 'already_subscribed',
    })
    expect(opened).toEqual([])
  })

  it('tests that a changed price fetches the prices again', async () => {
    server.startCheckout = async () => {
      throw apiError(400, { code: 'unknown_plan', message: 'Unknown price.' })
    }
    await mount()
    expect(callsTo('getPlanPricing')).toHaveLength(1)
    await click('Get ultrafast')
    expect(toasts.at(-1)?.title).toBe(
      'That price changed. Check the new one and try again.',
    )
    expect(callsTo('getPlanPricing')).toHaveLength(2)
  })
})

const TRIAL_PRICING: PlanPricing = {
  plans: PRICING.plans.map((plan) => ({
    ...plan,
    prices: plan.prices.map((price) => ({
      ...price,
      trialDays: price.interval === 'month' ? 7 : 0,
    })),
  })),
}

function tab(name: string): HTMLElement {
  const found = [...container.querySelectorAll('[role="tab"]')].find(
    (candidate) => nameOf(candidate) === name,
  )
  if (!found) throw new Error(`no "${name}" tab`)
  return found as unknown as HTMLElement
}

describe('the free trial', () => {
  beforeEach(() => {
    server.pricing = async () => TRIAL_PRICING
  })

  it('tests that Monthly offers 7 free days with the price and the date after them', async () => {
    await mount()

    expect(tab('Monthly7 days free')).toBeTruthy()
    expect(button('Start free trial')).toBeTruthy()
    expect(text()).toMatch(
      /Free until .+, then \$20 a month\. Cancel before then and you won’t be charged\./,
    )
    expect(text()).toContain('Try ultrafast free for 7 days')
    expect(text()).not.toContain('Make your agents ultrafast')
    await click('Why do you need my card for a free trial?')
    expect(text()).toContain('3 days before the first charge.')
  })

  it('tests that Yearly is paid now and says the trial comes with Monthly', async () => {
    await mount()
    await act(async () => {
      tab('Yearly2 months free').dispatchEvent(
        new window.Event('click', { bubbles: true }),
      )
    })
    await settle()

    expect(button('Get ultrafast')).toBeTruthy()
    expect(text()).toContain('The free trial comes with Monthly.')
    expect(text()).not.toContain('Free until')
    expect(events('pro_period_selected')[0]?.properties).toEqual({
      interval: 'year',
      trial_offered: false,
    })
  })

  it('tests that a trial checkout asks for a card and says nothing is charged today', async () => {
    server.startCheckout = async () => ({
      checkoutId: 'checkout-1',
      url: 'https://checkout.stripe.com/c/pay/cs_test_1',
      trialDays: 7,
    })
    await mount()
    await click('Start free trial')

    expect(text()).toContain('Add your card with Stripe')
    expect(text()).toContain('Your free trial starts here')
    expect(text()).toContain('You won’t be charged today.')
    expect(text()).not.toContain('Pay $20 with Stripe')
    expect(events('ultrafast_trial_start_clicked')[0]?.properties).toEqual({
      source: 'plan_picker',
    })
    expect(events('pro_checkout_started')[0]?.properties).toEqual({
      interval: 'month',
      trial_days: 7,
    })
    expect(events('ultrafast_trial_unavailable_shown')).toHaveLength(0)
  })

  it('tests that a finished card trial checkout reports the trial started, and a free trial link doesn’t', async () => {
    const trialPlan: Plan = {
      ...PRO,
      trial: true,
      trialKind: 'card',
      trialEndsAt: Date.now() + 7 * 86_400_000,
    }
    server.startCheckout = async () => ({
      checkoutId: 'checkout-1',
      url: 'https://checkout.stripe.com/c/pay/cs_test_1',
      trialDays: 7,
    })
    server.checkout = async () => ({ status: 'complete', plan: trialPlan })
    await mount()
    await click('Start free trial')

    expect(events('pro_checkout_completed')[0]?.properties).toEqual({
      trial: true,
      on_pro_page: true,
    })
    expect(events('ultrafast_trial_started')[0]?.properties).toEqual({
      days_left: 7,
    })
  })

  it('tests that a finished checkout on a free trial link reports no trial', async () => {
    server.checkout = async () => ({
      status: 'complete',
      plan: { ...PRO, trial: true, trialKind: 'grant' },
    })
    await mount()
    await click('Start free trial')

    expect(events('pro_checkout_completed')[0]?.properties).toEqual({
      trial: false,
      on_pro_page: true,
    })
    expect(events('ultrafast_trial_started')).toHaveLength(0)
  })

  it('tests that a trial the gateway refuses at checkout says so and asks to pay', async () => {
    server.startCheckout = async () => ({
      checkoutId: 'checkout-1',
      url: 'https://checkout.stripe.com/c/pay/cs_test_1',
      trialDays: 0,
    })
    await mount()
    await click('Start free trial')

    expect(text()).toContain('Trial temporarily unavailable')
    expect(text()).toContain('Pay $20 with Stripe')
    expect(text()).toContain('Nothing is charged until you subscribe.')
    await click('When am I charged?')
    expect(text()).toContain('Today, then on the same date each month')
    expect(text()).not.toContain('after your 7 free days')

    await click('Cancel')
    expect(text()).toContain('Make your agents ultrafast')
    expect(text()).not.toContain('Try ultrafast free for 7 days')
    expect(button('Get ultrafast')).toBeTruthy()
    expect(events('ultrafast_trial_unavailable_shown')[0]?.properties).toEqual({
      interval: 'month',
    })
  })

  it('tests that a key whose ultrafast ended is offered Renew, not a trial', async () => {
    server.plan = async () => planOf({ onKey: true })
    await mount()

    expect(button('Renew ultrafast')).toBeTruthy()
    expect(text()).not.toContain('days free')
    expect(text()).not.toContain('Free until')
  })
})

describe('a running free trial', () => {
  const DAY = 86_400_000
  const cardTrial = (overrides: Partial<Plan> = {}): Plan => ({
    ...PRO,
    trial: true,
    trialKind: 'card',
    trialEndsAt: Date.now() + 4 * DAY + 60_000,
    ...overrides,
  })

  beforeEach(() => {
    server.pricing = async () => TRIAL_PRICING
  })

  it('tests that a card trial shows the days left, the first charge, and Cancel trial', async () => {
    const plan = cardTrial()
    server.plan = async () => plan
    server.cancel = async () => ({
      ...plan,
      status: 'ending',
      endsAt: plan.trialEndsAt ?? null,
    })
    await mount()

    expect(text()).toContain('Free trial')
    expect(text()).toMatch(/5 days left\. Then \$20 a month from .+\./)
    expect(
      container.querySelector('[role="img"][aria-label="5 of 7 days left"]'),
    ).not.toBeNull()

    await click('Cancel trial')
    expect(dialog().getAttribute('aria-label')).toBe('Cancel your free trial?')
    expect(dialog().textContent).toContain('and you won’t be charged.')
    expect(events('ultrafast_trial_cancel_opened')[0]?.properties).toEqual({
      days_left: 5,
    })
    await click('Keep ultrafast', dialog())
    expect(events('ultrafast_trial_kept')[0]?.properties).toEqual({
      source: 'cancel_dialog',
    })
    expect(callsTo('cancelPlan')).toHaveLength(0)

    await click('Cancel trial')
    await click('Cancel trial', dialog())
    expect(callsTo('cancelPlan')).toHaveLength(1)
    expect(events('ultrafast_trial_cancel_confirmed')[0]?.properties).toEqual({
      gave_feedback: false,
    })
    expect(text()).toMatch(/Trial ends .+\./)
    expect(text()).toContain('You won’t be charged.')
    expect(button('Keep ultrafast')).toBeTruthy()
  })

  it('tests that a trial from a free trial link reads as a paid plan', async () => {
    server.plan = async () => cardTrial({ trialKind: 'grant' })
    await mount()

    expect(text()).toContain('You’re on ultrafast')
    expect(text()).not.toContain('Free trial')
    expect(text()).not.toContain('days left')
    await click('Cancel ultrafast')
    expect(dialog().getAttribute('aria-label')).toBe('Cancel ultrafast?')
    expect(
      captured.filter((entry) => entry.event.startsWith('ultrafast_trial_')),
    ).toEqual([])
  })
})

describe('Use a licence key', () => {
  async function openDialog() {
    await mount()
    await click('Use a licence key')
    expect(events('pro_key_dialog_opened')).toHaveLength(1)
    return field('Licence key')
  }

  async function turnOn(value: string) {
    await type(field('Licence key'), value)
    await click('Turn on ultrafast', dialog())
  }

  it('tests that the key stays reachable while the price is still loading', async () => {
    server.pricing = () => new Promise<PlanPricing>(() => undefined)
    await openDialog()
    expect(dialog()).toBeTruthy()
  })

  it('tests that the key stays reachable when the price can’t be fetched', async () => {
    server.pricing = async () => {
      throw apiError(503, { code: 'billing_unavailable', message: 'Down.' })
    }
    await mount()
    expect(container.querySelector('[role="alert"]')).toBeTruthy()
    await click('Use a licence key')
    expect(dialog()).toBeTruthy()
  })

  it('tests that the key stays reachable when no price is on offer', async () => {
    server.pricing = async () => ({ plans: [] })
    await mount()
    expect(text()).not.toContain('Get ultrafast')
    await click('Use a licence key')
    expect(dialog()).toBeTruthy()
  })

  it('tests that part of a key is caught here, without asking the server', async () => {
    await openDialog()
    expect(text()).toContain('It’s in the email we sent when you paid.')
    await turnOn('NEO-7K2QM')
    expect(text()).toContain('Paste the whole key. It starts with NEO-.')
    expect(callsTo('activatePlanKey')).toHaveLength(0)
  })

  it('tests that a wrong key says so and empties the field', async () => {
    server.activate = async () => {
      throw apiError(400, { code: 'key_invalid', message: 'No such key.' })
    }
    await openDialog()
    await turnOn(PASTED)

    expect(callsTo('activatePlanKey')[0]?.body).toEqual({ key: PASTED })
    expect(text()).toContain(
      'That key didn’t work. Copy it again from your other computer and paste it here.',
    )
    expect(field('Licence key').value).toBe('')
    expect(events('pro_key_activation_failed')[0]?.properties).toEqual({
      reason: 'key_invalid',
    })
    expectNoKeyAnywhere()
  })

  it('tests that too many tries asks the reader to wait', async () => {
    server.activate = async () => {
      throw apiError(429, {
        code: 'too_many_tries',
        message: 'Slow down.',
        retryAfterSeconds: 600,
      })
    }
    await openDialog()
    await turnOn(PASTED)
    expect(text()).toContain(
      'Too many tries from this computer. Wait a few minutes, then try again.',
    )
  })

  it('tests that a computer already paying sees the server’s reason', async () => {
    server.activate = async () => {
      throw apiError(409, {
        code: 'already_subscribed',
        message: 'This computer already pays for ultrafast. Contact support.',
      })
    }
    await openDialog()
    await turnOn(PASTED)
    expect(text()).toContain(
      'This computer already pays for ultrafast. Contact support.',
    )
  })

  it('tests that the help for a lost key points to the email', async () => {
    await openDialog()
    await click('Can’t find your key?')
    expect(text()).toContain('Search your email for “ultrafast licence key”.')
  })

  it('tests that a full key lists its computers and Remove makes room', async () => {
    const five = Array.from({ length: 5 }, (_, index) =>
      computer({
        installId: `computer-${index}`,
        label: `Computer ${index}`,
        thisComputer: false,
      }),
    )
    server.activate = async (body) => {
      if (!body.replace) {
        throw apiError(409, {
          code: 'key_full',
          message: 'This key is on 5 computers.',
          computers: five,
        })
      }
      return { plan: PRO, key: { ...KEY, computers: [THIS, ...five.slice(1)] } }
    }
    await openDialog()
    await turnOn(PASTED)

    expect(text()).toContain('This key is on 5 computers')
    expect(text()).toContain(
      'Remove one to make room for this computer. The one you remove switches to Free the next time it checks in.',
    )
    expect(text()).toContain('Computer 4')

    const rows = dialog().querySelectorAll('li')
    await click('Remove', rows[0] as unknown as Element)

    expect(callsTo('activatePlanKey')[1]?.body).toEqual({
      key: PASTED,
      replace: 'computer-0',
    })
    expect(text()).toContain('ultrafast is on for this computer')
    expect(text()).toContain(
      'It renews on Nov 27, 2026. Your key is now on 5 of 5 computers.',
    )
    expectNoKeyAnywhere()
  })

  it('tests that a trial key reports its plan status and that it is a trial', async () => {
    server.activate = async () => ({ plan: { ...PRO, trial: true }, key: KEY })
    await openDialog()
    await turnOn(PASTED)

    expect(text()).toContain('ultrafast is on for this computer')
    expect(events('pro_key_activated')[0]?.properties).toEqual({
      plan: 'ultrafast',
      plan_ended: false,
      status: 'active',
      trial: true,
    })
    expectNoKeyAnywhere()
  })

  it('tests that a key whose ultrafast ended offers Get ultrafast again on that key', async () => {
    server.activate = async () => ({ plan: planOf({ onKey: true }), key: KEY })
    await openDialog()
    await turnOn(PASTED)

    expect(text()).toContain('This key’s ultrafast plan has ended')
    expect(events('pro_key_activated')[0]?.properties).toEqual({
      plan: 'free',
      plan_ended: true,
      status: 'none',
    })
    await click('Get ultrafast again')

    expect(callsTo('startPlanCheckout')).toHaveLength(1)
    expect(text()).toContain('Finish in the payment tab')
  })

  it('tests that a working key turns on ultrafast here', async () => {
    await openDialog()
    await turnOn(PASTED)

    expect(text()).toContain('ultrafast is on for this computer')
    expect(text()).toContain('Your key is now on 2 of 5 computers.')
    await click('Done')
    expect(text()).toContain('You’re on ultrafast')
    expect(text()).toContain('and starts NEO-7K2QM.')
    expectNoKeyAnywhere()
  })
})

describe('the computers on the key', () => {
  async function mountPro() {
    server.plan = async () => PRO
    await mount()
  }

  it('tests that Rename saves the new name', async () => {
    await mountPro()
    await click('Rename DESKTOP-4FQ7K2L')
    const name = field('Name for this computer')
    expect(name.value).toBe('DESKTOP-4FQ7K2L')

    await type(name, '  Studio PC ')
    await click('Save')

    expect(callsTo('renamePlanComputer')[0]?.body).toEqual({
      installId: 'other-computer',
      name: 'Studio PC',
    })
    expect(toasts.at(-1)?.title).toBe('Renamed to Studio PC')
    expect(button('Rename Studio PC')).toBeTruthy()
    expect(events('pro_computer_renamed')[0]?.properties).toBeUndefined()
  })

  it('tests that Escape and Cancel leave the name as it was', async () => {
    await mountPro()
    await click('Rename DESKTOP-4FQ7K2L')
    await type(field('Name for this computer'), 'Something else')
    await pressKey(field('Name for this computer'), 'Escape')
    expect(button('Rename DESKTOP-4FQ7K2L')).toBeTruthy()

    await click('Rename DESKTOP-4FQ7K2L')
    await click('Cancel')
    expect(button('Rename DESKTOP-4FQ7K2L')).toBeTruthy()
    expect(callsTo('renamePlanComputer')).toHaveLength(0)
  })

  it('tests that an empty name asks for one', async () => {
    await mountPro()
    await click('Rename DESKTOP-4FQ7K2L')
    await type(field('Name for this computer'), '   ')
    await click('Save')
    expect(text()).toContain('Give this computer a name.')
    expect(callsTo('renamePlanComputer')).toHaveLength(0)
  })

  it('tests that a failed rename keeps the typed name', async () => {
    server.rename = async () => {
      throw apiError(503, {
        code: 'billing_unreachable',
        message: 'neo couldn’t reach the billing service.',
      })
    }
    await mountPro()
    await click('Rename DESKTOP-4FQ7K2L')
    await type(field('Name for this computer'), 'Studio PC')
    await click('Save')

    expect(toasts.at(-1)).toMatchObject({
      title: 'Couldn’t rename this computer',
      description: 'neo couldn’t reach the billing service.',
    })
    expect(field('Name for this computer').value).toBe('Studio PC')
  })

  it('tests that Remove asks first, then takes the computer off', async () => {
    await mountPro()
    await click('Remove')

    expect(dialog().textContent).toContain('Remove DESKTOP-4FQ7K2L?')
    await click('Remove', dialog())

    expect(callsTo('removePlanComputer')[0]?.body).toBe('other-computer')
    expect(toasts.at(-1)?.title).toBe('Removed DESKTOP-4FQ7K2L')
    expect(text()).not.toContain('DESKTOP-4FQ7K2L')
    expect(text()).toContain('Computers1 of 5')
  })

  it('tests that Reset says the new key was emailed, and never shows it', async () => {
    await mountPro()
    await click('Reset key')
    expect(dialog().textContent).toContain('We’ll email you the new key.')

    await click('Reset key', dialog())

    expect(callsTo('resetPlanKey')).toHaveLength(1)
    expect(dialog().getAttribute('aria-label')).toBe(
      'We’ve emailed your new key',
    )
    expect(dialog().textContent).toContain(
      'Your old key no longer works. Paste the new one on your other computers to turn ultrafast back on there.',
    )
    expect(text()).toContain('and starts NEO-Q3VTM.')
    expectNoKeyAnywhere()
  })
})

describe('cancelling ultrafast', () => {
  const FEEDBACK = 'Too pricey for me right now'

  async function openCancel() {
    server.plan = async () => PRO
    await mount()
    await click('Cancel ultrafast')
    expect(dialog().textContent).toContain(
      'You keep ultrafast until Nov 27, 2026. After that, neo goes back to Free and you aren’t charged again.',
    )
    expect(dialog().textContent).toContain(
      'Thanks for helping with long-term development of BrowserOS core features.',
    )
  }

  function feedbackBox(): HTMLTextAreaElement {
    return container.querySelector('textarea') as unknown as HTMLTextAreaElement
  }

  it('tests that cancelling with feedback sends it and thanks the reader', async () => {
    await openCancel()
    feedbackBox().value = FEEDBACK
    await click('Cancel ultrafast', dialog())

    expect(callsTo('cancelPlan')[0]?.body).toEqual({ feedback: FEEDBACK })
    expect(toasts.at(-1)?.title).toBe(
      'Thanks for telling us. ultrafast ends on Nov 27, 2026',
    )
    expect(text()).toContain('Ends Nov 27, 2026.')
    expect(events('pro_cancel_confirmed')[0]?.properties).toEqual({
      gave_feedback: true,
    })
    expect(JSON.stringify(captured)).not.toContain(FEEDBACK)
  })

  it('tests that cancelling without feedback sends none', async () => {
    await openCancel()
    await click('Cancel ultrafast', dialog())
    expect(callsTo('cancelPlan')[0]?.body).toEqual({})
    expect(toasts.at(-1)?.title).toBe('ultrafast will end on Nov 27, 2026')
  })

  it('tests that a failed cancel keeps the feedback and changes nothing', async () => {
    server.cancel = async () => {
      throw new Error('offline')
    }
    await openCancel()
    feedbackBox().value = FEEDBACK
    await click('Cancel ultrafast', dialog())

    expect(toasts.at(-1)).toMatchObject({
      title: 'Couldn’t cancel ultrafast. Nothing changed.',
      status: 'error',
    })
    expect(feedbackBox().value).toBe(FEEDBACK)
    expect(text()).toContain('You’re on ultrafast')
  })

  it('tests that Keep ultrafast closes the dialog without cancelling', async () => {
    await openCancel()
    await click('Keep ultrafast', dialog())
    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(callsTo('cancelPlan')).toHaveLength(0)
  })
})
