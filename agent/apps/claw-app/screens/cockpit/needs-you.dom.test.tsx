import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  mock,
} from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import type { ConnectorsOverview, SessionSummary } from '@browseros/claw-api'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter } from 'react-router'

const FIXTURES = join(
  import.meta.dir,
  '../../../../contracts/claw-api/fixtures',
)

function fixture(name: string): ConnectorsOverview {
  return JSON.parse(readFileSync(join(FIXTURES, `${name}.json`), 'utf8'))
}

/** One live task whose agent waits for a sign-in code, asked before the connect ask. */
const waitingForHelp = {
  sessionId: 'session-1',
  slug: 'codex',
  label: 'Codex',
  name: 'Find a flight',
  startedAt: 1_000,
  durationMs: 60_000,
  dispatchCount: 1,
  toolSequence: ['run'],
  status: 'live',
  errorCount: 0,
  live: {
    state: 'active',
    browserTabs: [],
    helpRequest: {
      requestId: 'help-1',
      reason: 'Enter the code',
      browserTabId: 7,
      url: 'https://www.netflix.com/login',
      requestedAt: Date.parse('2026-12-26T08:00:00Z'),
      kind: 'login',
    },
  },
} as SessionSummary

const api = await import('@/modules/api/client')

let overview: ConnectorsOverview
let sessions: SessionSummary[]
let declined: string[]
let stopped: string[]
let decline: () => Promise<ConnectorsOverview>

const never = () => new Promise<never>(() => {})
const server = {
  getConnectors: async () => overview,
  listSessions: async () => ({ items: sessions }),
  cancelConnectorRequest: async ({ id }: { id: string }) => {
    declined.push(id)
    return decline()
  },
  cancelSession: async ({ sessionId }: { sessionId: string }) => {
    stopped.push(sessionId)
    return { cancelled: true }
  },
}

mock.module('@/modules/api/client', () => ({
  ...api,
  // Whatever else Home reads stays loading; this is about what waits on a person.
  apiClient: async () =>
    new Proxy(server, {
      get: (target, name) =>
        name === 'then' ? undefined : (Reflect.get(target, name) ?? never),
    }),
}))

const { AnimatedSidebarProvider } = await import(
  '@/components/motion/animated-sidebar'
)
const { AppSidebar } = await import('@/components/layout/AppSidebar')
const { Cockpit } = await import('./Cockpit')

afterAll(() => mock.restore())

const globalNames = [
  'window',
  'document',
  'navigator',
  'HTMLElement',
  'Node',
  'Event',
  'requestAnimationFrame',
  'cancelAnimationFrame',
  'getComputedStyle',
] as const
const globalDescriptors = new Map(
  globalNames.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

let root: Root
let container: HTMLElement
let client: QueryClient

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

beforeEach(async () => {
  overview = fixture('connectors-request-asked')
  sessions = []
  declined = []
  stopped = []
  decline = async () => {
    overview = fixture('connectors-ended-cancelled')
    return overview
  }
  const dom = parseHTML(
    '<!doctype html><html><head><title></title></head><body><div id="root"></div></body></html>',
  )
  // A wide window, where the sidebar is on screen rather than in a sheet.
  Object.assign(dom.window, {
    location: new URL('http://127.0.0.1/newtab.html'),
    matchMedia: () => ({
      matches: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  })
  define('window', dom.window)
  define('document', dom.document)
  define('navigator', { userAgent: 'test' })
  define('HTMLElement', dom.window.HTMLElement)
  define('Node', dom.window.Node)
  define('Event', dom.window.Event)
  define('requestAnimationFrame', (run: FrameRequestCallback) =>
    setTimeout(() => run(0), 0),
  )
  define('cancelAnimationFrame', (id: number) => clearTimeout(id))
  define('getComputedStyle', () => ({ getPropertyValue: () => '' }))
  define('IS_REACT_ACT_ENVIRONMENT', true)
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  client.clear()
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

async function settle() {
  for (let tick = 0; tick < 8; tick += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

/** Home as the person has it: the sidebar's count and tab title beside the cards. */
async function mountHome() {
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter>
          <AnimatedSidebarProvider>
            <AppSidebar />
            <Cockpit />
          </AnimatedSidebarProvider>
        </MemoryRouter>
      </QueryClientProvider>,
    )
  })
  await settle()
}

const clean = (node: Element | null | undefined) =>
  (node?.textContent ?? '').replace(/\s+/g, ' ').trim()

/** The title of each amber card, in the order shown. */
const cards = () =>
  [...container.querySelectorAll('[data-needs-you-banner] [role="alert"]')].map(
    (card) => clean(card.querySelector('h1,h2,h3,h4,h5,[data-slot]') ?? card),
  )

const count = () =>
  container
    .querySelector('nav[aria-label="Main"] [aria-label$="you"]')
    ?.getAttribute('aria-label') ?? null

async function press(selector: string) {
  const target = container.querySelector(selector)
  if (!target) throw new Error(`nothing matches ${selector}`)
  await act(async () => {
    target.dispatchEvent(new Event('click', { bubbles: true }))
  })
  await settle()
}

describe('what needs the person, on every page', () => {
  it('counts an agent’s ask together with help, alike in the badge, the title and Home', async () => {
    sessions = [waitingForHelp]
    await mountHome()

    expect(count()).toBe('2 agents need you')
    expect(document.title).toBe('(2) Needs you · BrowserOS neo')
    const shown = cards()
    expect(shown).toHaveLength(2)
    // Oldest first, whatever kind it is.
    expect(shown[0]).toContain('Codex needs you to sign in to netflix.com')
    expect(shown[1]).toContain('Claude Code needs Google Calendar')
    expect(clean(container)).toContain('2 tasks need your help.')
  })

  it('shows the ask when its agent has gone quiet and no session is live', async () => {
    await mountHome()
    expect(count()).toBe('1 agent needs you')
    expect(document.title).toBe('(1) Needs you · BrowserOS neo')
    const banner = clean(container.querySelector('[data-needs-you-banner]'))
    expect(banner).toContain('Claude Code needs Google Calendar')
    expect(banner).toContain('“Block the showtime on your work calendar”')
    expect(banner).toContain('Connect it there as “work”.')
    expect(clean(container)).toContain(
      'Claude Code needs your help with one task.',
    )
  })

  it.each([
    ['a request the person started', 'connectors-request-paused-no-window'],
    ['no open request', 'connectors-accounts'],
    ['an ask that has ended', 'connectors-ended-cancelled'],
  ])('stays quiet for %s', async (_name, state) => {
    overview = fixture(state)
    await mountHome()
    expect(count()).toBeNull()
    expect(document.title).toBe('BrowserOS neo')
    expect(container.querySelector('[data-needs-you-banner]')).toBeNull()
  })

  it('stays quiet while the person is signing in', async () => {
    if (!overview.request) throw new Error('the fixture has no request')
    overview = {
      ...overview,
      request: { ...overview.request, status: 'authorizing' },
    }
    await mountHome()
    expect(count()).toBeNull()
    expect(container.querySelector('[data-needs-you-banner]')).toBeNull()
  })

  it('adds no mark to Connectors in the sidebar', async () => {
    await mountHome()
    const link = [...container.querySelectorAll('nav a')].find((item) =>
      item.getAttribute('href')?.endsWith('/connectors'),
    )
    expect(clean(link)).toBe('Connectors')
  })
})

describe('answering an ask from Home', () => {
  it('leads to the Connectors page on that request', async () => {
    await mountHome()
    expect(
      container.querySelector('[data-open-connectors]')?.getAttribute('href'),
    ).toBe('/connectors?request=req_asked_1')
    expect(declined).toEqual([])
  })

  it('declines that request on Not now without stopping the task', async () => {
    sessions = [waitingForHelp]
    await mountHome()
    await press('[data-decline-connect]')

    expect(declined).toEqual(['req_asked_1'])
    expect(stopped).toEqual([])
    expect(count()).toBe('1 agent needs you')
    expect(document.title).toBe('(1) Needs you · BrowserOS neo')
    expect(cards()).toHaveLength(1)
  })

  it('drops the card when the ask had already ended', async () => {
    await mountHome()
    decline = async () => {
      overview = fixture('connectors-accounts')
      throw new Error('404')
    }
    await press('[data-decline-connect]')
    expect(container.querySelector('[data-needs-you-banner]')).toBeNull()
  })
})
