import { afterEach, describe, expect, it, spyOn } from 'bun:test'
import type { OpenHelp } from './attention.helpers'
import { createAttentionAlerts } from './attention-alerts'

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
  const chrome = {
    runtime: { getURL: (path: string) => path, lastError: undefined },
    notifications: {
      create: async (id: string) => calls.push(`notify ${id}`),
      clear: async (id: string) => calls.push(`clear ${id}`),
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
  return calls
}

describe('createAttentionAlerts', () => {
  it('logs failed notifications and still flashes the window', async () => {
    const calls = stubChrome(false)
    const error = new Error('notification denied')
    const warning = spyOn(console, 'warn').mockImplementation(() => {})
    try {
      Object.assign(chrome.notifications, {
        create: async () => {
          throw error
        },
      })
      await createAttentionAlerts().show(help)
      expect(warning).toHaveBeenCalledWith(
        'Could not show human help notification',
        help.requestId,
        error,
      )
      expect(calls).toEqual(['drawAttention true'])
    } finally {
      warning.mockRestore()
    }
  })

  it('keeps dock attention until the last request is cleared', async () => {
    const calls = stubChrome(true)
    const alerts = createAttentionAlerts()
    await alerts.show(help)
    await alerts.show({ ...help, requestId: 'req-2' })
    await alerts.clear('req-2', help.browserTabId)
    expect(calls.filter((call) => call === 'dock bounce stop')).toEqual([])
    await alerts.clear(help.requestId, help.browserTabId)
    expect(calls.filter((call) => call === 'dock bounce stop')).toEqual([
      'dock bounce stop',
    ])
  })

  it('clears dock attention after an in-flight show', async () => {
    const calls = stubChrome(true)
    const alerts = createAttentionAlerts()
    await Promise.all([
      alerts.show(help),
      alerts.clear(help.requestId, help.browserTabId),
    ])
    expect(calls.filter((call) => call.startsWith('dock bounce'))).toEqual([
      'dock bounce critical=true',
      'dock bounce stop',
    ])
  })

  it('keeps the dock bouncing and badged through BrowserOS when it can', async () => {
    const calls = stubChrome(true)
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
    const calls = stubChrome(true, false)
    const alerts = createAttentionAlerts()

    await alerts.show(help)

    expect(calls).toEqual([
      'notify req-1',
      'dock bounce critical=true',
      'drawAttention true',
    ])
  })

  it('falls back to one bounce of the window on older builds', async () => {
    const calls = stubChrome(false)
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
