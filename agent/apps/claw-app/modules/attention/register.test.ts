import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import type { ConnectorsOverview, SessionSummary } from '@browseros/claw-api'
import { registerAttention } from './register'

const FIXTURES = join(
  import.meta.dir,
  '../../../../contracts/claw-api/fixtures',
)

function fixture(name: string): ConnectorsOverview {
  return JSON.parse(readFileSync(join(FIXTURES, `${name}.json`), 'utf8'))
}

const SERVER = 'http://127.0.0.1:9200'
const ASK_ID = 'req_asked_1'
const PAGE = `chrome-extension://neo/newtab.html#/connectors?request=${ASK_ID}`

const helpSession = {
  sessionId: 'session-1',
  slug: 'codex',
  label: 'Codex',
  live: {
    state: 'active',
    browserTabs: [],
    helpRequest: {
      requestId: 'help-1',
      reason: 'Enter the code',
      browserTabId: 7,
      url: 'https://www.netflix.com/login',
      requestedAt: 100,
      kind: 'login',
    },
  },
} as unknown as SessionSummary

type Listener<T extends unknown[]> = (...args: T) => void

/** The worker's browser and server: what it raised, opened and sent. */
let raised: Map<string, chrome.notifications.NotificationOptions>
let announcements: number
let badge: string
let opened: string[]
let requests: string[]
let overview: ConnectorsOverview
let sessions: SessionSummary[]
let tickStream: () => void
let onAlarm: Listener<[{ name: string }]>
let onClicked: Listener<[string]>
let onButton: Listener<[string, number]>

const saved = new Map(
  ['chrome', 'fetch'].map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

/** Lets every read, write and store access the worker started settle. */
async function settle() {
  for (let turn = 0; turn < 20; turn++) {
    await new Promise((resolve) => setTimeout(resolve, 0))
  }
}

beforeEach(async () => {
  raised = new Map()
  announcements = 0
  badge = ''
  opened = []
  requests = []
  overview = fixture('connectors-request-asked')
  sessions = []
  let stored: Record<string, unknown> = {}
  const encoder = new TextEncoder()

  define('fetch', async (input: string | Request, init?: RequestInit) => {
    const request = new Request(input, init)
    const { pathname } = new URL(request.url)
    if (pathname === '/api/v1/help/events') {
      const body = new ReadableStream<Uint8Array>({
        start(controller) {
          tickStream = () =>
            controller.enqueue(encoder.encode('event: help\ndata: {}\n\n'))
        },
      })
      return new Response(body)
    }
    requests.push(`${request.method} ${pathname}`)
    if (pathname.endsWith('/cancel')) {
      if (pathname.includes('/connectors/requests/')) {
        overview = fixture('connectors-ended-cancelled')
        return Response.json(overview)
      }
      return Response.json({ cancelled: true })
    }
    return Response.json(overview)
  })
  define('chrome', {
    runtime: {
      getURL: (path: string) => `chrome-extension://neo/${path}`,
      getContexts: async () => [],
      lastError: undefined,
    },
    storage: {
      session: {
        get: async () => stored,
        set: async (next: Record<string, unknown>) => {
          stored = { ...stored, ...next }
        },
      },
    },
    alarms: {
      create: async () => {},
      onAlarm: {
        addListener: (listener: typeof onAlarm) => {
          onAlarm = listener
        },
      },
    },
    notifications: {
      create: async (
        id: string,
        options: chrome.notifications.NotificationOptions,
      ) => {
        announcements += 1
        raised.set(id, options)
      },
      clear: async (id: string) => raised.delete(id),
      onClicked: {
        addListener: (listener: typeof onClicked) => {
          onClicked = listener
        },
      },
      onButtonClicked: {
        addListener: (listener: typeof onButton) => {
          onButton = listener
        },
      },
    },
    tabs: {
      get: async () => ({ windowId: 3 }),
      create: async ({ url }: { url: string }) => {
        opened.push(url)
        return { id: 90 }
      },
      update: async (id: number) => {
        opened.push(`focus ${id}`)
        return { id, windowId: 3 }
      },
    },
    windows: {
      update: async () => {},
      getLastFocused: async () => ({ id: 3 }),
    },
    action: {
      setBadgeBackgroundColor: async () => {},
      setBadgeText: async ({ text }: { text: string }) => {
        badge = text
      },
      setTitle: async () => {},
    },
  })

  registerAttention({
    resolveServerBaseUrl: async () => SERVER,
    liveSessions: async () => sessions,
  })
  await settle()
})

afterEach(() => {
  for (const [name, descriptor] of saved) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
})

describe('an agent’s connect ask in the background worker', () => {
  it('raises a notification that names the agent, the app and the reason', () => {
    expect(raised.get(ASK_ID)).toMatchObject({
      title: 'Claude Code needs Google Calendar',
      message: 'Block the showtime on your work calendar',
      buttons: [{ title: 'Open Connectors' }, { title: 'Not now' }],
      requireInteraction: true,
    })
    expect(badge).toBe('1')
  })

  it('reads on a stream tick, not on the idle alarm while the stream stays open, and announces nothing twice', async () => {
    const reads = () =>
      requests.filter((request) => request === 'GET /api/v1/connectors').length
    const atStart = reads()

    onAlarm({ name: 'claw-help-watch' })
    await settle()
    expect(reads()).toBe(atStart)

    tickStream()
    await settle()
    expect(reads()).toBe(atStart + 1)
    expect(announcements).toBe(1)
  })

  it('clears the notification and the badge once the ask has ended', async () => {
    overview = fixture('connectors-ended-timed-out')
    tickStream()
    await settle()
    expect(raised.has(ASK_ID)).toBe(false)
    expect(badge).toBe('')
  })

  it.each([
    ['its first button', () => onButton(ASK_ID, 0)],
    ['a click on the notification', () => onClicked(ASK_ID)],
  ])('opens Connectors on the request from %s', async (_name, press) => {
    press()
    await settle()
    expect(opened).toEqual([PAGE, 'focus 90'])
    expect(raised.has(ASK_ID)).toBe(false)
    expect(requests.some((request) => request.startsWith('POST'))).toBe(false)
  })

  it('declines that request on Not now and leaves the task running', async () => {
    sessions = [helpSession]
    tickStream()
    await settle()
    expect(badge).toBe('2')

    onButton(ASK_ID, 1)
    await settle()

    expect(requests.filter((request) => request.startsWith('POST'))).toEqual([
      `POST /api/v1/connectors/requests/${ASK_ID}/cancel`,
    ])
    expect(opened).toEqual([])
    expect(badge).toBe('1')
    expect([...raised.keys()]).toEqual(['help-1'])
  })

  it('keeps help’s own buttons as they were', async () => {
    sessions = [helpSession]
    tickStream()
    await settle()
    expect(raised.get('help-1')?.buttons).toEqual([
      { title: 'Help now' },
      { title: 'Stop task' },
    ])

    onButton('help-1', 0)
    await settle()
    expect(opened).toEqual(['focus 7'])

    onButton('help-1', 1)
    await settle()
    expect(requests.filter((request) => request.startsWith('POST'))).toEqual([
      'POST /api/v1/sessions/session-1/cancel',
    ])
  })
})
