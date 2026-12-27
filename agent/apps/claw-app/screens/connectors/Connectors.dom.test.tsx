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
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import type {
  ConnectorsCatalog,
  ConnectorsOverview,
  SaveConnectorsSetupRequest,
} from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'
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

/** Shaped like a project key, and like nothing else on the page. */
const KEY = 'ak_synthetic_0123456789'

const api = await import('@/modules/api/client')
const posthog = await import('@/modules/analytics/posthog')

let overview: () => Promise<ConnectorsOverview>
/** The full list of apps. It can't be read unless a test says otherwise. */
let catalog: () => Promise<ConnectorsCatalog>
let save: (body: SaveConnectorsSetupRequest) => Promise<ConnectorsOverview>
let remove: () => Promise<ConnectorsOverview>
let queries: (string | undefined)[]
let refreshes: (string | undefined)[]
let catalogReads: (string | undefined)[]
let saves: SaveConnectorsSetupRequest[]
let removals: number
let captured: unknown[]
let toasts: unknown[]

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
    saveConnectorsSetup: (body: SaveConnectorsSetupRequest) => {
      saves.push(body)
      return save(body)
    },
    removeConnectorsSetup: () => {
      removals += 1
      return remove()
    },
  }),
}))
mock.module('@/modules/analytics/posthog', () => ({
  ...posthog,
  isCapturing: () => true,
  capture: (...event: unknown[]) => captured.push(event),
}))

const { connectToastHost } = await import('@/modules/toast/toast')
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
let disconnectToasts: () => void

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

/** A refusal as the API client raises it. */
function refusal(status: number, body: Record<string, unknown>) {
  return new ApiResponseError(new Response(null, { status }), body)
}

beforeEach(async () => {
  overview = async () => fixture('connectors-accounts')
  catalog = async () => {
    throw new TypeError('Failed to fetch')
  }
  save = async () => fixture('connectors-ready-empty')
  remove = async () => fixture('connectors-not-set-up')
  queries = []
  refreshes = []
  catalogReads = []
  saves = []
  removals = 0
  captured = []
  toasts = []
  disconnectToasts = connectToastHost({
    show: (input) => {
      toasts.push(input)
      return 'toast'
    },
    update: () => undefined,
  })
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
  define('IS_REACT_ACT_ENVIRONMENT', true)
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  client.clear()
  disconnectToasts()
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

const keyField = () =>
  container.querySelector('input[type="password"]') as HTMLInputElement | null

async function submitKey(key: string) {
  await type(keyField(), key)
  await act(async () => {
    container
      .querySelector('form')
      ?.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
  })
  await settle()
}

/** Everything reachable from a value, functions' own bodies aside. */
function holds(value: unknown, needle: string, seen = new Set()): boolean {
  if (typeof value === 'string') return value.includes(needle)
  if (typeof value !== 'object' || value === null || seen.has(value)) {
    return false
  }
  seen.add(value)
  return Reflect.ownKeys(value).some((key) => {
    const descriptor = Object.getOwnPropertyDescriptor(value, key)
    return holds(descriptor?.value, needle, seen)
  })
}

function expectKeyNowhere() {
  // linkedom mirrors an input's value into its markup, which a browser does
  // not, so the field itself is left out while it is still on the page.
  const markup = container.cloneNode(true) as HTMLElement
  markup.querySelector('input[type="password"]')?.remove()
  expect(markup.innerHTML).not.toContain(KEY)
  const cached = [
    ...client.getQueryCache().getAll(),
    ...client.getMutationCache().getAll(),
  ].map((entry) => entry.state)
  expect(holds(cached, KEY)).toBe(false)
  expect(holds(captured, KEY)).toBe(false)
  expect(holds(toasts, KEY)).toBe(false)
}

// ---------------------------------------------------------------------------

interface StateCase {
  fixture: string
  shows: string[]
  hides?: string[]
}

const STATES: StateCase[] = [
  {
    fixture: 'connectors-not-set-up',
    shows: [
      'Connect your apps',
      'Neo uses Composio to sign in to your apps and act in them.',
      'Composio project key',
      'In Composio: Settings, Project Settings, API Keys. It starts with ak_.',
      'What your agents search for, send and receive in these apps passes through Composio.',
      'Where is my key?',
    ],
    hides: ['Your apps', 'More apps', 'Search apps', 'Key saved'],
  },
  {
    fixture: 'connectors-key-rejected',
    shows: [
      'Composio didn’t accept that key. Copy it again and paste it here.',
      'Your apps',
      'work@example.test',
    ],
    hides: ['More apps', 'Search apps', 'Reconnect', 'Add another account'],
  },
  {
    fixture: 'connectors-unreachable',
    shows: [
      'Couldn’t check your apps',
      'Your accounts are still saved.',
      'Try again',
      'work@example.test',
      'Key saved',
    ],
    hides: ['More apps', 'Search apps', 'Add another account'],
  },
  {
    fixture: 'connectors-ready-empty',
    shows: [
      'Your apps',
      'No apps connected yet. Pick one below.',
      'More apps',
      'Gmail',
      'Read mail, search threads, and send messages.',
      'Key saved',
      'Connectors run through Composio.',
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
  {
    fixture: 'connectors-environment-key',
    shows: ['Key from the environment', 'CLAW_CONNECTORS_KEY'],
    hides: ['Key saved', 'Replace', 'Remove', 'Composio project key'],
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
        // A logo's tile stays light on purpose; everything else follows the theme.
        const classes = [...container.querySelectorAll('[class]')]
          .filter((element) => !element.querySelector(':scope > img'))
          .map((element) => element.getAttribute('class') ?? '')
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
    expect(container.innerHTML).not.toContain('truncate')
    expect(container.innerHTML).not.toContain('whitespace-nowrap')
  })

  it('tests that an extra account behind a plan links to ultrafast', async () => {
    await mount('connectors-plan-required')
    const link = [...container.querySelectorAll('a')].find(
      (candidate) => clean(candidate) === 'Get ultrafast',
    )
    expect(link?.getAttribute('href')).toBe('/pro')
  })
})

describe('setting up the key', () => {
  it('tests that the field is masked, not captured, and offered only without an environment key', async () => {
    await mount('connectors-not-set-up')
    expect(keyField()?.getAttribute('type')).toBe('password')
    expect(keyField()?.className).toContain('ph-no-capture')
    expect(keyField()?.getAttribute('autoComplete')).toBe('off')
    await act(async () => root.render(null))

    await mount('connectors-environment-key')
    expect(keyField()).toBeNull()
  })

  it('tests that saving sends the key once and leaves it nowhere', async () => {
    let finish: (value: ConnectorsOverview) => void = () => undefined
    save = () =>
      new Promise((resolve) => {
        finish = resolve
      })
    await mount('connectors-not-set-up')
    await submitKey(`  ${KEY}\n`)
    // A second Enter while the first is on its way.
    await submitKey(KEY)
    expect(saves).toEqual([{ key: KEY }])
    expectKeyNowhere()

    await act(async () => finish(fixture('connectors-ready-empty')))
    await settle()

    expect(saves).toHaveLength(1)
    expect(keyField()).toBeNull()
    expect(text()).toContain('Key saved')
    expect(section('More apps')).not.toBeNull()
    expect(toasts).toHaveLength(1)
    expectKeyNowhere()
  })

  const FAILURES = [
    {
      name: 'a rejected key',
      error: () => refusal(422, { code: 'key_rejected', message: KEY }),
      line: 'Composio didn’t accept that key. Copy it again and paste it here.',
      keeps: false,
    },
    {
      name: 'an unreachable provider',
      error: () => refusal(503, { code: 'provider_unreachable', message: KEY }),
      line: 'Couldn’t reach Composio, so the key wasn’t saved. Try again.',
      keeps: true,
    },
    {
      name: 'an open sign-in',
      error: () => refusal(409, { code: 'request_open', message: KEY }),
      line: 'Finish or cancel the open sign-in first, then save the key.',
      keeps: true,
    },
    {
      name: 'a server that does not answer',
      error: () => new TypeError('Failed to fetch'),
      line: 'Couldn’t save the key. Check that BrowserOS is running, then try again.',
      keeps: true,
    },
  ]
  for (const failure of FAILURES) {
    it(`tests that ${failure.name} says so in the card`, async () => {
      save = async () => {
        throw failure.error()
      }
      await mount('connectors-not-set-up')
      await submitKey(KEY)

      expect(clean(container.querySelector('[role="alert"]'))).toBe(
        failure.line,
      )
      expect(keyField()?.getAttribute('aria-invalid')).toBe('true')
      // What can be tried again stays in the masked field, and only there.
      expect(keyField()?.value).toBe(failure.keeps ? KEY : '')
      expect(text()).not.toContain(KEY)
    })
  }

  it('tests that a login key or an empty field is caught before anything is sent', async () => {
    await mount('connectors-not-set-up')
    await submitKey('uak_synthetic')
    expect(text()).toContain(
      'That’s your login key. Neo needs the project key, which starts with ak_.',
    )
    expect(keyField()?.value).toBe('')

    await submitKey('   ')
    expect(text()).toContain('Paste your Composio project key.')
    expect(saves).toEqual([])
  })

  it('tests that the provider is named by the server, not by the page', async () => {
    overview = async () => ({
      ...fixture('connectors-not-set-up'),
      providerName: 'Another provider',
    })
    await mount()
    expect(text()).toContain('Another provider project key')
    expect(text()).not.toContain('Composio')
  })

  it('tests that a saved key that stopped working asks for another', async () => {
    await mount('connectors-key-rejected')
    expect(clean(container.querySelector('[role="alert"]'))).toContain(
      'Composio didn’t accept that key.',
    )
    await submitKey(KEY)
    expect(saves).toEqual([{ key: KEY }])
    expect(keyField()).toBeNull()
  })
})

describe('a key from another project', () => {
  const refuse = async (body: SaveConnectorsSetupRequest) => {
    if (body.replaceProject) return fixture('connectors-ready-empty')
    throw refusal(409, fixture('connectors-error-different-project'))
  }

  it('tests that it counts the accounts and replaces the project only once agreed to', async () => {
    save = refuse
    await mount('connectors-not-set-up')
    await submitKey(KEY)

    expect(text()).toContain(
      'This key belongs to a different project. Your 3 accounts would need to be connected again.',
    )
    // Nothing more goes out by itself, not even on another Enter in the field.
    await submitKey(KEY)
    expect(saves).toEqual([{ key: KEY }])
    expect(keyField()?.hasAttribute('readOnly')).toBe(true)

    await click(button('Use this key anyway'))
    expect(saves).toEqual([{ key: KEY }, { key: KEY, replaceProject: true }])
    expect(keyField()).toBeNull()
    expectKeyNowhere()
  })

  it('tests that turning it down empties the field and never replaces', async () => {
    save = refuse
    await mount('connectors-not-set-up')
    await submitKey(KEY)
    await click(button('Paste another key'))

    expect(keyField()?.value).toBe('')
    expect(keyField()?.hasAttribute('readOnly')).toBe(false)
    expect(text()).not.toContain('different project')
    expect(saves).toEqual([{ key: KEY }])
  })
})

describe('a saved key', () => {
  it('tests that Replace opens the field and closes again once saved', async () => {
    await mount('connectors-accounts')
    expect(keyField()).toBeNull()
    await click(button('Replace the Composio key'))
    expect(keyField()).not.toBeNull()

    await submitKey(KEY)
    expect(saves).toEqual([{ key: KEY }])
    expect(keyField()).toBeNull()
    expect(text()).toContain('Key saved')
    expectKeyNowhere()
  })

  it('tests that Replace can be cancelled without sending anything', async () => {
    await mount('connectors-accounts')
    await click(button('Replace the Composio key'))
    await type(keyField(), KEY)
    await click(button('Cancel'))
    expect(keyField()).toBeNull()
    expect(saves).toEqual([])
    expectKeyNowhere()
  })

  it('tests that Remove asks first, then goes back to setup', async () => {
    await mount('connectors-accounts')
    await click(button('Remove the Composio key'))
    expect(removals).toBe(0)
    expect(text()).toContain('Your accounts stay saved.')

    await click(button('Keep it'))
    expect(removals).toBe(0)
    expect(text()).toContain('Key saved')

    await click(button('Remove the Composio key'))
    await click(button('Remove key'))
    expect(removals).toBe(1)
    expect(text()).toContain('Connect your apps')
  })

  it('tests that during a sign-in Replace and Remove say to finish or cancel it first', async () => {
    await mount('connectors-request-authorizing')
    await click(button('Replace the Composio key'))
    expect(text()).toContain(
      'Finish or cancel the open sign-in first, then replace the key.',
    )
    expect(keyField()).toBeNull()

    await click(button('Remove the Composio key'))
    expect(text()).toContain(
      'Finish or cancel the open sign-in first, then remove the key.',
    )
    expect(removals).toBe(0)
  })

  it('tests that a sign-in the page had not seen yet is told apart from other failures', async () => {
    remove = async () => {
      throw refusal(409, { code: 'request_open', message: 'open' })
    }
    await mount('connectors-accounts')
    await click(button('Remove the Composio key'))
    await click(button('Remove key'))
    expect(clean(container.querySelector('[role="alert"]'))).toBe(
      'Finish or cancel the open sign-in first, then remove the key.',
    )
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
    ['connectors-key-rejected', 'Composio didn’t accept that key.'],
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

    // Trello has no logo, and Figma neither a logo nor a category.
    expect(tile('Trello').querySelector('img')).toBeNull()
    expect(clean(tile('Trello').querySelector('[aria-hidden]'))).toBe('T')
    expect(clean(tile('Figma'))).toBe(
      'FFigmaBrowse design files, comments, and shared component libraries.Connect',
    )
    await type(box(), 'undefined')
    expect(text()).toContain('No apps match “undefined”.')
  })

  it('tests that logos load lazily, and one that fails falls back to the letter', async () => {
    await mountAll()
    const logo = tile('Slack').querySelector('img')
    expect(logo?.getAttribute('loading')).toBe('lazy')
    expect(logo?.parentElement?.className).toContain('bg-white')
    await act(async () => {
      logo?.dispatchEvent(new Event('error'))
    })
    expect(tile('Slack').querySelector('img')).toBeNull()
    expect(clean(tile('Slack').querySelector('[aria-hidden]'))).toBe('S')
  })

  it('tests that a list still in hand is not offered while nothing can be connected', async () => {
    for (const setup of ['unreachable', 'key_rejected'] as const) {
      await mountAll()
      overview = async () => ({
        ...fixture('connectors-ready-empty'),
        setup,
        connectors: [],
      })
      await act(async () => {
        await client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
      })
      await settle()
      expect(section('More apps')).toBeNull()
      expect(clean(section('Your apps'))).toBe(
        'Your appsNo apps connected yet.',
      )
      await act(async () => root.render(null))
    }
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

  it('tests that the list waits for a key and is read once there is one', async () => {
    await mountAll('connectors-not-set-up', 'connectors-catalog-not-set-up')
    const before = catalogReads.length
    catalog = async () => fixture('connectors-catalog-ready')
    await submitKey(KEY)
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
      'Replace the Composio key',
      'Remove the Composio key',
    ])
    expect(stops()[0]?.getAttribute('type')).toBe('search')
    for (const stop of stops()) {
      expect(stop.hasAttribute('disabled')).toBe(false)
      expect(stop.getAttribute('tabindex') ?? '0').toBe('0')
    }
  })

  for (const name of ['connectors-accounts', 'connectors-not-set-up']) {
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
    await click(button('Replace the Composio key'))
    await submitKey(KEY)
    expect(captured).toEqual([])
  })
})
