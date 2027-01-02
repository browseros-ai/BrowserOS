/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Connecting an account and changing one, with the real dialogs over a client
 * that records what the page sends. Accounts are synthetic; nothing signs in.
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
  Connector,
  ConnectorConnectRequest,
  ConnectorEndedRequest,
  ConnectorsCatalog,
  ConnectorsOverview,
} from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'
import {
  environmentManager,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { MotionGlobalConfig } from 'motion/react'
import { act, type ReactNode } from 'react'
import type { Root } from 'react-dom/client'
import {
  MemoryRouter,
  type NavigateFunction,
  useLocation,
  useNavigate,
} from 'react-router'

const FIXTURES = join(
  import.meta.dir,
  '../../../../contracts/claw-api/fixtures',
)

function fixture(name: string): ConnectorsOverview {
  return JSON.parse(
    readFileSync(join(FIXTURES, `connectors-${name}.json`), 'utf8'),
  ) as ConnectorsOverview
}

/** The tab this page is in. Every click that may open a sign-in sends it. */
const TAB_ID = 4207

const api = await import('@/modules/api/client')
const posthog = await import('@/modules/analytics/posthog')

type Reply = ConnectorsOverview | Error | Promise<ConnectorsOverview>

/** What the server would answer to a plain read. */
let overview: ConnectorsOverview
/** The answer to the next change, or the same overview when there is none. */
let reply: Reply | undefined
let sent: [call: string, ...details: unknown[]][]
let reads: number
/** The page's own reads, the ones that may reach the provider. */
let pageReads: number
/** Set to make the page's own reads fail while the sidebar's still answer. */
let pageReadFails: boolean
/** The full list of apps, or nothing while it can't be read. */
let catalog: ConnectorsCatalog | undefined
let catalogReads: number
/** Set while the page's own reads are kept waiting. */
let pageReadWaits: Promise<void> | undefined
let toasts: { title?: ReactNode; description?: ReactNode }[]
let opened: unknown[]
let captured: unknown[]
let address: string
let navigate: NavigateFunction

/** Records a change, then makes its answer what later reads return too. */
async function change(...call: [string, ...unknown[]]) {
  sent.push(call)
  const next = await (reply ?? overview)
  reply = undefined
  if (next instanceof Error) throw next
  overview = next
  return next
}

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
      if (!query) {
        reads += 1
        if (refresh === 'foreground') {
          pageReads += 1
          if (pageReadFails) throw new TypeError('Failed to fetch')
          await pageReadWaits
        }
        return overview
      }
      const everything = [...overview.connectors, NOTION]
      if (overview.hosted !== 'on') return overview
      const connectors = everything.filter(
        ({ id, name }) =>
          id.includes(query) || name.toLowerCase().includes(query),
      )
      return { ...overview, connectors }
    },
    getConnectorsCatalog: async () => {
      catalogReads += 1
      if (!catalog) throw new TypeError('Failed to fetch')
      return catalog
    },
    createConnectorRequest: (body: unknown) => change('create', body),
    confirmConnectorRequest: ({ id, body }: { id: string; body: unknown }) =>
      change('confirm', id, body),
    cancelConnectorRequest: ({ id }: { id: string }) => change('cancel', id),
    updateConnectorAccount: ({ id, body }: { id: string; body: unknown }) =>
      change('update', id, body),
    checkConnectorAccountAddress: ({ id }: { id: string }) =>
      change('check', id),
    disconnectConnectorAccount: ({ id }: { id: string }) =>
      change('disconnect', id),
  }),
}))
mock.module('@/modules/analytics/posthog', () => ({
  ...posthog,
  isCapturing: () => true,
  capture: (...event: unknown[]) => captured.push(event),
}))

const { connectToastHost } = await import('@/modules/toast/toast')
const { useWaitingConnectAsk } = await import(
  '@/modules/attention/attention.hooks'
)
const { followPlan } = await import('@/modules/api/connectors.hooks')
const { Connectors } = await import('./Connectors')

/** An app only a search knows: no account, and not featured. */
const NOTION: Connector = {
  id: 'notion',
  name: 'Notion',
  summary: 'Read and edit pages.',
  addAccount: 'allowed',
  accounts: [],
}

// There is no window yet when the query library loads, so it would take this
// for a server and never poll.
const isServer = environmentManager.isServer()
const animates = MotionGlobalConfig.skipAnimations
afterAll(() => {
  environmentManager.setIsServer(() => isServer)
  MotionGlobalConfig.skipAnimations = animates
  mock.restore()
})

let root: Root
let container: HTMLElement
let client: QueryClient
let disconnectToasts: () => void
let restoreGlobals: () => void

beforeEach(async () => {
  environmentManager.setIsServer(() => false)
  MotionGlobalConfig.skipAnimations = true
  overview = fixture('accounts')
  reply = undefined
  sent = []
  reads = 0
  pageReads = 0
  pageReadFails = false
  pageReadWaits = undefined
  catalog = undefined
  catalogReads = 0
  toasts = []
  opened = []
  captured = []
  disconnectToasts = connectToastHost({
    show: (input) => {
      toasts.push(typeof input === 'string' ? { title: input } : input)
      return 'toast'
    },
    update: () => undefined,
  })
  restoreGlobals = installBrowser()
  container = document.getElementById('root') as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  // Whatever a test did, the page never had a consent link or opened a tab:
  // the server does that, out of this page's sight.
  expect(opened).toEqual([])
  expect(document.querySelectorAll('[role="dialog"] a, iframe')).toHaveLength(0)
  expect(captured).toEqual([])

  await act(async () => root.unmount())
  client.clear()
  disconnectToasts()
  restoreGlobals()
})

/** linkedom, plus the parts of a browser that focus and overlays rest on. */
function installBrowser(): () => void {
  const { window, document } = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  const proto = window.HTMLElement.prototype
  const tabIndex = Object.getOwnPropertyDescriptor(proto, 'tabIndex')
  const focus = Object.getOwnPropertyDescriptor(proto, 'focus')
  let active: Element = document.body
  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    // A browser drops focus from what leaves the page or turns inert.
    get: () =>
      active.isConnected && !active.closest('[inert]') ? active : document.body,
  })
  Object.defineProperty(proto, 'focus', {
    configurable: true,
    value(this: Element) {
      if (!this.closest('[inert]')) active = this
    },
  })
  // linkedom calls a plain button or field unreachable; browsers don't.
  Object.defineProperty(proto, 'tabIndex', {
    configurable: true,
    get(this: Element) {
      return Number(this.getAttribute('tabindex') ?? 0)
    },
  })

  // React checks for oninput once, when react-dom loads; without it, typing in
  // a controlled field would go unheard.
  Object.defineProperty(document, 'oninput', {
    configurable: true,
    value: null,
  })

  const open = (...args: unknown[]) => opened.push(args)
  Object.assign(window, { open, innerWidth: 1280, innerHeight: 800 })
  const globals: Record<string, unknown> = {
    window,
    document,
    navigator: { userAgent: 'test' },
    HTMLElement: window.HTMLElement,
    Element: window.Element,
    Node: window.Node,
    Event: window.Event,
    requestAnimationFrame: (run: FrameRequestCallback) =>
      setTimeout(() => run(performance.now()), 0),
    cancelAnimationFrame: clearTimeout,
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    getComputedStyle: () => ({ direction: 'ltr', getPropertyValue: () => '' }),
    IS_REACT_ACT_ENVIRONMENT: true,
    chrome: {
      tabs: { getCurrent: async () => ({ id: TAB_ID }), create: open },
      windows: { create: open },
    },
  }
  const before = Object.keys(globals).map(
    (name) =>
      [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const,
  )
  for (const [name, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      writable: true,
      value,
    })
  }
  return () => {
    if (tabIndex) Object.defineProperty(proto, 'tabIndex', tabIndex)
    if (focus) Object.defineProperty(proto, 'focus', focus)
    for (const [name, descriptor] of before) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor)
      else Reflect.deleteProperty(globalThis, name)
    }
  }
}

async function settle(ms = 0) {
  for (const wait of [ms, 0, 0, 0, 0, 0]) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, wait))
    })
  }
}

function Address() {
  const { pathname, search } = useLocation()
  address = `${pathname}${search}`
  navigate = useNavigate()
  return null
}

/** The part of the sidebar that watches for asks, with its real hook and poll. */
function Sidebar() {
  useWaitingConnectAsk()
  return null
}

async function mount(
  name?: string,
  at = '/connectors',
  beside: ReactNode = null,
) {
  if (name) overview = fixture(name)
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  followPlan(client)
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={[at]}>
          <Address />
          {beside}
          <Connectors />
        </MemoryRouter>
      </QueryClientProvider>,
    )
  })
  await settle()
}

/** A poll, without waiting two seconds for it. */
async function poll(next: ConnectorsOverview) {
  overview = next
  await act(async () => {
    await client.refetchQueries({ queryKey: ['api', 'connectors'] })
  })
  await settle()
}

/** The sidebar's own poll, without waiting five seconds. The page isn't asked to read. */
async function sidebarPoll(next: ConnectorsOverview) {
  overview = next
  await act(async () => {
    await client.refetchQueries({
      queryKey: ['api', 'connectors'],
      exact: true,
    })
  })
  await settle()
}

/** What a notification does to a tab already on the page: only its address changes. */
async function follow(link: string) {
  await act(async () => {
    await navigate(link)
  })
  await settle()
}

/** The request of `request-authorizing` after it ended. */
function endedAs(status: ConnectorEndedRequest['status']): ConnectorsOverview {
  const base = fixture('ended-failed')
  if (!base.ended) throw new Error('the fixture has no ended request')
  return { ...base, ended: { ...base.ended, id: 'req_auth_1', status } }
}

/** The same overview with its request moved on. */
function withRequest(
  name: string,
  changes: Partial<ConnectorConnectRequest>,
): ConnectorsOverview {
  const base = fixture(name)
  if (!base.request) throw new Error(`${name} has no request`)
  return { ...base, request: { ...base.request, ...changes } }
}

function clean(node: Element | null | undefined): string {
  return (node?.textContent ?? '').replace(/\s+/g, ' ').trim()
}

/** The open dialog, not one still leaving. */
const dialog = () =>
  document.querySelector('[role="dialog"][aria-modal="true"]')

function shown(): Element {
  const found = dialog()
  if (!found) throw new Error('no dialog is open')
  return found
}

const heading = () => clean(shown().querySelector('h2'))

function nameOf(element: Element): string {
  return element.getAttribute('aria-label') ?? clean(element)
}

function button(name: string, within: Element = document.body): HTMLElement {
  const found = [...within.querySelectorAll('button')].find(
    (candidate) => nameOf(candidate) === name && !candidate.closest('[inert]'),
  )
  if (!found) throw new Error(`no button called ${name}`)
  return found as HTMLElement
}

function buttonNames(within: Element): string[] {
  return [...within.querySelectorAll('button')]
    .filter((candidate) => !candidate.closest('[inert]'))
    .map(nameOf)
}

function row(label: string, app = 'Gmail'): Element {
  const found = [
    ...container.querySelectorAll(
      `ul[aria-label="${app} accounts"] li[data-status]`,
    ),
  ].find((item) =>
    [...item.querySelectorAll('span')].some((span) => clean(span) === label),
  )
  if (!found) throw new Error(`no row for ${label}`)
  return found
}

function fire(target: EventTarget, type: string, details = {}) {
  const event = new Event(type, { bubbles: true, cancelable: true })
  target.dispatchEvent(Object.assign(event, details))
  return event
}

async function click(target: HTMLElement) {
  await act(async () => {
    target.focus()
    const click = fire(target, 'click', { detail: 1 })
    // linkedom doesn't submit a form from its button.
    const form = target.closest('form')
    if (form && target.getAttribute('type') === 'submit') {
      if (!click.defaultPrevented) fire(form, 'submit')
    }
  })
  await settle()
}

async function press(key: string, details = {}) {
  await act(async () => {
    fire(document.activeElement ?? document.body, 'keydown', {
      key,
      ...details,
    })
  })
  await settle()
}

const field = () =>
  shown().querySelector('input[type="text"]') as HTMLInputElement

async function type(value: string) {
  await act(async () => {
    // React ignores a value set through the field itself: it can't tell it
    // from its own. The prototype's setter is how typing looks to it.
    Object.getOwnPropertyDescriptor(
      Object.getPrototypeOf(field()),
      'value',
    )?.set?.call(field(), value)
    fire(field(), 'input')
  })
}

function radio(access: 'read' | 'read_and_change'): HTMLInputElement {
  return shown().querySelector(`input[value="${access}"]`) as HTMLInputElement
}

async function choose(access: 'read' | 'read_and_change') {
  await act(async () => {
    radio(access).checked = true
    fire(radio(access), 'click')
  })
}

const chosen = () =>
  (['read', 'read_and_change'] as const).filter((a) => radio(a).checked)

function refusal(status: number, code: string) {
  // The message is the server's, and none of it may reach the page.
  return new ApiResponseError(new Response(null, { status }), {
    code,
    message: 'internal: do not show',
  })
}

const alertText = () => clean(shown().querySelector('[role="alert"]'))

const CONTINUE = 'Continue to sign in'

// ---------------------------------------------------------------------------

describe('connecting from More apps', () => {
  it('tests that the label, the access and this tab are sent', async () => {
    await mount()
    await click(button('Connect Slack'))
    expect(heading()).toBe('Connect Slack')
    expect(chosen()).toEqual(['read_and_change'])

    await click(button('Use the label work'))
    await choose('read')
    reply = {
      ...overview,
      request: {
        id: 'req_new',
        connector: 'slack',
        label: 'work',
        access: 'read',
        askedAt: '2026-12-26T09:00:00Z',
        status: 'authorizing',
      },
    }
    await click(button(CONTINUE))
    expect(sent).toEqual([
      [
        'create',
        { connector: 'slack', label: 'work', access: 'read', tabId: TAB_ID },
      ],
    ])
    expect(heading()).toBe('Waiting for you to finish signing in')
  })

  it('tests that a label is checked as it is typed, and a bad one is never sent', async () => {
    await mount()
    await click(button('Connect Slack'))
    expect(alertText()).toBe('')

    for (const [typed, problem] of [
      ['My Work', 'Use only lowercase letters, numbers and hyphens.'],
      ['2nd', 'Start with a letter.'],
      ['a'.repeat(25), 'Use 24 characters or fewer.'],
    ] as const) {
      await type(typed)
      expect(alertText()).toBe(problem)
      expect(field().getAttribute('aria-invalid')).toBe('true')
      await click(button(CONTINUE))
      expect(document.activeElement).toBe(field())
    }
    await type('')
    await click(button(CONTINUE))
    expect(alertText()).toBe('Give the account a label.')
    expect(sent).toEqual([])
  })

  it('tests that a label already on this app is caught, by the page or by the server', async () => {
    await mount()
    await click(button('Add another account to Gmail'))
    // Suggestions that are taken aren't suggested.
    expect(buttonNames(shown())).not.toContain('Use the label work')
    await type('work')
    expect(alertText()).toBe(
      '“work” is already used for Gmail. Pick another label.',
    )
    await click(button(CONTINUE))
    expect(sent).toEqual([])

    await type('office')
    reply = refusal(409, 'label_taken')
    await click(button(CONTINUE))
    expect(sent).toHaveLength(1)
    expect(alertText()).toBe(
      '“office” is already used for Gmail. Pick another label.',
    )
    expect(field().getAttribute('aria-invalid')).toBe('true')
    expect(document.activeElement).toBe(field())

    // Another label takes the refusal away.
    await type('office-2')
    expect(alertText()).toBe('')
  })

  for (const [status, code, line] of [
    [
      409,
      'request_open',
      'Another sign-in is open. Finish or cancel it first.',
    ],
    [
      422,
      'limit_reached',
      'Slack already has 5 of 5 accounts. Disconnect one to add another.',
    ],
    [403, 'not_entitled', 'This needs the ultrafast plan.'],
    [
      503,
      'provider_unreachable',
      'The service behind your apps can’t be reached. Try again.',
    ],
    [503, 'not_set_up', 'Connectors are off on this computer.'],
    [
      500,
      'internal',
      'That didn’t work. Check that BrowserOS is running, then try again.',
    ],
  ] as const) {
    it(`tests that ${code} is told in the page's own words and keeps what was typed`, async () => {
      await mount()
      await click(button('Connect Slack'))
      await type('team')
      reply = refusal(status, code)
      await click(button(CONTINUE))
      expect(alertText()).toBe(line)
      expect(field().value).toBe('team')
      expect(clean(shown())).not.toContain('internal')
    })
  }

  it('tests that a second press while the first is on its way sends nothing', async () => {
    await mount()
    await click(button('Connect Slack'))
    await type('team')
    let finish: (next: ConnectorsOverview) => void = () => undefined
    reply = new Promise((resolve) => {
      finish = resolve
    })
    await click(button(CONTINUE))
    await click(button('Opening sign-in'))
    await click(button('Cancel'))
    await act(async () => finish(fixture('request-authorizing')))
    await settle()
    expect(sent).toHaveLength(1)
  })
})

describe('what is said before the sign-in', () => {
  it('tests that it names both pages, and read only adds its line', async () => {
    await mount()
    await click(button('Add another account to Gmail'))
    expect(clean(shown())).toContain(
      'Next you’ll see Composio, the service Neo uses, then Google. Google’s page may name Composio too. Check which account it shows before you allow it. Agents can’t see these pages.',
    )
    const readOnly = 'Google may list more than this. Read only is Neo’s rule.'
    expect(clean(shown())).not.toContain(readOnly)
    await choose('read')
    expect(clean(shown())).toContain(readOnly)
    // What the app will grant isn't known here, so nothing claims it.
    expect(clean(shown())).not.toMatch(/grant|permission|scope/i)
  })

  it('tests that the provider is named by the server and another app by its own name', async () => {
    overview = { ...fixture('accounts'), providerName: 'Another provider' }
    await mount()
    await click(button('Connect Slack'))
    expect(clean(shown())).toContain(
      'Next you’ll see Another provider, the service Neo uses, then Slack.',
    )
    expect(clean(shown())).not.toContain('Composio')
  })
})

describe('asked by an agent', () => {
  it('tests that the dialog is open already, with the label fixed and who asked and why', async () => {
    await mount('request-asked')
    expect(heading()).toBe('Connect Google Calendar')
    expect(document.activeElement).toBe(shown().querySelector('h2'))
    expect(field().value).toBe('work')
    expect(field().hasAttribute('readOnly')).toBe(true)
    expect(clean(shown())).toContain(
      'Claude Code asked: Block the showtime on your work calendar',
    )
    expect(clean(shown().querySelector('ul')).replace(/\s/g, '')).toBe(
      'officeoffice@example.test',
    )
    expect(clean(shown())).toContain(
      'If that’s the one, choose Not now and tell Claude Code to use “office”.',
    )
  })

  it('tests that Not now declines, and Continue answers with the access and this tab', async () => {
    await mount('request-asked')
    reply = fixture('ended-cancelled')
    await click(button('Not now'))
    expect(sent).toEqual([['cancel', 'req_asked_1']])
    expect(dialog()).toBeNull()

    await act(async () => root.render(null))
    sent = []
    await mount('request-asked')
    reply = fixture('request-authorizing')
    await choose('read')
    await click(button(CONTINUE))
    expect(sent).toEqual([
      ['confirm', 'req_asked_1', { access: 'read', tabId: TAB_ID }],
    ])
  })

  it('tests that Escape puts it away without an answer, and the page keeps a way back', async () => {
    await mount('request-asked')
    await press('Escape')
    expect(dialog()).toBeNull()
    expect(sent).toEqual([])

    // A poll that brings nothing new doesn't bring it back either.
    await poll(fixture('request-asked'))
    expect(dialog()).toBeNull()
    expect(clean(container)).toContain('An account is waiting for your answer')
    await click(button('Continue'))
    expect(heading()).toBe('Connect Google Calendar')
  })

  it('tests that a link to the request opens it, and closing drops the link', async () => {
    await mount('request-asked')
    await press('Escape')
    await act(async () => root.render(null))
    await mount('request-asked', '/connectors?request=req_asked_1')
    expect(heading()).toBe('Connect Google Calendar')
    await press('Escape')
    expect(dialog()).toBeNull()
    expect(address).toBe('/connectors')
  })

  it('tests that a link to a request that is over opens nothing', async () => {
    await mount('ended-cancelled', '/connectors?request=req_ended_cancelled')
    expect(dialog()).toBeNull()
    expect(clean(container)).toContain('Google Calendar isn’t connected')
  })

  it('tests that an app the overview does not list is still called by its name', async () => {
    overview = withRequest('request-asked', { connector: 'notion' })
    await mount()
    expect(heading()).toBe('Connect Notion')
  })
})

describe('an ask that arrives while the page is already open', () => {
  const LINK = '/connectors?request=req_asked_1'
  const title = () => container.querySelector('h1')
  const open = () => mount('accounts', '/connectors', <Sidebar />)

  it('tests that the first ask opens its form, and its link brings it back, on the same page', async () => {
    await open()
    const before = title()
    expect(before).not.toBeNull()
    expect(dialog()).toBeNull()

    await sidebarPoll(fixture('request-asked'))
    expect(heading()).toBe('Connect Google Calendar')
    expect(field().value).toBe('work')
    expect(clean(shown())).toContain('Block the showtime on your work calendar')

    await press('Escape')
    expect(dialog()).toBeNull()
    await follow(LINK)
    expect(heading()).toBe('Connect Google Calendar')
    expect(title()).toBe(before)
    expect(sent).toEqual([])
  })

  it('tests that a link opens the form before the sidebar has heard of the ask', async () => {
    await open()
    const before = title()
    overview = fixture('request-asked')
    await follow(LINK)
    expect(heading()).toBe('Connect Google Calendar')
    expect(field().value).toBe('work')
    expect(title()).toBe(before)
    expect(pageReads).toBe(2)
  })

  it('tests that the next ask surfaces after the first one is over', async () => {
    await open()
    await sidebarPoll(fixture('request-asked'))
    reply = fixture('ended-cancelled')
    await click(button('Not now'))
    expect(dialog()).toBeNull()

    await sidebarPoll(
      withRequest('request-asked', { id: 'req_asked_2', connector: 'notion' }),
    )
    expect(heading()).toBe('Connect Notion')
    await follow('/connectors?request=req_asked_2')
    expect(heading()).toBe('Connect Notion')
  })

  it('tests that a page read that failed is made again at the next poll', async () => {
    await open()
    pageReadFails = true
    await sidebarPoll(fixture('request-asked'))
    expect(dialog()).toBeNull()

    pageReadFails = false
    await sidebarPoll(fixture('request-asked'))
    expect(heading()).toBe('Connect Google Calendar')
  })

  it('tests that polls without a new ask never make the page read', async () => {
    await open()
    expect(pageReads).toBe(1)
    for (let count = 0; count < 3; count += 1) {
      await sidebarPoll(fixture('accounts'))
    }
    expect(pageReads).toBe(1)

    // A link to a request that is over is looked up once, then left alone.
    await follow('/connectors?request=req_over')
    expect(pageReads).toBe(2)
    for (let count = 0; count < 3; count += 1) {
      await sidebarPoll(fixture('accounts'))
    }
    // Longer than the poll of an open request, which must not have started.
    await settle(2200)
    expect(pageReads).toBe(2)
    expect(dialog()).toBeNull()
  })
})

describe('while signing in', () => {
  it('tests that waiting says so, and opening again sends the same access and nothing else', async () => {
    overview = withRequest('request-authorizing', { access: 'read' })
    await mount()
    expect(heading()).toBe('Waiting for you to finish signing in')
    expect(clean(shown())).toContain(
      'Neo opened the sign-in page in another tab.',
    )
    await click(button('Open sign-in again'))
    expect(sent).toEqual([
      ['confirm', 'req_auth_1', { access: 'read', tabId: TAB_ID }],
    ])
    reply = fixture('ended-cancelled')
    await click(button('Cancel'))
    expect(sent.at(-1)).toEqual(['cancel', 'req_auth_1'])
    expect(dialog()).toBeNull()
  })

  for (const [name, id, access] of [
    ['request-paused-closed', 'req_paused_closed_1', 'read_and_change'],
    ['request-paused-no-window', 'req_paused_window_1', 'read'],
  ] as const) {
    it(`tests that ${name} says so and can be opened again`, async () => {
      await mount(name)
      expect(heading()).toBe('The sign-in page was closed')
      expect(clean(shown())).toContain('Nothing was connected.')
      await click(button('Open sign-in again'))
      expect(sent).toEqual([['confirm', id, { access, tabId: TAB_ID }]])
    })
  }

  it('tests that a failure is told for its own request and not for the next one', async () => {
    await mount('request-authorizing')
    reply = refusal(503, 'provider_unreachable')
    await click(button('Open sign-in again'))
    expect(alertText()).toBe(
      'The service behind your apps can’t be reached. Try again.',
    )
    await poll(fixture('request-asked'))
    expect(heading()).toBe('Connect Google Calendar')
    expect(alertText()).toBe('')
  })

  it('tests that a pause with no access on record asks for it instead of picking one', async () => {
    overview = withRequest('request-paused-closed', { access: undefined })
    await mount()
    expect(heading()).toBe('Connect Google Calendar')
    expect(buttonNames(shown())).not.toContain('Open sign-in again')
  })

  it('tests that a dialog put away comes back when the sign-in moves on', async () => {
    await mount('request-authorizing')
    await press('Escape')
    expect(clean(container)).toContain('Waiting for you to finish signing in')
    await poll(fixture('request-paused-closed'))
    expect(heading()).toBe('The sign-in page was closed')
  })

  it('tests that the page asks again every two seconds, and stops when the request is over', async () => {
    await mount('request-authorizing')
    const before = reads
    await settle(2100)
    expect(reads).toBe(before + 1)

    overview = fixture('ended-failed')
    await settle(2100)
    const last = reads
    expect(last).toBeGreaterThan(before + 1)
    await settle(2300)
    expect(reads).toBe(last)
  }, 15_000)

  it('tests that nothing is polled without a request', async () => {
    await mount('accounts')
    const before = reads
    await settle(2300)
    expect(reads).toBe(before)
  }, 10_000)
})

describe('how it comes out', () => {
  /** Gmail as work, connected by the request the page was following. */
  function connected(label: string, address: string): ConnectorsOverview {
    const base = fixture('accounts')
    const [gmail] = base.connectors
    if (!gmail) throw new Error('the fixture has no connector')
    return {
      ...base,
      connectors: [
        {
          ...gmail,
          accounts: [
            ...gmail.accounts,
            {
              id: 'acc_new',
              label,
              address,
              addressConfirmed: true,
              status: 'connected',
              access: 'read',
              connectedAt: '2026-12-26T09:10:00Z',
            },
          ],
        },
      ],
    }
  }
  const following = (askedBy?: string) =>
    withRequest('request-authorizing', {
      connector: 'gmail',
      label: 'office',
      askedBy,
    })

  it('tests that a finished sign-in closes the dialog, shows the row and says so once', async () => {
    overview = following()
    await mount()
    await poll(connected('office', 'office@example.test'))
    expect(dialog()).toBeNull()
    expect(clean(row('office'))).toContain('office@example.test')
    expect(toasts).toEqual([
      expect.objectContaining({
        title: 'Connected Gmail as office · office@example.test',
      }),
    ])
    expect(toasts[0]?.description).toBeUndefined()
    await poll(overview)
    expect(toasts).toHaveLength(1)
  })

  it('tests that an agent that asked may need a word', async () => {
    overview = following('Claude Code')
    await mount()
    await poll(connected('office', 'office@example.test'))
    expect(toasts[0]?.description).toBe(
      'If Claude Code stopped waiting, tell it to continue.',
    )
  })

  it('tests that an address already under another label is said at that moment', async () => {
    overview = following()
    await mount()
    await poll(connected('office', 'work@example.test'))
    expect(heading()).toBe('That account is already connected')
    expect(clean(shown())).toContain(
      'work@example.test is saved as “work” too. Agents can use it under each label.',
    )
    await click(button('Done'))
    expect(dialog()).toBeNull()
    expect(sent).toEqual([])
  })

  for (const [status, title, line] of [
    ['failed', 'Sign-in didn’t finish', 'Nothing was connected.'],
    [
      'timed_out',
      'Google Calendar isn’t connected',
      'The sign-in ran out of time. Nothing was connected.',
    ],
  ] as const) {
    it(`tests that ${status} is told in the dialog and never as a refusal`, async () => {
      await mount('request-authorizing')
      await poll(endedAs(status))
      expect(heading()).toBe(title)
      expect(clean(shown())).toContain(line)
      expect(clean(document.body)).not.toMatch(/declined|refused|denied/i)

      await click(button('Try again'))
      expect(heading()).toBe('Connect Google Calendar')
      expect(field().value).toBe('work')
      await click(button('Cancel'))
      // The card stays once the dialog has told it.
      expect(clean(container)).toContain(title)
      expect(sent).toEqual([])
    })
  }

  it('tests that an ending nobody was looking at is announced on the page', async () => {
    await mount('request-authorizing')
    await press('Escape')
    await poll(endedAs('failed'))
    expect(dialog()).toBeNull()
    const said = [...container.querySelectorAll('[role="status"]')].map(clean)
    expect(said.filter(Boolean)).toEqual(['Sign-in didn’t finish'])
  })
})

describe('the card of a request that ended', () => {
  for (const [name, title, line] of [
    [
      'ended-cancelled',
      'Google Calendar isn’t connected',
      'Claude Code asked to connect Google Calendar as work · declined',
    ],
    [
      'ended-timed-out',
      'Google Calendar isn’t connected',
      'Claude Code asked to connect Google Calendar as work · timed out',
    ],
    [
      'ended-failed',
      'Sign-in didn’t finish',
      'Claude Code asked to connect Google Calendar as work',
    ],
  ] as const) {
    it(`tests that ${name} says what happened`, async () => {
      await mount(name)
      expect(dialog()).toBeNull()
      const card = button('Dismiss').parentElement?.parentElement
      expect(clean(card)).toBe(`${title}${line}DismissContinue`)
    })
  }

  it('tests that Continue starts a request for the same app and label', async () => {
    await mount('ended-failed')
    await click(button('Continue'))
    expect(field().value).toBe('work')
    expect(field().hasAttribute('readOnly')).toBe(true)
    reply = fixture('request-authorizing')
    await click(button(CONTINUE))
    expect(sent).toEqual([
      [
        'create',
        {
          connector: 'googlecalendar',
          label: 'work',
          access: 'read_and_change',
          tabId: TAB_ID,
        },
      ],
    ])
  })

  it('tests that Dismiss clears it by its id', async () => {
    await mount('ended-timed-out')
    const { ended } = overview
    reply = { ...overview, ended: null }
    await click(button('Dismiss'))
    expect(sent).toEqual([['cancel', ended?.id]])
    expect(clean(container)).not.toContain('timed out')
  })

  it('tests that a card that could not be dismissed stays and says why', async () => {
    await mount('ended-failed')
    reply = refusal(500, 'internal')
    await click(button('Dismiss'))
    expect(clean(container.querySelector('[role="alert"]'))).toBe(
      'That didn’t work. Check that BrowserOS is running, then try again.',
    )
    expect(clean(container)).toContain('Sign-in didn’t finish')
  })
})

describe('reconnecting', () => {
  it('tests that it sends the account, the chosen access and this tab, for that row only', async () => {
    await mount('accounts')
    const sibling = row('work').outerHTML
    await click(button('Reconnect personal on Gmail'))
    expect(heading()).toBe('Reconnect Gmail')
    expect(field().value).toBe('personal')
    expect(field().hasAttribute('readOnly')).toBe(true)
    expect(chosen()).toEqual(['read'])

    await choose('read_and_change')
    await click(button(CONTINUE))
    expect(sent).toEqual([
      [
        'create',
        {
          accountId: 'acc_gmail_personal',
          access: 'read_and_change',
          tabId: TAB_ID,
        },
      ],
    ])
    expect(row('work').outerHTML).toBe(sibling)
  })
})

describe('which account came back', () => {
  const QUESTIONS = [
    {
      name: 'both addresses',
      request: {},
      says: [
        'You signed in to a different account',
        '“work” was old@example.test. This is new@example.test.',
      ],
    },
    {
      name: 'only the old address',
      request: {
        question: 'same_account',
        signedIn: { confirmed: false },
      },
      says: [
        'Is this the same account as before?',
        '“work” was old@example.test. Neo couldn’t read the address you just signed in with.',
      ],
    },
    {
      name: 'only the new address, unconfirmed',
      request: {
        question: 'same_account',
        previous: { confirmed: false },
        signedIn: { address: 'new@example.test', confirmed: false },
      },
      says: [
        'This is new@example.test (unconfirmed). Neo doesn’t know which address “work” had.',
      ],
    },
    {
      name: 'neither address',
      request: {
        question: 'same_account',
        previous: { confirmed: false },
        signedIn: { confirmed: false },
      },
      says: ['Neo couldn’t read the address.'],
    },
  ] satisfies {
    name: string
    request: Partial<ConnectorConnectRequest>
    says: string[]
  }[]
  for (const { name, request, says } of QUESTIONS) {
    it(`tests that it is asked with ${name}`, async () => {
      overview = withRequest('request-confirm-different', request)
      await mount()
      for (const words of says) expect(clean(shown())).toContain(words)
      expect(clean(shown())).toContain(
        'Agents will use this account every time they’re told “work”.',
      )
      expect(clean(shown())).toMatch(/“work” was first connected on \w+ \w+\./)
      expect(chosen()).toEqual([])
    })
  }

  for (const [question, answer, sameAccount] of [
    ['request-confirm-different', 'Use this account', false],
    ['request-confirm-same', 'Same account', true],
    ['request-confirm-same', 'A different account', false],
  ] as const) {
    it(`tests that “${answer}” needs an access first, then sends both together`, async () => {
      await mount(question)
      const id = overview.request?.id
      await click(button(answer))
      expect(sent).toEqual([])
      expect(alertText()).toBe('Choose what agents may do with it first.')

      await choose('read')
      expect(alertText()).toBe('')
      reply = { ...overview, request: null }
      await click(button(answer))
      expect(sent).toEqual([['confirm', id, { sameAccount, access: 'read' }]])
      expect(dialog()).toBeNull()
    })
  }

  it('tests that signing in again sends the access already on the request, not the one picked here', async () => {
    await mount('request-confirm-different')
    await choose('read')
    await click(button('Sign in again'))
    expect(sent).toEqual([
      [
        'confirm',
        'req_confirm_diff_1',
        { access: 'read_and_change', tabId: TAB_ID },
      ],
    ])
  })

  for (const question of [
    'request-confirm-different',
    'request-confirm-same',
  ]) {
    it(`tests that ${question} can be cancelled`, async () => {
      await mount(question)
      const id = overview.request?.id
      await click(button('Cancel'))
      expect(sent).toEqual([['cancel', id]])
    })
  }
})

describe('an account’s own actions', () => {
  it('tests that another access is sent by itself and the answer is shown', async () => {
    await mount('accounts')
    const control = 'Access for work on Gmail:'
    await click(button(`${control}Can read and change`))
    const next = fixture('accounts')
    const account = next.connectors[0]?.accounts[0]
    if (account) account.access = 'read'
    reply = next
    await click(button('Can read only', row('work')))
    expect(sent).toEqual([['update', 'acc_gmail_work', { access: 'read' }]])
    expect(buttonNames(row('work'))[0]).toBe(`${control}Can read only`)

    // Picking what is already set changes nothing.
    await click(button(`${control}Can read only`))
    await click(button('Can read only', row('work')))
    expect(sent).toHaveLength(1)
  })

  it('tests that an access that was not saved goes back, and says so', async () => {
    await mount('accounts')
    await click(button('Access for work on Gmail:Can read and change'))
    reply = refusal(503, 'not_set_up')
    await click(button('Can read only', row('work')))
    expect(buttonNames(row('work'))[0]).toBe(
      'Access for work on Gmail:Can read and change',
    )
    expect(toasts).toEqual([
      expect.objectContaining({
        title: 'Couldn’t change the access',
        status: 'error',
      }),
    ])
  })

  async function menu(item: string, label = 'work') {
    await click(button(`More for ${label} on Gmail`))
    await click(button(item))
  }

  it('tests that renaming warns, sends the label, and shows the new row', async () => {
    await mount('accounts')
    await menu('Rename')
    expect(heading()).toBe('Rename work on Gmail')
    expect(clean(shown())).toContain(
      'Scripts and instructions that say “work” won’t find this account after you rename it.',
    )
    expect(field().value).toBe('work')
    await type('office')
    const next = fixture('accounts')
    const account = next.connectors[0]?.accounts[0]
    if (account) account.label = 'office'
    reply = next
    await click(button('Rename', shown()))
    expect(sent).toEqual([['update', 'acc_gmail_work', { label: 'office' }]])
    expect(dialog()).toBeNull()
    expect(clean(row('office'))).toContain('work@example.test')
  })

  it('tests that a label in use is said on the field, by the page or by the server', async () => {
    await mount('accounts')
    await menu('Rename')
    await type('personal')
    await click(button('Rename', shown()))
    expect(sent).toEqual([])
    expect(alertText()).toBe(
      '“personal” is already used for Gmail. Pick another label.',
    )

    await type('office')
    reply = refusal(409, 'label_taken')
    await click(button('Rename', shown()))
    expect(alertText()).toBe(
      '“office” is already used for Gmail. Pick another label.',
    )
    expect(document.activeElement).toBe(field())
  })

  it('tests that Check address sends one request and says what came back', async () => {
    await mount('accounts')
    await menu('Check address')
    expect(sent).toEqual([['check', 'acc_gmail_work']])
    expect(toasts).toEqual([
      expect.objectContaining({
        title: 'Address confirmed',
        description: 'work@example.test',
      }),
    ])
  })

  it('tests that disconnecting says what it does first, and Cancel sends nothing', async () => {
    await mount('accounts')
    await menu('Disconnect')
    expect(heading()).toBe('Disconnect work from Gmail?')
    const facts = [...shown().querySelectorAll('li')].map(clean)
    expect(facts).toEqual([
      'Agents lose work@example.test now.',
      'Anything already sent or changed stays.',
      'To remove the permission at Google too, open your Google Account’s security page and look for Composio.',
    ])
    await click(button('Cancel'))
    expect(dialog()).toBeNull()
    expect(sent).toEqual([])
    expect(document.activeElement).toBe(button('More for work on Gmail'))

    await menu('Disconnect')
    reply = fixture('removing')
    await click(button('Disconnect', shown()))
    expect(sent).toEqual([['disconnect', 'acc_gmail_work']])
    expect(dialog()).toBeNull()
  })

  it('tests that focus goes to the list when the row left with its button', async () => {
    await mount('accounts')
    await menu('Disconnect')
    reply = fixture('ready-empty')
    await click(button('Disconnect', shown()))
    expect(clean(document.activeElement)).toBe('Your apps')
  })

  it('tests that an account being removed offers nothing', async () => {
    await mount('removing')
    expect(buttonNames(row('old-work'))).toEqual([])
    expect(buttonNames(row('work')).length).toBeGreaterThan(0)
  })

  it('tests that an expired account offers no address check', async () => {
    await mount('accounts')
    await click(button('More for personal on Gmail'))
    const items = document.querySelector('[data-morph-popover-portal]')
    expect(items && buttonNames(items)).toEqual(['Rename', 'Disconnect'])
  })
})

describe('no more accounts', () => {
  it('tests that a full app and a plan each have their own last row and send nothing', async () => {
    await mount('limit-reached')
    const last = () =>
      container.querySelector('ul[aria-label="Gmail accounts"] > li:last-child')
    expect(clean(last())).toBe(
      '5 of 5 accounts. Disconnect one to add another.',
    )
    expect(last()?.querySelector('button, a')).toBeNull()
    await act(async () => root.render(null))

    await mount('plan-required')
    expect(clean(last())).toContain('Add another account')
    expect(last()?.querySelector('button')).toBeNull()
    expect(last()?.querySelector('a')?.getAttribute('href')).toBe('/pro')
    expect(sent).toEqual([])
  })
})

describe('connecting from the full list of apps', () => {
  const tiles = () => [
    ...container.querySelectorAll('section[aria-label="More apps"] li'),
  ]

  /** Every app there is, 150 of them, in the catalog fixture's order. */
  async function mountAll(name = 'ready-empty', beside?: ReactNode) {
    catalog = JSON.parse(
      readFileSync(join(FIXTURES, 'connectors-catalog-ready.json'), 'utf8'),
    ) as ConnectorsCatalog
    await mount(name, '/connectors', beside)
    return catalog.apps
  }

  it('tests that a tile opens the dialog for its app, and closing gives the tile focus back', async () => {
    await mountAll()
    await click(button('Connect HubSpot'))
    expect(clean(shown().querySelector('h2'))).toContain('HubSpot')
    expect(document.activeElement).toBe(field())
    await press('Escape')
    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(button('Connect HubSpot'))
  })

  it('tests that focus goes to the list’s heading when connecting took the tile away', async () => {
    const apps = await mountAll()
    const hubspot = apps.find(({ id }) => id === 'hubspot')
    if (!hubspot) throw new Error('the fixture has no HubSpot')
    await click(button('Connect HubSpot'))
    const [account] = fixture('accounts').connectors[0]?.accounts ?? []
    if (!account) throw new Error('the fixture has no account')
    await type(account.label)
    reply = {
      ...fixture('ready-empty'),
      connectors: [
        { ...hubspot, addAccount: 'allowed', accounts: [account] },
        ...fixture('ready-empty').connectors,
      ],
    }
    await click(button('Continue to sign in', shown()))
    expect(sent).toEqual([
      ['create', expect.objectContaining({ connector: 'hubspot' })],
    ])
    expect(dialog()).toBeNull()
    expect(buttonNames(container)).not.toContain('Connect HubSpot')
    expect(clean(document.activeElement)).toBe('Your apps')
  })

  it('tests that Tab goes from the search to each tile in order, then the button, which hands over to the first new tile', async () => {
    const apps = await mountAll()
    const stops = () =>
      [...container.querySelectorAll('a[href], button, input')]
        .filter((stop) => !stop.closest('[inert]'))
        .map((stop) => stop.getAttribute('aria-label') ?? clean(stop))
    const connects = apps.map(({ name }) => `Connect ${name}`)
    expect(stops().slice(0, 122)).toEqual([
      '',
      ...connects.slice(0, 120),
      'Show all 150 apps',
    ])

    await click(button('Show all 150 apps'))
    expect(document.activeElement).toBe(
      button(connects[120] as string) as Element,
    )
    expect(
      tiles().indexOf(document.activeElement?.closest('li') as Element),
    ).toBe(120)
    expect(stops().slice(0, 151)).toEqual(['', ...connects])
  })

  it('tests that neither the sidebar’s poll nor a change to an account reads the list', async () => {
    await mountAll('accounts', <Sidebar />)
    expect(catalogReads).toBe(1)
    const before = pageReads
    await sidebarPoll(fixture('accounts'))
    await sidebarPoll(fixture('accounts'))
    expect(pageReads).toBe(before)
    await poll(fixture('accounts'))
    expect(catalogReads).toBe(1)
    expect(tiles()).toHaveLength(120)
  })

  it('tests that the sidebar by itself never asks for the list', async () => {
    client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    await act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <Sidebar />
        </QueryClientProvider>,
      )
    })
    await settle()
    expect([reads, pageReads, catalogReads]).toEqual([1, 0, 0])
  })
})

/**
 * The plan can start or end while the page stays in front, and so can an
 * outage. The page doesn't poll, so the sidebar's poll brings the word.
 */
describe('connectors going off and on under an open page', () => {
  const NEEDS_PLAN = 'hosted-needs-plan'
  const LISTS = ['api', 'connectors-catalog']
  const apps = () =>
    [...container.querySelectorAll('section h2')].map((title) => clean(title))
  const page = () => clean(container)
  const search = () =>
    container.querySelector('input[type="search"]') as HTMLInputElement
  const said = () =>
    [...container.querySelectorAll('p[role="status"]')]
      .map(clean)
      .filter(Boolean)

  function everyApp(): ConnectorsCatalog {
    return JSON.parse(
      readFileSync(join(FIXTURES, 'connectors-catalog-ready.json'), 'utf8'),
    ) as ConnectorsCatalog
  }

  async function searchFor(value: string) {
    await act(async () => {
      search().value = value
      fire(search(), 'input')
    })
    await settle(300)
  }

  async function open(name = 'accounts') {
    catalog = everyApp()
    await mount(name, '/connectors', <Sidebar />)
  }

  const show = (beside: ReactNode) =>
    act(async () => {
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={['/connectors']}>
            <Sidebar />
            {beside}
          </MemoryRouter>
        </QueryClientProvider>,
      )
    })
  /** Goes to another page. The sidebar stays, and so does the query cache. */
  const leave = () => show(null)
  const comeBack = () => show(<Connectors />)

  const LATER = { id: 'later', name: 'Later', summary: 'Added since.' }

  /** Keeps the page's own reads waiting. The sidebar's poll answers as before. */
  function holdReads() {
    let release: (list: ConnectorsCatalog) => void = () => undefined
    const list = new Promise<ConnectorsCatalog>((resolve) => {
      release = resolve
    })
    catalog = list as unknown as ConnectorsCatalog
    pageReadWaits = list.then(() => {
      pageReadWaits = undefined
    })
    return { release: (next: ConnectorsCatalog) => release(next) }
  }

  function expectNoApps() {
    expect(apps()).toEqual([])
    expect(container.querySelectorAll('li')).toHaveLength(0)
    expect(search()).toBeNull()
    expect(page()).not.toMatch(/example\.test|Slack|Gmail|Couldn’t/)
  }

  for (const [name, says] of [
    [NEEDS_PLAN, 'Get ultrafast'],
    ['not-set-up', 'Connectors aren’t available'],
  ] as const) {
    it(`tests that ${name} takes every app off the page at the next poll`, async () => {
      await open()
      expect(apps()).toEqual(['Your apps', 'More apps · 148'])
      expect(pageReads).toBe(1)

      await sidebarPoll(fixture(name))
      expectNoApps()
      expect(page()).toContain(says)
      expect(pageReads).toBe(2)
      expect(client.getQueryData(LISTS)).toBeUndefined()

      // It has caught up, so further polls ask for nothing.
      const before = catalogReads
      await sidebarPoll(fixture(name))
      await sidebarPoll(fixture(name))
      expect([pageReads, catalogReads]).toEqual([2, before])
    })
  }

  it('tests that apps don’t wait on the page’s own read, which can fail', async () => {
    await open()
    pageReadFails = true
    await sidebarPoll(fixture(NEEDS_PLAN))
    expect(apps()).toEqual([])
    expect(page()).toContain('Get ultrafast')
    expect(page()).not.toContain('example.test')

    // Asked again at the next poll, and then it is settled.
    const before = pageReads
    pageReadFails = false
    await sidebarPoll(fixture(NEEDS_PLAN))
    expect(pageReads).toBe(before + 1)
    expectNoApps()
  })

  it('tests that a plan that comes back shows a new list and new matches, never the ones from before', async () => {
    await open()
    await searchFor('jira')
    expect(page()).toContain('Jira')
    await searchFor('')
    await sidebarPoll(fixture(NEEDS_PLAN))

    let arrive: () => void = () => undefined
    const later = { ...everyApp(), apps: everyApp().apps.slice(0, 20) }
    catalog = new Promise<ConnectorsCatalog>((resolve) => {
      arrive = () => resolve(later)
    }) as unknown as ConnectorsCatalog
    const before = catalogReads
    await sidebarPoll(fixture('accounts'))
    expect(catalogReads).toBe(before + 1)
    // Only what the new overview brought, until the new list is here.
    expect(apps()).toEqual(['Your apps', 'More apps'])
    expect(tileNames()).toEqual(['Slack'])

    await act(async () => arrive())
    await settle()
    expect(apps()).toEqual(['Your apps', 'More apps · 18'])
    expect(clean(row('work'))).toContain('work@example.test')
  })

  const tileNames = () =>
    [
      ...container.querySelectorAll('section[aria-label="More apps"] button'),
    ].map((tile) => nameOf(tile).replace('Connect ', ''))

  it('tests that getting the plan opens the apps without a click or a reload', async () => {
    catalog = undefined
    await mount(NEEDS_PLAN, '/connectors', <Sidebar />)
    expectNoApps()

    catalog = everyApp()
    await sidebarPoll(fixture('ready-empty'))
    expect(apps()).toEqual(['Your apps', 'More apps · 150'])
    expect(page()).not.toContain('Get ultrafast')
    expect(page()).toContain('Included with ultrafast.')
  })

  it('tests that an outage a poll brings keeps the saved accounts, and the list is read again after it', async () => {
    await open()
    await sidebarPoll({ ...fixture('accounts'), setup: 'unreachable' })
    expect(apps()).toEqual(['Your apps'])
    expect(page()).toContain('Couldn’t check your apps')
    expect(clean(row('work'))).toContain('work@example.test')
    expect(clean(row('personal'))).toContain('personal@example.test')
    expect(page()).not.toContain('Get ultrafast')

    const before = catalogReads
    await sidebarPoll(fixture('accounts'))
    expect(apps()).toEqual(['Your apps', 'More apps · 148'])
    expect(catalogReads).toBe(before + 1)
  })

  it('tests that someone coming back to the page never sees the apps of a plan that ended meanwhile', async () => {
    await open()
    await leave()
    await sidebarPoll(fixture(NEEDS_PLAN))
    expect(pageReads).toBe(1)

    // Without this read the page has only its cache and the poll to go by.
    pageReadFails = true
    await comeBack()
    expect(apps()).toEqual([])
    expect(page()).toContain('Get ultrafast')
    await settle()
    expect(apps()).toEqual([])
    expect(client.getQueryData(LISTS)).toBeUndefined()
  })

  /**
   * The plan ends and is back again while the page is closed, within the ten
   * minutes a list is kept. Before and after look alike to the page, so only
   * what was seen in between can say that its lists are from another time.
   */
  describe('while the page is closed', () => {
    /** Someone else's plan year: other featured apps, accounts and list. */
    function renewed(): ConnectorsOverview {
      const next = fixture('accounts')
      const gmail = next.connectors.find(({ id }) => id === 'gmail')
      return {
        ...next,
        connectors: [
          ...(gmail
            ? [{ ...gmail, accounts: gmail.accounts.slice(0, 1) }]
            : []),
          NOTION,
        ],
      }
    }
    const OLD = /Slack|Jira|personal@example/

    for (const [name, off] of [
      ['ended', NEEDS_PLAN],
      ['was not on offer', 'not-set-up'],
    ] as const) {
      it(`tests that nothing from before is on screen again after the plan ${name} and came back`, async () => {
        await open()
        await searchFor('jira')
        expect(page()).toContain('Jira')
        await searchFor('')
        await leave()

        const [pagesBefore, listsBefore] = [pageReads, catalogReads]
        await sidebarPoll(fixture(off))
        await sidebarPoll(renewed())
        // The closed page asks for nothing, whatever the poll brings.
        expect([pageReads, catalogReads]).toEqual([pagesBefore, listsBefore])

        // Neither of the page's own reads answers, so all it has is its cache.
        const { release } = holdReads()
        await comeBack()
        expect(page()).not.toMatch(OLD)
        expect(tileNames()).toEqual(['Notion'])
        expect(clean(row('work'))).toContain('work@example.test')

        await act(async () => release({ ...everyApp(), apps: [LATER] }))
        await settle()
        expect(apps()).toEqual(['Your apps', 'More apps · 1'])
        expect(tileNames()).toEqual(['Later'])
        expect(page()).not.toMatch(OLD)
        // One read of each, as for anyone who opens the page.
        expect([pageReads, catalogReads]).toEqual([
          pagesBefore + 1,
          listsBefore + 1,
        ])
      })
    }

    it('tests that a read still on its way when the page closed can’t bring the old list back', async () => {
      const { release } = holdReads()
      await mount('accounts', '/connectors', <Sidebar />)
      await leave()
      await sidebarPoll(fixture(NEEDS_PLAN))
      await act(async () => release(everyApp()))
      await settle()
      await sidebarPoll(renewed())

      // It never got as far as an overview, so this is a first visit again.
      const later = holdReads()
      await comeBack()
      expect(apps()).toEqual([])
      expect(page()).not.toMatch(OLD)
      await act(async () => later.release({ ...everyApp(), apps: [LATER] }))
      await settle()
      expect(tileNames()).toEqual(['Later'])
      expect(page()).not.toMatch(OLD)
    })

    it('tests that the page’s own late word that the plan ended counts too', async () => {
      await open()
      const { release } = holdReads()
      await act(async () => {
        void client.refetchQueries({ queryKey: ['api', 'connectors', 'page'] })
      })
      await leave()
      overview = fixture(NEEDS_PLAN)
      await act(async () => release(everyApp()))
      await settle()
      expect(client.getQueryData(LISTS)).toBeUndefined()
    })

    it('tests that an outage meanwhile keeps the list to show, and has it read again', async () => {
      await open()
      await leave()
      const before = catalogReads
      await sidebarPoll({ ...fixture('accounts'), setup: 'unreachable' })
      await sidebarPoll(fixture('accounts'))
      expect(catalogReads).toBe(before)

      const { release } = holdReads()
      await comeBack()
      expect(apps()).toEqual(['Your apps', 'More apps · 148'])
      await act(async () => release({ ...everyApp(), apps: [LATER] }))
      await settle()
      expect(catalogReads).toBe(before + 1)
      expect(tileNames()).toEqual(['Later'])
    })

    it('tests that a visit elsewhere with nothing changed still uses the list again', async () => {
      await open()
      await leave()
      const before = catalogReads
      await sidebarPoll(fixture('accounts'))
      await sidebarPoll(fixture('accounts'))
      await comeBack()
      await settle()
      expect(apps()).toEqual(['Your apps', 'More apps · 148'])
      expect(catalogReads).toBe(before)
    })
  })

  for (const [name, says] of [
    [NEEDS_PLAN, 'Get ultrafast'],
    ['not-set-up', 'Connectors aren’t available'],
  ] as const) {
    it(`tests that a fallback search observing ${name} clears accounts and tiles before any poll arrives`, async () => {
      catalog = undefined
      await mount('accounts', '/connectors', <Sidebar />)
      const pagesBefore = pageReads
      const readsBefore = reads

      overview = fixture(name)
      await searchFor('slack')

      // Cleared immediately on the search reply without waiting for a poll or extra idle/page reads.
      expect(page()).toContain(says)
      expectNoApps()
      expect(page()).not.toContain('Couldn’t search')
      expect(pageReads).toBe(pagesBefore)
      expect(reads).toBe(readsBefore)
      expect(client.getQueryData(LISTS)).toBeUndefined()
      expect(
        client.getQueryData<ConnectorsOverview>(['api', 'connectors'])?.hosted,
      ).toBe(fixture(name).hosted)

      // Subsequent matching polls stay quiet.
      await sidebarPoll(fixture(name))
      expect(pageReads).toBe(pagesBefore)
      expectNoApps()

      // When the plan returns, the page recovers cleanly with the kept search
      // applied to the fresh list, and clearing it shows every app and account.
      catalog = everyApp()
      await sidebarPoll(fixture('accounts'))
      expect(search().value).toBe('slack')
      expect(apps()).toEqual(['More apps · 1'])
      expect(page()).toContain('Slack')

      await searchFor('')
      expect(apps()).toEqual(['Your apps', 'More apps · 148'])
      expect(clean(row('work'))).toContain('work@example.test')
    })
  }

  it('tests that a fallback search observing an isolated outage stays retryable and keeps accounts', async () => {
    catalog = undefined
    await mount('accounts', '/connectors', <Sidebar />)
    overview = { ...fixture('accounts'), setup: 'unreachable' }
    await searchFor('slack')
    expect(page()).toContain('Couldn’t search for “slack”.')
    expect(search()).not.toBeNull()
    expect(clean(row('work'))).toContain('work@example.test')
    expect(page()).not.toContain('Get ultrafast')

    overview = fixture('accounts')
    await click(button('Try again'))
    expect(page()).not.toContain('Couldn’t search')
    expect(page()).toContain('Slack')
  })

  it('tests that an older poll never undoes what the page has read since', async () => {
    await open()
    await act(async () => {
      client.setQueryData(['api', 'connectors'], fixture(NEEDS_PLAN), {
        updatedAt: Date.now() - 60_000,
      })
    })
    await settle()
    expect(apps()).toEqual(['Your apps', 'More apps · 148'])
    expect(pageReads).toBe(1)
  })

  it('tests that dialogs about an app close with it, send nothing, and leave focus on what is there now', async () => {
    const openers: [string, () => Promise<void>][] = [
      ['connect', () => click(button('Connect Slack'))],
      ['reconnect', () => click(button('Reconnect personal on Gmail'))],
      [
        'rename',
        async () => {
          await click(button('More for work on Gmail'))
          await click(button('Rename'))
        },
      ],
      [
        'disconnect',
        async () => {
          await click(button('More for work on Gmail'))
          await click(button('Disconnect'))
        },
      ],
    ]
    for (const [name, opens] of openers) {
      await open()
      await opens()
      expect([name, dialog() !== null]).toEqual([name, true])
      await sidebarPoll(fixture(NEEDS_PLAN))
      expect([name, dialog() !== null]).toEqual([name, false])
      expect(clean(document.activeElement)).toBe('Connect your apps')

      // The plan coming back doesn't bring the dialog back with it.
      await sidebarPoll(fixture('accounts'))
      expect([name, dialog() !== null]).toEqual([name, false])
      await act(async () => root.render(null))
    }
    expect(sent).toEqual([])
  })

  it('tests that an open sign-in goes with the plan, without a word that it was refused', async () => {
    await open('request-authorizing')
    expect(heading()).toBe('Waiting for you to finish signing in')
    await sidebarPoll(fixture(NEEDS_PLAN))
    expect(dialog()).toBeNull()
    expect(page()).not.toMatch(/isn’t connected|declined|Sign-in didn’t/)
    expect(toasts).toEqual([])
    expect(sent).toEqual([])
  })

  it('tests that a change refused because connectors are off brings the page up to date', async () => {
    await open()
    await click(button('Connect Slack'))
    await click(button('Use the label work'))
    reply = refusal(503, 'not_set_up')
    overview = fixture(NEEDS_PLAN)
    await click(button(CONTINUE))
    expect(sent).toHaveLength(1)
    expect(dialog()).toBeNull()
    expectNoApps()
    expect(clean(document.activeElement)).toBe('Connect your apps')
  })

  it('tests that each change is said once by a screen reader, and opening the page is not a change', async () => {
    await open()
    expect(said()).toEqual([])
    await sidebarPoll(fixture(NEEDS_PLAN))
    expect(said()).toEqual(['Connectors are off. They come with ultrafast.'])
    await sidebarPoll(fixture('accounts'))
    expect(said()).toEqual(['Your apps are ready.'])

    // The outage's own card is an alert, so nothing is said beside it.
    await sidebarPoll({ ...fixture('accounts'), setup: 'unreachable' })
    expect(said()).toEqual([])
    expect(container.querySelectorAll('[role="alert"]')).toHaveLength(1)
  })
})

describe('keyboard and screen readers', () => {
  const DIALOGS = [
    'request-asked',
    'request-authorizing',
    'request-paused-closed',
    'request-paused-no-window',
    'request-confirm-different',
    'request-confirm-same',
  ]
  for (const name of DIALOGS) {
    it(`tests that ${name} is named by its heading, starts there, and keeps Tab inside`, async () => {
      await mount(name)
      const title = shown().querySelector('h2')
      expect(shown().getAttribute('aria-labelledby')).toBe(title?.id as string)
      expect(document.activeElement).toBe(title)

      const stops = [...shown().querySelectorAll<HTMLElement>('button, input')]
      for (const stop of stops) {
        expect(stop.hasAttribute('disabled')).toBe(false)
        const classes = `${stop.className} ${stop.closest('label')?.className}`
        expect(classes).toMatch(/focus-visible:ring/)
      }
      stops.at(-1)?.focus()
      await press('Tab')
      expect(document.activeElement).toBe(stops[0] as Element)
      await press('Tab', { shiftKey: true })
      expect(document.activeElement).toBe(stops.at(-1) as Element)

      await press('Escape')
      expect(dialog()).toBeNull()
      expect(sent).toEqual([])
    })
  }

  it('tests that closing gives focus back to the button that opened it', async () => {
    await mount('accounts')
    await click(button('Connect Slack'))
    expect(document.activeElement).toBe(field())
    await press('Escape')
    expect(document.activeElement).toBe(button('Connect Slack'))
  })

  it('tests that a step that changes by itself is said once: its title by focus, the rest by one region', async () => {
    await mount('request-authorizing')
    const region = shown().querySelector('[role="status"]')
    await poll(fixture('request-paused-closed'))
    // The same node with new words, or a screen reader stays quiet.
    expect(shown().querySelector('[role="status"]')).toBe(region)
    expect(shown().querySelectorAll('[role="status"]')).toHaveLength(1)
    expect(clean(region)).toBe('Nothing was connected.')
    expect(document.activeElement).toBe(
      [...shown().querySelectorAll('h2')].at(-1) as Element,
    )
    expect(clean(document.activeElement)).toBe('The sign-in page was closed')
  })

  it('tests that a dialog, which is drawn outside the page, stays out of session recordings', async () => {
    await mount('request-asked')
    expect(shown().closest('.ph-no-capture')).not.toBeNull()
  })
})
