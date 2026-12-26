import { afterEach, describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import type {
  ConnectorConnectRequest,
  ConnectorsOverview,
  SessionSummary,
} from '@browseros/claw-api'
import {
  attentionTitle,
  badgeText,
  needsYouCount,
  type OpenConnectAsk,
  openConnectAsk,
} from './attention.helpers'
import type { AttentionAlerts } from './attention-alerts'
import { createConnectAsks, openConnectorsPage } from './connect-asks'
import { type Announced, createHelpWatcher } from './help-watcher'

const FIXTURES = join(
  import.meta.dir,
  '../../../../contracts/claw-api/fixtures',
)

function fixture(name: string): ConnectorsOverview {
  return JSON.parse(readFileSync(join(FIXTURES, `${name}.json`), 'utf8'))
}

const asked = fixture('connectors-request-asked')
const nothingOpen = fixture('connectors-accounts')

/** The agent's ask from the contract fixture, moved on to another state. */
function overviewWith(
  over: Partial<ConnectorConnectRequest>,
): ConnectorsOverview {
  if (!asked.request) throw new Error('the fixture has no request')
  return { ...asked, request: { ...asked.request, ...over } }
}

function askIn(overview: ConnectorsOverview): OpenConnectAsk {
  const ask = openConnectAsk(overview)
  if (!ask) throw new Error('expected an ask')
  return ask
}

function session(sessionId: string, withHelp: boolean): SessionSummary {
  return {
    sessionId,
    slug: 'codex',
    label: 'Codex',
    name: 'Task',
    startedAt: 1,
    durationMs: 1,
    dispatchCount: 1,
    toolSequence: [],
    status: 'live',
    errorCount: 0,
    live: {
      state: 'active',
      browserTabs: [],
      ...(withHelp
        ? {
            helpRequest: {
              requestId: `help-${sessionId}`,
              reason: 'Enter the code',
              browserTabId: 7,
              url: 'https://www.netflix.com/login',
              requestedAt: 100,
              kind: 'login' as const,
            },
          }
        : {}),
    },
  }
}

function watcherWithFakes() {
  const calls: string[] = []
  let stored: Announced[] = []
  const alerts: AttentionAlerts = {
    show: async (item) => {
      calls.push(`show ${item.requestId}`)
    },
    clear: async (requestId, tabId) => {
      calls.push(`clear ${requestId} tab ${tabId}`)
    },
    setCount: async (count) => {
      calls.push(`count ${count}`)
    },
  }
  const store = {
    load: async () => stored,
    save: async (next: Announced[]) => {
      stored = next
    },
  }
  const start = () => createHelpWatcher({ alerts, store })
  return { calls, start }
}

describe('openConnectAsk', () => {
  it('says who needs which app, and why in the agent’s words', () => {
    expect(openConnectAsk(asked)).toEqual({
      requestId: 'req_asked_1',
      agent: 'Claude Code',
      title: 'Claude Code needs Google Calendar',
      message: 'Block the showtime on your work calendar',
      reason: 'Block the showtime on your work calendar',
      label: 'work',
      requestedAt: Date.parse('2026-12-26T09:00:00Z'),
      waiting: true,
    })
  })

  it('says what was asked for when the agent gave no reason', () => {
    const ask = askIn(overviewWith({ reason: undefined }))
    expect(ask.message).toBe('It asked to connect Google Calendar as work.')
    expect(ask.reason).toBeUndefined()
  })

  it('ignores a request the person started, and no request at all', () => {
    expect(
      openConnectAsk(fixture('connectors-request-paused-no-window')),
    ).toBeNull()
    expect(openConnectAsk(nothingOpen)).toBeNull()
  })

  it('waits on the person until they sign in, and again when that is closed', () => {
    expect(askIn(overviewWith({ status: 'authorizing' })).waiting).toBe(false)
    expect(askIn(fixture('connectors-request-paused-closed')).waiting).toBe(
      true,
    )
  })
})

describe('needsYouCount', () => {
  it('counts the ask with the open help requests, in the badge and the title', () => {
    const sessions = [session('a', true), session('b', false)]
    const count = needsYouCount(sessions, openConnectAsk(asked))
    expect(count).toBe(2)
    expect(badgeText(count)).toBe('2')
    expect(attentionTitle(count, 'neo')).toBe('(2) Needs you · neo')
  })

  it('leaves out a request the person started and one being signed in to', () => {
    const sessions = [session('a', true)]
    const own = fixture('connectors-request-paused-no-window')
    expect(needsYouCount(sessions, openConnectAsk(own))).toBe(1)
    const signingIn = overviewWith({ status: 'authorizing' })
    expect(needsYouCount(sessions, openConnectAsk(signingIn))).toBe(1)
    expect(needsYouCount([], null)).toBe(0)
  })
})

describe('announcing a connect ask', () => {
  it('announces it once, then clears it when it ends', async () => {
    const { calls, start } = watcherWithFakes()
    const watcher = start()

    await watcher.syncAsk(openConnectAsk(asked))
    await watcher.syncAsk(openConnectAsk(asked))
    await watcher.syncAsk(null)
    await watcher.syncAsk(null)

    expect(calls).toEqual([
      'show req_asked_1',
      'count 1',
      'count 1',
      'clear req_asked_1 tab undefined',
      'count 0',
      'count 0',
    ])
  })

  it('keeps the notification while the person signs in and after a pause', async () => {
    const { calls, start } = watcherWithFakes()
    const watcher = start()

    await watcher.syncAsk(openConnectAsk(asked))
    await watcher.syncAsk(
      openConnectAsk(overviewWith({ status: 'authorizing' })),
    )
    await watcher.syncAsk(
      openConnectAsk(overviewWith({ pausedBy: 'sign_in_closed' })),
    )

    expect(calls).toEqual(['show req_asked_1', 'count 1', 'count 0', 'count 1'])
  })

  it('replaces one ask with the next', async () => {
    const { calls, start } = watcherWithFakes()
    const watcher = start()

    await watcher.syncAsk(openConnectAsk(asked))
    await watcher.syncAsk(openConnectAsk(overviewWith({ id: 'req_2' })))

    expect(calls).toEqual([
      'show req_asked_1',
      'count 1',
      'clear req_asked_1 tab undefined',
      'show req_2',
      'count 1',
    ])
  })

  it('announces an ask first seen while signing in once it waits again', async () => {
    const { calls, start } = watcherWithFakes()
    const watcher = start()

    await watcher.syncAsk(
      openConnectAsk(overviewWith({ status: 'authorizing' })),
    )
    await watcher.syncAsk(
      openConnectAsk(overviewWith({ pausedBy: 'sign_in_closed' })),
    )

    expect(calls).toEqual(['count 0', 'show req_asked_1', 'count 1'])
  })

  it('counts help and the ask together whichever is read, even after a restart', async () => {
    const { calls, start } = watcherWithFakes()
    const before = start()
    await before.syncAsk(openConnectAsk(asked))
    await before.sync([session('a', true)])

    // Only the store survives the worker going to sleep.
    const after = start()
    await after.sync([session('a', true)])
    await after.sync([session('a', false)])
    await after.syncAsk(null)

    expect(calls).toEqual([
      'show req_asked_1',
      'count 1',
      'show help-a',
      'count 2',
      'count 2',
      'clear help-a tab 7',
      'count 1',
      'clear req_asked_1 tab undefined',
      'count 0',
    ])
  })
})

describe('createConnectAsks', () => {
  /** A server whose answers are released by hand, in any order. */
  function heldServer() {
    const reads: PromiseWithResolvers<ConnectorsOverview>[] = []
    const declined: string[] = []
    const seen: (string | null)[] = []
    let decline = async (): Promise<ConnectorsOverview> => nothingOpen
    const asks = createConnectAsks({
      client: async () => ({
        getConnectors: () => {
          const read = Promise.withResolvers<ConnectorsOverview>()
          reads.push(read)
          return read.promise
        },
        cancelConnectorRequest: ({ id }) => {
          declined.push(id)
          return decline()
        },
      }),
      onRead: (ask) => seen.push(ask?.requestId ?? null),
    })
    return {
      asks,
      reads,
      declined,
      seen,
      failDecline: () => {
        decline = async () => {
          throw new Error('404')
        }
      },
    }
  }

  it('does not let a slow read bring back an ask that was declined', async () => {
    const { asks, reads, declined, seen } = heldServer()
    const slow = asks.check()
    await Promise.resolve()

    await asks.decline('req_asked_1')
    reads[0]?.resolve(asked)
    await slow

    expect(declined).toEqual(['req_asked_1'])
    expect(seen).toEqual([null])
  })

  it('applies the newer of two reads when they answer out of order', async () => {
    const { asks, reads, seen } = heldServer()
    const older = asks.check()
    const newer = asks.check()
    await Promise.resolve()

    reads[1]?.resolve(nothingOpen)
    await newer
    reads[0]?.resolve(asked)
    await older

    expect(seen).toEqual([null])
  })

  it('changes nothing while the server is away', async () => {
    const { asks, reads, seen } = heldServer()
    const check = asks.check()
    await Promise.resolve()
    reads[0]?.reject(new Error('unreachable'))
    await check
    expect(seen).toEqual([])
  })

  it('asks what is true now when a decline fails', async () => {
    const { asks, reads, seen, failDecline } = heldServer()
    failDecline()
    const declining = asks.decline('req_asked_1')
    while (reads.length === 0) await Promise.resolve()
    reads[0]?.resolve(nothingOpen)
    await declining
    expect(seen).toEqual([null])
  })
})

describe('openConnectorsPage', () => {
  const COCKPIT = 'chrome-extension://neo/newtab.html'
  const PAGE = `${COCKPIT}#/connectors?request=req_1`
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'chrome')
  afterEach(() => {
    if (descriptor) Object.defineProperty(globalThis, 'chrome', descriptor)
    else Reflect.deleteProperty(globalThis, 'chrome')
  })

  /** A browser whose cockpit tabs show these documents. */
  function browserWith(
    documents: string[],
    options: { noWindow?: boolean } = {},
  ) {
    const calls: string[] = []
    Object.defineProperty(globalThis, 'chrome', {
      configurable: true,
      writable: true,
      value: {
        runtime: {
          getURL: (path: string) => `chrome-extension://neo/${path}`,
          getContexts: async () =>
            documents.map((documentUrl, tabId) => ({ documentUrl, tabId })),
        },
        tabs: {
          create: async ({ url }: { url: string }) => {
            if (options.noWindow) throw new Error('No current window')
            calls.push(`new tab ${url}`)
            return { id: 90 }
          },
          update: async (
            id: number,
            change: { url?: string; active?: boolean },
          ) => {
            calls.push(change.url ? `tab ${id} ${change.url}` : `focus ${id}`)
            return { id, windowId: 3 }
          },
        },
        windows: {
          update: async (id: number) => calls.push(`window ${id}`),
          create: async ({ url }: { url: string }) =>
            calls.push(`new window ${url}`),
        },
      },
    })
    return calls
  }

  it('opens a new tab when no Connectors page is open', async () => {
    const calls = browserWith([COCKPIT, `${COCKPIT}#/audit/connectors`])
    await openConnectorsPage('req_1')
    expect(calls).toEqual([`new tab ${PAGE}`, 'focus 90', 'window 3'])
  })

  it.each([`${COCKPIT}#/connectors`, `${COCKPIT}#/connectors?request=req_0`])(
    'reuses a tab on %s',
    async (url) => {
      const calls = browserWith([COCKPIT, url])
      await openConnectorsPage('req_1')
      expect(calls).toEqual([`tab 1 ${PAGE}`, 'focus 1', 'window 3'])
    },
  )

  it('opens a window when the browser has none', async () => {
    const calls = browserWith([], { noWindow: true })
    await openConnectorsPage('req_1')
    expect(calls).toEqual([`new window ${PAGE}`])
  })
})
