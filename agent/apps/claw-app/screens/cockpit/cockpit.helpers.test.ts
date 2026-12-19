import { describe, expect, it } from 'bun:test'
import type { SessionBrowserTab, SessionSummary } from '@browseros/claw-api'
import {
  colorForSlug,
  formatRelative,
  partOfDay,
  profilePhrase,
  roundTimeSaved,
  sessionsToLiveCards,
  siteOf,
  taskProfilePhrase,
} from './cockpit.helpers'

function browserTab(over: Partial<SessionBrowserTab> = {}): SessionBrowserTab {
  return {
    browserTabId: 101,
    url: 'https://example.com/foo',
    title: 'Example',
    firstActivityAt: 1_000,
    lastActivityAt: 1_000,
    lastToolName: 'navigate',
    toolCount: 1,
    recentTools: [{ name: 'navigate', at: 1_000 }],
    ...over,
  }
}

function liveSession(over: Partial<SessionSummary> = {}): SessionSummary {
  return {
    sessionId: 'session-1',
    profileId: 'profile-shared',
    slug: 'codex',
    label: 'Codex',
    name: 'Research BrowserClaw',
    harness: 'Codex',
    color: '#0254ec',
    startedAt: 100,
    durationMs: 10,
    dispatchCount: 1,
    toolSequence: ['navigate'],
    status: 'live',
    errorCount: 0,
    live: { state: 'active', browserTabs: [browserTab()] },
    ...over,
  }
}

describe('profilePhrase', () => {
  it.each([
    [undefined, 'In another profile'],
    ['', 'In another profile'],
    ['Work', 'In your Work profile'],
    ['  Work   ', 'In your Work profile'],
    ['Wo\u202Erk', 'In your Work profile'],
    ['\u2066Work\u0000   Team\u2069', 'In your Work Team profile'],
    ['<b>Work</b>', 'In your <b>Work</b> profile'],
    ['Person 2', 'In your Person 2 profile'],
    [
      'Client accounts, North America renewals',
      'In your Client accounts, North America renewals profile',
    ],
    ['  ', 'In another profile'],
    ['Default', 'In a profile named ‘Default’'],
    ['default', 'In a profile named ‘default’'],
    ['Work profile', 'In your Work profile'],
    ['Test Profile', 'In your Test Profile'],
    ['عمل', 'In your عمل profile'],
  ])('describes %s without changing the stored name', (name, expected) => {
    expect(profilePhrase(name).text).toBe(expected)
  })
})

describe('taskProfilePhrase', () => {
  const original = browserTab()
  const named = (name: string) => browserTab({ browserProfile: { name } })
  it('counts distinct visible names across all tabs and stays quiet for Default', () => {
    expect(taskProfilePhrase([])).toBeNull()
    expect(taskProfilePhrase([original])).toBeNull()
    expect(taskProfilePhrase([original, named('Work')])?.text).toBe(
      'In your Work profile',
    )
    expect(
      taskProfilePhrase([named('Wo\u202Erk'), named(' Work ')])?.text,
    ).toBe('In your Work profile')
    expect(
      taskProfilePhrase([named('Work'), named('Home'), original])?.text,
    ).toBe('In 2 other profiles')
    expect(taskProfilePhrase([named('')])?.text).toBe('In another profile')
  })
})

describe('siteOf', () => {
  it('returns the host without leading www', () => {
    expect(siteOf('https://www.example.com/foo')).toBe('example.com')
    expect(siteOf('https://docs.google.com/sheets/abc')).toBe('docs.google.com')
  })

  it('falls back to the raw URL for invalid input', () => {
    expect(siteOf('not a url')).toBe('not a url')
  })
})

describe('formatRelative', () => {
  it('formats seconds, minutes, hours, and days', () => {
    expect(formatRelative(95_000, 100_000)).toBe('5s ago')
    expect(formatRelative(0, 60_000)).toBe('1m ago')
    expect(formatRelative(0, 3_600_000)).toBe('1h ago')
    expect(formatRelative(0, 24 * 3_600_000)).toBe('1d ago')
  })
})

describe('display fallbacks', () => {
  it('keeps slug colors deterministic', () => {
    expect(colorForSlug('finance')).toBe(colorForSlug('finance'))
    expect(colorForSlug('travel')).toMatch(/^#[0-9A-F]{6}$/i)
  })
})

describe('sessionsToLiveCards', () => {
  it('keeps the browser profile separate from the shared agent', () => {
    const cards = sessionsToLiveCards(
      [undefined, 'Default', 'Team'].map((name, i) =>
        liveSession({
          sessionId: String(i),
          browserProfile: { name: 'Saved' },
          live: {
            state: 'active',
            browserTabs: [
              browserTab({ browserProfile: name ? { name } : undefined }),
            ],
          },
        }),
      ),
    )
    expect(
      cards.map((card) => [
        card.label,
        card.browserTabs[0].browserProfile?.name,
      ]),
    ).toEqual([
      ['Codex', undefined],
      ['Codex', 'Default'],
      ['Codex', 'Team'],
    ])
  })

  it('keeps two same-profile sessions as distinct cards and Stop identities', () => {
    const cards = sessionsToLiveCards([
      liveSession({ sessionId: 'session-a', startedAt: 100 }),
      liveSession({ sessionId: 'session-b', startedAt: 200 }),
    ])

    expect(cards.map((card) => card.sessionId)).toEqual([
      'session-a',
      'session-b',
    ])
    expect(cards.map((card) => card.profileId)).toEqual([
      'profile-shared',
      'profile-shared',
    ])
  })

  it('keeps a dispatch-backed zero-tab live session as an idle card', () => {
    const [card] = sessionsToLiveCards([
      liveSession({
        sessionId: 'session-empty',
        dispatchCount: 1,
        toolSequence: ['name_session'],
        live: { state: 'idle', browserTabs: [] },
      }),
    ])

    expect(card).toMatchObject({
      sessionId: 'session-empty',
      state: 'idle',
      selectedTab: null,
      browserTabs: [],
      toolCount: 0,
      recentTools: [],
    })
  })

  it('merges a multi-tab count and chronological recent-tool trail', () => {
    const [card] = sessionsToLiveCards([
      liveSession({
        live: {
          state: 'active',
          browserTabs: [
            browserTab({
              browserTabId: 101,
              toolCount: 2,
              recentTools: [
                { name: 'navigate', at: 100 },
                { name: 'snapshot', at: 300 },
              ],
            }),
            browserTab({
              browserTabId: 102,
              toolCount: 2,
              recentTools: [
                { name: 'read', at: 200 },
                { name: 'act', at: 400 },
              ],
            }),
          ],
        },
      }),
    ])

    expect(card.browserTabs).toHaveLength(2)
    expect(card.toolCount).toBe(4)
    expect(card.recentTools.map((tool) => tool.name)).toEqual([
      'navigate',
      'read',
      'snapshot',
      'act',
    ])
  })

  it('elects the freshest activity-bearing browser tab', () => {
    const [card] = sessionsToLiveCards([
      liveSession({
        live: {
          state: 'active',
          browserTabs: [
            browserTab({ browserTabId: 101, lastActivityAt: 1_000 }),
            browserTab({ browserTabId: 102, lastActivityAt: 2_000 }),
            browserTab({
              browserTabId: 100,
              firstActivityAt: undefined,
              lastActivityAt: undefined,
            }),
          ],
        },
      }),
    ])

    expect(card.selectedTab?.browserTabId).toBe(102)
  })

  it('falls back deterministically by browser tab id without activity', () => {
    const [card] = sessionsToLiveCards([
      liveSession({
        live: {
          state: 'idle',
          browserTabs: [
            browserTab({
              browserTabId: 202,
              firstActivityAt: undefined,
              lastActivityAt: undefined,
            }),
            browserTab({
              browserTabId: 201,
              firstActivityAt: undefined,
              lastActivityAt: undefined,
            }),
          ],
        },
      }),
    ])

    expect(card.selectedTab?.browserTabId).toBe(201)
  })

  it('keeps a sticky browser tab while present, then re-elects when it disappears', () => {
    const initial = liveSession({
      live: {
        state: 'active',
        browserTabs: [
          browserTab({ browserTabId: 101, lastActivityAt: 1_000 }),
          browserTab({ browserTabId: 102, lastActivityAt: 2_000 }),
        ],
      },
    })
    const [sticky] = sessionsToLiveCards([initial], {
      stickySelection: new Map([['session-1', 101]]),
    })
    expect(sticky.selectedTab?.browserTabId).toBe(101)

    const [reElected] = sessionsToLiveCards(
      [
        liveSession({
          live: {
            state: 'active',
            browserTabs: [
              browserTab({ browserTabId: 102, lastActivityAt: 2_000 }),
              browserTab({ browserTabId: 103, lastActivityAt: 3_000 }),
            ],
          },
        }),
      ],
      { stickySelection: new Map([['session-1', 101]]) },
    )
    expect(reElected.selectedTab?.browserTabId).toBe(103)
  })

  it('uses parent session identity and existing fallbacks', () => {
    const [card] = sessionsToLiveCards([
      liveSession({
        profileId: 'profile-parent',
        slug: 'parent-slug',
        label: '',
        harness: undefined,
        color: undefined,
      }),
    ])

    expect(card).toMatchObject({
      profileId: 'profile-parent',
      label: 'parent-slug',
      color: colorForSlug('parent-slug'),
    })
  })

  it('sorts cards by session start and session id, never activity recency', () => {
    const cards = sessionsToLiveCards([
      liveSession({ sessionId: 'session-c', startedAt: 200 }),
      liveSession({ sessionId: 'session-b', startedAt: 100 }),
      liveSession({ sessionId: 'session-a', startedAt: 100 }),
    ])

    expect(cards.map((card) => card.sessionId)).toEqual([
      'session-a',
      'session-b',
      'session-c',
    ])
  })
})

describe('partOfDay', () => {
  it('switches at 5:00, 12:00 and 17:00 local time', () => {
    expect(partOfDay(4)).toBe('evening')
    expect(partOfDay(5)).toBe('morning')
    expect(partOfDay(11)).toBe('morning')
    expect(partOfDay(12)).toBe('afternoon')
    expect(partOfDay(16)).toBe('afternoon')
    expect(partOfDay(17)).toBe('evening')
  })
})

describe('roundTimeSaved', () => {
  it('uses hours from one hour up, minutes below, and nothing under a minute', () => {
    expect(roundTimeSaved(30.4 * 3_600_000)).toEqual({
      amount: 30,
      unit: 'hour',
    })
    expect(roundTimeSaved(3_600_000)).toEqual({ amount: 1, unit: 'hour' })
    expect(roundTimeSaved(59 * 60_000)).toEqual({ amount: 59, unit: 'minute' })
    expect(roundTimeSaved(20_000)).toBeNull()
  })
})
