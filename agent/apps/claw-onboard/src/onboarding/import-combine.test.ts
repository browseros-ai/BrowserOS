import { describe, expect, it } from 'bun:test'
import { readdirSync, readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportItemResult,
  type BrowserOSImportItemStatus,
  type BrowserOSImportSource,
  type BrowserOSImportSourceResult,
  type BrowserOSOnboardingCapability,
  type BrowserOSOnboardingState,
} from './browseros-onboarding-api'
import {
  COMBINE_ITEM_LINE_TEXT,
  COMBINE_ITEMS,
  type CombineItem,
  type CombineItemLine,
  type CombineMemory,
  type CombineRejection,
  type CombineSelection,
  combinableSources,
  combineSupportFor,
  planCombine,
  readCombineRejection,
  readCombineRun,
  recallCombine,
  rememberCombine,
  selectionForRun,
} from './import-combine'
import { COMBINE_FIXTURE, COMBINE_FIXTURE_SOURCES } from './tests/fake-native'

const FULL_COMBINE_CAPABILITIES: BrowserOSOnboardingCapability[] = [
  'cancelImport',
  'combineImport',
  'retryImport',
  'itemOutcomes',
]

function makeState(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    sources: COMBINE_FIXTURE_SOURCES,
    capabilities: [...FULL_COMBINE_CAPABILITIES],
    currentProfile: { name: 'Profile 1' },
    canStartBatch: true,
    batchLimits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    ...overrides,
  }
}

function makeBatchRow(
  sourceId: string,
  displayName: string,
  status: BrowserOSImportSourceResult['status'],
  items: BrowserOSImportItemResult[],
  options: {
    retained?: boolean
    error?: { code: string; message: string }
  } = {},
): BrowserOSImportSourceResult {
  return {
    sourceId,
    displayName,
    status,
    destination: {
      kind: 'current',
      profileName: 'Profile 1',
      retained: options.retained ?? false,
    },
    items,
    ...(options.error ? { error: options.error } : {}),
  }
}

function createMemoryStandIn(): CombineMemory & { map: Map<string, string> } {
  const map = new Map<string, string>()
  return {
    map,
    getItem(key) {
      return map.get(key) ?? null
    },
    setItem(key, value) {
      map.set(key, value)
    },
    removeItem(key) {
      map.delete(key)
    },
  }
}

describe('A1: combineSupportFor', () => {
  it('covers the capability compatibility matrix', () => {
    // Legacy browser without capabilities
    expect(
      combineSupportFor(
        makeState({
          capabilities: undefined,
          canStartBatch: undefined,
          batchLimits: undefined,
        }),
      ),
    ).toEqual({ kind: 'unsupported' })

    // Batch-capable browser without combineImport
    expect(
      combineSupportFor(
        makeState({
          capabilities: [
            'cancelImport',
            'multiProfileImport',
            'retryImport',
            'itemOutcomes',
          ],
        }),
      ),
    ).toEqual({ kind: 'unsupported' })

    // Combine-capable browser ready to start
    expect(combineSupportFor(makeState())).toEqual({
      kind: 'ready',
      limits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    })

    // Policy allows only bookmarks
    expect(
      combineSupportFor(
        makeState({ batchLimits: { maxEntries: 8, items: ['bookmarks'] } }),
      ),
    ).toEqual({
      kind: 'ready',
      limits: { maxEntries: 8, items: ['bookmarks'] },
    })

    // Policy allows only history
    expect(
      combineSupportFor(
        makeState({ batchLimits: { maxEntries: 8, items: ['history'] } }),
      ),
    ).toEqual({
      kind: 'ready',
      limits: { maxEntries: 8, items: ['history'] },
    })

    // Policy allows neither (no combineImport or empty items)
    expect(
      combineSupportFor(
        makeState({
          capabilities: ['cancelImport'],
          canStartBatch: undefined,
          batchLimits: undefined,
        }),
      ),
    ).toEqual({ kind: 'unsupported' })
    expect(
      combineSupportFor(
        makeState({ batchLimits: { maxEntries: 8, items: [] } }),
      ),
    ).toEqual({ kind: 'unsupported' })

    // Busy: status === 'importing' regardless of canStartBatch
    expect(
      combineSupportFor(
        makeState({ status: 'importing', canStartBatch: true }),
      ),
    ).toEqual({
      kind: 'busy',
      limits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    })
    expect(
      combineSupportFor(
        makeState({ status: 'importing', canStartBatch: false }),
      ),
    ).toEqual({
      kind: 'busy',
      limits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    })

    // Closed: supported, canStartBatch === false, not importing
    expect(
      combineSupportFor(makeState({ status: 'ready', canStartBatch: false })),
    ).toEqual({
      kind: 'closed',
      limits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    })
    expect(
      combineSupportFor(
        makeState({ status: 'succeeded', canStartBatch: false }),
      ),
    ).toEqual({
      kind: 'closed',
      limits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    })
  })

  it('returns unsupported when any single required field or capability is missing or invalid', () => {
    for (const missingCap of FULL_COMBINE_CAPABILITIES) {
      expect(
        combineSupportFor(
          makeState({
            capabilities: FULL_COMBINE_CAPABILITIES.filter(
              (cap) => cap !== missingCap,
            ),
          }),
        ),
      ).toEqual({ kind: 'unsupported' })
    }

    expect(combineSupportFor(makeState({ canStartBatch: undefined }))).toEqual({
      kind: 'unsupported',
    })
    expect(combineSupportFor(makeState({ batchLimits: undefined }))).toEqual({
      kind: 'unsupported',
    })

    for (const badMax of [
      1,
      0,
      -2,
      2.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ]) {
      expect(
        combineSupportFor(
          makeState({
            batchLimits: { maxEntries: badMax, items: ['bookmarks'] },
          }),
        ),
      ).toEqual({ kind: 'unsupported' })
    }

    // Disjoint items (non-combine items only) -> unsupported
    expect(
      combineSupportFor(
        makeState({
          batchLimits: { maxEntries: 8, items: ['passwords', 'cookies'] },
        }),
      ),
    ).toEqual({ kind: 'unsupported' })

    // Extra non-combine items in batchLimits.items are masked to COMBINE_ITEMS
    expect(
      combineSupportFor(
        makeState({
          batchLimits: {
            maxEntries: 4,
            items: ['passwords', 'history', 'cookies', 'bookmarks'],
          },
        }),
      ),
    ).toEqual({
      kind: 'ready',
      limits: { maxEntries: 4, items: ['bookmarks', 'history'] },
    })
  })
})

describe('A2: combinableSources', () => {
  it('returns A, B, C, D in browser order and excludes E, F, G', () => {
    const result = combinableSources(makeState(), {
      maxEntries: 8,
      items: ['bookmarks', 'history'],
    })
    expect(result.map((entry) => entry.source.id)).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.B.id,
      COMBINE_FIXTURE.C.id,
      COMBINE_FIXTURE.D.id,
    ])
    expect(result.map((entry) => entry.label)).toEqual([
      'Personal',
      'Work',
      'Work',
      'Side',
    ])
    expect(result.map((entry) => entry.items)).toEqual([
      ['bookmarks', 'history'],
      ['bookmarks', 'history'],
      ['bookmarks'],
      ['bookmarks', 'history'],
    ])
    expect(result.map((entry) => entry.managed)).toEqual([
      false,
      true,
      false,
      false,
    ])
  })

  it('follows label fallback, deduplicates repeated ids, and anchors the Chrome match', () => {
    const customSources: BrowserOSImportSource[] = [
      {
        ...COMBINE_FIXTURE.A,
        id: 'dup-1',
        browserName: 'chrome',
        profileLabel: 'Label Wins',
        profileName: 'Profile Name',
        displayName: 'Display Name',
      },
      {
        ...COMBINE_FIXTURE.A,
        id: 'dup-1',
        profileLabel: 'Second Duplicate Ignored',
      },
      {
        ...COMBINE_FIXTURE.A,
        id: 'fallback-profile',
        browserName: 'GOOGLE CHROME',
        profileLabel: '',
        profileName: 'Profile Name Wins',
        displayName: 'Display Name',
      },
      {
        ...COMBINE_FIXTURE.A,
        id: 'fallback-display',
        profileLabel: undefined,
        profileName: '',
        displayName: 'Display Name Wins',
      },
      {
        ...COMBINE_FIXTURE.A,
        id: 'not-chrome-canary',
        browserName: 'Google Chrome Canary',
      },
      {
        ...COMBINE_FIXTURE.A,
        id: 'not-chromium',
        browserName: 'Chromium',
      },
    ]

    const result = combinableSources(makeState({ sources: customSources }), {
      maxEntries: 8,
      items: ['bookmarks', 'history'],
    })
    expect(result.map((entry) => [entry.source.id, entry.label])).toEqual([
      ['dup-1', 'Label Wins'],
      ['fallback-profile', 'Profile Name Wins'],
      ['fallback-display', 'Display Name Wins'],
    ])
  })
})

describe('A3: exactly one destination (current only)', () => {
  it('always builds destination { kind: "current" } across generated selections', () => {
    const ids = COMBINE_FIXTURE_SOURCES.map((source) => source.id)
    const itemChoices: Array<readonly CombineItem[] | null> = [
      null,
      [],
      ['bookmarks'],
      ['history'],
      ['bookmarks', 'history'],
      ['history', 'bookmarks'],
    ]
    const state = makeState()
    let okPlans = 0

    for (let mask = 0; mask < 1 << ids.length; mask += 1) {
      const selectedIds = ids.filter((_, idx) => (mask & (1 << idx)) !== 0)
      for (const items of itemChoices) {
        for (const managedConfirmed of [false, true]) {
          const plan = planCombine(
            state,
            { sourceIds: selectedIds, items },
            { managedConfirmed },
          )
          if (!plan.ok) continue
          okPlans += 1
          for (const entry of plan.request.entries) {
            expect(entry.destination).toEqual({ kind: 'current' })
            expect(Object.keys(entry.destination)).toEqual(['kind'])
          }
        }
      }
    }

    expect(okPlans).toBeGreaterThan(0)
  })

  it('asserts kind: "new" occurs in no non-test onboarding source file outside the wire mirror', () => {
    const onboardingDir = import.meta.dir
    const violations: string[] = []

    function walk(dir: string) {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        if (entry.name === 'tests' || entry.name === 'node_modules') continue
        const full = join(dir, entry.name)
        if (entry.isDirectory()) {
          walk(full)
          continue
        }
        if (!entry.name.endsWith('.ts') && !entry.name.endsWith('.tsx')) {
          continue
        }
        if (
          entry.name.endsWith('.test.ts') ||
          entry.name.endsWith('.test.tsx') ||
          entry.name.endsWith('.spec.ts') ||
          entry.name.endsWith('.spec.tsx')
        ) {
          continue
        }
        if (entry.name === 'browseros-onboarding-api.ts') continue
        const content = readFileSync(full, 'utf8')
        if (/kind\s*:\s*['"]new['"]/.test(content)) {
          violations.push(full)
        }
      }
    }

    walk(onboardingDir)
    expect(violations).toEqual([])
  })
})

describe('A4: request shape and ordering', () => {
  it('enforces COMBINE_ITEMS only, distinct ids, limits, and browser source order regardless of tick order', () => {
    const state = makeState({
      batchLimits: {
        maxEntries: 4,
        items: ['passwords', 'cookies', 'history', 'bookmarks'],
      },
    })
    const forgedSelection: CombineSelection = {
      sourceIds: [
        COMBINE_FIXTURE.D.id,
        COMBINE_FIXTURE.E.id, // non-Chrome, ignored
        COMBINE_FIXTURE.A.id,
        COMBINE_FIXTURE.D.id, // duplicate, deduplicated
        'unlisted-source', // unknown, ignored
        COMBINE_FIXTURE.B.id,
      ],
      items: [
        'passwords',
        'history',
        'cookies',
        'bookmarks',
      ] as unknown as CombineItem[],
    }

    const plan = planCombine(state, forgedSelection, { managedConfirmed: true })
    expect(plan.ok).toBe(true)
    if (!plan.ok) return

    expect(plan.request.entries.map((entry) => entry.sourceId)).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.B.id,
      COMBINE_FIXTURE.D.id,
    ])
    expect(plan.request.entries.length).toBeGreaterThanOrEqual(2)
    expect(plan.request.entries.length).toBeLessThanOrEqual(4)
    for (const entry of plan.request.entries) {
      for (const item of entry.items) {
        expect((COMBINE_ITEMS as readonly string[]).includes(item)).toBe(true)
      }
      expect(entry.items).toEqual(['bookmarks', 'history'])
    }
  })
})

describe('A5: planCombine rejection reasons in exact priority order', () => {
  it('checks unsupported -> busy -> closed -> too-few -> too-many -> nothing-selected -> profile-has-nothing -> managed-unconfirmed', () => {
    // 1a. unsupported beats everything
    expect(
      planCombine(
        makeState({ capabilities: [], status: 'importing' }),
        { sourceIds: [], items: [] },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'unsupported' })

    // 1b. busy beats too-few / nothing-selected
    expect(
      planCombine(
        makeState({ status: 'importing', canStartBatch: false }),
        { sourceIds: [], items: [] },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'busy' })

    // 1c. closed beats too-few / nothing-selected
    expect(
      planCombine(
        makeState({ canStartBatch: false }),
        { sourceIds: [], items: [] },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'closed' })

    // 2. too-few beats nothing-selected
    expect(
      planCombine(
        makeState(),
        { sourceIds: [COMBINE_FIXTURE.A.id], items: [] },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'too-few' })

    // 3. too-many beats nothing-selected
    expect(
      planCombine(
        makeState({
          batchLimits: { maxEntries: 2, items: ['bookmarks', 'history'] },
        }),
        {
          sourceIds: [
            COMBINE_FIXTURE.A.id,
            COMBINE_FIXTURE.B.id,
            COMBINE_FIXTURE.D.id,
          ],
          items: [],
        },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'too-many' })

    // 4a. nothing-selected beats profile-has-nothing and managed-unconfirmed
    expect(
      planCombine(
        makeState(),
        {
          sourceIds: [COMBINE_FIXTURE.B.id, COMBINE_FIXTURE.C.id],
          items: [],
        },
        { managedConfirmed: false },
      ),
    ).toMatchObject({ ok: false, reason: 'nothing-selected' })

    // 4b. profile-has-nothing beats managed-unconfirmed (B is managed, C lacks history)
    const missingItemsPlan = planCombine(
      makeState(),
      {
        sourceIds: [COMBINE_FIXTURE.B.id, COMBINE_FIXTURE.C.id],
        items: ['history'],
      },
      { managedConfirmed: false },
    )
    expect(missingItemsPlan.ok).toBe(false)
    if (
      !missingItemsPlan.ok &&
      missingItemsPlan.reason === 'profile-has-nothing'
    ) {
      expect(missingItemsPlan.without.map((s) => s.source.id)).toEqual([
        COMBINE_FIXTURE.C.id,
      ])
    } else {
      throw new Error(
        `Expected profile-has-nothing, got ${JSON.stringify(missingItemsPlan)}`,
      )
    }

    // 5. managed-unconfirmed
    const managedPlan = planCombine(
      makeState(),
      {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.B.id],
        items: null,
      },
      { managedConfirmed: false },
    )
    expect(managedPlan.ok).toBe(false)
    if (!managedPlan.ok && managedPlan.reason === 'managed-unconfirmed') {
      expect(managedPlan.managed.map((s) => s.source.id)).toEqual([
        COMBINE_FIXTURE.B.id,
      ])
    } else {
      throw new Error(
        `Expected managed-unconfirmed, got ${JSON.stringify(managedPlan)}`,
      )
    }
  })
})

describe('A6: managed confirmation flag', () => {
  it('sets managedConfirmed: true only on managed entries when confirmed', () => {
    const plan = planCombine(
      makeState(),
      {
        sourceIds: [
          COMBINE_FIXTURE.A.id,
          COMBINE_FIXTURE.B.id,
          COMBINE_FIXTURE.D.id,
        ],
        items: null,
      },
      { managedConfirmed: true },
    )
    expect(plan.ok).toBe(true)
    if (!plan.ok) return

    const [entryA, entryB, entryD] = plan.request.entries
    expect('managedConfirmed' in entryA).toBe(false)
    expect(entryB.managedConfirmed).toBe(true)
    expect('managedConfirmed' in entryD).toBe(false)
  })

  it('omits managedConfirmed on unmanaged entries even when option is true', () => {
    const plan = planCombine(
      makeState(),
      {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
      { managedConfirmed: true },
    )
    expect(plan.ok).toBe(true)
    if (!plan.ok) return
    for (const entry of plan.request.entries) {
      expect('managedConfirmed' in entry).toBe(false)
    }
  })
})

describe('A7: policy-limited items', () => {
  const historyOnlySource: BrowserOSImportSource = {
    ...COMBINE_FIXTURE.D,
    id: 'src-h-history-only',
    displayName: 'Google Chrome - History Only',
    profileName: 'History Only',
    supportedItems: ['history'],
    recommendedItems: ['history'],
  }

  it('produces one-item entries when batchLimits.items is ["bookmarks"]', () => {
    const state = makeState({
      sources: [...COMBINE_FIXTURE_SOURCES, historyOnlySource],
      batchLimits: { maxEntries: 8, items: ['bookmarks'] },
    })

    const support = combineSupportFor(state)
    expect(support).toEqual({
      kind: 'ready',
      limits: { maxEntries: 8, items: ['bookmarks'] },
    })
    if (support.kind !== 'ready') return

    // History-only source cannot participate when policy allows only bookmarks
    expect(
      combinableSources(state, support.limits).map((s) => s.source.id),
    ).not.toContain(historyOnlySource.id)

    const plan = planCombine(
      state,
      { sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id], items: null },
      { managedConfirmed: false },
    )
    expect(plan.ok).toBe(true)
    if (!plan.ok) return
    expect(plan.request.entries.map((entry) => entry.items)).toEqual([
      ['bookmarks'],
      ['bookmarks'],
    ])
  })

  it('reports profile-has-nothing naming a history-only source when only bookmarks are chosen', () => {
    const state = makeState({
      sources: [...COMBINE_FIXTURE_SOURCES, historyOnlySource],
    })
    const plan = planCombine(
      state,
      {
        sourceIds: [COMBINE_FIXTURE.A.id, historyOnlySource.id],
        items: ['bookmarks'],
      },
      { managedConfirmed: false },
    )
    expect(plan.ok).toBe(false)
    if (!plan.ok && plan.reason === 'profile-has-nothing') {
      expect(plan.without.map((s) => s.source.id)).toEqual([
        historyOnlySource.id,
      ])
    } else {
      throw new Error(
        `Expected profile-has-nothing, got ${JSON.stringify(plan)}`,
      )
    }
  })
})

describe('A8: readCombineRun', () => {
  it('returns null when there are no results or results are from a single import', () => {
    expect(readCombineRun(makeState({ results: undefined }))).toBeNull()
    expect(readCombineRun(makeState({ results: [] }))).toBeNull()
    expect(
      readCombineRun(
        makeState({
          status: 'succeeded',
          results: [
            {
              sourceId: COMBINE_FIXTURE.A.id,
              displayName: COMBINE_FIXTURE.A.displayName,
              status: 'succeeded',
            },
          ],
        }),
      ),
    ).toBeNull()
  })

  it('reads running state, direct outcomes, and completed fallback including all-cancelled', () => {
    const running = readCombineRun(
      makeState({
        status: 'importing',
        progress: {
          currentSourceId: COMBINE_FIXTURE.A.id,
          completedItems: [],
          totalItems: 2,
          completedSources: 0,
          totalSources: 2,
        },
        results: [
          makeBatchRow(
            COMBINE_FIXTURE.A.id,
            COMBINE_FIXTURE.A.displayName,
            'importing',
            [
              { item: 'bookmarks', status: 'importing', importedCount: 0 },
              { item: 'history', status: 'pending', importedCount: 0 },
            ],
          ),
          makeBatchRow(
            COMBINE_FIXTURE.B.id,
            COMBINE_FIXTURE.B.displayName,
            'queued',
            [{ item: 'bookmarks', status: 'pending', importedCount: 0 }],
          ),
        ],
      }),
    )
    expect(running?.phase).toBe('running')
    expect(running?.outcome).toBeNull()
    expect(running?.current).toEqual({
      sourceId: COMBINE_FIXTURE.A.id,
      label: 'Personal',
      index: 0,
    })
    expect(running?.canRetry).toBe(false)
    expect(running?.canChooseAgain).toBe(false)

    // Direct outcomes
    for (const status of [
      'succeeded',
      'partial',
      'failed',
      'cancelled',
    ] as const) {
      const run = readCombineRun(
        makeState({
          status,
          progress: {
            currentSourceId: COMBINE_FIXTURE.A.id,
            completedItems: [],
            totalItems: 0,
          },
          results: [
            makeBatchRow(
              COMBINE_FIXTURE.A.id,
              COMBINE_FIXTURE.A.displayName,
              status === 'partial' ? 'partial' : status,
              [{ item: 'bookmarks', status: 'succeeded', importedCount: 1 }],
              { retained: status === 'succeeded' || status === 'partial' },
            ),
          ],
        }),
      )
      expect(run?.phase).toBe('done')
      expect(run?.outcome).toBe(status)
      expect(run?.current).toBeNull()
    }

    // Completed derivation: all succeeded -> succeeded
    expect(
      readCombineRun(
        makeState({
          status: 'completed',
          results: [
            makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', [
              { item: 'bookmarks', status: 'empty', importedCount: 0 },
            ]),
            makeBatchRow(COMBINE_FIXTURE.B.id, 'B', 'succeeded', [
              { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
            ]),
          ],
        }),
      )?.outcome,
    ).toBe('succeeded')

    // Completed derivation: any copied item -> partial
    expect(
      readCombineRun(
        makeState({
          status: 'completed',
          results: [
            makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', [
              { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
            ]),
            makeBatchRow(COMBINE_FIXTURE.B.id, 'B', 'cancelled', [
              { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
            ]),
          ],
        }),
      )?.outcome,
    ).toBe('partial')

    // Completed derivation: all cancelled -> cancelled
    expect(
      readCombineRun(
        makeState({
          status: 'completed',
          results: [
            makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'cancelled', [
              { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
            ]),
            makeBatchRow(COMBINE_FIXTURE.B.id, 'B', 'cancelled', [
              { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
            ]),
          ],
        }),
      )?.outcome,
    ).toBe('cancelled')

    // Completed derivation: otherwise -> failed
    expect(
      readCombineRun(
        makeState({
          status: 'completed',
          results: [
            makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'failed', [
              {
                item: 'bookmarks',
                status: 'failed',
                reason: 'source_unreadable',
                importedCount: 0,
              },
            ]),
            makeBatchRow(COMBINE_FIXTURE.B.id, 'B', 'cancelled', [
              { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
            ]),
          ],
        }),
      )?.outcome,
    ).toBe('failed')
  })

  it('maps every row of the item-line table and text constants', () => {
    expect(COMBINE_ITEM_LINE_TEXT).toEqual({
      waiting: 'Waiting',
      copying: 'Copying…',
      copied: 'Copied',
      empty: 'Nothing to copy',
      unreadable: "Couldn't be read",
      'kept-part': 'Stopped part-way. What was copied stays.',
      'not-copied': 'Not copied',
    })

    const runningItems: BrowserOSImportItemResult[] = [
      { item: 'bookmarks', status: 'pending' },
      { item: 'history', status: 'importing' },
    ]
    const running = readCombineRun(
      makeState({
        status: 'importing',
        results: [
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'importing', runningItems),
        ],
      }),
    )
    expect(running?.rows[0]?.lines.map((line) => line.kind)).toEqual([
      'waiting',
      'copying',
    ])

    const doneCases: Array<
      [BrowserOSImportItemResult, CombineItemLine['kind']]
    > = [
      [{ item: 'bookmarks', status: 'pending' }, 'not-copied'],
      [{ item: 'bookmarks', status: 'importing' }, 'copying'],
      [{ item: 'bookmarks', status: 'succeeded', importedCount: 1 }, 'copied'],
      [{ item: 'bookmarks', status: 'empty', importedCount: 0 }, 'empty'],
      [
        {
          item: 'bookmarks',
          status: 'failed',
          reason: 'source_unreadable',
          importedCount: 0,
        },
        'unreadable',
      ],
      [
        {
          item: 'bookmarks',
          status: 'failed',
          reason: 'source_unreadable',
          importedCount: 2,
        },
        'kept-part',
      ],
      [
        {
          item: 'bookmarks',
          status: 'failed',
          reason: 'internal_error',
          importedCount: 1,
        },
        'kept-part',
      ],
      [
        { item: 'bookmarks', status: 'cancelled', importedCount: 1 },
        'kept-part',
      ],
      [
        {
          item: 'bookmarks',
          status: 'failed',
          reason: 'internal_error',
          importedCount: 0,
        },
        'not-copied',
      ],
      [
        { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
        'not-copied',
      ],
      [{ item: 'bookmarks', status: 'skipped' }, 'not-copied'],
      [
        {
          item: 'bookmarks',
          status: 'unknown_future_status' as BrowserOSImportItemStatus,
        },
        'not-copied',
      ],
    ]

    for (const [itemResult, expectedKind] of doneCases) {
      const run = readCombineRun(
        makeState({
          status: 'partial',
          results: [
            makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'partial', [itemResult]),
          ],
        }),
      )
      expect(run?.rows[0]?.lines[0]?.kind).toBe(expectedKind)
    }
  })

  it('computes retryable, canRetry, canChooseAgain, failedToStart, and current index during retry', () => {
    // Retry of row 2 of 4: completedSources is 3, but current.index MUST be 1
    const retrySnapshot = makeState({
      status: 'importing',
      progress: {
        currentSourceId: COMBINE_FIXTURE.B.id,
        completedItems: [],
        totalItems: 2,
        completedSources: 3,
        totalSources: 4,
      },
      results: [
        makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', [
          { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
        ]),
        makeBatchRow(COMBINE_FIXTURE.B.id, 'B', 'importing', [
          { item: 'bookmarks', status: 'importing', importedCount: 0 },
        ]),
        makeBatchRow(COMBINE_FIXTURE.C.id, 'C', 'succeeded', [
          { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
        ]),
        makeBatchRow(COMBINE_FIXTURE.D.id, 'D', 'succeeded', [
          { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
        ]),
      ],
    })
    expect(readCombineRun(retrySnapshot)?.current).toEqual({
      sourceId: COMBINE_FIXTURE.B.id,
      label: 'Work',
      index: 1,
    })

    // Fallback when progress.currentSourceId is absent: first importing row
    const fallbackCurrent = readCombineRun(
      makeState({
        status: 'importing',
        progress: undefined,
        results: [
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', []),
          makeBatchRow('unlisted-id', 'Fallback Display', 'importing', []),
        ],
      }),
    )
    expect(fallbackCurrent?.current).toEqual({
      sourceId: 'unlisted-id',
      label: 'Fallback Display',
      index: 1,
    })

    // Retryable + canRetry + canChooseAgain + failedToStart
    const failedNothingKept = readCombineRun(
      makeState({
        status: 'failed',
        batchLimits: { maxEntries: 8, items: ['bookmarks'] },
        results: [
          makeBatchRow(
            COMBINE_FIXTURE.A.id,
            'A',
            'failed',
            [
              { item: 'bookmarks', status: 'failed', importedCount: 0 },
              { item: 'history', status: 'pending', importedCount: 0 },
              {
                item: 'passwords' as BrowserOSImportItem,
                status: 'failed',
                importedCount: 0,
              },
            ],
            {
              retained: false,
              error: { code: 'internal_error', message: 'err' },
            },
          ),
        ],
      }),
    )
    expect(failedNothingKept?.rows[0]?.failedToStart).toBe(true)
    expect(failedNothingKept?.rows[0]?.lines.map((l) => l.retryable)).toEqual([
      true,
      false, // history removed from batchLimits.items
      false, // passwords not in COMBINE_ITEMS
    ])
    expect(failedNothingKept?.canRetry).toBe(true)
    expect(failedNothingKept?.canChooseAgain).toBe(true)

    // nothing_to_retry removes canRetry
    const refusedRetry = readCombineRun(
      makeState({
        status: 'failed',
        error: { code: 'nothing_to_retry', message: 'Nothing left' },
        results: [
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'failed', [
            { item: 'bookmarks', status: 'failed', importedCount: 0 },
          ]),
        ],
      }),
    )
    expect(refusedRetry?.canRetry).toBe(false)

    // Missing retryImport capability removes canRetry
    const noRetryCap = readCombineRun(
      makeState({
        status: 'failed',
        capabilities: ['cancelImport', 'combineImport', 'itemOutcomes'],
        results: [
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'failed', [
            { item: 'bookmarks', status: 'failed', importedCount: 0 },
          ]),
        ],
      }),
    )
    expect(noRetryCap?.canRetry).toBe(false)

    // Kept record disables canChooseAgain and retryable for that item
    const keptPart = readCombineRun(
      makeState({
        status: 'failed',
        results: [
          makeBatchRow(
            COMBINE_FIXTURE.A.id,
            'A',
            'failed',
            [{ item: 'bookmarks', status: 'failed', importedCount: 1 }],
            { retained: true },
          ),
        ],
      }),
    )
    expect(keptPart?.keptAnything).toBe(true)
    expect(keptPart?.canChooseAgain).toBe(false)
    expect(keptPart?.rows[0]?.lines[0]?.retryable).toBe(false)
    expect(keptPart?.canRetry).toBe(false)
  })
})

describe('A9: readCombineRejection', () => {
  it('returns null when there is no error or error is an outcome code', () => {
    expect(readCombineRejection(makeState({ error: undefined }))).toBeNull()
    for (const code of ['import_failed', 'import_cancelled', 'setup_failed']) {
      expect(
        readCombineRejection(
          makeState({ error: { code, message: 'raw browser text' } }),
        ),
      ).toBeNull()
    }
  })

  it('maps every rejection code to its exact kind and copy without leaking browser message', () => {
    const cases: Array<[string, CombineRejection['kind'], string]> = [
      [
        'user_interaction_required',
        'again',
        'Click the button again to start.',
      ],
      ['import_in_progress', 'busy', 'An import is already running.'],
      [
        'batch_already_applied',
        'closed',
        "An import already ran in this setup, so a new one can't start. Continue to finish.",
      ],
      [
        'invalid_request',
        'unsupported',
        "This version of the browser can't combine profiles. Switch to One profile to import.",
      ],
      [
        'profile_creation_not_allowed',
        'unsupported',
        "This version of the browser can't combine profiles. Switch to One profile to import.",
      ],
      [
        'too_many_sources',
        'selection',
        "That's more profiles than can be combined at once. Untick some.",
      ],
      [
        'no_supported_items',
        'selection',
        'One of the ticked profiles has nothing that can be copied. Untick it.',
      ],
      [
        'managed_source_unconfirmed',
        'selection',
        'Confirm the managed profile to continue.',
      ],
      [
        'invalid_source',
        'selection',
        'The profile list is out of date. Refresh it and try again.',
      ],
      [
        'nothing_to_retry',
        'nothing-left',
        'There is nothing left to try again.',
      ],
      [
        'some_unrecognized_code',
        'again',
        "The import didn't start. Try again.",
      ],
    ]

    for (const [code, kind, text] of cases) {
      const rejection = readCombineRejection(
        makeState({
          error: { code, message: 'INTERNAL_NATIVE_DETAIL_DO_NOT_SHOW' },
        }),
      )
      expect(rejection).toEqual({ code, kind, text })
      expect(rejection?.text).not.toContain('INTERNAL_NATIVE_DETAIL')
    }
  })
})

describe('A10: selectionForRun', () => {
  it('returns row sourceIds in order and unique combine items carried by rows', () => {
    const run = readCombineRun(
      makeState({
        status: 'partial',
        results: [
          makeBatchRow(COMBINE_FIXTURE.D.id, 'D', 'partial', [
            { item: 'history', status: 'failed', importedCount: 0 },
            { item: 'passwords', status: 'skipped' },
          ]),
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', [
            { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
          ]),
        ],
      }),
    )
    expect(run).not.toBeNull()
    if (!run) return
    expect(selectionForRun(run)).toEqual({
      sourceIds: [COMBINE_FIXTURE.D.id, COMBINE_FIXTURE.A.id],
      items: ['bookmarks', 'history'],
    })

    const bookmarksOnly = readCombineRun(
      makeState({
        status: 'succeeded',
        results: [
          makeBatchRow(COMBINE_FIXTURE.A.id, 'A', 'succeeded', [
            { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
          ]),
          makeBatchRow(COMBINE_FIXTURE.C.id, 'C', 'succeeded', [
            { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
          ]),
        ],
      }),
    )
    expect(bookmarksOnly).not.toBeNull()
    if (!bookmarksOnly) return
    expect(selectionForRun(bookmarksOnly)).toEqual({
      sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.C.id],
      items: ['bookmarks'],
    })
  })
})

describe('A11: rememberCombine and recallCombine', () => {
  it('round-trips selections and removes the key when given null', () => {
    const memory = createMemoryStandIn()

    rememberCombine(memory, {
      sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.B.id],
      items: ['bookmarks'],
    })
    expect(memory.map.has('browseros-onboarding:combine:v1')).toBe(true)
    expect(recallCombine(memory)).toEqual({
      sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.B.id],
      items: ['bookmarks'],
    })

    rememberCombine(memory, {
      sourceIds: [COMBINE_FIXTURE.A.id],
      items: null,
    })
    expect(recallCombine(memory)).toEqual({
      sourceIds: [COMBINE_FIXTURE.A.id],
      items: null,
    })

    rememberCombine(memory, null)
    expect(memory.map.has('browseros-onboarding:combine:v1')).toBe(false)
    expect(recallCombine(memory)).toBeNull()
  })

  it('returns null for malformed JSON, invalid items, throwing storage, and null memory', () => {
    const memory = createMemoryStandIn()
    const badValues = [
      '{not-json',
      'null',
      '[]',
      '"string"',
      JSON.stringify({ sourceIds: 'not-array', items: null }),
      JSON.stringify({ sourceIds: [123], items: null }),
      JSON.stringify({ sourceIds: ['a'] }),
      JSON.stringify({ sourceIds: ['a'], items: 'bookmarks' }),
      JSON.stringify({ sourceIds: ['a'], items: ['bookmarks', 'passwords'] }),
      JSON.stringify({ sourceIds: ['a'], items: ['cookies'] }),
    ]

    for (const bad of badValues) {
      memory.map.set('browseros-onboarding:combine:v1', bad)
      expect(recallCombine(memory)).toBeNull()
    }

    const throwing: CombineMemory = {
      getItem() {
        throw new Error('blocked')
      },
      setItem() {
        throw new Error('quota')
      },
      removeItem() {
        throw new Error('blocked')
      },
    }
    expect(() =>
      rememberCombine(throwing, { sourceIds: ['a'], items: null }),
    ).not.toThrow()
    expect(() => rememberCombine(throwing, null)).not.toThrow()
    expect(recallCombine(throwing)).toBeNull()

    expect(() =>
      rememberCombine(null, { sourceIds: ['a'], items: null }),
    ).not.toThrow()
    expect(recallCombine(null)).toBeNull()
  })
})

describe('X1: cross-app contract identity guard', () => {
  it('keeps browseros-onboarding-api.ts, import-combine.ts, and tests/fake-native.ts byte-identical across both onboarding apps', () => {
    const thisOnboardingDir = import.meta.dir
    const otherApp = thisOnboardingDir.includes('app-onboard')
      ? 'claw-onboard'
      : 'app-onboard'
    const otherOnboardingDir = resolve(
      thisOnboardingDir,
      '../../..',
      otherApp,
      'src/onboarding',
    )
    expect(otherOnboardingDir).not.toBe(thisOnboardingDir)

    for (const relPath of [
      'browseros-onboarding-api.ts',
      'import-combine.ts',
      'tests/fake-native.ts',
    ]) {
      const ours = readFileSync(join(thisOnboardingDir, relPath))
      const theirs = readFileSync(join(otherOnboardingDir, relPath))
      expect(ours.equals(theirs)).toBe(true)
    }
  })
})
