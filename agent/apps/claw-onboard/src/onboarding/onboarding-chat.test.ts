import { describe, expect, it } from 'bun:test'
import { SYNTHETIC_ONBOARDING_SOURCES } from './import-session/adapters-mock'
import {
  createFakeClock,
  createFakeTransport,
} from './import-session/adapters-testing'
import {
  createSessionModel,
  type OnboardingView,
  projectOnboardingView,
  reduceSessionModel,
} from './import-session/model'
import { policyForProduct } from './import-session/policy'
import { createOnboardingSession } from './import-session/session'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportSource,
  type BrowserOSOnboardingState,
  type HostPlatform,
} from './import-session/wire'
import {
  buildOnboardingChat,
  type ChatBubble,
  type ChatNarrative,
  chatNarrativeReducer,
  initialChatNarrative,
  type OnboardingChat,
} from './onboarding-chat'

const [SOURCE_A, SOURCE_B, SOURCE_C, SOURCE_D] = SYNTHETIC_ONBOARDING_SOURCES
const CLAW_POLICY = policyForProduct('claw-onboard')

function withFullChromeItems(
  source: BrowserOSImportSource,
): BrowserOSImportSource {
  return {
    ...source,
    supportedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'searchEngines',
      'autofill',
      'extensions',
    ],
    recommendedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'autofill',
    ],
  }
}

const CHROME_A = withFullChromeItems(SOURCE_A)
const CHROME_B = withFullChromeItems(SOURCE_B)
const CHROME_C = withFullChromeItems(SOURCE_C)
const NO_LOGIN_CHROME: BrowserOSImportSource = {
  ...SOURCE_A,
  id: 'synthetic-chrome-no-logins',
  supportedItems: ['history', 'bookmarks', 'autofill', 'extensions'],
  recommendedItems: ['history', 'bookmarks', 'autofill', 'extensions'],
}

const ALL_CAPABILITIES = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
] as const

const onLogins: ChatNarrative = { step: 'logins' }

function oldNativeSnapshot(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    sources: [CHROME_A],
    ...overrides,
  }
}

function newNativeSnapshot(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    capabilities: [...ALL_CAPABILITIES],
    platform: 'mac',
    currentProfile: { name: 'Person 1' },
    canStartBatch: true,
    batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
    sources: [...SYNTHETIC_ONBOARDING_SOURCES],
    ...overrides,
  }
}

function createHarness(platform: HostPlatform = 'mac') {
  const clock = createFakeClock()
  const transport = createFakeTransport()
  const session = createOnboardingSession(
    { transport, clock, fallbackPlatform: platform },
    CLAW_POLICY,
  )
  const unsubscribe = session.subscribe(() => undefined)
  return {
    session,
    transport,
    clock,
    unsubscribe,
    chat: (narrative: ChatNarrative = onLogins) =>
      buildOnboardingChat(session.getView(), narrative),
  }
}

function viewFromSnapshot(
  state: BrowserOSOnboardingState,
  platform: HostPlatform = 'mac',
): OnboardingView {
  const model = reduceSessionModel(createSessionModel(CLAW_POLICY, platform), {
    type: 'snapshotReceived',
    state,
  })
  return projectOnboardingView(model)
}

function bubbles(result: OnboardingChat): ChatBubble[] {
  return result.turns.flatMap((turn) => turn.bubbles)
}

function texts(result: OnboardingChat): string[] {
  return bubbles(result).flatMap((bubble) =>
    'text' in bubble ? [bubble.text] : [],
  )
}

function dockLabels(result: OnboardingChat): string[] {
  return result.dock.map((item) =>
    item.kind === 'profile' ? `profile:${item.selectedId}` : item.label,
  )
}

function chipsOf(result: OnboardingChat) {
  const chips = bubbles(result).find((bubble) => bubble.kind === 'chips')
  if (chips?.kind !== 'chips') throw new Error('no chips bubble')
  return chips
}

describe('Hi', () => {
  it('opens with neo, the live flight scene and the two replies', () => {
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot()),
      initialChatNarrative,
    )
    expect(result.progress).toBe(1)
    expect(result.turns).toHaveLength(1)
    expect(bubbles(result).map((bubble) => bubble.kind)).toEqual([
      'hero',
      'text',
      'scene',
    ])
    expect(texts(result)).toEqual(['I’m the browser your AI uses.'])
    expect(bubbles(result)[2]).toMatchObject({ kind: 'scene', live: true })
    expect(dockLabels(result)).toEqual(['Reconnect', 'Set me up'])
  })

  it('freezes the scene once the chat moves on', () => {
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot()),
      onLogins,
    )
    expect(bubbles(result)[2]).toMatchObject({ kind: 'scene', live: false })
  })
})

describe('Scenario 3: P-old-native single-profile chat', () => {
  it('asks about logins with one chip per supported item, opt-ins off', () => {
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot()),
      onLogins,
    )
    expect(result.progress).toBe(2)
    expect(texts(result)).toContain('Want your AI to use your logins?')
    const chips = chipsOf(result)
    expect(chips.browser).toBe('Chrome')
    expect(chips.editable).toBe(true)
    expect(chips.chips.map((chip) => [chip.label, chip.on])).toEqual([
      ['Signed-in sites', true],
      ['Passwords', true],
      ['Bookmarks', true],
      ['History', true],
      ['Autofill', true],
      ['Extensions', false],
      ['Search engines', false],
    ])
    expect(dockLabels(result)).toEqual([
      'Not now',
      `profile:${CHROME_A.id}`,
      'Bring my logins',
    ])
  })

  it('offers the plainer ask when the source cannot bring logins', () => {
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ sources: [NO_LOGIN_CHROME] })),
      onLogins,
    )
    expect(texts(result)).toContain('Want your Chrome things here?')
    expect(chipsOf(result).chips.map((chip) => chip.label)).toEqual([
      'Bookmarks',
      'History',
      'Autofill',
      'Extensions',
    ])
    expect(dockLabels(result).at(-1)).toBe('Bring them over')
  })

  it('switches the primary to "Bring them over" when logins are toggled off and disables when empty', () => {
    const h = createHarness('mac')
    h.transport.push(oldNativeSnapshot())

    h.session.dispatch({
      type: 'toggleItem',
      sourceId: CHROME_A.id,
      item: 'cookies',
    })
    h.session.dispatch({
      type: 'toggleItem',
      sourceId: CHROME_A.id,
      item: 'passwords',
    })
    expect(dockLabels(h.chat()).at(-1)).toBe('Bring them over')

    for (const item of ['history', 'bookmarks', 'autofill'] as const) {
      h.session.dispatch({ type: 'toggleItem', sourceId: CHROME_A.id, item })
    }
    expect(h.chat().dock.at(-1)).toMatchObject({
      label: 'Bring them over',
      disabled: true,
    })
    h.unsubscribe()
  })

  it('switches profile via radio selection and resets its chips to defaults', () => {
    const h = createHarness('mac')
    h.transport.push(oldNativeSnapshot({ sources: [CHROME_A, CHROME_C] }))

    h.session.dispatch({
      type: 'toggleItem',
      sourceId: CHROME_A.id,
      item: 'extensions',
    })
    h.session.dispatch({ type: 'toggleSource', sourceId: CHROME_C.id })

    const result = h.chat()
    expect(dockLabels(result)).toContain(`profile:${CHROME_C.id}`)
    expect(
      chipsOf(result)
        .chips.filter((chip) => chip.on)
        .map((chip) => chip.item),
    ).toEqual(['cookies', 'passwords', 'bookmarks', 'history', 'autofill'])
    h.unsubscribe()
  })

  it('shows neo typing while detecting with no sources, and Continue/Look again when none found', () => {
    const detecting = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ status: 'detecting', sources: [] })),
      onLogins,
    )
    expect(detecting.turns.at(-1)).toMatchObject({ pending: true, bubbles: [] })
    expect(detecting.dock).toEqual([])

    const none = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ sources: [] })),
      onLogins,
    )
    expect(texts(none)).toContain(
      'I didn’t find another browser to bring things from.',
    )
    expect(dockLabels(none)).toEqual(['Look again', 'Continue'])
  })

  it('commits Mac Keychain heads-up + progress on submit, skips off Mac, and preserves done line after completed', () => {
    const h = createHarness('mac')
    h.transport.push(oldNativeSnapshot())
    h.transport.clearSent()

    expect(h.session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(h.transport.sent[0]).toMatchObject({ kind: 'START_IMPORT' })

    const optimistic = h.chat()
    expect(
      bubbles(optimistic)
        .map((b) => b.kind)
        .slice(-2),
    ).toEqual(['keychain', 'progress'])
    expect(texts(optimistic).at(-1)).toBe('Bringing your logins… 0 of 5')
    expect(chipsOf(optimistic).editable).toBe(false)
    expect(optimistic.dock).toEqual([])

    h.transport.push(
      oldNativeSnapshot({
        status: 'importing',
        progress: {
          completedItems: ['history', 'bookmarks', 'cookies'],
          totalItems: 5,
        },
      }),
    )
    expect(bubbles(h.chat()).at(-1)).toMatchObject({
      kind: 'progress',
      text: 'Bringing your logins… 3 of 5',
      value: 0.6,
    })

    h.transport.push(
      oldNativeSnapshot({
        status: 'succeeded',
        progress: {
          completedItems: [
            'history',
            'bookmarks',
            'cookies',
            'passwords',
            'autofill',
          ],
          totalItems: 5,
        },
      }),
    )
    expect(texts(h.chat()).at(-1)).toBe('Done. Your logins are here.')
    expect(h.chat().dock).toEqual([])

    // Keeps the done line above setup after completed.
    h.transport.push(
      oldNativeSnapshot({
        status: 'completed',
        setupState: 'ready',
        progress: { completedItems: ['history'], totalItems: 1 },
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'succeeded',
          },
        ],
      }),
    )
    expect(texts(h.chat())).toContain('Done. Your history is here.')
    h.unsubscribe()

    // Off Mac: no keychain bubble.
    const linux = createHarness('linux')
    linux.transport.push(oldNativeSnapshot())
    linux.session.dispatch({ type: 'submitImport' })
    expect(
      bubbles(linux.chat()).some((bubble) => bubble.kind === 'keychain'),
    ).toBe(false)
    linux.unsubscribe()
  })

  it('claims nothing specific when a legacy success snapshot carries no progress', () => {
    const h = createHarness('mac')
    h.transport.push(oldNativeSnapshot())
    h.session.dispatch({ type: 'submitImport' })
    h.transport.push(oldNativeSnapshot({ status: 'succeeded' }))
    expect(texts(h.chat()).at(-1)).toBe('Done.')
    expect(texts(h.chat())).not.toContain('Done. Your logins are here.')
    h.unsubscribe()
  })

  it('reopens chips on pre-start rejection and never mutates prior you-import on post-failure chip edit', () => {
    const h = createHarness('mac')
    h.transport.push(oldNativeSnapshot())
    h.session.dispatch({ type: 'submitImport' })

    // Pre-start rejection (`status: 'ready'` + error).
    h.transport.push(
      oldNativeSnapshot({
        status: 'ready',
        error: {
          code: 'user_interaction_required',
          message:
            'Click Import from the visible onboarding window to continue.',
        },
      }),
    )
    const rejected = h.chat()
    expect(texts(rejected)).toContain('I couldn’t bring them over.')
    expect(texts(rejected)).toContain(
      'Click Import from the visible onboarding window to continue.',
    )
    expect(chipsOf(rejected).editable).toBe(true)
    expect(dockLabels(rejected).at(-1)).toBe('Try again')

    // Terminal failure followed by editing logins off must NOT mutate `you-import`.
    h.session.dispatch({ type: 'submitImport' })
    h.transport.push(
      oldNativeSnapshot({
        status: 'failed',
        error: { code: 'import_failed', message: 'Chrome is busy.' },
      }),
    )
    h.session.dispatch({
      type: 'toggleItem',
      sourceId: CHROME_A.id,
      item: 'cookies',
    })
    h.session.dispatch({
      type: 'toggleItem',
      sourceId: CHROME_A.id,
      item: 'passwords',
    })
    const afterEdit = h.chat()
    expect(
      afterEdit.turns.find((turn) => turn.id === 'you-import')?.bubbles[0],
    ).toMatchObject({ kind: 'text', text: 'Bring my logins' })
    expect(bubbles(afterEdit).some((b) => b.kind === 'keychain')).toBe(true)
    expect(chipsOf(afterEdit).editable).toBe(true)
    expect(dockLabels(afterEdit).at(-1)).toBe('Try again')
    h.unsubscribe()
  })
})

describe('Scenario 4: P-new 1-source flow + 1500ms auto-continue', () => {
  it('renders identical 1-click V3 layout for 1 non-managed source, sends START_IMPORT, and auto-continues after 1500ms', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot({ sources: [CHROME_A] }))

    const initial = h.chat()
    expect(bubbles(initial).some((b) => b.kind === 'profilePicker')).toBe(false)
    expect(dockLabels(initial)).toEqual([
      'Not now',
      `profile:${CHROME_A.id}`,
      'Bring my logins',
    ])

    h.transport.clearSent()
    expect(h.session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(h.transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: {
          sourceId: CHROME_A.id,
          items: ['history', 'bookmarks', 'cookies', 'passwords', 'autofill'],
        },
      },
    ])

    // Cancel button appears while importing when capability is present.
    expect(dockLabels(h.chat())).toEqual(['Cancel'])

    h.transport.push(
      newNativeSnapshot({
        sources: [CHROME_A],
        status: 'succeeded',
        progress: {
          completedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
          totalItems: 4,
        },
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'succeeded',
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
              { item: 'cookies', status: 'succeeded', importedCount: 2 },
              { item: 'passwords', status: 'succeeded', importedCount: 1 },
            ],
          },
        ],
      }),
    )

    expect(texts(h.chat()).at(-1)).toBe('Done. Your logins are here.')
    expect(h.chat().dock).toEqual([])

    h.transport.clearSent()
    h.clock.advanceBy(1499)
    expect(h.transport.sent).toEqual([])
    h.clock.advanceBy(1)
    expect(h.transport.sent).toEqual([{ kind: 'COMPLETE' }])
    h.unsubscribe()
  })

  it('shows all-empty neutral copy for single-profile all-empty succeeded', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot({ sources: [SOURCE_A] }))
    h.session.dispatch({ type: 'submitImport' })
    h.transport.push(
      newNativeSnapshot({
        sources: [SOURCE_A],
        status: 'succeeded',
        progress: { completedItems: [], totalItems: 2 },
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            items: [
              { item: 'history', status: 'empty', importedCount: 0 },
              { item: 'bookmarks', status: 'empty', importedCount: 0 },
            ],
          },
        ],
      }),
    )
    expect(texts(h.chat()).at(-1)).toBe(
      'Done. Nothing saved was found to bring over.',
    )
    h.unsubscribe()
  })
})

describe('Scenarios 6, 7 & 18: Multi-profile batch pick, managed confirm, exactly-one-current, and non-sensitive exclusion', () => {
  it('starts with 1 non-managed source ticked, shows profilePicker + chips caption, and switches to batchReview on >= 2', () => {
    const h = createHarness('mac')
    h.transport.push(
      newNativeSnapshot({ sources: [CHROME_A, CHROME_B, CHROME_C, SOURCE_D] }),
    )

    // 1 source ticked: profilePicker + standard logins-chips with AI caption.
    const onePicked = h.chat()
    expect(bubbles(onePicked).map((b) => b.kind)).toContain('profilePicker')
    expect(chipsOf(onePicked).caption).toBe(
      'Your AI works in this profile (Person 1).',
    )
    expect(dockLabels(onePicked)).toEqual(['Not now', 'Bring my logins'])

    // Scenario 7: ticking managed B opens inline confirmation before ticking.
    h.session.dispatch({ type: 'toggleSource', sourceId: CHROME_B.id })
    const pickerBeforeConfirm = bubbles(h.chat()).find(
      (b) => b.kind === 'profilePicker',
    )
    expect(pickerBeforeConfirm?.kind).toBe('profilePicker')
    if (pickerBeforeConfirm?.kind === 'profilePicker') {
      expect(pickerBeforeConfirm.pendingManaged?.sourceId).toBe(CHROME_B.id)
    }
    expect(h.session.getView().picker.selectedCount).toBe(1)

    // Dismissing clears pending confirmation; confirming adds B and enters batchReview.
    h.session.dispatch({ type: 'dismissManagedConfirmation' })
    expect(h.session.getView().picker.pendingManagedConfirmation).toBeNull()

    h.session.dispatch({ type: 'toggleSource', sourceId: CHROME_B.id })
    h.session.dispatch({ type: 'confirmManaged', sourceId: CHROME_B.id })
    h.session.dispatch({ type: 'toggleSource', sourceId: CHROME_C.id })

    const batchChat = h.chat()
    expect(texts(batchChat)).toContain('Pick which profiles to bring over.')
    const review = bubbles(batchChat).find((b) => b.kind === 'batchReview')
    expect(review?.kind).toBe('batchReview')
    if (review?.kind === 'batchReview') {
      expect(review.sensitiveExcluded).toBe(true)
      expect(review.currentProfileName).toBe('Person 1')
      expect(
        review.rows.map((r) => [
          r.sourceId,
          r.destination?.kind,
          r.offeredItems,
          r.canSetNew,
        ]),
      ).toEqual([
        [CHROME_A.id, 'current', ['history', 'bookmarks'], false],
        [CHROME_B.id, 'new', ['history', 'bookmarks'], true],
        [CHROME_C.id, 'new', ['history', 'bookmarks'], true],
      ])
    }
    expect(dockLabels(batchChat)).toEqual(['Not now', 'Bring 3 profiles'])

    // Moving "Use for AI" to C atomically swaps current and enforces exactly-one-current.
    expect(
      h.session.dispatch({
        type: 'setDestination',
        sourceId: CHROME_C.id,
        destination: { kind: 'current' },
      }),
    ).toEqual({ ok: true })
    expect(
      h.session
        .getView()
        .picker.selectedRows.filter((r) => r.destination?.kind === 'current')
        .map((r) => r.sourceId),
    ).toEqual([CHROME_C.id])

    // Submitting batch sends START_BATCH_IMPORT (history & bookmarks only), zero Keychain bubble.
    h.transport.clearSent()
    expect(h.session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(h.transport.sent[0]).toEqual({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: CHROME_A.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'new' },
          },
          {
            sourceId: CHROME_B.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'new' },
            managedConfirmed: true,
          },
          {
            sourceId: CHROME_C.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    })
    const running = h.chat()
    expect(bubbles(running).some((b) => b.kind === 'keychain')).toBe(false)
    expect(bubbles(running).some((b) => b.kind === 'batchProgress')).toBe(true)
    expect(dockLabels(running)).toEqual(['Cancel'])

    // On batch succeeded: renders batchSummary, NO auto-continue, dock shows Continue.
    h.transport.push(
      newNativeSnapshot({
        sources: [CHROME_A, CHROME_B, CHROME_C, SOURCE_D],
        status: 'succeeded',
        canStartBatch: false,
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: CHROME_B.id,
            displayName: CHROME_B.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 3 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
            ],
          },
          {
            sourceId: CHROME_C.id,
            displayName: CHROME_C.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Work 2' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 4 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
        ],
      }),
    )
    const done = h.chat()
    expect(bubbles(done).some((b) => b.kind === 'batchSummary')).toBe(true)
    expect(bubbles(done).some((b) => b.kind === 'keychain')).toBe(false)
    expect(dockLabels(done)).toEqual(['Continue'])

    h.transport.clearSent()
    h.clock.advanceBy(5000)
    expect(h.transport.sent).toEqual([])
    h.unsubscribe()
  })

  it('shows profilePicker with 0 ticked when the sole discovered source is managed', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot({ sources: [SOURCE_B] }))
    const result = h.chat()
    expect(bubbles(result).some((b) => b.kind === 'profilePicker')).toBe(true)
    expect(result.dock.at(-1)).toMatchObject({ disabled: true })
    h.unsubscribe()
  })
})

describe('Scenarios 8, 9, 10, 19, 20, 21: Cancel, partial failure, subset retry, and canStartBatch', () => {
  it('handles cancel latch, partial summary, subset retry, and canStartBatch=false', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot())
    h.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    h.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    h.session.dispatch({ type: 'submitImport' })

    expect(h.session.dispatch({ type: 'cancelImport' })).toEqual({ ok: true })
    expect(h.chat().dock).toEqual([
      {
        kind: 'secondary',
        label: 'Cancelling…',
        action: 'cancelImport',
        disabled: true,
      },
    ])

    h.transport.push(
      newNativeSnapshot({
        status: 'partial',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'partial',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 2 },
              { item: 'bookmarks', status: 'cancelled' },
            ],
          },
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Side' },
            items: [
              { item: 'history', status: 'cancelled' },
              { item: 'bookmarks', status: 'cancelled' },
            ],
          },
        ],
      }),
    )

    // Scenario 20: canStartBatch=false hides Pick different profiles.
    expect(dockLabels(h.chat())).toEqual(['Continue', 'Retry failed'])

    // Scenario 19: subset retry drops D; unchecking both disables Retry failed.
    h.session.dispatch({ type: 'toggleRetrySource', sourceId: SOURCE_D.id })
    expect(h.chat().dock.at(-1)).toMatchObject({
      label: 'Retry failed',
      disabled: false,
    })

    h.session.dispatch({ type: 'toggleRetrySource', sourceId: SOURCE_C.id })
    expect(h.chat().dock.at(-1)).toMatchObject({
      label: 'Retry failed',
      disabled: true,
    })

    h.session.dispatch({ type: 'toggleRetrySource', sourceId: SOURCE_C.id })
    h.transport.clearSent()
    expect(h.session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    expect(h.transport.sent).toEqual([
      { kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_C.id] } },
    ])
    expect(bubbles(h.chat()).some((b) => b.kind === 'keychain')).toBe(false)
    h.unsubscribe()
  })

  it('Scenario 21: offers Pick different profiles when canStartBatch is true after 0-write failure', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot())
    h.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    h.session.dispatch({ type: 'submitImport' })

    h.transport.push(
      newNativeSnapshot({
        status: 'failed',
        canStartBatch: true,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'failed',
            destination: { kind: 'current', profileName: 'Person 1' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
            ],
          },
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'failed',
            destination: { kind: 'new', profileName: 'Side' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
            ],
          },
        ],
      }),
    )

    expect(dockLabels(h.chat())).toEqual([
      'Not now',
      'Pick different profiles',
      'Retry failed',
    ])

    expect(h.session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    const backToPicker = h.chat()
    expect(bubbles(backToPicker).some((b) => b.kind === 'batchSummary')).toBe(
      false,
    )
    expect(dockLabels(backToPicker)).toEqual(['Not now', 'Bring 2 profiles'])
    h.unsubscribe()
  })

  it('binding r4 + 008.msg: offers Continue when interrupted run kept data, and separates policy vs non-policy destination failure', () => {
    // 1. Cancelled entry that kept records -> Continue (not Not now), no Retry failed when zero items kept 0.
    const h1 = createHarness('mac')
    h1.transport.push(
      newNativeSnapshot({
        status: 'cancelled',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'cancelled',
            destination: {
              kind: 'current',
              profileName: 'Personal',
              retained: true,
            },
            items: [{ item: 'history', status: 'cancelled', importedCount: 8 }],
          },
        ],
      }),
    )
    expect(dockLabels(h1.chat())).toEqual(['Continue'])
    h1.unsubscribe()

    // 2. Policy destination failure (`profile_creation_not_allowed`): hides Retry failed.
    const h2 = createHarness('mac')
    h2.transport.push(
      newNativeSnapshot({
        status: 'failed',
        canStartBatch: true,
        error: { code: 'import_failed', message: 'Could not create profile.' },
        results: [
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'failed',
            destination: { kind: 'new', profileName: 'Work', retained: false },
            error: {
              code: 'profile_creation_not_allowed',
              message:
                'Your organization policy does not allow creating new browser profiles.',
            },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'destination_unavailable',
                importedCount: 0,
              },
            ],
          },
        ],
      }),
    )
    expect(dockLabels(h2.chat())).toEqual([
      'Not now',
      'Pick different profiles',
    ])
    h2.unsubscribe()

    // 3. Non-policy destination failure (`import_failed`): offers Retry failed.
    const h3 = createHarness('mac')
    h3.transport.push(
      newNativeSnapshot({
        status: 'failed',
        canStartBatch: true,
        error: { code: 'import_failed', message: 'Could not create profile.' },
        results: [
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'failed',
            destination: { kind: 'new', profileName: 'Work', retained: false },
            error: {
              code: 'import_failed',
              message:
                'Could not create a destination profile for this import.',
            },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'destination_unavailable',
                importedCount: 0,
              },
            ],
          },
        ],
      }),
    )
    expect(dockLabels(h3.chat())).toEqual([
      'Not now',
      'Pick different profiles',
      'Retry failed',
    ])
    h3.unsubscribe()

    // 4. 013.msg: partial + nothing_to_retry preserves batchSummary with inline rejectionMessage and clears on accepted retry.
    const h4 = createHarness('mac')
    h4.transport.push(
      newNativeSnapshot({
        status: 'partial',
        canStartBatch: false,
        error: {
          code: 'nothing_to_retry',
          message: 'No retryable items remain for the requested profile.',
        },
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: {
              kind: 'current',
              profileName: 'Personal',
              retained: true,
            },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'partial',
            destination: { kind: 'new', profileName: 'Side', retained: true },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
                importedCount: 0,
              },
              { item: 'bookmarks', status: 'succeeded', importedCount: 4 },
            ],
          },
        ],
      }),
    )
    const summaryBubble = bubbles(h4.chat()).find(
      (b) => b.kind === 'batchSummary',
    )
    expect(summaryBubble?.kind).toBe('batchSummary')
    if (summaryBubble?.kind === 'batchSummary') {
      expect(summaryBubble.rejectionMessage).toBe(
        'No retryable items remain for the requested profile.',
      )
    }
    expect(dockLabels(h4.chat())).toEqual(['Continue', 'Retry failed'])
    expect(h4.session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    const afterRetry = bubbles(h4.chat()).find((b) => b.kind === 'batchSummary')
    expect(afterRetry).toBeUndefined()
    expect(h4.session.getView().rejectionError).toBeUndefined()
    h4.unsubscribe()
  })
})

describe('Scenarios 11 & 12: Single-profile macOS Keychain denied vs granted', () => {
  it('never claims logins when Keychain is denied and surfaces batchSummary with manual sign-in guidance', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot({ sources: [CHROME_A] }))
    h.session.dispatch({ type: 'submitImport' })

    // Scenario 11: Keychain denied -> bookmarks & history succeeded, logins failed/skipped.
    h.transport.push(
      newNativeSnapshot({
        sources: [CHROME_A],
        status: 'partial',
        progress: { completedItems: ['history', 'bookmarks'], totalItems: 4 },
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'partial',
            destination: { kind: 'current', profileName: 'Person 1' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
              { item: 'cookies', status: 'skipped', reason: 'keychain_denied' },
              {
                item: 'passwords',
                status: 'failed',
                reason: 'keychain_denied',
              },
            ],
          },
        ],
      }),
    )

    const denied = h.chat()
    expect(texts(denied)).not.toContain('Done. Your logins are here.')
    const summary = bubbles(denied).find((b) => b.kind === 'batchSummary')
    expect(summary?.kind).toBe('batchSummary')
    if (summary?.kind === 'batchSummary') {
      expect(summary.run.summary.hasImportedLogins).toBe(false)
      expect(summary.run.entries[0]?.needsManualSignIn).toBe(true)
    }
    expect(dockLabels(denied)).toEqual(['Continue'])
    h.unsubscribe()
  })

  it('Scenario 12: claims logins only when Keychain granted and login item succeeded', () => {
    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot({ sources: [CHROME_A] }))
    h.session.dispatch({ type: 'submitImport' })
    h.transport.push(
      newNativeSnapshot({
        sources: [CHROME_A],
        status: 'succeeded',
        progress: {
          completedItems: ['history', 'bookmarks', 'passwords'],
          totalItems: 3,
        },
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'succeeded',
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
              { item: 'passwords', status: 'succeeded', importedCount: 1 },
            ],
          },
        ],
      }),
    )
    expect(texts(h.chat()).at(-1)).toBe('Done. Your logins are here.')
    h.unsubscribe()
  })
})

describe('Scenario 13: Reload hydration skips Hi with instant bubbles', () => {
  it('hydrates directly into a running batch with instant=true and Cancel dock', () => {
    const h = createHarness('mac')
    h.transport.push(
      newNativeSnapshot({
        status: 'importing',
        canStartBatch: false,
        progress: {
          currentSourceId: SOURCE_B.id,
          currentSourceName: SOURCE_B.displayName,
          currentItem: 'bookmarks',
          completedItems: ['history'],
          totalItems: 2,
          completedSources: 1,
          totalSources: 2,
        },
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'importing',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 3 },
              { item: 'bookmarks', status: 'importing' },
            ],
          },
        ],
      }),
    )

    // Narrative is still initial `'hi'` right after page reload.
    const hydrated = h.chat(initialChatNarrative)
    expect(hydrated.progress).toBe(2)
    expect(bubbles(hydrated).every((bubble) => bubble.instant === true)).toBe(
      true,
    )
    expect(bubbles(hydrated).some((b) => b.kind === 'batchProgress')).toBe(true)
    expect(bubbles(hydrated).some((b) => b.kind === 'keychain')).toBe(false)
    expect(dockLabels(hydrated)).toEqual(['Cancel'])
    h.unsubscribe()
  })

  it('hydrates directly into already-succeeded single import with Continue dock (no dead-end)', () => {
    const h = createHarness('mac')
    h.transport.push(
      newNativeSnapshot({
        sources: [CHROME_A],
        status: 'succeeded',
        progress: { completedItems: ['bookmarks', 'history'], totalItems: 2 },
        results: [
          {
            sourceId: CHROME_A.id,
            displayName: CHROME_A.displayName,
            status: 'succeeded',
            items: [
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
              { item: 'history', status: 'succeeded', importedCount: 5 },
            ],
          },
        ],
      }),
    )

    const hydrated = h.chat(initialChatNarrative)
    expect(hydrated.progress).toBe(2)
    expect(texts(hydrated).at(-1)).toBe(
      'Done. Your bookmarks and history are here.',
    )
    expect(dockLabels(hydrated)).toEqual(['Continue'])
    h.unsubscribe()
  })

  it('requires visible source and item confirmation on reload onto failed single C (never switching to A) and fresh managed confirmation for B', () => {
    const h = createHarness('mac')
    h.transport.push(
      newNativeSnapshot({
        sources: [SOURCE_A, SOURCE_B, SOURCE_C],
        status: 'failed',
        error: { code: 'import_cancelled', message: 'Import was cancelled.' },
        results: [
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'failed',
          },
        ],
      }),
    )

    const hydrated = h.chat(initialChatNarrative)
    expect(hydrated.progress).toBe(2)
    expect(texts(hydrated)).toContain(
      'Pick your profile and what to bring over before trying again.',
    )
    expect(dockLabels(hydrated)).toEqual(['Not now', 'Review and try again'])
    expect(hydrated.dock[1]).toMatchObject({ action: 'editSelection' })
    h.transport.clearSent()
    expect(h.session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'confirmation_required',
    })
    expect(h.transport.sent).toEqual([])

    // Review and try again opens visible picker with C preselected (not A) and lets user restrict to bookmarks only.
    expect(h.session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    const reviewing = h.chat(initialChatNarrative)
    expect(bubbles(reviewing).some((b) => b.kind === 'profilePicker')).toBe(
      true,
    )
    expect(chipsOf(reviewing).sourceId).toBe(SOURCE_C.id)
    expect(
      h.session.dispatch({
        type: 'toggleItem',
        sourceId: SOURCE_C.id,
        item: 'history',
      }),
    ).toEqual({ ok: true })
    expect(h.session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(h.transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: { sourceId: SOURCE_C.id, items: ['bookmarks'] },
      },
    ])
    h.unsubscribe()

    // Managed B failing on reload never falls back to A and requires fresh managed confirmation.
    const hm = createHarness('mac')
    hm.transport.push(
      newNativeSnapshot({
        sources: [SOURCE_A, SOURCE_B, SOURCE_C],
        status: 'failed',
        error: { code: 'import_cancelled', message: 'Import was cancelled.' },
        results: [
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'failed',
          },
        ],
      }),
    )
    expect(hm.session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    expect(hm.session.getView().picker.selectedRows).toEqual([])
    expect(
      hm.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id }),
    ).toEqual({ ok: true })
    expect(
      hm.session.getView().picker.pendingManagedConfirmation?.sourceId,
    ).toBe(SOURCE_B.id)
    hm.unsubscribe()
  })
})

describe('Windows', () => {
  it('hides cookies and passwords, skips Mac heads-up, and ends on the round-4 line', () => {
    const h = createHarness('windows')
    h.transport.push(oldNativeSnapshot({ sources: [CHROME_A] }))

    const initial = h.chat()
    expect(texts(initial)).toContain('Want your Chrome things here?')
    expect(chipsOf(initial).chips.map((chip) => [chip.label, chip.on])).toEqual(
      [
        ['Bookmarks', true],
        ['History', true],
        ['Autofill', true],
        ['Extensions', false],
        ['Search engines', false],
      ],
    )
    expect(dockLabels(initial).at(-1)).toBe('Bring them over')

    h.transport.clearSent()
    h.session.dispatch({ type: 'submitImport' })
    expect(h.transport.sent[0]).toEqual({
      kind: 'START_IMPORT',
      request: {
        sourceId: CHROME_A.id,
        items: ['history', 'bookmarks', 'autofill'],
      },
    })
    expect(bubbles(h.chat()).some((b) => b.kind === 'keychain')).toBe(false)
    expect(texts(h.chat()).at(-1)).toBe('Bringing them over… 0 of 3')

    h.transport.push(
      oldNativeSnapshot({
        sources: [CHROME_A],
        status: 'succeeded',
        progress: {
          completedItems: ['history', 'bookmarks', 'autofill'],
          totalItems: 3,
        },
      }),
    )
    expect(texts(h.chat()).at(-1)).toBe(
      'Done. Your bookmarks and history are here.',
    )
    h.unsubscribe()
  })
})

describe('Leaving', () => {
  it('Reconnect hands straight to setup with the person’s reply', () => {
    const narrative = chatNarrativeReducer(initialChatNarrative, {
      type: 'exit',
      reply: 'Reconnect',
    })
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ setupState: 'preparing' })),
      narrative,
    )
    expect(result.progress).toBe(3)
    expect(texts(result).slice(-2)).toEqual([
      'Reconnect',
      'Getting your cockpit ready…',
    ])
    expect(result.dock).toEqual([])
  })

  it('Not now locks the chips and shows setup', () => {
    const narrative = chatNarrativeReducer(onLogins, {
      type: 'exit',
      reply: 'Not now',
    })
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ setupState: 'preparing' })),
      narrative,
    )
    expect(chipsOf(result).editable).toBe(false)
    expect(texts(result).slice(-2)).toEqual([
      'Not now',
      'Getting your cockpit ready…',
    ])
  })

  it('offers a retry when native setup fails', () => {
    const result = buildOnboardingChat(
      viewFromSnapshot(oldNativeSnapshot({ setupState: 'failed' })),
      { step: 'logins', exitReply: 'Not now' },
    )
    expect(texts(result).at(-1)).toBe(
      'Setup didn’t finish. Let’s try that again.',
    )
    expect(result.dock).toEqual([
      { kind: 'primary', label: 'Try again', action: 'retrySetup' },
    ])
  })
})

describe('never uses jargon the person would have to decode', () => {
  it('keeps MCP, server, endpoint, terminal and config out of every line across all states', () => {
    const states: OnboardingChat[] = [
      buildOnboardingChat(
        viewFromSnapshot(oldNativeSnapshot()),
        initialChatNarrative,
      ),
      buildOnboardingChat(viewFromSnapshot(oldNativeSnapshot()), onLogins),
      buildOnboardingChat(
        viewFromSnapshot(oldNativeSnapshot({ sources: [] })),
        onLogins,
      ),
      buildOnboardingChat(
        viewFromSnapshot(
          oldNativeSnapshot({
            status: 'ready',
            error: { code: 'rejected', message: 'Please try again.' },
          }),
        ),
        onLogins,
      ),
      buildOnboardingChat(
        viewFromSnapshot(oldNativeSnapshot({ setupState: 'preparing' })),
        onLogins,
      ),
      buildOnboardingChat(
        viewFromSnapshot(oldNativeSnapshot({ setupState: 'failed' })),
        onLogins,
      ),
    ]

    const h = createHarness('mac')
    h.transport.push(newNativeSnapshot())
    states.push(h.chat())
    h.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    states.push(h.chat())
    h.session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    states.push(h.chat())
    h.session.dispatch({ type: 'submitImport' })
    states.push(h.chat())
    h.session.dispatch({ type: 'cancelImport' })
    states.push(h.chat())
    h.transport.push(
      newNativeSnapshot({
        status: 'partial',
        canStartBatch: true,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Work' },
            items: [{ item: 'history', status: 'cancelled' }],
          },
        ],
      }),
    )
    states.push(h.chat())
    h.unsubscribe()

    const copy = states
      .flatMap((result) => [
        ...texts(result),
        ...dockLabels(result),
        ...bubbles(result).flatMap((bubble) => {
          if (bubble.kind === 'chips') {
            return [
              ...bubble.chips.map((c) => c.label),
              ...(bubble.caption ? [bubble.caption] : []),
            ]
          }
          return []
        }),
      ])
      .join(' ')
    expect(copy).not.toMatch(/\b(MCP|server|endpoint|terminal|config)\b/i)
  })
})
