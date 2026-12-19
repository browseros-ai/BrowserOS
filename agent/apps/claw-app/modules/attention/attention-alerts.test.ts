import { afterEach, describe, expect, it, mock } from 'bun:test'
import type { OpenHelp } from './attention.helpers'
import {
  createAttentionAlerts,
  showTestNotification,
  TEST_NOTIFICATION_ID,
} from './attention-alerts'

const help: OpenHelp = {
  requestId: 'req-1',
  sessionId: 's1',
  browserTabId: 7,
  title: 'Codex needs you to sign in to netflix.com',
  message:
    'Open the netflix.com page, do what it needs, then hand control back.',
  requestedAt: 1,
}

const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'chrome')
afterEach(() => {
  if (descriptor) Object.defineProperty(globalThis, 'chrome', descriptor)
  else Reflect.deleteProperty(globalThis, 'chrome')
})

/** A browser with the extension APIs the alerts use, recording each call. */
function stubChrome(withNative: boolean, nativeRequests = true) {
  const calls: string[] = []
  const created: chrome.notifications.NotificationOptions[] = []
  const chrome = {
    runtime: { getURL: (path: string) => path, lastError: undefined },
    notifications: {
      create: async (
        id: string,
        options: chrome.notifications.NotificationOptions,
      ) => {
        created.push(options)
        calls.push(`notify ${id}`)
        return id
      },
      clear: mock(async (id: string) => {
        calls.push(`clear ${id}`)
        return true
      }),
    },
    tabs: { get: async () => ({ windowId: 3 }) },
    windows: {
      update: async (_id: number, info: { drawAttention?: boolean }) =>
        calls.push(`drawAttention ${info.drawAttention}`),
    },
    action: {
      setBadgeBackgroundColor: async () => {},
      setBadgeTextColor: async () => {},
      setBadgeText: async ({ text }: { text: string }) =>
        calls.push(`toolbar "${text}"`),
      setTitle: async () => {},
    },
    browserOS: withNative
      ? {
          requestAttention: (
            options: { critical?: boolean },
            done: (requested: boolean) => void,
          ) => {
            calls.push(`dock bounce critical=${options.critical}`)
            done(nativeRequests)
          },
          cancelAttention: (done: () => void) => {
            calls.push('dock bounce stop')
            done()
          },
          setDockBadge: (text: string, done: () => void) => {
            calls.push(`dock badge "${text}"`)
            done()
          },
        }
      : {},
  }
  Object.defineProperty(globalThis, 'chrome', {
    configurable: true,
    writable: true,
    value: chrome,
  })
  return { calls, created, clear: chrome.notifications.clear }
}

describe('showTestNotification', () => {
  it('matches help alert persistence without adding task buttons', async () => {
    const { created } = stubChrome(true)
    await createAttentionAlerts().show(help)
    await showTestNotification()

    expect(created.map((options) => options.requireInteraction)).toEqual([
      true,
      true,
    ])
    expect(created[1]?.buttons).toBeUndefined()
  })

  it('clears and resends only the sample without a dock bounce', async () => {
    const { calls } = stubChrome(true)
    await showTestNotification()
    await showTestNotification()

    expect(calls).toEqual([
      `clear ${TEST_NOTIFICATION_ID}`,
      `notify ${TEST_NOTIFICATION_ID}`,
      `clear ${TEST_NOTIFICATION_ID}`,
      `notify ${TEST_NOTIFICATION_ID}`,
    ])
  })

  it('still requests a sample if clearing the previous one fails', async () => {
    const { calls, clear } = stubChrome(true)
    clear.mockRejectedValueOnce(new Error('clear failed'))

    await showTestNotification()

    expect(calls).toEqual([`notify ${TEST_NOTIFICATION_ID}`])
  })
})

describe('createAttentionAlerts', () => {
  it('keeps the dock bouncing and badged through BrowserOS when it can', async () => {
    const { calls } = stubChrome(true)
    const alerts = createAttentionAlerts()

    await alerts.show(help)
    await alerts.setCount(1)
    await alerts.setCount(0)

    expect(calls).toEqual([
      'notify req-1',
      'dock bounce critical=true',
      'dock badge "1"',
      'toolbar "1"',
      'dock badge ""',
      'dock bounce stop',
      'toolbar ""',
    ])
  })

  it('flashes the window where BrowserOS cannot bounce the dock', async () => {
    const { calls } = stubChrome(true, false)
    const alerts = createAttentionAlerts()

    await alerts.show(help)

    expect(calls).toEqual([
      'notify req-1',
      'dock bounce critical=true',
      'drawAttention true',
    ])
  })

  it('falls back to one bounce of the window on older builds', async () => {
    const { calls } = stubChrome(false)
    const alerts = createAttentionAlerts()

    await alerts.show(help)
    await alerts.clear(help.requestId, help.browserTabId)

    expect(calls).toEqual([
      'notify req-1',
      'drawAttention true',
      'clear req-1',
      'drawAttention false',
    ])
  })
})
