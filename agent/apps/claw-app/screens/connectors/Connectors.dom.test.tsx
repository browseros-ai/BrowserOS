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
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import type { ConnectorsCatalog, ConnectorsOverview } from '@browseros/claw-api'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter } from 'react-router'

const FIXTURES = join(
  import.meta.dir,
  '../../../../contracts/claw-api/fixtures',
)

function fixture<T = ConnectorsOverview>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, `${name}.json`), 'utf8')) as T
}

const api = await import('@/modules/api/client')
const posthog = await import('@/modules/analytics/posthog')

let overview: () => Promise<ConnectorsOverview>
/** The full list of apps. It can't be read unless a test says otherwise. */
let catalog: () => Promise<ConnectorsCatalog>
let queries: (string | undefined)[]
let refreshes: (string | undefined)[]
let catalogReads: (string | undefined)[]
let captured: unknown[]

mock.module('@/modules/api/client', () => ({
  ...api,
  apiClient: async () => ({
    getConnectors: async ({
      query,
      refresh,
    }: {
      query?: string
      refresh?: string
    } = {}) => {
      queries.push(query)
      refreshes.push(refresh)
      const current = await overview()
      if (!query) return current
      return {
        ...current,
        connectors: current.connectors.filter((connector) =>
          connector.name.toLowerCase().includes(query.toLowerCase()),
        ),
      }
    },
    getConnectorsCatalog: ({ refresh }: { refresh?: string } = {}) => {
      catalogReads.push(refresh)
      return catalog()
    },
  }),
}))
mock.module('@/modules/analytics/posthog', () => ({
  ...posthog,
  isCapturing: () => true,
  capture: (...event: unknown[]) => captured.push(event),
}))

const { followPlan } = await import('@/modules/api/connectors.hooks')
const { Connectors } = await import('./Connectors')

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
  'ResizeObserver',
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
let restoreFocus: () => void

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

/** Has `focus()` move `document.activeElement`, which linkedom leaves out. */
function trackFocus(document: Document, proto: HTMLElement): () => void {
  let active: Element | null = null
  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    // What leaves the page can't keep focus; a browser gives it to the body.
    get: () => (active?.isConnected ? active : document.body),
  })
  const focus = Object.getOwnPropertyDescriptor(proto, 'focus')
  Object.defineProperty(proto, 'focus', {
    configurable: true,
    value(this: Element) {
      if (!this.closest('[inert]')) active = this
    },
  })
  return () => {
    if (focus) Object.defineProperty(proto, 'focus', focus)
    else Reflect.deleteProperty(proto, 'focus')
  }
}

beforeEach(async () => {
  overview = async () => fixture('connectors-accounts')
  catalog = async () => {
    throw new TypeError('Failed to fetch')
  }
  queries = []
  refreshes = []
  catalogReads = []
  captured = []
  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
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
  define(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    },
  )
  restoreFocus = trackFocus(
    dom.document as unknown as Document,
    dom.window.HTMLElement.prototype as unknown as HTMLElement,
  )
  define('IS_REACT_ACT_ENVIRONMENT', true)
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  client.clear()
  restoreFocus()
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

async function settle(ms = 0) {
  if (ms) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, ms))
    })
  }
  for (let tick = 0; tick < 5; tick += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

async function mount(name?: string) {
  if (name) overview = async () => fixture(name)
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  followPlan(client)
  await open()
}

/** Goes to the page with what is already cached, as someone coming back does. */
async function open() {
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={['/connectors']}>
          <Connectors />
        </MemoryRouter>
      </QueryClientProvider>,
    )
  })
  await settle()
}

function clean(node: Element | null | undefined): string {
  return (node?.textContent ?? '').replace(/\s+/g, ' ').trim()
}

const text = () => clean(container)

function section(title: string): Element | null {
  return container.querySelector(`section[aria-label="${title}"]`)
}

/** An account's row, found by the label scripts use for it. */
function row(label: string): Element {
  const found = [...container.querySelectorAll('li[data-status]')].find(
    (item) =>
      [...item.querySelectorAll('span')].some((span) => clean(span) === label),
  )
  if (!found) throw new Error(`no row for ${label}`)
  return found
}

/** The word next to a row's status icon, or nothing when either is missing. */
function statusWord(item: Element): string {
  return clean(item.querySelector('svg')?.parentElement)
}

/** A button by what it is called: its accessible name, else its words. */
function button(name: string): Element {
  const found = [...container.querySelectorAll('button')].find(
    (candidate) =>
      (candidate.getAttribute('aria-label') ??
        clean(candidate.querySelector('.sr-only') ?? candidate)) === name,
  )
  if (!found) throw new Error(`no button called ${name}`)
  return found
}

async function click(target: Element) {
  await act(async () => {
    target.dispatchEvent(new Event('click', { bubbles: true }))
  })
  await settle()
}

async function type(input: Element | null, value: string) {
  if (!input) throw new Error('nothing to type into')
  await act(async () => {
    ;(input as HTMLInputElement).value = value
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

// ---------------------------------------------------------------------------

interface StateCase {
  fixture: string
  shows: string[]
  hides?: string[]
}

const TRAFFIC =
  'What your agents search for, send and receive in these apps passes through BrowserOS’s service and Composio.'
const HOSTED = `Included with ultrafast. Connectors run through Composio. ${TRAFFIC}`

const STATES: StateCase[] = [
  {
    fixture: 'connectors-hosted-on',
    shows: ['work@example.test', 'More apps', HOSTED],
    hides: ['Connect your apps', 'Get ultrafast', 'aren’t available'],
  },
  {
    fixture: 'connectors-unreachable',
    shows: [
      'Couldn’t check your apps',
      'Your accounts are still saved.',
      'Try again',
      'work@example.test',
      HOSTED,
    ],
    hides: [
      'More apps',
      'Search apps',
      'Add another account',
      'Get ultrafast',
      'aren’t available',
    ],
  },
  {
    fixture: 'connectors-hosted-needs-plan',
    shows: [
      'Connect your apps',
      'Connectors come with ultrafast. There’s nothing to set up: sign in to an app and choose what your agents may do.',
      TRAFFIC,
      'Get ultrafast',
    ],
    hides: ['Included with', 'Your apps', 'More apps', 'Search apps', 'saved'],
  },
  {
    fixture: 'connectors-not-set-up',
    shows: [
      'Connectors aren’t available',
      'This version of BrowserOS neo doesn’t include them.',
    ],
    hides: [
      'ultrafast',
      'Composio',
      'Your apps',
      'More apps',
      'Search apps',
      'saved',
    ],
  },
  {
    fixture: 'connectors-ready-empty',
    shows: [
      'Your apps',
      'No apps connected yet. Pick one below.',
      'More apps',
      'Gmail',
      'Read mail, search threads, and send messages.',
      HOSTED,
    ],
  },
  {
    fixture: 'connectors-accounts',
    shows: [
      '1 connected, 1 needs sign-in',
      'Sign-in expired',
      'Reconnect',
      'Can read and change',
      'Can read only',
      'Add another account',
      'More apps',
      'Slack',
    ],
  },
  {
    fixture: 'connectors-removing',
    shows: ['1 connected, 1 being removed', 'Agents can’t use this account.'],
  },
  {
    fixture: 'connectors-limit-reached',
    shows: ['5 connected', '5 of 5 accounts. Disconnect one to add another.'],
    hides: ['Add another account'],
  },
  {
    fixture: 'connectors-plan-required',
    shows: ['Add another account', 'Get ultrafast'],
  },
]

/** Raw colours don't follow the theme, so a state built from tokens reads in both. */
const RAW_COLOR =
  /(?:bg|text|border|ring|divide|from|to)-(?:white|black|\[#|(?:gray|slate|zinc|neutral|stone|red|green|amber|yellow|blue)-\d)/

for (const theme of ['light', 'dark'] as const) {
  describe(`every state in ${theme}`, () => {
    for (const state of STATES) {
      it(`tests that ${state.fixture} says what is going on`, async () => {
        document.documentElement.classList.toggle('dark', theme === 'dark')
        await mount(state.fixture)

        for (const words of state.shows) expect(text()).toContain(words)
        for (const words of state.hides ?? []) {
          expect(text()).not.toContain(words)
        }
        const classes = [...container.querySelectorAll('[class]')].map(
          (element) => element.getAttribute('class') ?? '',
        )
        expect(classes.filter((value) => RAW_COLOR.test(value))).toEqual([])
      })
    }

    it('tests that the first read shows a loading state, not an empty page', async () => {
      document.documentElement.classList.toggle('dark', theme === 'dark')
      overview = () => new Promise(() => undefined)
      await mount()
      expect(
        container.querySelector('[aria-label="Checking your apps"]'),
      ).not.toBeNull()
      expect(text()).not.toContain('No apps connected')
    })

    it('tests that a local server that does not answer offers another try', async () => {
      document.documentElement.classList.toggle('dark', theme === 'dark')
      overview = async () => {
        throw new TypeError('Failed to fetch')
      }
      await mount()
      expect(text()).toContain('Couldn’t check your apps')
      expect(text()).toContain('Check that BrowserOS is running')
      // Nothing was read, so nothing is claimed about the accounts.
      expect(text()).not.toContain('still saved')

      overview = async () => fixture('connectors-ready-empty')
      await click(button('Try again'))
      expect(text()).not.toContain('Couldn’t check your apps')
      expect(section('More apps')).not.toBeNull()
    })
  })
}

describe('an account row', () => {
  it('tests that every status is an icon and a word', async () => {
    await mount('connectors-accounts')
    expect(statusWord(row('personal'))).toBe('Sign-in expired')
    expect(statusWord(row('work'))).toBe('Connected')
    await act(async () => root.render(null))

    await mount('connectors-removing')
    expect(statusWord(row('old-work'))).toBe('Removing')
  })

  it('tests that only the expired row turns amber and offers Reconnect', async () => {
    await mount('connectors-accounts')
    expect(row('personal').className).toContain('bg-amber-tint')
    expect(clean(row('personal'))).toContain('Reconnect')
    expect(row('work').className).not.toContain('amber')
    expect(clean(row('work'))).not.toContain('Reconnect')
  })

  it('tests that an address says whether it is confirmed, and its absence is dated', async () => {
    await mount('connectors-addresses')
    expect(clean(row('work'))).toContain('work@example.test')
    expect(clean(row('work'))).not.toContain('unconfirmed')
    expect(clean(row('personal'))).toContain('personal@example.test')
    expect(clean(row('personal'))).toContain('unconfirmed')
    expect(clean(row('archive'))).toMatch(
      /archive\s?Address unavailable, connected \S+ ?\S+/,
    )
  })

  it('tests that two labels on one address each name the other', async () => {
    await mount('connectors-duplicate-address')
    expect(clean(row('work'))).toContain('Same account as personal')
    const second = [...container.querySelectorAll('li[data-status]')][1]
    expect(clean(second)).toContain('Same account as work')
  })

  for (const count of [1, 2, 5]) {
    it(`tests that a card with ${count} accounts lists each with its own label and address`, async () => {
      const base = fixture('connectors-limit-reached')
      const [gmail] = base.connectors
      if (!gmail) throw new Error('the fixture has no connector')
      const accounts = gmail.accounts.slice(0, count)
      overview = async () => ({
        ...base,
        connectors: [{ ...gmail, accounts, addAccount: 'allowed' }],
      })
      await mount()

      const rows = [...container.querySelectorAll('li[data-status]')]
      expect(rows).toHaveLength(count)
      for (const [index, account] of accounts.entries()) {
        expect(clean(rows[index])).toContain(account.label)
        expect(clean(rows[index])).toContain(account.address as string)
      }
      expect(text()).toContain(`${count} connected`)
    })
  }

  it('tests that an app with no accounts is offered under More apps instead', async () => {
    await mount('connectors-accounts')
    expect(clean(section('Your apps'))).not.toContain('Slack')
    expect(clean(section('More apps'))).toContain('Slack')
  })

  // The layout itself is checked in a browser; these are the rules it rests on.
  it('tests that an address wraps instead of being cut, on its own line in a narrow card', async () => {
    await mount('connectors-addresses')
    const address = [...row('work').querySelectorAll('span')].find(
      (span) => clean(span) === 'work@example.test',
    )
    expect(address?.className).toContain('wrap-anywhere')
    expect(address?.parentElement?.className).toContain('basis-full')
    const accounts = section('Your apps')?.innerHTML
    expect(accounts).not.toContain('truncate')
    expect(accounts).not.toContain('whitespace-nowrap')
  })

  it('tests that an extra account behind a plan links to ultrafast', async () => {
    await mount('connectors-plan-required')
    const link = [...container.querySelectorAll('a')].find(
      (candidate) => clean(candidate) === 'Get ultrafast',
    )
    expect(link?.getAttribute('href')).toBe('/pro')
  })
})

describe('where connectors run', () => {
  const card = (title: string) => {
    const found = [...container.querySelectorAll('h2')].find(
      (heading) => clean(heading) === title,
    )?.parentElement
    if (!found) throw new Error(`no card called ${title}`)
    return found
  }
  const hostedLine = () =>
    [...container.querySelectorAll('p')].find((line) => clean(line) === HOSTED)

  it('tests that no state asks for a key, mentions one, or links out to where keys are made', async () => {
    const names = readdirSync(FIXTURES)
      .filter((file) => /^connectors-(?!catalog|error)/.test(file))
      .map((file) => file.replace('.json', ''))
    expect(names.length).toBeGreaterThan(15)
    for (const name of names) {
      await mount(name)
      const fields = [...document.querySelectorAll('input')]
        .map((input) => input.getAttribute('type'))
        .filter((type) => !['search', 'text', 'radio'].includes(type ?? ''))
      expect([name, fields]).toEqual([name, []])
      expect(clean(document.body)).not.toMatch(
        /\bkeys?\b|\bak_|CLAW_|environment|your own/i,
      )
      expect(document.querySelector('a[href^="http"]')).toBeNull()
      await act(async () => root.render(null))
    }
  })

  it('tests that on a plan the whole list shows with nothing in front of it, and one quiet line after it', async () => {
    catalog = async () => fixture('connectors-catalog-ready')
    await mount('connectors-hosted-on')
    const headings = [...container.querySelectorAll('h2')].map(clean)
    expect(headings).toEqual(['Your apps', 'More apps · 149'])
    expect(section('More apps')?.querySelectorAll('li')).toHaveLength(120)
    expect(section('More apps')?.nextElementSibling).toBe(
      hostedLine() as Element,
    )
    expect(hostedLine()?.querySelector('a, button')).toBeNull()
  })

  it('tests that the provider is named by the server, with a plan and without', async () => {
    for (const name of [
      'connectors-hosted-on',
      'connectors-hosted-needs-plan',
    ]) {
      overview = async () => ({
        ...fixture(name),
        providerName: 'Another provider',
      })
      await mount()
      expect(text()).toContain(
        'passes through BrowserOS’s service and Another provider.',
      )
      expect(text()).not.toContain('Composio')
      await act(async () => root.render(null))
    }
  })

  it('tests that without the plan there is one way on, and it is the plan', async () => {
    await mount('connectors-hosted-needs-plan')
    expect(clean(card('Connect your apps'))).toBe(
      `Connect your appsConnectors come with ultrafast. There’s nothing to set up: sign in to an app and choose what your agents may do.${TRAFFIC}Get ultrafast`,
    )
    const controls = [...container.querySelectorAll('a, button, input')]
    expect(controls.map(clean)).toEqual(['Get ultrafast'])
    expect(controls[0]?.getAttribute('href')).toBe('/pro')
  })

  it('tests that a build without connectors says so and offers nothing, not even the plan', async () => {
    await mount('connectors-not-set-up')
    expect(clean(card('Connectors aren’t available'))).toBe(
      'Connectors aren’t availableThis version of BrowserOS neo doesn’t include them. Your agents can still use your apps by opening their pages.',
    )
    expect(container.querySelector('a, button, input')).toBeNull()
  })

  // Neither is a pair the server should send. Neither may put an app on screen.
  for (const [hosted, setup, says] of [
    ['off', 'ready', 'Connectors aren’t available'],
    ['needs_plan', 'unreachable', 'Connect your apps'],
  ] as const) {
    it(`tests that ${hosted} hides the apps even with ${setup} and accounts beside it`, async () => {
      catalog = async () => fixture('connectors-catalog-ready')
      overview = async () => ({
        ...fixture('connectors-accounts'),
        hosted,
        setup,
      })
      await mount()
      expect(clean(card(says))).toContain(says)
      expect(container.querySelector('section, li')).toBeNull()
      expect(text()).not.toContain('work@example.test')
    })
  }

  it('tests that an outage keeps every saved account on screen, with nothing to connect, until another try works', async () => {
    catalog = async () => fixture('connectors-catalog-ready')
    await mount('connectors-accounts')
    const rows = () =>
      [...container.querySelectorAll('li[data-status]')].map(
        (item) => `${item.getAttribute('data-status')} ${statusWord(item)}`,
      )
    const before = rows()
    expect(before).toHaveLength(3)

    overview = async () => ({
      ...fixture('connectors-accounts'),
      setup: 'unreachable',
    })
    catalog = async () => fixture('connectors-catalog-unreachable')
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()
    expect(clean(container.querySelector('[role="alert"]'))).toBe(
      'Couldn’t check your appsYour accounts are still saved.Try again',
    )
    expect(rows()).toEqual(before)
    expect(section('More apps')).toBeNull()
    expect(text()).not.toMatch(/Reconnect|Add another account/)
    expect(hostedLine()).toBeDefined()

    // Still down: the same page, and no other way offered.
    await click(button('Try again'))
    expect(refreshes.at(-1)).toBe('retry')
    expect(rows()).toEqual(before)

    overview = async () => fixture('connectors-accounts')
    catalog = async () => fixture('connectors-catalog-ready')
    await click(button('Try again'))
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(clean(section('More apps')?.querySelector('h2'))).toBe(
      'More apps · 148',
    )
    expect(clean(row('personal'))).toContain('Reconnect')
  })

  /**
   * Accounts from before connectors ran through BrowserOS belong to another
   * project at the provider. The server reports them expired, and the page may
   * not suggest that they came along.
   */
  it('tests that accounts from an earlier project ask for a new sign-in and never read as connected', async () => {
    const earlier = fixture('connectors-accounts')
    for (const { accounts } of earlier.connectors) {
      for (const account of accounts) account.status = 'expired'
    }
    overview = async () => earlier
    await mount()
    expect(section('Your apps')?.textContent).not.toMatch(/connected/i)
    expect(text()).toContain('2 need sign-in')
    const rows = [...container.querySelectorAll('li[data-status]')]
    expect(rows).toHaveLength(3)
    for (const item of rows) {
      expect(statusWord(item)).toBe('Sign-in expired')
      expect(clean(item)).toContain('Reconnect')
      expect(item.querySelector('[aria-label^="Access for"]')).toBeNull()
    }
  })

  it('tests that a list that can’t be refreshed changes the apps and the search, and nothing else', async () => {
    const heading = () => clean(section('More apps')?.querySelector('h2'))
    const refresh = async () => {
      await act(async () => {
        await client.refetchQueries({ queryKey: ['api'], type: 'active' })
      })
      await settle()
    }
    const accounts = () => section('Your apps')?.outerHTML
    const expectSettled = () => {
      expect(section('More apps')?.nextElementSibling).toBe(
        hostedLine() as Element,
      )
      expect(container.querySelector('[role="alert"]')).toBeNull()
    }
    catalog = async () => fixture('connectors-catalog-ready')
    await mount('connectors-hosted-on')
    const before = accounts()
    expect(heading()).toBe('More apps · 149')
    expectSettled()

    catalog = async () => {
      throw new TypeError('Failed to fetch')
    }
    await refresh()
    expect(heading()).toBe('More apps')
    expect(accounts()).toBe(before)
    expectSettled()
    const search = container.querySelector('input[type="search"]')
    await type(search, 'slack')
    await settle(300)
    expect(queries).toContain('slack')
    expect(clean(section('More apps'))).toContain('Slack')
    expectSettled()

    // Back again, the page searches by itself: nothing more is asked.
    catalog = async () => fixture('connectors-catalog-ready')
    await refresh()
    const asked = queries.filter(Boolean).length
    await type(search, 'jira')
    await settle(300)
    expect(clean(section('More apps'))).toContain('Jira')
    expect(queries.filter(Boolean)).toHaveLength(asked)
    expectSettled()
  })
})

describe('searching for an app', () => {
  const box = () => container.querySelector('input[type="search"]')
  const DEBOUNCED = 300

  it('tests that it waits for typing to stop, sends the query, and shows the matches', async () => {
    await mount('connectors-accounts')
    expect(queries).toEqual([undefined])

    // Someone typing: each pause is shorter than the wait, so nothing goes out.
    for (const typed of ['s', 'sla', 'slack ']) {
      await type(box(), typed)
      await settle(100)
      expect(queries).toEqual([undefined])
    }
    await settle(DEBOUNCED)

    expect(queries).toEqual([undefined, 'slack'])
    expect(section('Your apps')).toBeNull()
    expect(clean(section('More apps'))).toContain('Slack')
    expect(clean(container.querySelector('p[role="status"]'))).toBe(
      '1 app matches “slack”',
    )
  })

  it('tests that a connected app is found with its accounts, and clearing restores both groups', async () => {
    await mount('connectors-accounts')
    await type(box(), 'gmail')
    await settle(DEBOUNCED)
    expect(clean(section('Your apps'))).toContain('work@example.test')
    expect(clean(section('Your apps'))).not.toContain('Google Calendar')
    expect(section('More apps')).toBeNull()

    await type(box(), '')
    await settle()
    const groups = [...container.querySelectorAll('section h2')].map(clean)
    expect(groups).toEqual(['Your apps', 'More apps'])
    expect(clean(section('Your apps'))).toContain('Google Calendar')
  })

  it('tests that no match says so', async () => {
    await mount('connectors-accounts')
    await type(box(), 'zzz')
    await settle(DEBOUNCED)
    expect(text()).toContain('No apps match “zzz”.')
  })

  it('tests that a failed search says so and keeps the page', async () => {
    await mount('connectors-accounts')
    overview = async () => {
      throw new TypeError('Failed to fetch')
    }
    await type(box(), 'gmail')
    await settle(DEBOUNCED)
    expect(text()).toContain('Couldn’t search for “gmail”.')
    expect(clean(section('Your apps'))).toContain('work@example.test')
  })

  it('tests that an isolated unreachable search stays retryable and recovers without hiding search', async () => {
    await mount('connectors-accounts')
    expect(refreshes).toEqual(['foreground'])

    overview = async () => fixture('connectors-unreachable')
    await type(box(), 'gmail')
    await settle(DEBOUNCED)
    expect(text()).toContain('Couldn’t search for “gmail”.')
    expect(box()).not.toBeNull()
    expect(clean(section('Your apps'))).toContain('work@example.test')

    overview = async () => fixture('connectors-accounts')
    await click(button('Try again'))
    expect(text()).not.toContain('Couldn’t search for “gmail”.')
    expect(clean(section('Your apps'))).toContain('work@example.test')
  })

  it('tests that manual Try again on an unreachable overview sends a forced retry and recovers', async () => {
    await mount('connectors-unreachable')
    expect(refreshes).toEqual(['foreground'])
    expect(box()).toBeNull()

    overview = async () => fixture('connectors-accounts')
    await click(button('Try again'))
    expect(refreshes).toContain('retry')
    expect(text()).not.toContain('Couldn’t check your apps')
    expect(box()).not.toBeNull()
    expect(section('More apps')).not.toBeNull()
  })
})

describe('a search the page can no longer offer', () => {
  const box = () =>
    container.querySelector('input[type="search"]') as HTMLInputElement | null
  const DEBOUNCED = 300

  /** Coming back to the page reads the overview again, and nothing else. */
  async function readAgain(name: string) {
    overview = async () => fixture(name)
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()
  }

  function expectNoSearchLeft() {
    expect(box()).toBeNull()
    expect(clean(container.querySelector('p[role="status"]'))).toBe('')
    for (const words of ['No apps match', 'Couldn’t search', '“']) {
      expect(text()).not.toContain(words)
    }
  }

  for (const [failure, says] of [
    ['connectors-unreachable', 'Your accounts are still saved.'],
  ] as const) {
    it(`tests that ${failure} drops the matches and shows the saved accounts`, async () => {
      await mount('connectors-accounts')
      await type(box(), 'slack')
      await settle(DEBOUNCED)
      expect(section('Your apps')).toBeNull()

      await readAgain(failure)
      expect(text()).toContain(says)
      expect(clean(section('Your apps'))).toContain('work@example.test')
      expectNoSearchLeft()
    })

    it(`tests that ${failure} drops “no match”, and the search is back with the page`, async () => {
      await mount('connectors-accounts')
      await type(box(), 'zzz')
      await settle(DEBOUNCED)
      expect(text()).toContain('No apps match “zzz”.')

      await readAgain(failure)
      expect(clean(section('Your apps'))).toContain('work@example.test')
      expectNoSearchLeft()
      // Nobody can see this search, so nothing asks the provider for it.
      await settle(DEBOUNCED)
      expect(queries.filter((query) => query === 'zzz')).toHaveLength(1)

      // What narrows the lists and what the box says come back together.
      await readAgain('connectors-accounts')
      expect(box()?.value).toBe('zzz')
      expect(text()).toContain('No apps match “zzz”.')
      await type(box(), '')
      await settle()
      expect(clean(section('Your apps'))).toContain('Google Calendar')
      expect(clean(section('More apps'))).toContain('Slack')
    })

    it(`tests that a search that failed with ${failure} is made again on recovery`, async () => {
      await mount('connectors-accounts')
      overview = async () => fixture(failure)
      await type(box(), 'gmail')
      await settle(DEBOUNCED)

      await readAgain(failure)
      expect(clean(section('Your apps'))).toContain('work@example.test')
      expectNoSearchLeft()

      await readAgain('connectors-accounts')
      expect(box()?.value).toBe('gmail')
      expect(text()).not.toContain('Couldn’t search')
      expect(clean(section('Your apps'))).toContain('personal@example.test')
      expect(clean(section('Your apps'))).not.toContain('Google Calendar')
    })
  }

  for (const [name, says] of [
    ['connectors-hosted-needs-plan', 'Get ultrafast'],
    ['connectors-not-set-up', 'Connectors aren’t available'],
  ] as const) {
    it(`tests that a fallback search returning ${name} immediately clears accounts and tiles`, async () => {
      await mount('connectors-accounts')
      overview = async () => fixture(name)
      const callsBefore = queries.length
      await type(box(), 'gmail')
      await settle(DEBOUNCED)
      expect(queries.slice(callsBefore)).toEqual(['gmail'])
      expect(text()).toContain(says)
      expect(text()).not.toContain('work@example.test')
      expect(text()).not.toContain('Slack')
      expectNoSearchLeft()
    })
  }

  it('tests that Try again recovers the page and the search together', async () => {
    await mount('connectors-accounts')
    await type(box(), 'slack')
    await settle(DEBOUNCED)
    await readAgain('connectors-unreachable')

    overview = async () => fixture('connectors-accounts')
    await click(button('Try again'))
    expect(text()).not.toContain('Couldn’t check your apps')
    expect(box()?.value).toBe('slack')
    expect(section('Your apps')).toBeNull()
    expect(clean(section('More apps'))).toContain('Slack')
  })
})

describe('every app there is', () => {
  const box = () => container.querySelector('input[type="search"]')
  const heading = () => clean(section('More apps')?.querySelector('h2'))
  const tiles = () => [...(section('More apps')?.querySelectorAll('li') ?? [])]
  const names = () =>
    tiles().map((item) => clean(item.querySelector('span:not([aria-hidden])')))
  const tile = (name: string) => {
    const found = tiles()[names().indexOf(name)]
    if (!found) throw new Error(`no tile for ${name}`)
    return found
  }
  const spoken = () => clean(container.querySelector('p[role="status"]'))
  const SPOKEN = 300

  /** The page with the whole list: 150 apps, or another catalog fixture. */
  async function mountAll(
    name = 'connectors-ready-empty',
    apps = 'connectors-catalog-ready',
  ) {
    catalog = async () => fixture<ConnectorsCatalog>(apps)
    await mount(name)
  }

  it('tests that the heading counts them, 120 are drawn, and one button adds the rest in place', async () => {
    await mountAll()
    expect(heading()).toBe('More apps · 150')
    const before = tiles()
    expect(before).toHaveLength(120)

    await click(button('Show all 150 apps'))
    expect(tiles()).toHaveLength(150)
    // The very same nodes, in the same places: nothing was drawn again.
    expect(tiles().slice(0, 120)).toEqual(before)
    expect(text()).not.toContain('Show all')
    expect(heading()).toBe('More apps · 150')
  })

  it('tests that an app with an account is under Your apps and is not counted again', async () => {
    await mountAll('connectors-accounts')
    expect(clean(section('Your apps'))).toContain('Gmail')
    expect(clean(section('Your apps'))).toContain('Google Calendar')
    expect(heading()).toBe('More apps · 148')
    await click(button('Show all 148 apps'))
    expect(names()).not.toContain('Gmail')
    expect(names()).not.toContain('Google Calendar')
    expect(new Set(names()).size).toBe(148)
  })

  it('tests that a list that fits has no button', async () => {
    const all = fixture<ConnectorsCatalog>('connectors-catalog-ready')
    catalog = async () => ({ ...all, apps: all.apps.slice(0, 120) })
    await mount('connectors-ready-empty')
    expect(tiles()).toHaveLength(120)
    expect(text()).not.toContain('Show all')
  })

  it('tests that typing finds an app past the first 120 at once, asking nobody', async () => {
    await mountAll()
    expect(names()).not.toContain('Jira')
    const asked = [queries.length, catalogReads.length]

    await type(box(), 'jira')
    expect(names()).toEqual(['Jira'])
    expect(heading()).toBe('More apps · 1')
    await settle(SPOKEN)
    expect([queries.length, catalogReads.length]).toEqual(asked)

    await type(box(), '')
    expect(tiles()).toHaveLength(120)
    expect(heading()).toBe('More apps · 150')
  })

  it('tests that the search covers name, id, category and summary, names first, whatever the accents', async () => {
    await mountAll()
    await type(box(), 'CAFE')
    expect(names()).toEqual(['Café Roster'])
    await type(box(), 'résume')
    expect(names()).toEqual(['Résumé Vault'])
    await type(box(), 'googledrive')
    expect(names()).toEqual(['Google Drive'])
    await type(box(), 'crm')
    expect(names()).toContain('Salesforce')

    // "Close" is an app's name, and only a word in what comes before it.
    const all = fixture<ConnectorsCatalog>('connectors-catalog-ready')
    const [first, ...rest] = all.apps
    if (!first) throw new Error('the fixture has no app')
    const wordy = { ...first, summary: 'Close a thread.' }
    catalog = async () => ({ ...all, apps: [wordy, ...rest] })
    await act(async () => root.render(null))
    await mount()
    await type(box(), 'close')
    expect(names().slice(0, 2)).toEqual(['Close', first.name])
  })

  it('tests that a search narrows Your apps the same way', async () => {
    await mountAll('connectors-accounts')
    await type(box(), 'google')
    expect(clean(section('Your apps'))).toContain('Google Calendar')
    expect(clean(section('Your apps'))).not.toContain('Gmail')
    expect(names()).toContain('Google Drive')
    expect(names()).not.toContain('Google Calendar')
  })

  it('tests that no match says so at once and is spoken once, when the typing stops', async () => {
    await mountAll()
    const said: string[] = []
    for (const typed of ['z', 'zz', 'zzz']) {
      await type(box(), typed)
      said.push(spoken())
    }
    expect(text()).toContain('No apps match “zzz”.')
    expect(section('More apps')).toBeNull()
    expect(said).toEqual(['', '', ''])

    await settle(SPOKEN)
    expect(spoken()).toBe('0 apps match “zzz”')
    const live = [
      ...container.querySelectorAll('[role="status"], [role="alert"]'),
    ].filter((region) => clean(region).includes('zzz'))
    expect(live).toHaveLength(1)
  })

  it('tests that a search with many matches starts short again, and clearing it goes back to the open list', async () => {
    await mountAll()
    await click(button('Show all 150 apps'))
    await type(box(), 'a')
    const matches = Number(heading().split('· ')[1])
    expect(matches).toBeGreaterThan(120)
    expect(tiles()).toHaveLength(120)
    expect(button(`Show all ${matches} apps`)).toBeDefined()

    await type(box(), 'zzz')
    await type(box(), '')
    expect(tiles()).toHaveLength(150)
  })

  it('tests that a list that can’t be read leaves the featured apps and the server’s search', async () => {
    await mount('connectors-accounts')
    expect(catalogReads).toEqual(['foreground'])
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(clean(section('Your apps'))).toContain('work@example.test')

    await type(box(), 'slack')
    expect(queries).toEqual([undefined])
    await settle(SPOKEN)
    expect(queries).toEqual([undefined, 'slack'])
    expect(names()).toEqual(['Slack'])
  })

  it('tests that a list with nothing in it is no list', async () => {
    await mountAll('connectors-accounts', 'connectors-catalog-not-set-up')
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
  })

  it('tests that a list that comes late takes over from the featured apps, mid-search too', async () => {
    let arrive: (list: ConnectorsCatalog) => void = () => undefined
    catalog = () =>
      new Promise((resolve) => {
        arrive = resolve
      })
    await mount('connectors-ready-empty')
    expect(heading()).toBe('More apps')
    const featured = names()
    await type(box(), 'jira')
    await settle(SPOKEN)
    expect(text()).toContain('No apps match “jira”.')

    await act(async () => arrive(fixture('connectors-catalog-ready')))
    await settle()
    expect(names()).toEqual(['Jira'])
    await type(box(), '')
    // The featured apps lead the full list, so none of them moved.
    expect(names().slice(0, featured.length)).toEqual(featured)
  })

  it('tests that behind a plan every tile links to ultrafast and none can connect', async () => {
    await mountAll('connectors-ready-empty', 'connectors-catalog-plan-required')
    expect(tiles()).toHaveLength(8)
    for (const item of tiles()) {
      const link = item.querySelector('a')
      expect(clean(link)).toBe('Get ultrafast')
      expect(link?.getAttribute('href')).toBe('/pro')
      expect(item.querySelector('button')).toBeNull()
    }
  })

  it('tests that a long summary takes two lines and is all there, and what is missing leaves no trace', async () => {
    await mountAll()
    const hubspot = fixture<ConnectorsCatalog>(
      'connectors-catalog-ready',
    ).apps.find(({ id }) => id === 'hubspot')
    expect(hubspot?.summary).toHaveLength(400)
    const summary = tile('HubSpot').querySelector('[title]')
    expect(summary?.className).toContain('line-clamp-2')
    expect(summary?.textContent).toBe(hubspot?.summary as string)
    expect(summary?.getAttribute('title')).toBe(hubspot?.summary as string)

    // Figma has no category.
    expect(clean(tile('Figma'))).toBe(
      'FFigmaBrowse design files, comments, and shared component libraries.Connect',
    )
    await type(box(), 'undefined')
    expect(text()).toContain('No apps match “undefined”.')
  })

  it('tests that every app is drawn from what is on this computer, whatever logo address comes with it', async () => {
    await mountAll('connectors-accounts')
    await click(button('Show all 148 apps'))
    const sent = fixture<ConnectorsCatalog>('connectors-catalog-ready')
    expect(sent.apps.filter(({ logoUrl }) => logoUrl)).toHaveLength(145)
    expect(tiles()).toHaveLength(148)

    // Anything loaded from a logo's host would show it this computer's address.
    expect(document.querySelector('img, [src], [srcset]')).toBeNull()
    expect(document.documentElement.innerHTML).not.toContain('//assets.')
    expect(clean(tile('Slack').querySelector('[aria-hidden]'))).toBe('S')
    const gmail = section('Your apps')?.querySelector('[aria-hidden]')
    expect(clean(gmail)).toBe('G')
  })

  it('tests that a list still in hand is not offered while nothing can be connected', async () => {
    await mountAll()
    overview = async () => ({
      ...fixture('connectors-ready-empty'),
      setup: 'unreachable',
      connectors: [],
    })
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()
    expect(section('More apps')).toBeNull()
    expect(clean(section('Your apps'))).toBe('Your appsNo apps connected yet.')
  })

  it('tests that Try again reads the list again, once', async () => {
    await mount('connectors-unreachable')
    expect(catalogReads).toHaveLength(1)
    expect(section('More apps')).toBeNull()

    overview = async () => fixture('connectors-ready-empty')
    catalog = async () => fixture('connectors-catalog-ready')
    await click(button('Try again'))
    expect(catalogReads).toHaveLength(2)
    expect(heading()).toBe('More apps · 150')
  })

  it('tests that Try again reads a list still fresh again too', async () => {
    await mountAll()
    overview = async () => {
      throw new TypeError('Failed to fetch')
    }
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()
    expect(catalogReads).toHaveLength(1)

    overview = async () => fixture('connectors-ready-empty')
    await click(button('Try again'))
    expect(catalogReads).toHaveLength(2)
  })

  it('tests that the list waits for the plan and is read once there is one', async () => {
    await mountAll(
      'connectors-hosted-needs-plan',
      'connectors-catalog-not-set-up',
    )
    const before = catalogReads.length
    overview = async () => fixture('connectors-ready-empty')
    catalog = async () => fixture('connectors-catalog-ready')
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()
    expect(catalogReads).toHaveLength(before + 1)
    expect(heading()).toBe('More apps · 150')
  })

  it('tests that coming back uses the same list, and a plan’s limit is asked about again', async () => {
    await mountAll()
    await act(async () => root.render(null))
    await open()
    expect(catalogReads).toHaveLength(1)
    expect(heading()).toBe('More apps · 150')
    await act(async () => root.render(null))

    await mountAll('connectors-ready-empty', 'connectors-catalog-plan-required')
    expect(catalogReads).toHaveLength(2)
    await act(async () => root.render(null))
    // They got ultrafast in between.
    catalog = async () => fixture('connectors-catalog-ready')
    await open()
    expect(catalogReads).toHaveLength(3)
    expect(clean(tile('Slack'))).toContain('Connect')
  })

  it('tests that a failed catalog refresh on Try again falls back to overview apps and server search', async () => {
    await mountAll('connectors-accounts')
    expect(heading()).toBe('More apps · 148')

    overview = async () => {
      throw new TypeError('Failed to fetch')
    }
    await act(async () => {
      await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
    })
    await settle()

    overview = async () => fixture('connectors-accounts')
    catalog = async () => {
      throw new TypeError('Failed to fetch')
    }
    await click(button('Try again'))

    expect(catalogReads).toHaveLength(2)
    expect(clean(section('Your apps'))).toContain('work@example.test')
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
    expect(container.querySelector('[role="alert"]')).toBeNull()

    await type(box(), 'jira')
    await settle(SPOKEN)
    expect(queries).toContain('jira')
  })

  it('tests that a failed stale catalog refresh on revisit falls back and recovers on the next visit', async () => {
    // 1. Stale plan_required catalog fails on revisit.
    catalog = async () => fixture('connectors-catalog-plan-required')
    overview = async () => {
      const ov = fixture<ConnectorsOverview>('connectors-accounts')
      return {
        ...ov,
        connectors: ov.connectors.map((c) => ({
          ...c,
          addAccount: 'plan_required' as const,
        })),
      }
    }
    await mount()
    expect(catalogReads).toHaveLength(1)
    await act(async () => root.render(null))

    catalog = async () => {
      throw new TypeError('Failed to fetch')
    }
    await open()
    expect(catalogReads).toHaveLength(2)
    expect(heading()).toBe('More apps')
    await type(box(), 'jira')
    await settle(SPOKEN)
    expect(queries).toContain('jira')
    await act(async () => root.render(null))

    // 2. Stale allowed catalog (> 10 min) fails on revisit, then recovers immediately on next visit.
    queries.length = 0
    await mountAll('connectors-accounts')
    const readsAfterMount = catalogReads.length
    await act(async () => root.render(null))

    client.setQueryData(
      ['api', 'connectors-catalog'],
      fixture('connectors-catalog-ready'),
      { updatedAt: Date.now() - 660_000 },
    )
    catalog = async () => {
      throw new TypeError('Failed to fetch')
    }
    await open()
    expect(catalogReads).toHaveLength(readsAfterMount + 1)
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
    await type(box(), 'jira')
    await settle(SPOKEN)
    expect(queries).toContain('jira')
    await act(async () => root.render(null))

    catalog = async () => fixture('connectors-catalog-ready')
    await open()
    expect(catalogReads).toHaveLength(readsAfterMount + 2)
    expect(heading()).toBe('More apps · 148')
  })

  it('tests that a non-ready catalog reply with cached apps falls back to overview apps and server search', async () => {
    await mountAll('connectors-accounts', 'connectors-catalog-unreachable')
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
    expect(container.querySelector('[role="alert"]')).toBeNull()

    await type(box(), 'jira')
    await settle(SPOKEN)
    expect(queries).toContain('jira')
  })

  it('tests that a warm catalog transitioning to an unreachable refresh keeps overview apps and search working', async () => {
    await mountAll('connectors-accounts')
    expect(heading()).toBe('More apps · 148')
    await act(async () => root.render(null))

    client.setQueryData(
      ['api', 'connectors-catalog'],
      fixture('connectors-catalog-ready'),
      { updatedAt: Date.now() - 660_000 },
    )
    catalog = async () => fixture('connectors-catalog-unreachable')
    await open()
    expect(catalogReads).toHaveLength(2)
    expect(clean(section('Your apps'))).toContain('work@example.test')
    expect(heading()).toBe('More apps')
    expect(names()).toEqual(['Slack'])
    expect(container.querySelector('[role="alert"]')).toBeNull()

    await type(box(), 'slack')
    await settle(SPOKEN)
    expect(queries).toContain('slack')
    await act(async () => root.render(null))

    catalog = async () => fixture('connectors-catalog-ready')
    await open()
    expect(catalogReads).toHaveLength(3)
    expect(heading()).toBe('More apps · 148')
  })
})

describe('keyboard', () => {
  /** What Tab stops at. Nothing sets a positive tabindex, so that is document order. */
  function stops(): Element[] {
    return [...container.querySelectorAll('a[href], button, input')].filter(
      (stop) => !stop.closest('[inert]'),
    )
  }

  function nameOf(element: Element): string {
    return element.getAttribute('aria-label') ?? clean(element)
  }

  it('tests that every control is reached in reading order', async () => {
    await mount('connectors-accounts')
    expect(stops().map(nameOf)).toEqual([
      '',
      'Access for work on Gmail:Can read and change',
      'More for work on Gmail',
      'Reconnect personal on Gmail',
      'More for personal on Gmail',
      'Add another account to Gmail',
      'Access for work on Google Calendar:Can read and change',
      'More for work on Google Calendar',
      'Add another account to Google Calendar',
      'Connect Slack',
    ])
    expect(stops()[0]?.getAttribute('type')).toBe('search')
    for (const stop of stops()) {
      expect(stop.hasAttribute('disabled')).toBe(false)
      expect(stop.getAttribute('tabindex') ?? '0').toBe('0')
    }
  })

  for (const name of [
    'connectors-accounts',
    'connectors-not-set-up',
    'connectors-hosted-on',
    'connectors-hosted-needs-plan',
  ]) {
    it(`tests that no control in ${name} drops its focus outline without a ring instead`, async () => {
      await mount(name)
      for (const stop of stops()) {
        const classes = stop.getAttribute('class') ?? ''
        if (classes.includes('outline-none')) {
          expect(classes).toContain('focus-visible:ring')
        }
      }
    })
  }
})

describe('what leaves the page', () => {
  it('tests that nothing done here is sent to analytics', async () => {
    await mount('connectors-accounts')
    await type(container.querySelector('input[type="search"]'), 'gmail')
    await settle(300)
    await click(button('Reconnect personal on Gmail'))
    expect(captured).toEqual([])
  })
})
