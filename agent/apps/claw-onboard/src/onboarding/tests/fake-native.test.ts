import { afterEach, describe, expect, it } from 'bun:test'
import {
  type BrowserOSImportSource,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
} from '../browseros-onboarding-api'
import { readCombineRun } from '../import-combine'
import {
  COMBINE_FIXTURE,
  COMBINE_FIXTURE_SCRIPT,
  COMBINE_FIXTURE_SOURCES,
  createFakeNative,
  type FakeNativeOptions,
} from './fake-native'

const originalWindow = globalThis.window

function setupHarness(options: Partial<FakeNativeOptions> = {}) {
  const states: BrowserOSOnboardingState[] = []
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      browserosOnboarding: {
        receiveState(state: BrowserOSOnboardingState) {
          states.push(state)
        },
      },
    },
  })
  const fake = createFakeNative({
    sources: COMBINE_FIXTURE_SOURCES,
    ...options,
  })
  return { fake, states }
}

afterEach(() => {
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: originalWindow,
  })
})

describe('K1: destination shape is judged before profile creation policy', () => {
  it('refuses [A->current, B->current, C->new] with invalid_request, not profile_creation_not_allowed', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.B.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
            managedConfirmed: true,
          },
          {
            sourceId: COMBINE_FIXTURE.C.id,
            items: ['bookmarks'],
            destination: { kind: 'new' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_request')
  })
})

describe('K2: size and catalog are judged before the Chrome check', () => {
  it('returns too_many_sources for 9 entries including a non-Chrome source', () => {
    const extraChrome: BrowserOSImportSource[] = Array.from(
      { length: 8 },
      (_, i) => ({
        ...COMBINE_FIXTURE.A,
        id: `src-extra-${i}`,
        profileLabel: `Extra ${i}`,
      }),
    )
    const { fake, states } = setupHarness({
      sources: [...extraChrome, COMBINE_FIXTURE.E],
    })
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [...extraChrome, COMBINE_FIXTURE.E].map((source) => ({
          sourceId: source.id,
          items: ['bookmarks'],
          destination: { kind: 'current' },
        })),
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('too_many_sources')
  })

  it('returns invalid_source when an unlisted id accompanies a non-Chrome source in either order', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: 'unlisted-id',
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.E.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_source')

    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.E.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: 'unlisted-id',
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_source')
  })

  it('returns invalid_request for listed sources when one is non-Chrome', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.E.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_request')
  })
})

describe('K3: retry filters by current allowedItems', () => {
  it('skips pending and failed history items after setAllowedItems(["bookmarks"]) and refuses retry with nothing_to_retry', () => {
    const { fake, states } = setupHarness({
      script: COMBINE_FIXTURE_SCRIPT,
    })
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])

    // Mid-run policy turns off history while A.bookmarks is running
    fake.setAllowedItems(['bookmarks'])
    fake.finish()

    const settled = states.at(-1)
    expect(settled?.status).toBe('partial')
    expect(settled?.batchLimits?.items).toEqual(['bookmarks'])
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'history')).toBe(0)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(0)

    const run = settled ? readCombineRun(settled) : null
    expect(run?.canRetry).toBe(false)
    expect(run?.rows[0]?.lines[1]).toMatchObject({
      item: 'history',
      kind: 'not-copied',
      retryable: false,
    })

    // Forged retry gets nothing_to_retry
    fake.chrome.send(BrowserOSOnboardingMessage.RETRY_IMPORT)
    expect(states.at(-1)?.error?.code).toBe('nothing_to_retry')
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'history')).toBe(0)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(0)
  })

  it('refuses retry for a failed history item when policy later restricts to bookmarks', () => {
    const { fake, states } = setupHarness({
      script: COMBINE_FIXTURE_SCRIPT,
    })
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    fake.finish()
    expect(states.at(-1)?.status).toBe('partial')
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(1)

    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    fake.setAllowedItems(['bookmarks'])
    fake.chrome.send(BrowserOSOnboardingMessage.RETRY_IMPORT)
    expect(states.at(-1)?.error?.code).toBe('nothing_to_retry')
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(1)
  })
})

describe('K4: batch validation precedence', () => {
  const validTwoEntries = [
    {
      sourceId: COMBINE_FIXTURE.A.id,
      items: ['bookmarks'],
      destination: { kind: 'current' },
    },
    {
      sourceId: COMBINE_FIXTURE.D.id,
      items: ['bookmarks'],
      destination: { kind: 'current' },
    },
  ]

  it('rejects missing interaction with user_interaction_required', () => {
    const { fake, states } = setupHarness({ interaction: () => false })
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      { entries: validTwoEntries },
    ])
    expect(states.at(-1)?.error?.code).toBe('user_interaction_required')
  })

  it('rejects overlapping starts with import_in_progress', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      { entries: validTwoEntries },
    ])
    expect(states.at(-1)?.status).toBe('importing')
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      { entries: validTwoEntries },
    ])
    expect(states.at(-1)?.error?.code).toBe('import_in_progress')
  })

  it('rejects starts after kept record, single finished item, or setup ended with batch_already_applied', () => {
    // 3a: after batch kept a record
    {
      const { fake, states } = setupHarness()
      fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
        { entries: validTwoEntries },
      ])
      fake.finish()
      fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
        { entries: validTwoEntries },
      ])
      expect(states.at(-1)?.error?.code).toBe('batch_already_applied')
    }

    // 3b: after single import finished an item
    {
      const { fake, states } = setupHarness()
      fake.chrome.send(BrowserOSOnboardingMessage.START_IMPORT, [
        { sourceId: COMBINE_FIXTURE.A.id, items: ['bookmarks'] },
      ])
      fake.finish()
      expect(states.at(-1)?.canStartBatch).toBe(false)
      fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
        { entries: validTwoEntries },
      ])
      expect(states.at(-1)?.error?.code).toBe('batch_already_applied')
    }

    // 3c: after setup ended via COMPLETE
    {
      const { fake, states } = setupHarness()
      fake.chrome.send(BrowserOSOnboardingMessage.COMPLETE)
      expect(states.at(-1)?.setupState).toBe('preparing')
      expect(states.at(-1)?.canStartBatch).toBe(false)
      fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
        { entries: validTwoEntries },
      ])
      expect(states.at(-1)?.error?.code).toBe('batch_already_applied')
    }
  })

  it('rejects malformed structure and combine:false multi-current batches with invalid_request', () => {
    const { fake, states } = setupHarness()
    const invalidPayloads: unknown[] = [
      undefined,
      { entries: [] },
      // Repeated sourceId
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['history'],
            destination: { kind: 'current' },
          },
        ],
      },
      // Empty items
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: [],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
      // Unknown item name
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['notARealItem'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
      // Missing destination
      {
        entries: [
          { sourceId: COMBINE_FIXTURE.A.id, items: ['bookmarks'] },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
      // Unknown destination kind
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'other' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
      // Lone current entry
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ]

    for (const payload of invalidPayloads) {
      fake.chrome.send(
        BrowserOSOnboardingMessage.START_BATCH_IMPORT,
        payload === undefined ? undefined : [payload],
      )
      expect(states.at(-1)?.error?.code).toBe('invalid_request')
    }

    // combine: false rejects any second current entry
    const legacy = setupHarness({ combine: false })
    legacy.fake.chrome.send(BrowserOSOnboardingMessage.PAGE_READY)
    expect(legacy.states.at(-1)?.capabilities).toEqual([
      'cancelImport',
      'multiProfileImport',
      'retryImport',
      'itemOutcomes',
    ])
    legacy.fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      { entries: validTwoEntries },
    ])
    expect(legacy.states.at(-1)?.error?.code).toBe('invalid_request')
  })

  it('rejects batches exceeding maxEntries with too_many_sources', () => {
    const { fake, states } = setupHarness({ maxEntries: 2 })
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.C.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('too_many_sources')
  })

  it('rejects unlisted sources with invalid_source before non-Chrome invalid_request', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: 'does-not-exist',
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_source')

    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.F.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('invalid_request')
  })

  it('rejects empty post-mask entries with no_supported_items and tracks loginItemsRequested', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['passwords', 'cookies'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('no_supported_items')
    expect(fake.loginItemsRequested).toBe(1)

    // When bookmarks accompany passwords, passwords are masked out and never run, while loginItemsRequested increments
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks', 'passwords'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    fake.finish()
    expect(fake.loginItemsRequested).toBe(2)
    expect(states.at(-1)?.status).toBe('succeeded')
    expect(states.at(-1)?.results?.[0]?.items?.map((i) => i.item)).toEqual([
      'bookmarks',
    ])
  })

  it('rejects unconfirmed managed sources with managed_source_unconfirmed', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.B.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('managed_source_unconfirmed')
  })

  it('rejects new destination entries with profile_creation_not_allowed', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'new', profileName: 'Side' },
          },
        ],
      },
    ])
    expect(states.at(-1)?.error?.code).toBe('profile_creation_not_allowed')
  })
})

describe('fake-native execution, scripts, cancel, reload, refresh, and single interop', () => {
  it('models all 5 FakeItemScript outcomes and retry eligibility accurately', () => {
    const { fake, states } = setupHarness({
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'empty',
          history: 'crash-after-records',
        },
        [COMBINE_FIXTURE.D.id]: {
          bookmarks: 'crash-before-records',
          history: 'unreadable',
        },
      },
    })

    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    fake.finish()

    const settled = states.at(-1)
    expect(settled?.status).toBe('failed')
    expect(settled?.error?.code).toBe('import_failed')
    expect(settled?.results?.[0]?.destination?.retained).toBe(true)
    expect(settled?.results?.[0]?.items).toEqual([
      { item: 'bookmarks', status: 'empty', importedCount: 0 },
      {
        item: 'history',
        status: 'failed',
        reason: 'internal_error',
        importedCount: 1,
      },
    ])
    expect(settled?.results?.[1]?.destination?.retained).toBe(false)
    expect(settled?.results?.[1]?.items).toEqual([
      {
        item: 'bookmarks',
        status: 'failed',
        reason: 'internal_error',
        importedCount: 0,
      },
      {
        item: 'history',
        status: 'failed',
        reason: 'source_unreadable',
        importedCount: 0,
      },
    ])

    // Repair D's items and retry: A.history (crash-after-records) MUST NOT re-run
    fake.repair(COMBINE_FIXTURE.D.id, 'bookmarks')
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    fake.chrome.send(BrowserOSOnboardingMessage.RETRY_IMPORT)
    fake.finish()

    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'history')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'bookmarks')).toBe(2)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(2)
    expect(states.at(-1)?.status).toBe('partial')

    // Now only A.history is failed, with importedCount: 1 -> nothing_to_retry
    fake.chrome.send(BrowserOSOnboardingMessage.RETRY_IMPORT)
    expect(states.at(-1)?.error?.code).toBe('nothing_to_retry')
  })

  it('settles CANCEL_IMPORT in one snapshot and emits nothing when idle', () => {
    const { fake, states } = setupHarness()
    fake.chrome.send(BrowserOSOnboardingMessage.CANCEL_IMPORT)
    expect(states).toHaveLength(0)

    fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.C.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    fake.step() // finishes A.bookmarks, starts C.bookmarks
    expect(states.at(-1)?.progress?.currentSourceId).toBe(COMBINE_FIXTURE.C.id)

    const countBeforeCancel = states.length
    fake.chrome.send(BrowserOSOnboardingMessage.CANCEL_IMPORT)
    expect(states.length).toBe(countBeforeCancel + 1)
    const afterCancel = states.at(-1)
    expect(afterCancel?.status).toBe('partial')
    expect(afterCancel?.results?.map((r) => r.status)).toEqual([
      'succeeded',
      'cancelled',
      'cancelled',
    ])
  })

  it('handles PAGE_READY reload, REFRESH_SOURCES drop/keep, COMPLETE guard, empty allowedItems, and single-import interop', () => {
    // Empty allowedItems advertises cancelImport only
    const emptyPolicy = setupHarness({ allowedItems: [] })
    emptyPolicy.fake.chrome.send(BrowserOSOnboardingMessage.PAGE_READY)
    expect(emptyPolicy.states.at(-1)?.capabilities).toEqual(['cancelImport'])
    expect(emptyPolicy.states.at(-1)?.canStartBatch).toBeUndefined()
    expect(emptyPolicy.states.at(-1)?.batchLimits).toBeUndefined()

    // REFRESH_SOURCES drops a batch that kept nothing through detecting(sources:[]) -> ready(sources)
    const noKept = setupHarness({
      script: {
        [COMBINE_FIXTURE.A.id]: { bookmarks: 'unreadable' },
        [COMBINE_FIXTURE.D.id]: { bookmarks: 'unreadable' },
      },
    })
    noKept.fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    // COMPLETE while running is rejected with import_in_progress
    noKept.fake.chrome.send(BrowserOSOnboardingMessage.COMPLETE)
    expect(noKept.states.at(-1)?.error?.code).toBe('import_in_progress')

    noKept.fake.finish()
    expect(noKept.states.at(-1)?.status).toBe('failed')

    // PAGE_READY re-emits final snapshot
    noKept.fake.chrome.send(BrowserOSOnboardingMessage.PAGE_READY)
    expect(noKept.states.at(-1)?.status).toBe('failed')
    expect(noKept.states.at(-1)?.results).toHaveLength(2)

    // REFRESH_SOURCES drops the batch
    noKept.states.length = 0
    noKept.fake.chrome.send(BrowserOSOnboardingMessage.REFRESH_SOURCES)
    expect(noKept.states.map((s) => [s.status, s.sources.length])).toEqual([
      ['detecting', 0],
      ['ready', COMBINE_FIXTURE_SOURCES.length],
    ])
    expect(noKept.states.at(-1)?.results).toBeUndefined()

    // Single import uses old reporting (no destination, no items) and blocks batch afterwards
    const single = setupHarness()
    single.fake.chrome.send(BrowserOSOnboardingMessage.START_IMPORT, [
      { sourceId: COMBINE_FIXTURE.A.id, items: ['bookmarks', 'passwords'] },
    ])
    single.fake.finish()
    expect(single.states.at(-1)?.results).toEqual([
      {
        sourceId: COMBINE_FIXTURE.A.id,
        displayName: COMBINE_FIXTURE.A.displayName,
        status: 'succeeded',
      },
    ])
    expect(single.states.at(-1)?.canStartBatch).toBe(false)

    // After a combine kept a record: REFRESH_SOURCES keeps it and START_IMPORT is rejected with batch_already_applied
    const kept = setupHarness()
    kept.fake.chrome.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            items: ['bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    ])
    kept.fake.finish()
    kept.fake.chrome.send(BrowserOSOnboardingMessage.REFRESH_SOURCES)
    expect(kept.states.at(-1)?.status).toBe('succeeded')
    expect(kept.states.at(-1)?.results).toHaveLength(2)

    kept.fake.chrome.send(BrowserOSOnboardingMessage.START_IMPORT, [
      { sourceId: COMBINE_FIXTURE.A.id, items: ['passwords'] },
    ])
    expect(kept.states.at(-1)?.error?.code).toBe('batch_already_applied')
  })
})
