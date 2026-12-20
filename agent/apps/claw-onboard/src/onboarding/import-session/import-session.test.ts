/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterEach, describe, expect, it } from 'bun:test'
import {
  createSyntheticMockTransport,
  SYNTHETIC_ONBOARDING_SOURCES,
} from './adapters-mock'
import {
  createFakeClock,
  createFakeTransport,
  type FakeTransportOptions,
} from './adapters-testing'
import {
  createChromiumWebUITransport,
  createWebUIOnboardingPorts,
  readBrowserPlatform,
} from './adapters-webui'
import {
  browserShortName,
  createSessionModel,
  isChromeSource,
  isLoginItem,
  itemReasonCopy,
  projectOnboardingView,
  reduceSessionModel,
  rejectionErrorCopy,
  sourceDisplayLabel,
} from './model'
import { type OnboardingProduct, policyForProduct } from './policy'
import {
  createOnboardingSession,
  type OnboardingDiagnosticEvent,
  type OnboardingTransportPort,
} from './session'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportItemReason,
  type BrowserOSImportSource,
  type BrowserOSOnboardingChrome,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
  type HostPlatform,
  type OnboardingWireCommand,
} from './wire'

const [SOURCE_A, SOURCE_B, SOURCE_C, SOURCE_D] = SYNTHETIC_ONBOARDING_SOURCES

/** Synthetic capability descriptor exercising single-profile login/Keychain preservation and batch exclusion (zero real data). */
function withFullChromeCapabilities(
  source: BrowserOSImportSource,
): BrowserOSImportSource {
  return {
    ...source,
    supportedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'autofill',
      'extensions',
      'searchEngines',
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

const SINGLE_CHROME_A = withFullChromeCapabilities(SOURCE_A)
const SINGLE_CHROME_B = withFullChromeCapabilities(SOURCE_B)
const SINGLE_CHROME_C = withFullChromeCapabilities(SOURCE_C)

const SAFARI_SOURCE: BrowserOSImportSource = {
  id: 'synthetic-safari-default',
  displayName: 'Safari',
  browserName: 'Safari',
  profileName: '',
  profileLabel: 'Safari',
  accountName: '',
  isManaged: false,
  supportedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
  recommendedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
}

const ALL_CAPABILITIES = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
] as const

function newNativeState(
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

function oldNativeState(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    sources: [...SYNTHETIC_ONBOARDING_SOURCES],
    ...overrides,
  }
}

function createTestHarness(options?: {
  product?: OnboardingProduct
  fallbackPlatform?: HostPlatform
  onSend?: FakeTransportOptions['onSend']
}) {
  const clock = createFakeClock()
  const diagnostics: OnboardingDiagnosticEvent[] = []
  const transport = createFakeTransport({
    onSend: options?.onSend,
  })
  const session = createOnboardingSession(
    {
      transport,
      clock,
      fallbackPlatform: options?.fallbackPlatform ?? 'mac',
      diagnostics: {
        emit(event) {
          diagnostics.push(event)
        },
      },
    },
    policyForProduct(options?.product ?? 'app-onboard'),
  )
  const unsubscribe = session.subscribe(() => {})
  return { session, transport, clock, diagnostics, unsubscribe }
}

describe('Scenario 3: P-old-native single-profile fallback', () => {
  it('auto-selects first eligible source even when managed, uses radio selection, and sends START_IMPORT', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(
      oldNativeState({
        sources: [SINGLE_CHROME_B, SINGLE_CHROME_A, SINGLE_CHROME_C],
      }),
    )

    const view = session.getView()
    expect(view.mode).toBe('single')
    expect(view.picker.isBatchImport).toBe(false)
    expect(view.capabilities.multiProfileImport).toBe(false)
    expect(view.capabilities.cancelImport).toBe(false)
    expect(view.capabilities.retryImport).toBe(false)
    expect(view.picker.selectedRows.map((r) => r.sourceId)).toEqual([
      SOURCE_B.id,
    ])
    expect(view.picker.selectedRows[0]?.destination).toBeNull()
    expect(view.picker.keychainNotice).toEqual({
      required: true,
      chromeLoginSourceCount: 1,
      promptCadence: 'single',
      expectedPromptCount: 1,
      recommendedAction: 'Allow',
    })

    // Radio switch directly selects SOURCE_A without managed confirmation.
    expect(
      session.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id }),
    ).toEqual({ ok: true })
    expect(
      session.getView().picker.selectedRows.map((r) => r.sourceId),
    ).toEqual([SOURCE_A.id])

    // Destination edits are unavailable in single mode.
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_A.id,
        destination: { kind: 'new' },
      }),
    ).toEqual({ ok: false, reason: 'capability_unavailable' })

    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: {
          sourceId: SOURCE_A.id,
          items: ['history', 'bookmarks', 'cookies', 'passwords', 'autofill'],
        },
      },
    ])

    // Cancel is unavailable in P-old-native.
    expect(session.getView().run?.canCancel).toBe(false)
    expect(session.dispatch({ type: 'cancelImport' })).toEqual({
      ok: false,
      reason: 'capability_unavailable',
    })

    unsubscribe()
  })
})

describe('Scenarios 4, 5, 6, 7, 17 & batch exclusion: single->current stays START_IMPORT; batch allows only history & bookmarks', () => {
  it('Scenario 4: 1 ticked source -> current preserves START_IMPORT with full single-profile items intact', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'app-onboard',
    })
    transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_B, SINGLE_CHROME_A, SINGLE_CHROME_C, SOURCE_D],
      }),
    )

    const view = session.getView()
    expect(view.mode).toBe('batch')
    expect(view.picker.isBatchImport).toBe(false)
    expect(view.picker.sensitiveItemsExcludedForBatch).toBe(false)
    expect(view.picker.selectedRows.map((r) => r.sourceId)).toEqual([
      SOURCE_A.id,
    ])
    expect(view.picker.selectedRows[0]?.destination).toEqual({
      kind: 'current',
    })
    expect(view.picker.keychainNotice.required).toBe(true)

    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: {
          sourceId: SOURCE_A.id,
          items: ['history', 'bookmarks', 'cookies', 'passwords', 'autofill'],
        },
      },
    ])
    expect(session.getView().run?.wireMode).toBe('legacy-single')
    expect(session.getView().run?.summary.batchExcludedSensitiveData).toBe(
      false,
    )
    unsubscribe()
  })

  it('single source targeting new switches to START_BATCH_IMPORT and excludes cookies, passwords, autofill, extensions, searchEngines', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'app-onboard',
    })
    transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_A, SINGLE_CHROME_C],
      }),
    )
    expect(session.getView().picker.isBatchImport).toBe(false)

    // Switching the sole source to a new destination enters batch mode.
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_A.id,
        destination: { kind: 'new', profileName: 'Imported Personal' },
      }),
    ).toEqual({ ok: true })

    const view = session.getView()
    expect(view.picker.isBatchImport).toBe(true)
    expect(view.picker.sensitiveItemsExcludedForBatch).toBe(true)
    expect(view.picker.selectedRows[0]?.offeredItems).toEqual([
      'history',
      'bookmarks',
    ])
    expect(view.picker.selectedRows[0]?.selectedItems).toEqual([
      'history',
      'bookmarks',
    ])
    expect(view.picker.keychainNotice.required).toBe(false)

    // Attempting to toggle excluded sensitive/non-batch items is rejected.
    for (const excluded of [
      'cookies',
      'passwords',
      'autofill',
      'extensions',
      'searchEngines',
    ] as const) {
      expect(
        session.dispatch({
          type: 'toggleItem',
          sourceId: SOURCE_A.id,
          item: excluded,
        }),
      ).toEqual({ ok: false, reason: 'unsupported_item' })
    }

    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      {
        kind: 'START_BATCH_IMPORT',
        request: {
          entries: [
            {
              sourceId: SOURCE_A.id,
              items: ['history', 'bookmarks'],
              destination: { kind: 'new', profileName: 'Imported Personal' },
            },
          ],
        },
      },
    ])
    expect(session.getView().run?.summary.batchExcludedSensitiveData).toBe(true)
    unsubscribe()
  })

  it('Scenario 5: Skip sends COMPLETE without creating an import run', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState())
    transport.clearSent()

    expect(session.dispatch({ type: 'complete' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([{ kind: 'COMPLETE' }])
    expect(session.getView().phase).toBe('setup')
    expect(session.getView().setup.state).toBe('preparing')
    expect(session.getView().run).toBeNull()
    unsubscribe()
  })

  it('Scenario 7: requires explicit managed confirmation and starts with 0 ticked when all sources are managed', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState({ sources: [SOURCE_B, SOURCE_C] }))

    // Only SOURCE_C is non-managed so SOURCE_C starts ticked; check all-managed separately.
    const allManaged = createTestHarness()
    allManaged.transport.push(newNativeState({ sources: [SOURCE_B] }))
    expect(allManaged.session.getView().picker.selectedCount).toBe(0)
    expect(allManaged.session.getView().picker.submitBlockers).toContain(
      'no_sources_selected',
    )
    allManaged.unsubscribe()

    // Ticking managed B opens confirmation without selecting it.
    expect(
      session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id }),
    ).toEqual({ ok: true })
    expect(session.getView().picker.selectedCount).toBe(1)
    expect(session.getView().picker.pendingManagedConfirmation).toEqual({
      sourceId: SOURCE_B.id,
      label: 'Work',
      displayName: SOURCE_B.displayName,
      accountName: SOURCE_B.accountName,
    })

    // Dismissing clears pending confirmation.
    expect(session.dispatch({ type: 'dismissManagedConfirmation' })).toEqual({
      ok: true,
    })
    expect(session.getView().picker.pendingManagedConfirmation).toBeNull()

    // Confirming selects B with managedConfirmed: true and enters multi-profile batch.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    expect(
      session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id }),
    ).toEqual({ ok: true })
    expect(
      session.getView().picker.rows.find((r) => r.sourceId === SOURCE_B.id)
        ?.managedConfirmed,
    ).toBe(true)

    // Unticking clears managedConfirmed so re-ticking asks again.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    expect(session.getView().picker.selectedCount).toBe(1)
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    expect(session.getView().picker.selectedCount).toBe(1)
    expect(session.getView().picker.pendingManagedConfirmation?.sourceId).toBe(
      SOURCE_B.id,
    )

    // Submitting confirmed managed source in batch includes managedConfirmed: true and only history/bookmarks.
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent[0]).toEqual({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_B.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'new' },
            managedConfirmed: true,
          },
          {
            sourceId: SOURCE_C.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'current' },
          },
        ],
      },
    })
    unsubscribe()
  })

  it('Scenario 6 & 17 (app-onboard): batch excludes sensitive items even when sources advertise full Chrome items, supports custom names and completed run retention', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'app-onboard',
    })
    transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_A, SINGLE_CHROME_B, SINGLE_CHROME_C, SOURCE_D],
      }),
    )

    // Select B (managed -> confirm) and C -> enters multi-profile batch.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })

    // Verify zero Keychain prompts and strict history/bookmarks exclusion in batch.
    expect(session.getView().picker.isBatchImport).toBe(true)
    expect(session.getView().picker.keychainNotice.required).toBe(false)
    for (const row of session.getView().picker.selectedRows) {
      expect(row.offeredItems).toEqual(['history', 'bookmarks'])
      expect(row.selectedItems).toEqual(['history', 'bookmarks'])
    }

    // Customize C's destination name with surrounding spaces (trimmed on wire/preview).
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_C.id,
        destination: { kind: 'new', profileName: '  Work Personal  ' },
      }),
    ).toEqual({ ok: true })
    expect(
      session.getView().picker.rows.find((r) => r.sourceId === SOURCE_C.id)
        ?.previewDestinationName,
    ).toBe('Work Personal')

    // Reassigning current atomically demotes A to new.
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_B.id,
        destination: { kind: 'current' },
      }),
    ).toEqual({ ok: true })
    expect(
      session
        .getView()
        .picker.selectedRows.map((r) => [r.sourceId, r.destination?.kind]),
    ).toEqual([
      [SOURCE_A.id, 'new'],
      [SOURCE_B.id, 'current'],
      [SOURCE_C.id, 'new'],
    ])

    // app-onboard permits switching current to new (0 current entries).
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_B.id,
        destination: { kind: 'new' },
      }),
    ).toEqual({ ok: true })
    expect(session.getView().picker.canSubmit).toBe(true)

    // Restore A to current before submitting A, B, C.
    session.dispatch({
      type: 'setDestination',
      sourceId: SOURCE_A.id,
      destination: { kind: 'current' },
    })

    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      {
        kind: 'START_BATCH_IMPORT',
        request: {
          entries: [
            {
              sourceId: SOURCE_A.id,
              items: ['history', 'bookmarks'],
              destination: { kind: 'current' },
            },
            {
              sourceId: SOURCE_B.id,
              items: ['history', 'bookmarks'],
              destination: { kind: 'new' },
              managedConfirmed: true,
            },
            {
              sourceId: SOURCE_C.id,
              items: ['history', 'bookmarks'],
              destination: { kind: 'new', profileName: 'Work Personal' },
            },
          ],
        },
      },
    ])

    // Native reports succeeded for all 3 entries (history & bookmarks only).
    transport.push(
      newNativeState({
        status: 'succeeded',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 4 },
            ],
          },
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
            ],
          },
        ],
      }),
    )

    expect(session.getView().run?.summary.createdNewProfileCount).toBe(2)
    expect(session.getView().run?.summary.hasImportedLogins).toBe(false)
    expect(session.getView().run?.summary.batchExcludedSensitiveData).toBe(true)

    // Scenario 17: Continue sends COMPLETE and preserves run summary across completed snapshot.
    transport.clearSent()
    expect(session.dispatch({ type: 'complete' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([{ kind: 'COMPLETE' }])
    transport.push(
      newNativeState({
        status: 'completed',
        setupState: 'ready',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
        ],
      }),
    )
    expect(session.getView().phase).toBe('setup')
    expect(session.getView().run?.status).toBe('succeeded')
    expect(session.getView().run?.summary.succeededItems).toEqual(['history'])
    unsubscribe()
  })

  it('app-onboard promotes sole remaining non-explicit-new source to current when current is unticked', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'app-onboard',
    })
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    // A is current, C is implicit new. Untick A -> C becomes current.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id })
    expect(
      session
        .getView()
        .picker.selectedRows.map((r) => [r.sourceId, r.destination?.kind]),
    ).toEqual([[SOURCE_C.id, 'current']])

    // If C is explicitly set to new, ticking D and unticking D keeps C as new.
    session.dispatch({
      type: 'setDestination',
      sourceId: SOURCE_C.id,
      destination: { kind: 'new', profileName: 'Custom C' },
    })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    expect(session.getView().picker.selectedRows[0]?.destination).toEqual({
      kind: 'new',
      profileName: 'Custom C',
    })
    unsubscribe()
  })

  it('claw-onboard enforces strictly 1 current destination and auto-promotes on untick or removal', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'claw-onboard',
    })
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })

    // Cannot move the sole current entry to new.
    expect(
      session.dispatch({
        type: 'setDestination',
        sourceId: SOURCE_A.id,
        destination: { kind: 'new' },
      }),
    ).toEqual({ ok: false, reason: 'destination_policy_violation' })
    expect(
      session.getView().picker.rows.find((r) => r.sourceId === SOURCE_A.id)
        ?.canSetNew,
    ).toBe(false)

    // Unticking current auto-promotes C to current.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id })
    expect(
      session
        .getView()
        .picker.selectedRows.map((r) => [r.sourceId, r.destination?.kind]),
    ).toEqual([[SOURCE_C.id, 'current']])

    // Tick D (new), then drop C on refresh -> D auto-promotes to current.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    transport.push(newNativeState({ sources: [SOURCE_A, SOURCE_D] }))
    expect(
      session
        .getView()
        .picker.selectedRows.map((r) => [r.sourceId, r.destination?.kind]),
    ).toEqual([[SOURCE_D.id, 'current']])
    unsubscribe()
  })
})

describe('Scenarios 8, 9, 10, 19, 20, 21: Cancel, partial failure, subset retry, and canStartBatch gating', () => {
  it('Scenarios 8, 19, 20: cancel mid-batch sets cancelling latch, computes createdNewProfileCount excluding unstarted C, blocks second batch, and supports subset retry', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    session.dispatch({ type: 'submitImport' })

    transport.clearSent()
    expect(session.dispatch({ type: 'cancelImport' })).toEqual({ ok: true })
    expect(session.getView().run?.cancelling).toBe(true)
    expect(session.getView().run?.canCancel).toBe(false)
    expect(session.dispatch({ type: 'cancelImport' })).toEqual({
      ok: false,
      reason: 'already_cancelling',
    })
    expect(transport.sent).toEqual([{ kind: 'CANCEL_IMPORT' }])

    // Native finishes cancellation: A succeeded, B partial, C unstarted cancelled (non-sensitive batch items only).
    transport.push(
      newNativeState({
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
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'partial',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 3 },
              { item: 'bookmarks', status: 'cancelled' },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Work 2' },
            items: [
              { item: 'history', status: 'cancelled' },
              { item: 'bookmarks', status: 'cancelled' },
            ],
          },
        ],
      }),
    )

    const view = session.getView()
    expect(view.phase).toBe('partial')
    expect(view.run?.cancelling).toBe(false)
    expect(view.run?.summary.wasCancelled).toBe(true)
    expect(view.run?.summary.batchExcludedSensitiveData).toBe(true)
    // Only B created a new profile; unstarted cancelled C did NOT.
    expect(view.run?.summary.createdNewProfileCount).toBe(1)
    expect(view.run?.summary.retryableSourceIds).toEqual([
      SOURCE_B.id,
      SOURCE_C.id,
    ])
    // Batch retry never triggers macOS Keychain prompts.
    expect(view.run?.retryKeychainNotice.required).toBe(false)

    // Scenario 20: canStartBatch is false -> editSelection & submitImport blocked.
    expect(view.run?.canEditSelection).toBe(false)
    expect(session.dispatch({ type: 'editSelection' })).toEqual({
      ok: false,
      reason: 'cannot_edit_selection',
    })
    expect(session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'batch_already_applied',
    })

    // Scenario 19: subset retry drops C and sends explicit sourceIds: [B].
    expect(
      session.dispatch({ type: 'toggleRetrySource', sourceId: SOURCE_C.id }),
    ).toEqual({ ok: true })
    expect(session.getView().run?.retryKeychainNotice.required).toBe(false)

    transport.clearSent()
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      { kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_B.id] } },
    ])
    // Optimistic snapshot preserves A verbatim and resets only B's cancelled item to pending.
    const optimisticResults = session.getView().run?.entries ?? []
    expect(optimisticResults[0]?.status).toBe('succeeded')
    expect(optimisticResults[1]?.status).toBe('importing')
    expect(optimisticResults[1]?.succeededItems.map((i) => i.item)).toEqual([
      'history',
    ])
    expect(optimisticResults[1]?.pendingItems.map((i) => i.item)).toEqual([
      'bookmarks',
    ])
    expect(optimisticResults[2]?.status).toBe('cancelled')

    unsubscribe()
  })

  it('Scenarios 9 & 10: partial history failure sends explicit sourceIds even when all retryable selected and ignores unsupported non-batch items on retry', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    session.dispatch({ type: 'submitImport' })

    transport.push(
      newNativeState({
        status: 'partial',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 4 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'partial',
            destination: { kind: 'new', profileName: 'Side' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
              { item: 'bookmarks', status: 'succeeded', importedCount: 6 },
              {
                item: 'passwords',
                status: 'skipped',
                reason: 'unsupported',
              },
            ],
          },
        ],
      }),
    )

    const view = session.getView()
    expect(view.run?.summary.wasCancelled).toBe(false)
    expect(view.run?.summary.hasImportedLogins).toBe(false)
    expect(view.run?.summary.retryableSourceIds).toEqual([SOURCE_D.id])
    expect(view.run?.retryKeychainNotice).toEqual({
      required: false,
      chromeLoginSourceCount: 0,
      promptCadence: 'none',
      expectedPromptCount: 0,
      recommendedAction: 'Allow',
    })

    // Retrying always sends explicit selected eligible `sourceIds` and never resets unsupported sensitive items to pending.
    transport.clearSent()
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      { kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_D.id] } },
    ])
    expect(session.getView().run?.keychainNotice.required).toBe(false)
    expect(
      session.getView().run?.entries[1]?.pendingItems.map((i) => i.item),
    ).toEqual(['history'])
    expect(
      session.getView().run?.entries[1]?.skippedItems.map((i) => i.item),
    ).toEqual(['passwords'])
    unsubscribe()
  })

  it('Scenario 21: canStartBatch true after 0-write batch failure allows editSelection and a fresh batch', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    session.dispatch({ type: 'submitImport' })

    transport.push(
      newNativeState({
        status: 'failed',
        canStartBatch: true,
        error: {
          code: 'import_failed',
          message: 'History database unreadable.',
        },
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
        ],
      }),
    )

    expect(session.getView().phase).toBe('failed')
    expect(session.getView().run?.canEditSelection).toBe(true)
    expect(session.getView().run?.summary.createdNewProfileCount).toBe(0)

    expect(session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    expect(session.getView().phase).toBe('picker')
    expect(session.getView().run).toBeNull()

    // Change selection to C + D and submit a fresh batch.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id })
    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent[0]).toMatchObject({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          { sourceId: SOURCE_C.id, items: ['history', 'bookmarks'] },
          { sourceId: SOURCE_D.id, items: ['history', 'bookmarks'] },
        ],
      },
    })
    unsubscribe()
  })
})

describe('Scenarios 11, 12, 13, 15, 16: Single-profile Keychain, zero-Keychain batch reload hydration, pre-start rejection, and refresh reorder', () => {
  it('Scenarios 11 & 12: preserves macOS Keychain for single-profile Chrome logins (excluding Safari) and strictly disables Keychain in batch', () => {
    // 1. Single-profile Chrome -> current shows 1 Keychain prompt; Safari shows 0.
    const single = createTestHarness()
    single.transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_A, SAFARI_SOURCE, SINGLE_CHROME_C],
      }),
    )
    expect(single.session.getView().picker.isBatchImport).toBe(false)
    expect(single.session.getView().picker.keychainNotice).toEqual({
      required: true,
      chromeLoginSourceCount: 1,
      promptCadence: 'single',
      expectedPromptCount: 1,
      recommendedAction: 'Allow',
    })

    // Single-profile START_IMPORT with keychain_denied never claims logins.
    single.session.dispatch({ type: 'submitImport' })
    single.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'partial',
            items: [
              { item: 'bookmarks', status: 'succeeded', importedCount: 10 },
              {
                item: 'passwords',
                status: 'failed',
                reason: 'keychain_denied',
              },
              { item: 'cookies', status: 'failed', reason: 'keychain_denied' },
            ],
          },
        ],
      }),
    )
    expect(single.session.getView().run?.summary.hasImportedLogins).toBe(false)
    expect(single.session.getView().run?.summary.succeededItems).toEqual([
      'bookmarks',
    ])
    expect(single.session.getView().run?.entries[0]?.needsManualSignIn).toBe(
      true,
    )

    // Granted single-profile outcome sets hasImportedLogins: true and needsManualSignIn: false.
    single.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            items: [
              { item: 'passwords', status: 'succeeded', importedCount: 8 },
              { item: 'cookies', status: 'succeeded', importedCount: 12 },
            ],
          },
        ],
      }),
    )
    expect(single.session.getView().run?.summary.hasImportedLogins).toBe(true)
    expect(single.session.getView().run?.entries[0]?.needsManualSignIn).toBe(
      false,
    )
    single.unsubscribe()

    // 2. Safari single-profile has no Chrome Keychain prompt.
    const safari = createTestHarness()
    safari.transport.push(newNativeState({ sources: [SAFARI_SOURCE] }))
    expect(safari.session.getView().picker.keychainNotice.required).toBe(false)
    safari.unsubscribe()

    // 3. Multi-profile batch with Chrome sources NEVER requests Keychain and defensively strips sensitive items from summary.
    const batch = createTestHarness()
    batch.transport.push(
      newNativeState({ sources: [SINGLE_CHROME_A, SINGLE_CHROME_C] }),
    )
    batch.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    expect(batch.session.getView().picker.isBatchImport).toBe(true)
    expect(batch.session.getView().picker.keychainNotice.required).toBe(false)
    batch.session.dispatch({ type: 'submitImport' })
    batch.transport.push(
      newNativeState({
        status: 'succeeded',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'bookmarks', status: 'succeeded', importedCount: 5 },
              { item: 'passwords', status: 'skipped', reason: 'unsupported' },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work' },
            items: [{ item: 'history', status: 'succeeded', importedCount: 3 }],
          },
        ],
      }),
    )
    expect(batch.session.getView().run?.summary.hasImportedLogins).toBe(false)
    expect(batch.session.getView().run?.summary.succeededItems).toEqual([
      'bookmarks',
      'history',
    ])
    expect(
      batch.session.getView().run?.summary.batchExcludedSensitiveData,
    ).toBe(true)
    batch.unsubscribe()
  })

  it('Scenario 13: reload hydration during multi-profile batch reconstructs live batch without sending START_BATCH_IMPORT or Keychain notice', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'claw-onboard',
    })

    transport.push(
      newNativeState({
        status: 'importing',
        canStartBatch: false,
        progress: {
          currentSourceId: SOURCE_B.id,
          currentSourceName: SOURCE_B.displayName,
          currentItem: 'bookmarks',
          completedItems: ['history'],
          totalItems: 2,
          completedSources: 1,
          totalSources: 3,
        },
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
            status: 'importing',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 2 },
              { item: 'bookmarks', status: 'importing' },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'queued',
            destination: { kind: 'new', profileName: 'Work 2' },
            items: [{ item: 'bookmarks', status: 'pending' }],
          },
        ],
      }),
    )

    const view = session.getView()
    expect(view.hydratedFromReload).toBe(true)
    expect(view.resumeRoute).toBe('import')
    expect(view.phase).toBe('importing')
    expect(view.run?.wireMode).toBe('batch')
    expect(view.run?.keychainNotice.required).toBe(false)
    expect(view.run?.progress.finishedItems).toBe(1)
    expect(transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    unsubscribe()
  })

  it('Scenario 15: pre-start rejection keeps picker phase, exposes rejectionError, and leaves committedAttempt clean', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      onSend(command, push) {
        if (command.kind === 'START_BATCH_IMPORT') {
          push(
            newNativeState({
              status: 'ready',
              error: {
                code: 'user_interaction_required',
                message: 'Click Import from the visible window.',
              },
            }),
          )
        }
      },
    })
    transport.push(newNativeState())
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    session.dispatch({ type: 'submitImport' })

    const view = session.getView()
    expect(view.phase).toBe('picker')
    expect(view.run).toBeNull()
    expect(view.rejectionError).toEqual({
      code: 'user_interaction_required',
      message: 'Click Import from the visible window.',
    })
    expect(view.picker.locked).toBe(false)
    unsubscribe()
  })

  it('Scenario 16: refresh reorder preserves ticked opaque source IDs, custom items, and detects managed flip', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_A, SINGLE_CHROME_B, SINGLE_CHROME_C, SOURCE_D],
      }),
    )
    session.dispatch({
      type: 'toggleItem',
      sourceId: SOURCE_A.id,
      item: 'extensions',
    })

    // Refresh emits transient detecting (empty) then reordered ready list.
    expect(session.dispatch({ type: 'refreshSources' })).toEqual({ ok: true })
    transport.push(newNativeState({ status: 'detecting', sources: [] }))
    transport.push(
      newNativeState({
        sources: [SINGLE_CHROME_C, SOURCE_D, SINGLE_CHROME_A, SINGLE_CHROME_B],
      }),
    )

    expect(
      session.getView().picker.selectedRows.map((r) => r.sourceId),
    ).toEqual([SOURCE_A.id])
    expect(session.getView().picker.selectedRows[0]?.selectedItems).toContain(
      'extensions',
    )

    // Flipping SOURCE_A from unmanaged -> managed blocks submit until confirmed.
    transport.push(
      newNativeState({
        sources: [
          SINGLE_CHROME_C,
          { ...SINGLE_CHROME_A, isManaged: true },
          SINGLE_CHROME_B,
        ],
      }),
    )
    expect(session.getView().picker.submitBlockers).toContain(
      'managed_unconfirmed',
    )
    expect(session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'managed_unconfirmed',
    })

    // Confirming unblocks submission.
    expect(
      session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_A.id }),
    ).toEqual({ ok: true })
    expect(session.getView().picker.canSubmit).toBe(true)

    // Vanished user-selected source is dropped without silently ticking another.
    transport.push(newNativeState({ sources: [SINGLE_CHROME_C, SOURCE_D] }))
    expect(session.getView().picker.selectedCount).toBe(0)
    unsubscribe()
  })
})

describe('All-empty succeeded, Windows matrix, zero-supported-items, and maxEntries', () => {
  it('handles all-empty succeeded truthfully with completedItems: [] and non-retryable status', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(newNativeState())
    session.dispatch({ type: 'submitImport' })

    transport.push(
      newNativeState({
        status: 'succeeded',
        progress: {
          completedItems: [],
          totalItems: 2,
          completedSources: 1,
          totalSources: 1,
        },
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Person 1' },
            items: [
              { item: 'passwords', status: 'empty', importedCount: 0 },
              { item: 'cookies', status: 'empty', importedCount: 0 },
            ],
          },
        ],
      }),
    )

    const run = session.getView().run
    expect(run?.status).toBe('succeeded')
    expect(run?.summary.succeededItems).toEqual([])
    expect(run?.summary.isAllEmpty).toBe(true)
    expect(run?.summary.hasImportedLogins).toBe(false)
    expect(run?.entries[0]?.isAllEmpty).toBe(true)
    expect(run?.entries[0]?.emptyItems).toHaveLength(2)
    expect(run?.entries[0]?.retryable).toBe(false)
    expect(run?.canRetryImport).toBe(false)
    expect(run?.progress.finishedItems).toBe(2)
    expect(run?.progress.succeededItems).toBe(0)
    unsubscribe()
  })

  it('applies Windows login matrix on single-profile and excludes logins in batch across both products', () => {
    const fullSources = [SINGLE_CHROME_A, SINGLE_CHROME_C]

    // 1. claw-onboard on Windows hides both cookies and passwords under P-old-native AND P-new.
    for (const state of [
      oldNativeState({ platform: 'windows', sources: fullSources }),
      newNativeState({ platform: 'windows', sources: fullSources }),
    ]) {
      const h = createTestHarness({
        product: 'claw-onboard',
        fallbackPlatform: 'mac',
      })
      h.transport.push(state)
      const rowA = h.session
        .getView()
        .picker.rows.find((r) => r.sourceId === SOURCE_A.id)
      expect(rowA?.offeredItems).not.toContain('cookies')
      expect(rowA?.offeredItems).not.toContain('passwords')
      expect(h.session.getView().picker.windowsPasswordsMayBeSkipped).toBe(
        false,
      )
      expect(
        h.session.dispatch({
          type: 'toggleItem',
          sourceId: SOURCE_A.id,
          item: 'passwords',
        }),
      ).toEqual({ ok: false, reason: 'unsupported_item' })
      h.unsubscribe()
    }

    // 2. app-onboard on Windows P-old-native hides both cookies and passwords (fallbackPlatform when state.platform omitted).
    const appOld = createTestHarness({
      product: 'app-onboard',
      fallbackPlatform: 'windows',
    })
    appOld.transport.push(oldNativeState({ sources: fullSources }))
    const oldRowA = appOld.session
      .getView()
      .picker.rows.find((r) => r.sourceId === SOURCE_A.id)
    expect(oldRowA?.offeredItems).not.toContain('cookies')
    expect(oldRowA?.offeredItems).not.toContain('passwords')
    expect(appOld.session.getView().picker.windowsPasswordsMayBeSkipped).toBe(
      false,
    )
    appOld.unsubscribe()

    // 3. app-onboard on Windows P-new single-profile hides cookies, allows passwords; ticking 2nd profile enters batch and drops passwords too.
    const appNew = createTestHarness({
      product: 'app-onboard',
      fallbackPlatform: 'mac',
    })
    appNew.transport.push(
      newNativeState({ platform: 'windows', sources: fullSources }),
    )
    const newRowA = appNew.session
      .getView()
      .picker.rows.find((r) => r.sourceId === SOURCE_A.id)
    expect(newRowA?.offeredItems).not.toContain('cookies')
    expect(newRowA?.offeredItems).toContain('passwords')
    expect(appNew.session.getView().picker.windowsPasswordsMayBeSkipped).toBe(
      true,
    )
    expect(appNew.session.getView().picker.keychainNotice.required).toBe(false)

    // Entering multi-profile batch on Windows narrows strictly to history & bookmarks.
    appNew.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    expect(appNew.session.getView().picker.isBatchImport).toBe(true)
    expect(appNew.session.getView().picker.windowsPasswordsMayBeSkipped).toBe(
      false,
    )
    expect(
      appNew.session.getView().picker.selectedRows[0]?.offeredItems,
    ).toEqual(['history', 'bookmarks'])
    appNew.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })

    // Authoritative state.platform: 'mac' overrides fallbackPlatform: 'windows'.
    appNew.transport.push(
      newNativeState({ platform: 'mac', sources: fullSources }),
    )
    expect(appNew.session.getView().platform).toBe('mac')
    expect(
      appNew.session
        .getView()
        .picker.rows.find((r) => r.sourceId === SOURCE_A.id)?.offeredItems,
    ).toContain('cookies')
    appNew.unsubscribe()
  })

  it('excludes zero-supported-items sources, blocks logins-only sources from batch, and blocks empty_items when all items are toggled off', () => {
    const loginsOnly: BrowserOSImportSource = {
      ...SOURCE_D,
      id: 'synthetic-logins-only',
      supportedItems: ['cookies', 'passwords'],
      recommendedItems: ['cookies', 'passwords'],
    }
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'claw-onboard',
      fallbackPlatform: 'windows',
    })
    transport.push(
      newNativeState({
        platform: 'windows',
        sources: [loginsOnly, SOURCE_A],
      }),
    )

    const emptyRow = session
      .getView()
      .picker.rows.find((r) => r.sourceId === loginsOnly.id)
    expect(emptyRow?.offeredItems).toEqual([])
    expect(emptyRow?.canToggle).toBe(false)
    expect(emptyRow?.disabledReason).toBe('no_supported_items')
    expect(
      session.dispatch({ type: 'toggleSource', sourceId: loginsOnly.id }),
    ).toEqual({ ok: false, reason: 'empty_items' })

    // On macOS, a logins-only source cannot be added as a 2nd profile into a batch (0 batch-allowed items).
    const macBatch = createTestHarness({
      product: 'app-onboard',
      fallbackPlatform: 'mac',
    })
    macBatch.transport.push(
      newNativeState({
        platform: 'mac',
        sources: [SINGLE_CHROME_A, loginsOnly],
      }),
    )
    const loginsOnlyRow = macBatch.session
      .getView()
      .picker.rows.find((r) => r.sourceId === loginsOnly.id)
    expect(loginsOnlyRow?.canToggle).toBe(false)
    expect(loginsOnlyRow?.disabledReason).toBe('no_supported_items')
    expect(
      macBatch.session.dispatch({
        type: 'toggleSource',
        sourceId: loginsOnly.id,
      }),
    ).toEqual({ ok: false, reason: 'empty_items' })
    macBatch.unsubscribe()

    // SOURCE_A was auto-ticked instead; toggle all its offered default items off.
    for (const item of ['history', 'bookmarks'] as const) {
      session.dispatch({ type: 'toggleItem', sourceId: SOURCE_A.id, item })
    }
    expect(session.getView().picker.submitBlockers).toContain('empty_items')
    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'empty_items',
    })
    expect(transport.sent).toEqual([])
    unsubscribe()
  })

  it('enforces batchLimits.maxEntries on toggle and submit', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(
      newNativeState({
        batchLimits: { maxEntries: 2, items: ['history', 'bookmarks'] },
      }),
    )

    expect(
      session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id }),
    ).toEqual({ ok: true })
    expect(session.getView().picker.atMaxEntries).toBe(true)

    const rowD = session
      .getView()
      .picker.rows.find((r) => r.sourceId === SOURCE_D.id)
    expect(rowD?.canToggle).toBe(false)
    expect(rowD?.disabledReason).toBe('max_entries')
    expect(
      session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id }),
    ).toEqual({ ok: false, reason: 'over_max_entries' })

    // Unticking an existing row still works when at maxEntries.
    expect(
      session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id }),
    ).toEqual({ ok: true })
    expect(session.getView().picker.atMaxEntries).toBe(false)
    unsubscribe()
  })
})

describe('Click-stack flush ordering, immutable attempt history, auto-continue, setup lifecycle, StrictMode, and diagnostics', () => {
  it('runs flush strictly before transport.send and lets synchronous native failure overwrite optimistic state', () => {
    const order: string[] = []
    const clock = createFakeClock()
    const transport = createFakeTransport({
      onSend(command, push) {
        if (command.kind === 'START_IMPORT') {
          order.push('transport:send')
          push(
            newNativeState({
              status: 'failed',
              canStartBatch: true,
              error: { code: 'import_failed', message: 'Immediate failure' },
            }),
          )
        }
      },
    })
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      policyForProduct('claw-onboard'),
    )
    const unsub = session.subscribe(() => {
      order.push(`listener:${session.getView().phase}`)
    })
    transport.push(newNativeState())
    order.length = 0

    session.dispatch(
      { type: 'submitImport' },
      {
        flush(commit) {
          order.push('flush:start')
          commit()
          order.push('flush:end')
        },
      },
    )

    expect(order).toEqual([
      'flush:start',
      'listener:importing',
      'flush:end',
      'transport:send',
      'listener:failed',
    ])
    expect(session.getView().phase).toBe('failed')
    expect(session.getView().run?.error?.message).toBe('Immediate failure')
    unsub()
  })

  it('keeps CommittedImportAttempt immutable when draft items are edited after single-mode failure', () => {
    const { session, transport, unsubscribe } = createTestHarness({
      product: 'claw-onboard',
    })
    transport.push(oldNativeState({ sources: [SINGLE_CHROME_A] }))
    session.dispatch({ type: 'submitImport' })
    transport.push(
      oldNativeState({
        sources: [SINGLE_CHROME_A],
        status: 'failed',
        error: { code: 'import_failed', message: 'Failed' },
      }),
    )

    expect(session.getView().run?.attemptedIncludesLogins).toBe(true)
    expect(session.getView().run?.keychainNotice.required).toBe(true)

    // Edit draft chips to remove logins -> committed attempt must NOT mutate.
    session.dispatch({
      type: 'toggleItem',
      sourceId: SOURCE_A.id,
      item: 'cookies',
    })
    session.dispatch({
      type: 'toggleItem',
      sourceId: SOURCE_A.id,
      item: 'passwords',
    })
    expect(session.getView().picker.selectedRows[0]?.hasLoginsSelected).toBe(
      false,
    )
    expect(session.getView().run?.attemptedIncludesLogins).toBe(true)
    expect(session.getView().run?.keychainNotice.required).toBe(true)
    unsubscribe()
  })

  it('Scenario 18: arms 1500ms auto-continue ONLY for claw-onboard 1-entry in-session succeeded and cancels cleanly', () => {
    // 1. claw-onboard 1-entry in-session succeeded fires at 1500ms (not 1499ms).
    const claw1 = createTestHarness({ product: 'claw-onboard' })
    claw1.transport.push(newNativeState())
    claw1.session.dispatch({ type: 'submitImport' })
    claw1.transport.clearSent()
    claw1.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Person 1' },
            items: [{ item: 'history', status: 'succeeded', importedCount: 2 }],
          },
        ],
      }),
    )
    expect(claw1.session.getView().run?.autoContinuePending).toBe(true)
    claw1.clock.advanceBy(1499)
    expect(claw1.transport.sent).toEqual([])
    claw1.clock.advanceBy(1)
    expect(claw1.transport.sent).toEqual([{ kind: 'COMPLETE' }])
    expect(claw1.session.getView().setup.state).toBe('preparing')
    claw1.unsubscribe()

    // 2. Manual complete cancels armed timer (no duplicate COMPLETE).
    const clawManual = createTestHarness({ product: 'claw-onboard' })
    clawManual.transport.push(newNativeState())
    clawManual.session.dispatch({ type: 'submitImport' })
    clawManual.transport.clearSent()
    clawManual.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Person 1' },
          },
        ],
      }),
    )
    clawManual.session.dispatch({ type: 'complete' })
    clawManual.clock.advanceBy(5000)
    expect(clawManual.transport.sent).toEqual([{ kind: 'COMPLETE' }])
    clawManual.unsubscribe()

    // 3. Unsubscribe cancels armed timer.
    const clawUnsub = createTestHarness({ product: 'claw-onboard' })
    clawUnsub.transport.push(newNativeState())
    clawUnsub.session.dispatch({ type: 'submitImport' })
    clawUnsub.transport.clearSent()
    clawUnsub.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Person 1' },
          },
        ],
      }),
    )
    clawUnsub.unsubscribe()
    clawUnsub.clock.advanceBy(5000)
    expect(clawUnsub.transport.sent).toEqual([])

    // 4. NEVER arms for app-onboard, >=2 entries, partial/cancelled/failed, or already-succeeded reload hydration.
    const app1 = createTestHarness({ product: 'app-onboard' })
    app1.transport.push(newNativeState())
    app1.session.dispatch({ type: 'submitImport' })
    app1.transport.clearSent()
    app1.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
          },
        ],
      }),
    )
    app1.clock.advanceBy(5000)
    expect(app1.transport.sent).toEqual([])
    app1.unsubscribe()

    const clawMulti = createTestHarness({ product: 'claw-onboard' })
    clawMulti.transport.push(newNativeState())
    clawMulti.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    clawMulti.session.dispatch({ type: 'submitImport' })
    clawMulti.transport.clearSent()
    clawMulti.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'succeeded',
          },
        ],
      }),
    )
    clawMulti.clock.advanceBy(5000)
    expect(clawMulti.transport.sent).toEqual([])
    clawMulti.unsubscribe()

    for (const terminal of ['partial', 'cancelled', 'failed'] as const) {
      const h = createTestHarness({ product: 'claw-onboard' })
      h.transport.push(newNativeState())
      h.session.dispatch({ type: 'submitImport' })
      h.transport.clearSent()
      h.transport.push(
        newNativeState({
          status: terminal,
          results: [
            {
              sourceId: SOURCE_A.id,
              displayName: SOURCE_A.displayName,
              status: terminal,
            },
          ],
        }),
      )
      h.clock.advanceBy(5000)
      expect(h.transport.sent).toEqual([])
      h.unsubscribe()
    }

    // Reload hydration directly into already-succeeded 1-entry batch never auto-continues.
    const reloadDone = createTestHarness({ product: 'claw-onboard' })
    reloadDone.transport.clearSent()
    reloadDone.transport.push(
      newNativeState({
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
          },
        ],
      }),
    )
    expect(reloadDone.session.getView().hydratedFromReload).toBe(true)
    expect(reloadDone.session.getView().run?.autoContinuePending).toBe(false)
    reloadDone.clock.advanceBy(5000)
    expect(reloadDone.transport.sent).toEqual([])
    reloadDone.unsubscribe()
  })

  it('enforces setup lifecycle latches, synchronous failure, RETRY_SETUP gating, reload restore, legacy omission, and importing guard', () => {
    // Rejects COMPLETE while importing.
    const h1 = createTestHarness()
    h1.transport.push(newNativeState())
    h1.session.dispatch({ type: 'submitImport' })
    expect(h1.session.dispatch({ type: 'complete' })).toEqual({
      ok: false,
      reason: 'importing',
    })
    h1.unsubscribe()

    // COMPLETE latch, synchronous failure preservation, and strict RETRY_SETUP gating.
    const h2 = createTestHarness({
      onSend(command, push) {
        if (command.kind === 'COMPLETE' || command.kind === 'RETRY_SETUP') {
          push(newNativeState({ setupState: 'failed' }))
        }
      },
    })
    h2.transport.push(
      newNativeState({
        status: 'failed',
        error: { code: 'import_failed', message: 'Import failed' },
      }),
    )
    // Import failure alone cannot enable RETRY_SETUP.
    expect(h2.session.getView().setup.canRetrySetup).toBe(false)
    expect(h2.session.dispatch({ type: 'retrySetup' })).toEqual({
      ok: false,
      reason: 'setup_not_failed',
    })

    h2.transport.clearSent()
    expect(h2.session.dispatch({ type: 'complete' })).toEqual({ ok: true })
    // Synchronous failure overwrote optimistic preparing.
    expect(h2.session.getView().setup.state).toBe('failed')
    expect(h2.session.dispatch({ type: 'complete' })).toEqual({
      ok: false,
      reason: 'already_completing',
    })
    expect(h2.session.dispatch({ type: 'retrySetup' })).toEqual({ ok: true })
    expect(h2.session.getView().setup.state).toBe('failed')
    expect(h2.transport.sent).toEqual([
      { kind: 'COMPLETE' },
      { kind: 'RETRY_SETUP' },
    ])
    h2.unsubscribe()

    // Legacy snapshot omitting setupState preserves local preparing.
    const h3 = createTestHarness()
    h3.transport.push(oldNativeState())
    h3.session.dispatch({ type: 'complete' })
    h3.transport.push(oldNativeState({ status: 'completed' }))
    expect(h3.session.getView().setup.state).toBe('preparing')
    h3.unsubscribe()

    // Reload restore of preparing / failed / ready without sending COMPLETE again.
    for (const setupState of ['preparing', 'failed', 'ready'] as const) {
      const clock = createFakeClock()
      const transport = createFakeTransport({
        onSend(command, push) {
          if (command.kind === 'PAGE_READY') {
            push(newNativeState({ setupState }))
          }
        },
      })
      const session = createOnboardingSession(
        { transport, clock, fallbackPlatform: 'mac' },
        policyForProduct('app-onboard'),
      )
      const unsub = session.subscribe(() => {})
      expect(session.getView().setup.state).toBe(setupState)
      expect(session.getView().resumeRoute).toBe('setup')
      expect(session.dispatch({ type: 'complete' })).toEqual({
        ok: false,
        reason: 'already_completing',
      })
      expect(transport.sent).toEqual([{ kind: 'PAGE_READY' }])
      unsub()
    }
  })

  it('handles React StrictMode 0->1->0->1 safely: attaches before PAGE_READY, sends PAGE_READY once, and serves cached view', () => {
    const clock = createFakeClock()
    let subscribersDuringPageReady = 0
    const transport = createFakeTransport({
      onSend(command, push) {
        if (command.kind === 'PAGE_READY') {
          subscribersDuringPageReady = transport.subscriberCount
          push(newNativeState())
        }
      },
    })
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )

    const unsub1 = session.subscribe(() => {})
    expect(subscribersDuringPageReady).toBe(1)
    expect(transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    const viewAfterMount1 = session.getView()
    expect(session.getView()).toBe(viewAfterMount1)

    unsub1()
    expect(transport.subscriberCount).toBe(0)

    const unsub2 = session.subscribe(() => {})
    expect(transport.subscriberCount).toBe(1)
    expect(transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    expect(session.getView()).toBe(viewAfterMount1)
    unsub2()
  })

  it('emits strictly PII-free diagnostic events and jargon-free reason copy', () => {
    // Verify default synthetic fixture A-D holds only history & bookmarks and RFC 2606 synthetic labels.
    expect(SYNTHETIC_ONBOARDING_SOURCES.map((s) => s.accountName)).toEqual([
      'a@example.test',
      'b@example.test',
      'c@example.test',
      '',
    ])
    for (const source of SYNTHETIC_ONBOARDING_SOURCES) {
      expect(source.supportedItems).toEqual(['history', 'bookmarks'])
      expect(source.recommendedItems).toEqual(['history', 'bookmarks'])
    }

    const { session, transport, diagnostics, unsubscribe } = createTestHarness()
    const syntheticA = { ...SOURCE_A, accountName: 'acct-a@example.test' }
    const syntheticB = { ...SOURCE_B, accountName: 'acct-b@example.test' }
    transport.push(newNativeState({ sources: [syntheticA, syntheticB] }))
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'submitImport' })
    session.dispatch({ type: 'cancelImport' })
    transport.push(
      newNativeState({
        sources: [syntheticA, syntheticB],
        status: 'failed',
        canStartBatch: false,
        error: {
          code: 'import_failed',
          message: 'Private profile path /Users/secret/Work failed',
        },
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'failed',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'failed', reason: 'internal_error' },
            ],
          },
        ],
      }),
    )
    session.dispatch({ type: 'retryImport' })
    transport.push(
      newNativeState({
        sources: [syntheticA, syntheticB],
        status: 'succeeded',
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
          },
        ],
      }),
    )
    session.dispatch({ type: 'complete' })

    const serialized = JSON.stringify(diagnostics)
    for (const forbidden of [
      SOURCE_A.id,
      SOURCE_B.id,
      SOURCE_A.displayName,
      SOURCE_B.displayName,
      syntheticA.accountName,
      syntheticB.accountName,
      'Personal',
      'Work',
      '/Users/secret/Work',
    ]) {
      expect(serialized).not.toContain(forbidden)
    }
    expect(diagnostics.map((d) => d.kind)).toEqual([
      'import_submitted',
      'import_cancel_requested',
      'import_terminal',
      'import_retry_requested',
      'import_terminal',
      'setup_requested',
    ])

    const allReasons: Array<BrowserOSImportItemReason | 'unknown' | undefined> =
      [
        'keychain_denied',
        'keychain_unavailable',
        'source_unreadable',
        'decrypt_failed',
        'unsupported',
        'destination_unavailable',
        'extensions_incomplete',
        'internal_error',
        'unknown',
        undefined,
      ]
    const allCopy = [
      ...allReasons.map((r) => itemReasonCopy(r)),
      itemReasonCopy('unsupported', 'passwords'),
      itemReasonCopy('unsupported', 'cookies'),
      browserShortName(SOURCE_A),
      sourceDisplayLabel(SOURCE_A),
    ].join(' ')
    expect(allCopy).not.toMatch(/\b(MCP|server|endpoint|terminal|config)\b/i)
    expect(itemReasonCopy('unsupported', 'passwords')).toContain('CSV')
    expect(isChromeSource(SOURCE_A)).toBe(true)
    expect(isChromeSource(SAFARI_SOURCE)).toBe(false)
    expect(isLoginItem('passwords')).toBe(true)
    expect(isLoginItem('bookmarks')).toBe(false)
    unsubscribe()
  })

  it('supports pure createSessionModel / reduceSessionModel / projectOnboardingView without React or transport', () => {
    let model = createSessionModel(policyForProduct('claw-onboard'), 'mac')
    model = reduceSessionModel(model, {
      type: 'snapshotReceived',
      state: newNativeState(),
    })
    model = reduceSessionModel(model, {
      type: 'intent',
      intent: { type: 'toggleSource', sourceId: SOURCE_C.id },
    })
    const view = projectOnboardingView(model)
    expect(view.picker.selectedRows.map((r) => r.sourceId)).toEqual([
      SOURCE_A.id,
      SOURCE_C.id,
    ])
  })
})

describe('createChromiumWebUITransport and createSyntheticMockTransport adapter contracts', () => {
  const originalWindow = globalThis.window
  const originalNavigator = globalThis.navigator

  afterEach(() => {
    Object.defineProperty(globalThis, 'window', {
      configurable: true,
      value: originalWindow,
    })
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: originalNavigator,
    })
  })

  it('encodes every OnboardingWireCommand to chrome.send and manages window.browserosOnboarding cleanly', () => {
    const hostWindow: Record<string, unknown> = {}
    Object.defineProperty(globalThis, 'window', {
      configurable: true,
      value: hostWindow,
    })

    const sent: Array<[string, unknown[] | undefined]> = []
    const fakeChrome: BrowserOSOnboardingChrome = {
      send(message, args) {
        sent.push([message, args])
      },
    }
    const transport = createChromiumWebUITransport(fakeChrome)
    const received: BrowserOSOnboardingState[] = []

    const priorClient = { receiveState: () => {} }
    hostWindow.browserosOnboarding = priorClient
    const detach = transport.subscribe((state) => received.push(state))

    expect(hostWindow.browserosOnboarding).not.toBe(priorClient)
    const installed = hostWindow.browserosOnboarding as {
      receiveState: (s: BrowserOSOnboardingState) => void
    }
    installed.receiveState(newNativeState())
    expect(received).toHaveLength(1)

    transport.send({ kind: 'PAGE_READY' })
    transport.send({ kind: 'REFRESH_SOURCES' })
    transport.send({
      kind: 'START_IMPORT',
      request: { sourceId: SOURCE_A.id, items: ['history'] },
    })
    transport.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['history'],
            destination: { kind: 'current' },
          },
        ],
      },
    })
    transport.send({ kind: 'CANCEL_IMPORT' })
    transport.send({
      kind: 'RETRY_IMPORT',
      request: { sourceIds: [SOURCE_D.id] },
    })
    transport.send({ kind: 'COMPLETE' })
    transport.send({ kind: 'RETRY_SETUP' })

    expect(sent).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
      [BrowserOSOnboardingMessage.REFRESH_SOURCES, undefined],
      [
        BrowserOSOnboardingMessage.START_IMPORT,
        [{ sourceId: SOURCE_A.id, items: ['history'] }],
      ],
      [
        BrowserOSOnboardingMessage.START_BATCH_IMPORT,
        [
          {
            entries: [
              {
                sourceId: SOURCE_A.id,
                items: ['history'],
                destination: { kind: 'current' },
              },
            ],
          },
        ],
      ],
      [BrowserOSOnboardingMessage.CANCEL_IMPORT, undefined],
      [BrowserOSOnboardingMessage.RETRY_IMPORT, [{ sourceIds: [SOURCE_D.id] }]],
      [BrowserOSOnboardingMessage.COMPLETE, undefined],
      [BrowserOSOnboardingMessage.RETRY_SETUP, undefined],
    ])

    // Restores previous client on detach.
    detach()
    expect(hostWindow.browserosOnboarding).toBe(priorClient)

    // Platform fallback sniffing.
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: { platform: 'Win32' },
    })
    expect(readBrowserPlatform()).toBe('windows')

    // Falls back to synthetic mock when chrome is null.
    const mockPorts = createWebUIOnboardingPorts({ chrome: null })
    expect(mockPorts.transport.kind).toBe('mock')
  })

  it('createSyntheticMockTransport supports batch deduplication, cancel with timer cleanup, partial failure + retry, all-empty, and old-native', () => {
    // 1. Multi-profile batch with duplicate Work names + cancel timer cleanup + retry.
    const clock = createFakeClock()
    const mock = createSyntheticMockTransport(clock, {
      timing: 'delayed',
      partialFailureSourceIds: [SOURCE_D.id],
    })
    const session = createOnboardingSession(
      { transport: mock, clock, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub = session.subscribe(() => {})
    clock.runAll()

    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    session.dispatch({ type: 'submitImport' })

    // Advance partway into batch, then cancel -> all pending mock timers must clear.
    clock.advanceBy(450)
    expect(session.dispatch({ type: 'cancelImport' })).toEqual({ ok: true })
    expect(clock.pendingCount).toBe(0)
    expect(session.getView().phase).toBe('partial')
    expect(session.getView().run?.summary.wasCancelled).toBe(true)

    // Verify deduplicated profile names for duplicate Work labels (B -> Work, C -> Work 2).
    const names = session
      .getView()
      .run?.entries.map((e) => e.destination?.profileName)
    expect(names).toEqual(['Personal', 'Work', 'Work 2', 'Side'])

    // Retry completes remaining entries cleanly.
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    clock.runAll()
    expect(session.getView().phase).toBe('succeeded')
    unsub()

    // 2. Partial failure + retry in sync mode.
    const clock2 = createFakeClock()
    const partialMock = createSyntheticMockTransport(clock2, {
      timing: 'sync',
      partialFailureSourceIds: [SOURCE_D.id],
    })
    const s2 = createOnboardingSession(
      { transport: partialMock, clock: clock2, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub2 = s2.subscribe(() => {})
    s2.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    s2.dispatch({ type: 'submitImport' })
    expect(s2.getView().phase).toBe('partial')
    expect(s2.getView().run?.summary.retryableSourceIds).toEqual([SOURCE_D.id])
    s2.dispatch({ type: 'retryImport' })
    expect(s2.getView().phase).toBe('succeeded')
    unsub2()

    // 3. Binding r4 §4 Scenario 11 & 22 & 25: silent drop of known unsupported items,
    // no_supported_items when nothing remains, invalid_request for unknown item / 1->current, too_many_sources.
    const clock3b = createFakeClock()
    const validationMock = createSyntheticMockTransport(clock3b, {
      timing: 'sync',
      sources: [SINGLE_CHROME_A, SINGLE_CHROME_C],
    })
    const validationSnapshots: BrowserOSOnboardingState[] = []
    const unsubValidation = validationMock.subscribe((s) =>
      validationSnapshots.push(s),
    )

    // 1-entry batch targeting current -> invalid_request.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['history'],
            destination: { kind: 'current' },
          },
        ],
      },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe('invalid_request')
    expect(validationSnapshots.at(-1)?.canStartBatch).toBe(true)

    // Unknown item name -> invalid_request.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['logins' as BrowserOSImportItem],
            destination: { kind: 'new', profileName: 'BadItem' },
          },
        ],
      },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe('invalid_request')

    // Known unsupported items only -> whole batch rejected with no_supported_items, no profile created.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['passwords', 'cookies'],
            destination: { kind: 'new', profileName: 'ShouldNotCreate' },
          },
        ],
      },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe('no_supported_items')
    expect(validationSnapshots.at(-1)?.canStartBatch).toBe(true)
    expect(validationSnapshots.at(-1)?.results).toBeUndefined()

    // Too many sources (> maxEntries) -> too_many_sources.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: Array.from({ length: 9 }, (_, index) => ({
          sourceId: `synthetic-overflow-${index}`,
          items: ['history'] as BrowserOSImportItem[],
          destination: {
            kind: 'new' as const,
            profileName: `Overflow ${index}`,
          },
        })),
      },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe('too_many_sources')

    // Mixed runnable + known unsupported -> silently drops passwords; only history runs and appears in results.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['history', 'passwords'],
            destination: { kind: 'new', profileName: 'Personal' },
          },
        ],
      },
    })
    const mixedResult = validationSnapshots.at(-1)
    expect(mixedResult?.status).toBe('succeeded')
    expect(mixedResult?.canStartBatch).toBe(false)
    expect(mixedResult?.results?.[0]?.destination?.retained).toBe(true)
    expect(mixedResult?.results?.[0]?.items).toEqual([
      { item: 'history', status: 'succeeded', importedCount: 5 },
    ])

    // Scenario 20: after a batch kept a record, both START_BATCH_IMPORT and START_IMPORT reject with batch_already_applied.
    validationMock.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_C.id,
            items: ['history'],
            destination: { kind: 'new', profileName: 'Work' },
          },
        ],
      },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe(
      'batch_already_applied',
    )
    validationMock.send({
      kind: 'START_IMPORT',
      request: { sourceId: SOURCE_C.id, items: ['history'] },
    })
    expect(validationSnapshots.at(-1)?.error?.code).toBe(
      'batch_already_applied',
    )
    unsubValidation()

    // 4. All-empty mock source on a 1-entry new batch -> succeeded, retained: false, no profile created, canStartBatch stays true.
    const clock3 = createFakeClock()
    const emptyMock = createSyntheticMockTransport(clock3, {
      timing: 'sync',
      allEmptySourceIds: [SOURCE_A.id],
    })
    const s3 = createOnboardingSession(
      { transport: emptyMock, clock: clock3, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub3 = s3.subscribe(() => {})
    s3.dispatch({
      type: 'setDestination',
      sourceId: SOURCE_A.id,
      destination: { kind: 'new', profileName: 'EmptyProfile' },
    })
    s3.dispatch({ type: 'submitImport' })
    expect(s3.getView().phase).toBe('succeeded')
    expect(s3.getView().run?.summary.isAllEmpty).toBe(true)
    expect(s3.getView().run?.summary.createdNewProfileCount).toBe(0)
    expect(s3.getView().run?.entries[0]?.destinationRetained).toBe(false)
    expect(s3.getView().canStartBatch).toBe(true)
    expect(s3.getView().run?.canEditSelection).toBe(true)
    unsub3()

    // 5. P-old-native mock mode + setup failure retry.
    const clock4 = createFakeClock()
    const oldMock = createSyntheticMockTransport(clock4, {
      mode: 'old-native',
      timing: 'sync',
      mockSetupResult: 'failed',
    })
    const s4 = createOnboardingSession(
      { transport: oldMock, clock: clock4, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub4 = s4.subscribe(() => {})
    expect(s4.getView().mode).toBe('single')
    s4.dispatch({ type: 'submitImport' })
    expect(s4.getView().phase).toBe('succeeded')
    s4.dispatch({ type: 'complete' })
    expect(s4.getView().setup.state).toBe('failed')
    s4.dispatch({ type: 'retrySetup' })
    expect(s4.getView().setup.state).toBe('failed')
    unsub4()
  })
})

describe('binding r4 + 008.msg contract invariants', () => {
  it('distinguishes retained vs non-retained destinations and never retries items that kept records', () => {
    const { session, transport, unsubscribe } = createTestHarness()
    transport.push(
      newNativeState({
        status: 'partial',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: {
              kind: 'new',
              profileName: 'EmptyNew',
              retained: false,
            },
            items: [
              { item: 'history', status: 'empty', importedCount: 0 },
              { item: 'bookmarks', status: 'empty', importedCount: 0 },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'cancelled',
            destination: {
              kind: 'new',
              profileName: 'Work',
              retained: true,
            },
            items: [
              { item: 'history', status: 'cancelled', importedCount: 12 },
              { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
            ],
          },
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'failed',
            destination: {
              kind: 'new',
              profileName: 'Side',
              retained: true,
            },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'internal_error',
                importedCount: 7,
              },
            ],
          },
        ],
      }),
    )

    const view = session.getView()
    expect(view.run?.summary.createdNewProfileCount).toBe(2)
    expect(view.run?.summary.hasRetainedInterruptedData).toBe(true)

    const [entryA, entryC, entryD] = view.run?.entries ?? []
    expect(entryA?.destinationRetained).toBe(false)
    expect(entryA?.isAllEmpty).toBe(true)
    expect(entryA?.retryable).toBe(false)

    expect(entryC?.destinationRetained).toBe(true)
    expect(entryC?.retainedInterruptedItems).toEqual([
      { item: 'history', status: 'cancelled', importedCount: 12 },
    ])
    expect(entryC?.retryable).toBe(true)

    // Entry D failed after keeping records on its only item: never retryable.
    expect(entryD?.destinationRetained).toBe(true)
    expect(entryD?.retainedInterruptedItems).toEqual([
      {
        item: 'history',
        status: 'failed',
        reason: 'internal_error',
        importedCount: 7,
      },
    ])
    expect(entryD?.retryable).toBe(false)
    expect(view.run?.summary.retryableSourceIds).toEqual([SOURCE_C.id])

    // Retrying entry C preserves the retained history item and only resets bookmarks to pending.
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    const optimisticEntryC = session
      .getView()
      .run?.entries.find((e) => e.sourceId === SOURCE_C.id)
    expect(optimisticEntryC?.cancelledItems).toEqual([
      { item: 'history', status: 'cancelled', importedCount: 12 },
    ])
    expect(optimisticEntryC?.pendingItems).toEqual([
      { item: 'bookmarks', status: 'pending' },
    ])
    unsubscribe()
  })

  it('covers 008.msg destination creation failures: profile_creation_not_allowed vs import_failed', () => {
    // 1. Policy failure: profile_creation_not_allowed (non-retryable, retained: false, no profile created).
    const clock1 = createFakeClock()
    const policyMock = createSyntheticMockTransport(clock1, {
      timing: 'sync',
      destinationFailureBySourceId: {
        [SOURCE_C.id]: 'profile_creation_not_allowed',
      },
    })
    const s1 = createOnboardingSession(
      { transport: policyMock, clock: clock1, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub1 = s1.subscribe(() => {})
    s1.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    s1.dispatch({ type: 'submitImport' })

    expect(s1.getView().phase).toBe('partial')
    expect(s1.getView().run?.summary.createdNewProfileCount).toBe(0)
    const failedPolicyEntry = s1
      .getView()
      .run?.entries.find((e) => e.sourceId === SOURCE_C.id)
    expect(failedPolicyEntry?.status).toBe('failed')
    expect(failedPolicyEntry?.destinationRetained).toBe(false)
    expect(failedPolicyEntry?.error?.code).toBe('profile_creation_not_allowed')
    expect(failedPolicyEntry?.retryable).toBe(false)
    expect(failedPolicyEntry?.failedItems.map((i) => i.reason)).toEqual([
      'destination_unavailable',
      'destination_unavailable',
    ])
    expect(s1.getView().run?.canRetryImport).toBe(false)
    unsub1()

    // 2. Non-policy creation failure: import_failed (retryable, retained: false, no profile created).
    const clock2 = createFakeClock()
    const genericFailMock = createSyntheticMockTransport(clock2, {
      timing: 'sync',
      destinationFailureBySourceId: {
        [SOURCE_C.id]: 'import_failed',
      },
    })
    const s2 = createOnboardingSession(
      { transport: genericFailMock, clock: clock2, fallbackPlatform: 'mac' },
      policyForProduct('claw-onboard'),
    )
    const unsub2 = s2.subscribe(() => {})
    s2.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id })
    s2.dispatch({ type: 'submitImport' })

    expect(s2.getView().phase).toBe('partial')
    expect(s2.getView().run?.summary.createdNewProfileCount).toBe(0)
    const failedGenericEntry = s2
      .getView()
      .run?.entries.find((e) => e.sourceId === SOURCE_C.id)
    expect(failedGenericEntry?.status).toBe('failed')
    expect(failedGenericEntry?.destinationRetained).toBe(false)
    expect(failedGenericEntry?.error?.code).toBe('import_failed')
    expect(failedGenericEntry?.retryable).toBe(true)
    expect(s2.getView().run?.canRetryImport).toBe(true)
    unsub2()
  })

  it('covers r4 Scenarios 21, 23, and 24 on synthetic mock: failed batch keeps canStartBatch true; START_IMPORT reattach, COMPLETE guard, and CANCEL_IMPORT', () => {
    // Scenario 21: D history-only into new fails -> retained: false, canStartBatch stays true, second batch succeeds.
    const clock1 = createFakeClock()
    const retryableBatchMock = createSyntheticMockTransport(clock1, {
      timing: 'sync',
      partialFailureSourceIds: [SOURCE_D.id],
    })
    const s1 = createOnboardingSession(
      { transport: retryableBatchMock, clock: clock1, fallbackPlatform: 'mac' },
      policyForProduct('app-onboard'),
    )
    const unsub1 = s1.subscribe(() => {})
    s1.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id })
    s1.dispatch({ type: 'toggleSource', sourceId: SOURCE_D.id })
    s1.dispatch({
      type: 'setDestination',
      sourceId: SOURCE_D.id,
      destination: { kind: 'new', profileName: 'Side' },
    })
    s1.dispatch({
      type: 'toggleItem',
      sourceId: SOURCE_D.id,
      item: 'bookmarks',
    })
    s1.dispatch({ type: 'submitImport' })

    expect(s1.getView().phase).toBe('failed')
    expect(s1.getView().run?.entries[0]?.destinationRetained).toBe(false)
    expect(s1.getView().canStartBatch).toBe(true)
    expect(s1.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    s1.dispatch({ type: 'toggleSource', sourceId: SOURCE_A.id })
    s1.dispatch({ type: 'submitImport' })
    expect(s1.getView().phase).toBe('succeeded')
    expect(s1.getView().canStartBatch).toBe(false)
    unsub1()

    // Scenarios 23 & 24: START_IMPORT reattaches on PAGE_READY, rejects COMPLETE while running, and CANCEL_IMPORT stops with import_cancelled.
    const clock2 = createFakeClock()
    const singleMock = createSyntheticMockTransport(clock2, {
      timing: 'delayed',
    })
    const snapshots: BrowserOSOnboardingState[] = []
    const unsub2 = singleMock.subscribe((s) => snapshots.push(s))
    singleMock.send({ kind: 'PAGE_READY' })
    clock2.runAll()
    singleMock.send({
      kind: 'START_IMPORT',
      request: { sourceId: SOURCE_A.id, items: ['history', 'bookmarks'] },
    })
    expect(snapshots.at(-1)?.status).toBe('importing')

    // COMPLETE while START_IMPORT is running -> rejected with import_in_progress.
    singleMock.send({ kind: 'COMPLETE' })
    expect(snapshots.at(-1)?.error?.code).toBe('import_in_progress')
    expect(snapshots.at(-1)?.status).toBe('importing')

    // PAGE_READY while START_IMPORT is running -> reattaches with live importing snapshot.
    singleMock.send({ kind: 'PAGE_READY' })
    expect(snapshots.at(-1)?.status).toBe('importing')

    // CANCEL_IMPORT before any item ended -> failed with import_cancelled.
    singleMock.send({ kind: 'CANCEL_IMPORT' })
    expect(snapshots.at(-1)?.status).toBe('failed')
    expect(snapshots.at(-1)?.error?.code).toBe('import_cancelled')
    expect(clock2.pendingCount).toBe(0)
    unsub2()
  })

  it('requires visible source and item confirmation on reload onto failed START_IMPORT (non-first C, restricted items, and fresh managed B), lets selected login-only rows untick in batch, honors non-login batchLimits.items, and never auto-continues 1-entry batch', () => {
    // 1. Reload onto failed single C (with unmanaged A first and C second):
    // never silently switches to A, never broadens bookmarks-only items, and requires visible picker confirmation.
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const h1 = createTestHarness({ product })
      h1.transport.push(
        newNativeState({
          sources: [SOURCE_A, SOURCE_C],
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
      expect(h1.session.getView().hydratedFromReload).toBe(true)
      expect(h1.session.getView().run?.wireMode).toBe('legacy-single')
      expect(h1.session.getView().picker.requiresConfirmation).toBe(true)
      expect(h1.session.getView().picker.canSubmit).toBe(false)
      expect(h1.session.getView().picker.submitBlockers).toContain(
        'confirmation_required',
      )
      expect(
        h1.session.getView().picker.selectedRows.map((row) => row.sourceId),
      ).toEqual([SOURCE_C.id])
      h1.transport.clearSent()
      expect(h1.session.dispatch({ type: 'submitImport' })).toEqual({
        ok: false,
        reason: 'confirmation_required',
      })
      expect(h1.transport.sent).toEqual([])

      // Opening the visible picker via editSelection keeps C preselected (not A) and lets the user restrict to bookmarks only.
      expect(h1.session.dispatch({ type: 'editSelection' })).toEqual({
        ok: true,
      })
      expect(h1.session.getView().phase).toBe('picker')
      expect(h1.session.getView().resumeRoute).toBe('import')
      expect(h1.session.getView().picker.requiresConfirmation).toBe(false)
      expect(h1.session.getView().picker.locked).toBe(false)
      expect(
        h1.session.dispatch({
          type: 'toggleItem',
          sourceId: SOURCE_C.id,
          item: 'history',
        }),
      ).toEqual({ ok: true })
      expect(h1.session.dispatch({ type: 'submitImport' })).toEqual({
        ok: true,
      })
      expect(h1.transport.sent).toEqual([
        {
          kind: 'START_IMPORT',
          request: { sourceId: SOURCE_C.id, items: ['bookmarks'] },
        },
      ])
      h1.unsubscribe()
    }

    // 1b. Reload onto failed managed B never falls back to A and requires fresh managed confirmation.
    const hManaged = createTestHarness({ product: 'app-onboard' })
    hManaged.transport.push(
      newNativeState({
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
    expect(hManaged.session.getView().picker.requiresConfirmation).toBe(true)
    expect(hManaged.session.getView().picker.selectedRows).toEqual([])
    expect(hManaged.session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'confirmation_required',
    })
    expect(hManaged.session.dispatch({ type: 'editSelection' })).toEqual({
      ok: true,
    })
    expect(hManaged.session.getView().picker.selectedRows).toEqual([])
    expect(hManaged.session.getView().picker.canSubmit).toBe(false)
    expect(
      hManaged.session.dispatch({
        type: 'toggleSource',
        sourceId: SOURCE_B.id,
      }),
    ).toEqual({ ok: true })
    expect(
      hManaged.session.getView().picker.pendingManagedConfirmation?.sourceId,
    ).toBe(SOURCE_B.id)
    expect(
      hManaged.session.dispatch({
        type: 'confirmManaged',
        sourceId: SOURCE_B.id,
      }),
    ).toEqual({ ok: true })
    hManaged.session.dispatch({
      type: 'toggleItem',
      sourceId: SOURCE_B.id,
      item: 'history',
    })
    hManaged.transport.clearSent()
    expect(hManaged.session.dispatch({ type: 'submitImport' })).toEqual({
      ok: true,
    })
    expect(hManaged.transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: { sourceId: SOURCE_B.id, items: ['bookmarks'] },
      },
    ])
    hManaged.unsubscribe()

    // 1c. Batch retry sends explicit selected eligible sourceIds even when all visible targets are selected, excluding policy refusals.
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const hRetry = createTestHarness({ product })
      const failedBatchState = newNativeState({
        status: 'failed',
        canStartBatch: true,
        error: { code: 'import_failed', message: 'Failed' },
        results: [
          {
            sourceId: SOURCE_D.id,
            displayName: SOURCE_D.displayName,
            status: 'failed',
            destination: {
              kind: 'current',
              profileName: 'Personal',
              retained: false,
            },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
            ],
          },
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'failed',
            destination: {
              kind: 'new',
              profileName: 'Personal',
              retained: false,
            },
            error: {
              code: 'profile_creation_not_allowed',
              message: 'Blocked by policy.',
            },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'destination_unavailable',
              },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'failed',
            destination: { kind: 'new', profileName: 'Work', retained: false },
            error: { code: 'import_failed', message: 'Creation failed.' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'destination_unavailable',
              },
            ],
          },
        ],
      })
      hRetry.transport.push(failedBatchState)
      expect(hRetry.session.getView().run?.summary.retryableSourceIds).toEqual([
        SOURCE_D.id,
        SOURCE_C.id,
      ])
      expect(
        hRetry.session.getView().run?.summary.selectedRetrySourceIds,
      ).toEqual([SOURCE_D.id, SOURCE_C.id])
      hRetry.transport.clearSent()
      expect(hRetry.session.dispatch({ type: 'retryImport' })).toEqual({
        ok: true,
      })
      expect(hRetry.transport.sent).toEqual([
        {
          kind: 'RETRY_IMPORT',
          request: { sourceIds: [SOURCE_D.id, SOURCE_C.id] },
        },
      ])

      // Rejected retry on cancelled snapshot preserves rejectionError without flipping phase.
      hRetry.transport.push(
        newNativeState({
          status: 'cancelled',
          canStartBatch: false,
          error: {
            code: 'user_interaction_required',
            message: 'Click Retry again.',
          },
          results: [
            {
              sourceId: SOURCE_C.id,
              displayName: SOURCE_C.displayName,
              status: 'cancelled',
              destination: {
                kind: 'new',
                profileName: 'Work',
                retained: false,
              },
              items: [{ item: 'history', status: 'cancelled' }],
            },
          ],
        }),
      )
      expect(hRetry.session.getView().phase).toBe('cancelled')
      expect(hRetry.session.getView().rejectionError).toEqual({
        code: 'user_interaction_required',
        message: 'Click Retry again.',
      })
      hRetry.unsubscribe()
    }

    // 1d. 013.msg acceptance blocker: A/B/C/D partial (D corrupt history) + nothing_to_retry on RETRY_IMPORT [A],
    // plus cancelled and applicable failed summaries, preserving results and clearing stale feedback on accepted actions.
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const h = createTestHarness({ product })
      const partialABCD = newNativeState({
        status: 'partial',
        canStartBatch: false,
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
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
            ],
          },
          {
            sourceId: SOURCE_B.id,
            displayName: SOURCE_B.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work', retained: true },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 4 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work 2', retained: true },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 6 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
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
      })
      h.transport.push({
        ...partialABCD,
        error: {
          code: 'nothing_to_retry',
          message: 'No retryable items remain for the requested profile.',
        },
      })

      const rejectedView = h.session.getView()
      expect(rejectedView.phase).toBe('partial')
      expect(rejectedView.run?.entries).toHaveLength(4)
      expect(rejectedView.run?.summary.retryableSourceIds).toEqual([
        SOURCE_D.id,
      ])
      expect(rejectedView.rejectionError).toEqual({
        code: 'nothing_to_retry',
        message: 'No retryable items remain for the requested profile.',
      })

      // Rejected local intent (retrying already-succeeded A) must NOT clear rejection feedback.
      expect(
        h.session.dispatch({ type: 'retryImport', sourceIds: [SOURCE_A.id] }),
      ).toEqual({ ok: false, reason: 'no_retryable_entries' })
      expect(h.session.getView().rejectionError?.code).toBe('nothing_to_retry')

      // Accepted retryImport sends ONLY [D] (never broadened to A) and clears stale rejection immediately.
      h.transport.clearSent()
      expect(h.session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
      expect(h.transport.sent).toEqual([
        { kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_D.id] } },
      ])
      expect(h.session.getView().rejectionError).toBeUndefined()

      // Applicable failed batch summary (retained interrupted D) + nothing_to_retry surfaces rejectionError without overwriting summary.
      h.transport.push(
        newNativeState({
          status: 'failed',
          canStartBatch: true,
          error: {
            code: 'nothing_to_retry',
            message: 'Nothing left to retry for this batch.',
          },
          results: [
            {
              sourceId: SOURCE_C.id,
              displayName: SOURCE_C.displayName,
              status: 'failed',
              destination: {
                kind: 'new',
                profileName: 'Work',
                retained: false,
              },
              items: [
                {
                  item: 'history',
                  status: 'failed',
                  reason: 'source_unreadable',
                  importedCount: 0,
                },
              ],
            },
            {
              sourceId: SOURCE_D.id,
              displayName: SOURCE_D.displayName,
              status: 'failed',
              destination: {
                kind: 'new',
                profileName: 'Side',
                retained: true,
              },
              items: [
                {
                  item: 'history',
                  status: 'failed',
                  reason: 'internal_error',
                  importedCount: 5,
                },
              ],
            },
          ],
        }),
      )
      expect(h.session.getView().phase).toBe('failed')
      expect(h.session.getView().run?.summary.hasRetainedInterruptedData).toBe(
        true,
      )
      expect(h.session.getView().run?.error).toBeUndefined()
      expect(h.session.getView().rejectionError?.code).toBe('nothing_to_retry')

      // Accepted toggleRetrySource clears stale rejection on the summary.
      expect(
        h.session.dispatch({
          type: 'toggleRetrySource',
          sourceId: SOURCE_C.id,
        }),
      ).toEqual({ ok: true })
      expect(h.session.getView().rejectionError).toBeUndefined()

      // Re-inject rejection with empty message to verify fallback copy and clearing on complete.
      h.transport.push({
        ...partialABCD,
        error: { code: 'nothing_to_retry', message: '' },
      })
      expect(
        rejectionErrorCopy(
          h.session.getView().rejectionError ?? {
            code: 'nothing_to_retry',
            message: '',
          },
        ),
      ).toBe('There is nothing left to retry for the selected profiles.')
      expect(h.session.dispatch({ type: 'complete' })).toEqual({ ok: true })
      expect(h.session.getView().rejectionError).toBeUndefined()
      h.unsubscribe()
    }

    // Verify all rejectionErrorCopy fallbacks stay jargon-free.
    const rejectionFallbacks = [
      'nothing_to_retry',
      'invalid_source',
      'user_interaction_required',
      'batch_already_applied',
      'import_in_progress',
      'too_many_sources',
      'no_supported_items',
      'managed_source_unconfirmed',
      'profile_creation_not_allowed',
      'unknown_code',
    ]
      .map((code) => rejectionErrorCopy({ code, message: '' }))
      .join(' ')
    expect(rejectionFallbacks).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )

    // 2. Selected login-only source remains untickable after transitioning to batch mode.
    const loginOnlySource: BrowserOSImportSource = {
      ...SOURCE_A,
      id: 'synthetic-login-only',
      supportedItems: ['cookies', 'passwords'],
      recommendedItems: ['cookies', 'passwords'],
    }
    const h2 = createTestHarness({ product: 'app-onboard' })
    h2.transport.push(newNativeState({ sources: [loginOnlySource, SOURCE_C] }))
    expect(h2.session.getView().picker.selectedRows[0]?.sourceId).toBe(
      loginOnlySource.id,
    )
    expect(
      h2.session.dispatch({ type: 'toggleSource', sourceId: SOURCE_C.id }),
    ).toEqual({ ok: true })
    const loginRowInBatch = h2.session
      .getView()
      .picker.rows.find((row) => row.sourceId === loginOnlySource.id)
    expect(loginRowInBatch?.selected).toBe(true)
    expect(loginRowInBatch?.canToggle).toBe(true)
    expect(
      h2.session.dispatch({
        type: 'toggleSource',
        sourceId: loginOnlySource.id,
      }),
    ).toEqual({ ok: true })
    expect(
      h2.session.getView().picker.selectedRows.map((row) => row.sourceId),
    ).toEqual([SOURCE_C.id])
    h2.unsubscribe()

    // 3. Future non-login additions to batchLimits.items (e.g. autofill) are offered while login items stay excluded.
    const h3 = createTestHarness({ product: 'app-onboard' })
    h3.transport.push(
      newNativeState({
        batchLimits: {
          maxEntries: 8,
          items: ['history', 'bookmarks', 'autofill', 'passwords', 'cookies'],
        },
        sources: [SINGLE_CHROME_A, SINGLE_CHROME_C],
      }),
    )
    h3.session.dispatch({ type: 'toggleSource', sourceId: SINGLE_CHROME_C.id })
    expect(h3.session.getView().picker.selectedRows[0]?.offeredItems).toEqual([
      'history',
      'bookmarks',
      'autofill',
    ])
    h3.unsubscribe()

    // 4. 1-entry batch (destination: new) never arms claw-onboard's 1500ms auto-continue timer.
    const h4 = createTestHarness({ product: 'claw-onboard' })
    h4.transport.push(
      newNativeState({
        status: 'importing',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'importing',
            destination: {
              kind: 'new',
              profileName: 'Personal',
              retained: false,
            },
            items: [{ item: 'history', status: 'importing' }],
          },
        ],
      }),
    )
    h4.transport.push(
      newNativeState({
        status: 'succeeded',
        canStartBatch: false,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status: 'succeeded',
            destination: {
              kind: 'new',
              profileName: 'Personal',
              retained: true,
            },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
        ],
      }),
    )
    h4.transport.clearSent()
    h4.clock.advanceBy(3000)
    expect(h4.session.getView().run?.autoContinuePending).toBe(false)
    expect(h4.transport.sent).toEqual([])
    h4.unsubscribe()
  })
})

describe('PR #4094 mock lifecycle and Claw single-restore regressions', () => {
  it('resumes async mock detection across StrictMode 0->1->0->1 without duplicate PAGE_READY or leaked timers', () => {
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const clock = createFakeClock()
      const baseMock = createSyntheticMockTransport(clock)
      const sent: OnboardingWireCommand[] = []
      const observedSnapshots: BrowserOSOnboardingState[] = []
      const spyTransport: OnboardingTransportPort = {
        kind: baseMock.kind,
        send(command) {
          sent.push(command)
          baseMock.send(command)
        },
        subscribe(onSnapshot) {
          return baseMock.subscribe((state) => {
            observedSnapshots.push(state)
            onSnapshot(state)
          })
        },
      }
      const session = createOnboardingSession(
        { transport: spyTransport, clock, fallbackPlatform: 'mac' },
        policyForProduct(product),
      )

      const unsub1 = session.subscribe(() => {})
      expect(sent).toEqual([{ kind: 'PAGE_READY' }])
      expect(session.getView().picker.isDetecting).toBe(true)
      expect(session.getView().picker.canRefresh).toBe(false)
      expect(clock.pendingCount).toBe(1)

      // StrictMode detach cancels pending mock timers while detached.
      unsub1()
      expect(clock.pendingCount).toBe(0)

      // StrictMode remount resumes detection without sending a second PAGE_READY.
      const unsub2 = session.subscribe(() => {})
      expect(sent).toEqual([{ kind: 'PAGE_READY' }])
      expect(clock.pendingCount).toBe(1)

      clock.runAll()
      expect(session.getView().picker.isDetecting).toBe(false)
      expect(session.getView().picker.canRefresh).toBe(true)
      expect(session.getView().picker.hasSources).toBe(true)
      expect(
        observedSnapshots.filter((state) => state.status === 'ready'),
      ).toHaveLength(1)
      expect(clock.pendingCount).toBe(0)

      // Detaching and resubscribing once ready schedules no duplicate work.
      unsub2()
      const unsub3 = session.subscribe(() => {})
      expect(clock.pendingCount).toBe(0)
      clock.runAll()
      expect(sent).toEqual([{ kind: 'PAGE_READY' }])
      expect(
        observedSnapshots.filter((state) => state.status === 'ready'),
      ).toHaveLength(1)

      // Refresh followed by detach/resubscribe also recovers cleanly.
      expect(session.dispatch({ type: 'refreshSources' })).toEqual({ ok: true })
      expect(session.getView().picker.isDetecting).toBe(true)
      expect(clock.pendingCount).toBe(1)
      unsub3()
      expect(clock.pendingCount).toBe(0)
      const unsub4 = session.subscribe(() => {})
      expect(clock.pendingCount).toBe(1)
      clock.runAll()
      expect(session.getView().picker.isDetecting).toBe(false)
      expect(session.getView().picker.canRefresh).toBe(true)
      expect(sent).toEqual([
        { kind: 'PAGE_READY' },
        { kind: 'REFRESH_SOURCES' },
      ])
      expect(clock.pendingCount).toBe(0)
      unsub4()

      // Permanent detach (immediate or after one remount) leaves zero pending timers or callbacks.
      for (const remountBeforePermanentDetach of [false, true]) {
        const permClock = createFakeClock()
        const permMock = createSyntheticMockTransport(permClock)
        let listenerCalls = 0
        const permSession = createOnboardingSession(
          { transport: permMock, clock: permClock, fallbackPlatform: 'mac' },
          policyForProduct(product),
        )
        let off = permSession.subscribe(() => {
          listenerCalls += 1
        })
        expect(permClock.pendingCount).toBe(1)
        if (remountBeforePermanentDetach) {
          off()
          expect(permClock.pendingCount).toBe(0)
          off = permSession.subscribe(() => {
            listenerCalls += 1
          })
          expect(permClock.pendingCount).toBe(1)
        }
        const callsBeforeDetach = listenerCalls
        off()
        expect(permClock.pendingCount).toBe(0)
        permClock.runAll()
        expect(listenerCalls).toBe(callsBeforeDetach)
        expect(permClock.pendingCount).toBe(0)
      }
    }
  })

  it('keeps transient rejections off accepted COMPLETE, RETRY_SETUP, and PAGE_READY replay while preserving retained results', () => {
    // 1. Single succeeded -> rejected RETRY_IMPORT -> COMPLETE/RETRY_SETUP (mockSetupResult: failed) -> PAGE_READY replay.
    const clock1 = createFakeClock()
    const mock1 = createSyntheticMockTransport(clock1, {
      mockSetupResult: 'failed',
    })
    const snapshots1: BrowserOSOnboardingState[] = []
    const unsub1 = mock1.subscribe((state) => snapshots1.push(state))
    mock1.send({ kind: 'PAGE_READY' })
    clock1.runAll()
    mock1.send({
      kind: 'START_IMPORT',
      request: { sourceId: SOURCE_A.id, items: ['history', 'bookmarks'] },
    })
    clock1.runAll()
    expect(snapshots1.at(-1)?.status).toBe('succeeded')

    snapshots1.length = 0
    mock1.send({ kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_A.id] } })
    expect(snapshots1).toHaveLength(1)
    expect(snapshots1[0]?.error?.code).toBe('nothing_to_retry')
    expect(snapshots1[0]?.results?.[0]?.sourceId).toBe(SOURCE_A.id)

    for (const kind of ['COMPLETE', 'RETRY_SETUP'] as const) {
      snapshots1.length = 0
      mock1.send({ kind })
      expect(snapshots1).toHaveLength(2)
      expect(snapshots1[0]?.setupState).toBe('preparing')
      expect(snapshots1[0]?.error).toBeUndefined()
      expect(snapshots1[0]?.results?.[0]?.sourceId).toBe(SOURCE_A.id)
      expect(snapshots1[1]?.setupState).toBe('failed')
      expect(snapshots1[1]?.error).toBeUndefined()
      expect(snapshots1[1]?.results?.[0]?.sourceId).toBe(SOURCE_A.id)
    }

    snapshots1.length = 0
    mock1.send({ kind: 'PAGE_READY' })
    expect(snapshots1).toHaveLength(1)
    expect(snapshots1[0]?.setupState).toBe('failed')
    expect(snapshots1[0]?.error).toBeUndefined()
    expect(snapshots1[0]?.results?.[0]?.sourceId).toBe(SOURCE_A.id)
    unsub1()

    // 2. Partial batch -> rejected RETRY_IMPORT -> PAGE_READY replay -> COMPLETE (mockSetupResult: ready) -> PAGE_READY replay.
    const clock2 = createFakeClock()
    const mock2 = createSyntheticMockTransport(clock2, {
      timing: 'sync',
      partialFailureSourceIds: [SOURCE_D.id],
      mockSetupResult: 'ready',
    })
    const snapshots2: BrowserOSOnboardingState[] = []
    const unsub2 = mock2.subscribe((state) => snapshots2.push(state))
    mock2.send({ kind: 'PAGE_READY' })
    mock2.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_A.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'current' },
          },
          {
            sourceId: SOURCE_D.id,
            items: ['history', 'bookmarks'],
            destination: { kind: 'new', profileName: 'Side' },
          },
        ],
      },
    })
    expect(snapshots2.at(-1)?.status).toBe('partial')

    snapshots2.length = 0
    mock2.send({ kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_A.id] } })
    expect(snapshots2).toHaveLength(1)
    expect(snapshots2[0]?.error?.code).toBe('nothing_to_retry')
    expect(snapshots2[0]?.results).toHaveLength(2)

    snapshots2.length = 0
    mock2.send({ kind: 'PAGE_READY' })
    expect(snapshots2).toHaveLength(1)
    expect(snapshots2[0]?.status).toBe('partial')
    expect(snapshots2[0]?.error).toBeUndefined()
    expect(snapshots2[0]?.results?.map((r) => r.destination?.retained)).toEqual(
      [true, true],
    )

    snapshots2.length = 0
    mock2.send({ kind: 'COMPLETE' })
    expect(snapshots2).toHaveLength(2)
    expect(snapshots2.map((s) => s.setupState)).toEqual(['preparing', 'ready'])
    for (const snap of snapshots2) {
      expect(snap.error).toBeUndefined()
      expect(snap.results?.map((r) => r.sourceId)).toEqual([
        SOURCE_A.id,
        SOURCE_D.id,
      ])
      expect(snap.results?.map((r) => r.destination?.retained)).toEqual([
        true,
        true,
      ])
    }

    snapshots2.length = 0
    mock2.send({ kind: 'PAGE_READY' })
    expect(snapshots2).toHaveLength(1)
    expect(snapshots2[0]?.setupState).toBe('ready')
    expect(snapshots2[0]?.error).toBeUndefined()
    expect(snapshots2[0]?.results).toHaveLength(2)
    unsub2()

    // 3. Session view in both apps sees no stale rejectionError after COMPLETE / RETRY_SETUP.
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const clock3 = createFakeClock()
      const mock3 = createSyntheticMockTransport(clock3, {
        mockSetupResult: 'failed',
      })
      const session3 = createOnboardingSession(
        { transport: mock3, clock: clock3, fallbackPlatform: 'mac' },
        policyForProduct(product),
      )
      const unsub3 = session3.subscribe(() => {})
      clock3.runAll()
      expect(session3.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
      clock3.advanceBy(900)
      expect(session3.getView().phase).toBe('succeeded')

      mock3.send({
        kind: 'RETRY_IMPORT',
        request: { sourceIds: [SOURCE_A.id] },
      })
      expect(session3.getView().rejectionError?.code).toBe('nothing_to_retry')

      expect(session3.dispatch({ type: 'complete' })).toEqual({ ok: true })
      expect(session3.getView().setup.state).toBe('failed')
      expect(session3.getView().rejectionError).toBeUndefined()
      expect(session3.getView().run?.entries[0]?.sourceId).toBe(SOURCE_A.id)

      expect(session3.dispatch({ type: 'retrySetup' })).toEqual({ ok: true })
      expect(session3.getView().setup.state).toBe('failed')
      expect(session3.getView().rejectionError).toBeUndefined()
      expect(session3.getView().run?.entries[0]?.sourceId).toBe(SOURCE_A.id)
      unsub3()
    }
  })

  it('preserves genuine terminal import_cancelled and import_failed errors across rejected commands, setup updates, and replay', () => {
    // 1. Cancelled START_IMPORT before any item ended -> import_cancelled preserved across nothing_to_retry, COMPLETE, RETRY_SETUP, PAGE_READY.
    const clock1 = createFakeClock()
    const mock1 = createSyntheticMockTransport(clock1, {
      timing: 'delayed',
      mockSetupResult: 'failed',
    })
    const snapshots1: BrowserOSOnboardingState[] = []
    const unsub1 = mock1.subscribe((state) => snapshots1.push(state))
    mock1.send({ kind: 'PAGE_READY' })
    clock1.runAll()
    mock1.send({
      kind: 'START_IMPORT',
      request: { sourceId: SOURCE_A.id, items: ['history', 'bookmarks'] },
    })
    mock1.send({ kind: 'CANCEL_IMPORT' })
    expect(snapshots1.at(-1)?.status).toBe('failed')
    expect(snapshots1.at(-1)?.error?.code).toBe('import_cancelled')

    snapshots1.length = 0
    mock1.send({ kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_A.id] } })
    expect(snapshots1).toHaveLength(1)
    expect(snapshots1[0]?.error?.code).toBe('nothing_to_retry')

    for (const kind of ['COMPLETE', 'RETRY_SETUP'] as const) {
      snapshots1.length = 0
      mock1.send({ kind })
      expect(snapshots1.map((s) => s.setupState)).toEqual([
        'preparing',
        'failed',
      ])
      for (const snap of snapshots1) {
        expect(snap.status).toBe('failed')
        expect(snap.error?.code).toBe('import_cancelled')
        expect(snap.results?.[0]?.sourceId).toBe(SOURCE_A.id)
      }
    }

    snapshots1.length = 0
    mock1.send({ kind: 'PAGE_READY' })
    expect(snapshots1).toHaveLength(1)
    expect(snapshots1[0]?.error?.code).toBe('import_cancelled')
    expect(snapshots1[0]?.results?.[0]?.sourceId).toBe(SOURCE_A.id)
    unsub1()

    // 2. Failed batch -> import_failed preserved across invalid_source rejection, COMPLETE, and PAGE_READY.
    const clock2 = createFakeClock()
    const mock2 = createSyntheticMockTransport(clock2, {
      timing: 'sync',
      partialFailureSourceIds: [SOURCE_D.id],
      mockSetupResult: 'ready',
    })
    const snapshots2: BrowserOSOnboardingState[] = []
    const unsub2 = mock2.subscribe((state) => snapshots2.push(state))
    mock2.send({ kind: 'PAGE_READY' })
    mock2.send({
      kind: 'START_BATCH_IMPORT',
      request: {
        entries: [
          {
            sourceId: SOURCE_D.id,
            items: ['history'],
            destination: { kind: 'new', profileName: 'Side' },
          },
        ],
      },
    })
    expect(snapshots2.at(-1)?.status).toBe('failed')
    expect(snapshots2.at(-1)?.error?.code).toBe('import_failed')

    snapshots2.length = 0
    mock2.send({
      kind: 'RETRY_IMPORT',
      request: { sourceIds: ['synthetic-missing'] },
    })
    expect(snapshots2).toHaveLength(1)
    expect(snapshots2[0]?.error?.code).toBe('invalid_source')

    snapshots2.length = 0
    mock2.send({ kind: 'COMPLETE' })
    expect(snapshots2.map((s) => s.setupState)).toEqual(['preparing', 'ready'])
    for (const snap of snapshots2) {
      expect(snap.status).toBe('failed')
      expect(snap.error?.code).toBe('import_failed')
      expect(snap.results?.[0]?.sourceId).toBe(SOURCE_D.id)
    }

    snapshots2.length = 0
    mock2.send({ kind: 'PAGE_READY' })
    expect(snapshots2).toHaveLength(1)
    expect(snapshots2[0]?.error?.code).toBe('import_failed')
    expect(snapshots2[0]?.results?.[0]?.sourceId).toBe(SOURCE_D.id)
    unsub2()
  })

  it('preserves r4 §7 item 6 Claw auto-continue on restored importing->succeeded single and skips timer on terminal-first or restored batch', () => {
    const singleSnapshot = (status: 'importing' | 'succeeded') =>
      newNativeState({
        status,
        results: [
          {
            sourceId: SOURCE_A.id,
            displayName: SOURCE_A.displayName,
            status,
          },
        ],
      })

    // 1. Restored running single (importing -> succeeded) with no local START_IMPORT:
    // Claw arms 1500ms auto-continue; app-onboard does not.
    const clawRunning = createTestHarness({ product: 'claw-onboard' })
    clawRunning.transport.push(singleSnapshot('importing'))
    clawRunning.transport.push(singleSnapshot('succeeded'))
    expect(clawRunning.session.getView().run?.autoContinuePending).toBe(true)
    clawRunning.clock.advanceBy(1499)
    expect(clawRunning.transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    clawRunning.clock.advanceBy(1)
    expect(clawRunning.transport.sent).toEqual([
      { kind: 'PAGE_READY' },
      { kind: 'COMPLETE' },
    ])
    expect(clawRunning.clock.pendingCount).toBe(0)
    clawRunning.unsubscribe()

    const appRunning = createTestHarness({ product: 'app-onboard' })
    appRunning.transport.push(singleSnapshot('importing'))
    appRunning.transport.push(singleSnapshot('succeeded'))
    expect(appRunning.session.getView().run?.autoContinuePending).toBe(false)
    expect(appRunning.clock.pendingCount).toBe(0)
    appRunning.clock.advanceBy(5000)
    expect(appRunning.transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    appRunning.unsubscribe()

    // 2. Restored terminal-first single (succeeded as first snapshot): no timer in either app.
    for (const product of ['app-onboard', 'claw-onboard'] as const) {
      const terminalFirst = createTestHarness({ product })
      terminalFirst.transport.push(singleSnapshot('succeeded'))
      expect(terminalFirst.session.getView().run?.autoContinuePending).toBe(
        false,
      )
      expect(terminalFirst.clock.pendingCount).toBe(0)
      terminalFirst.clock.advanceBy(5000)
      expect(terminalFirst.transport.sent).toEqual([{ kind: 'PAGE_READY' }])
      terminalFirst.unsubscribe()
    }

    // 3. Restored running multi-profile batch (importing -> succeeded): no auto-continue in Claw.
    const clawBatch = createTestHarness({ product: 'claw-onboard' })
    clawBatch.transport.push(
      newNativeState({
        status: 'importing',
        canStartBatch: false,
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
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'importing',
            destination: { kind: 'new', profileName: 'Work', retained: false },
            items: [{ item: 'history', status: 'importing' }],
          },
        ],
      }),
    )
    clawBatch.transport.push(
      newNativeState({
        status: 'succeeded',
        canStartBatch: false,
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
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work', retained: true },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
        ],
      }),
    )
    expect(clawBatch.session.getView().run?.autoContinuePending).toBe(false)
    expect(clawBatch.clock.pendingCount).toBe(0)
    clawBatch.clock.advanceBy(5000)
    expect(clawBatch.transport.sent).toEqual([{ kind: 'PAGE_READY' }])
    clawBatch.unsubscribe()
  })
})
