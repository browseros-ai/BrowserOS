/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Synthetic mock transport implementing the startup onboarding wire contract
 * (`startup-contract-r4.md` Section 8.1 A-D fixture). Runs purely over the
 * injected `OnboardingClockPort` with zero browser globals so both Vite preview
 * mode and unit tests exercise the exact same session code paths as Chromium.
 */

import { sourceDisplayLabel } from './model'
import type { OnboardingClockPort, OnboardingTransportPort } from './session'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSBatchImportEntry,
  type BrowserOSImportItem,
  type BrowserOSImportItemResult,
  type BrowserOSImportSource,
  type BrowserOSImportSourceResult,
  type BrowserOSImportSourceResultStatus,
  type BrowserOSImportStatus,
  type BrowserOSOnboardingState,
  type BrowserOSSetupState,
  type BrowserOSStartBatchImportRequest,
  type BrowserOSStartImportRequest,
  type BrowserOSWirePlatform,
  type OnboardingWireCommand,
} from './wire'

/**
 * Section 8.1 synthetic fixture (A-D) aligned with binding `startup-contract-r4.md`:
 * non-sensitive history/bookmarks only — zero real profiles, keys, autofill,
 * cookies, or passwords. RFC 2606 `.example.test` labels disambiguate duplicate
 * `Work` profiles B and C.
 * - A: Default / Personal (a@example.test)
 * - B: Profile 1 / Work (b@example.test, managed)
 * - C: Profile 2 / Work (c@example.test, duplicate name with B)
 * - D: Profile 3 / Side (no account; corrupt history in partial-failure scenarios)
 */
export const SYNTHETIC_ONBOARDING_SOURCES: readonly BrowserOSImportSource[] = [
  {
    id: 'synthetic-chrome-default',
    displayName: 'Google Chrome - Personal',
    browserName: 'Google Chrome',
    profileName: '',
    profileLabel: 'Personal',
    accountName: 'a@example.test',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  {
    id: 'synthetic-chrome-profile-1',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    profileLabel: 'Work',
    accountName: 'b@example.test',
    isManaged: true,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  {
    id: 'synthetic-chrome-profile-2',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    profileLabel: 'Work',
    accountName: 'c@example.test',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  {
    id: 'synthetic-chrome-profile-3',
    displayName: 'Google Chrome - Side',
    browserName: 'Google Chrome',
    profileName: 'Side',
    profileLabel: 'Side',
    accountName: '',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
]

export type SyntheticMockMode = 'new' | 'old-native'

export interface SyntheticMockTransportOptions {
  readonly mode?: SyntheticMockMode
  readonly timing?: 'delayed' | 'sync'
  readonly platform?: BrowserOSWirePlatform
  readonly sources?: readonly BrowserOSImportSource[]
  readonly currentProfileName?: string
  readonly maxEntries?: number
  /** Source IDs whose `history` fails with `source_unreadable` on first run and succeeds on retry. */
  readonly partialFailureSourceIds?: readonly string[]
  /** Source IDs whose every requested item finishes as `empty` (`retained: false`, `succeeded`). */
  readonly allEmptySourceIds?: readonly string[]
  /** Simulate destination creation failure per source (`profile_creation_not_allowed` for policy, `import_failed` otherwise). */
  readonly destinationFailureBySourceId?: Readonly<
    Record<string, 'profile_creation_not_allowed' | 'import_failed'>
  >
  /** Explicit preview setup outcome for COMPLETE / RETRY_SETUP. */
  readonly mockSetupResult?: Exclude<BrowserOSSetupState, 'idle'>
}

const MOCK_READY_DELAY_MS = 200
const MOCK_STEP_DELAY_MS = 450

const NEW_CAPABILITIES = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
] as const

const KNOWN_IMPORT_ITEMS: ReadonlySet<string> = new Set<BrowserOSImportItem>([
  'history',
  'bookmarks',
  'passwords',
  'cookies',
  'autofill',
  'extensions',
  'searchEngines',
])

const MOCK_BATCH_ALLOWED_ITEMS: readonly BrowserOSImportItem[] = [
  'history',
  'bookmarks',
]

interface MutableBatchEntry {
  readonly sourceId: string
  readonly displayName: string
  readonly destination: {
    readonly kind: 'current' | 'new'
    readonly profileName: string
    retained: boolean
  }
  status: BrowserOSImportSourceResultStatus
  items: BrowserOSImportItemResult[]
  error?: { readonly code: string; readonly message: string }
}

interface PendingMockTimer {
  readonly fn: () => void
  readonly delayMs: number
  cancel: () => void
}

function makeUniqueProfileName(
  desired: string,
  usedNames: Set<string>,
): string {
  const base = desired.trim() || 'Profile'
  if (!usedNames.has(base)) {
    usedNames.add(base)
    return base
  }
  let suffix = 2
  while (usedNames.has(`${base} ${suffix}`)) {
    suffix += 1
  }
  const unique = `${base} ${suffix}`
  usedNames.add(unique)
  return unique
}

function computeEntryStatus(
  items: readonly BrowserOSImportItemResult[],
  cancelled: boolean,
): BrowserOSImportSourceResultStatus {
  const hasSucceeded = items.some((item) => item.status === 'succeeded')
  const hasFailedOrSkipped = items.some(
    (item) => item.status === 'failed' || item.status === 'skipped',
  )
  const hasCancelled =
    cancelled || items.some((item) => item.status === 'cancelled')

  if (hasSucceeded && (hasFailedOrSkipped || hasCancelled)) return 'partial'
  if (hasSucceeded) return 'succeeded'
  if (hasCancelled) return 'cancelled'
  if (hasFailedOrSkipped) return 'failed'
  return 'succeeded'
}

function computeTopLevelStatus(
  entries: readonly MutableBatchEntry[],
): BrowserOSImportStatus {
  if (entries.some((e) => e.status === 'queued' || e.status === 'importing')) {
    return 'importing'
  }
  if (entries.every((e) => e.status === 'succeeded')) return 'succeeded'
  const anySucceeded = entries.some(
    (e) => e.status === 'succeeded' || e.status === 'partial',
  )
  if (anySucceeded) return 'partial'
  if (entries.some((e) => e.status === 'cancelled')) return 'cancelled'
  return 'failed'
}

export function createSyntheticMockTransport(
  clock: OnboardingClockPort,
  options: SyntheticMockTransportOptions = {},
): OnboardingTransportPort {
  const mode: SyntheticMockMode = options.mode ?? 'new'
  const isSync = options.timing === 'sync'
  const platform: BrowserOSWirePlatform = options.platform ?? 'mac'
  const sources = [...(options.sources ?? SYNTHETIC_ONBOARDING_SOURCES)]
  const currentProfileName = options.currentProfileName ?? 'Person 1'
  const maxEntries = options.maxEntries ?? 8
  const partialFailureSet = new Set(options.partialFailureSourceIds ?? [])
  const allEmptySet = new Set(options.allEmptySourceIds ?? [])
  const destinationFailures = options.destinationFailureBySourceId ?? {}
  const failedOnce = new Set<string>()

  const subscribers = new Set<(state: BrowserOSOnboardingState) => void>()
  const activeTimers = new Set<PendingMockTimer>()
  let pausedTimers: Array<{
    readonly fn: () => void
    readonly delayMs: number
  }> = []
  let hasHadSubscriber = false

  let canStartBatch = true
  let batchKeptRecord = false
  let batchEntries: MutableBatchEntry[] | null = null
  let activeLegacyRun: {
    readonly sourceId: string
    readonly displayName: string
    readonly items: readonly BrowserOSImportItem[]
    completedItems: BrowserOSImportItem[]
  } | null = null
  let lastSnapshot: BrowserOSOnboardingState | null = null
  let isImporting = false
  let setupState: BrowserOSSetupState | undefined

  function clearPendingTimers() {
    for (const timer of [...activeTimers]) {
      timer.cancel()
    }
    activeTimers.clear()
    pausedTimers = []
  }

  function pausePendingTimers() {
    if (activeTimers.size === 0) return
    for (const timer of [...activeTimers]) {
      timer.cancel()
      pausedTimers.push({ fn: timer.fn, delayMs: timer.delayMs })
    }
    activeTimers.clear()
  }

  function resumePendingTimers() {
    if (pausedTimers.length === 0) return
    const toResume = pausedTimers
    pausedTimers = []
    for (const timer of toResume) {
      schedule(timer.fn, timer.delayMs)
    }
  }

  function schedule(fn: () => void, delayMs: number) {
    if (isSync) {
      fn()
      return
    }
    if (hasHadSubscriber && subscribers.size === 0) {
      pausedTimers.push({ fn, delayMs })
      return
    }
    const entry: PendingMockTimer = {
      fn,
      delayMs,
      cancel: () => undefined,
    }
    const wrapped = () => {
      activeTimers.delete(entry)
      fn()
    }
    entry.cancel = clock.setTimeout(wrapped, delayMs)
    activeTimers.add(entry)
  }

  function baseFields(): Partial<BrowserOSOnboardingState> {
    if (mode === 'old-native') {
      return setupState ? { setupState } : {}
    }
    return {
      capabilities: [...NEW_CAPABILITIES],
      platform,
      currentProfile: { name: currentProfileName },
      canStartBatch,
      batchLimits: {
        maxEntries,
        items: [...MOCK_BATCH_ALLOWED_ITEMS],
      },
      ...(setupState ? { setupState } : {}),
    }
  }

  function notifySubscribers(state: BrowserOSOnboardingState) {
    for (const subscriber of [...subscribers]) {
      subscriber(state)
    }
  }

  function emit(state: BrowserOSOnboardingState) {
    lastSnapshot = state
    notifySubscribers(state)
  }

  function snapshotResults(): BrowserOSImportSourceResult[] {
    if (!batchEntries) return []
    return batchEntries.map((entry) => ({
      sourceId: entry.sourceId,
      displayName: entry.displayName,
      status: entry.status,
      destination: { ...entry.destination },
      items: entry.items.map((item) => ({ ...item })),
      ...(entry.error ? { error: entry.error } : {}),
    }))
  }

  function evaluateItemOutcome(
    sourceId: string,
    item: BrowserOSImportItem,
    isRetry: boolean,
  ): BrowserOSImportItemResult {
    if (allEmptySet.has(sourceId)) {
      return { item, status: 'empty', importedCount: 0 }
    }
    if (
      !isRetry &&
      item === 'history' &&
      partialFailureSet.has(sourceId) &&
      !failedOnce.has(sourceId)
    ) {
      failedOnce.add(sourceId)
      return {
        item,
        status: 'failed',
        reason: 'source_unreadable',
        importedCount: 0,
      }
    }
    return { item, status: 'succeeded', importedCount: 5 }
  }

  function resolveBatchFailureError(): {
    readonly code: string
    readonly message: string
  } {
    const entryError = batchEntries?.find((entry) => entry.error)?.error
    return {
      code: 'import_failed',
      message:
        entryError?.message ?? 'Could not complete the requested import.',
    }
  }

  function emitBatchSnapshot(
    activeIndex: number | null,
    currentItem: BrowserOSImportItem | undefined,
  ) {
    if (!batchEntries) return
    const status = computeTopLevelStatus(batchEntries)
    const activeEntry =
      activeIndex !== null ? batchEntries[activeIndex] : batchEntries.at(-1)
    const completedSources = batchEntries.filter(
      (e) => e.status !== 'queued' && e.status !== 'importing',
    ).length
    const completedItems = (activeEntry?.items ?? [])
      .filter((item) => item.status === 'succeeded')
      .map((item) => item.item)

    if (status !== 'importing') {
      isImporting = false
    }

    emit({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status,
      ...baseFields(),
      sources: [...sources],
      progress: {
        ...(activeEntry ? { currentSourceId: activeEntry.sourceId } : {}),
        ...(activeEntry ? { currentSourceName: activeEntry.displayName } : {}),
        ...(currentItem ? { currentItem } : {}),
        completedItems,
        totalItems: activeEntry?.items.length ?? 0,
        completedSources,
        totalSources: batchEntries.length,
      },
      results: snapshotResults(),
      ...(status === 'failed' ? { error: resolveBatchFailureError() } : {}),
    })
  }

  function runBatchQueue(targetIndices: number[], isRetry: boolean) {
    if (!batchEntries || targetIndices.length === 0) return
    isImporting = true

    const runEntryAt = (queuePos: number) => {
      if (!batchEntries || !isImporting) return
      if (queuePos >= targetIndices.length) {
        emitBatchSnapshot(null, undefined)
        return
      }

      const entryIndex = targetIndices[queuePos]
      const entry = batchEntries[entryIndex]
      const destFailure = destinationFailures[entry.sourceId]
      if (destFailure && entry.destination.kind === 'new') {
        const message =
          destFailure === 'profile_creation_not_allowed'
            ? 'Your organization policy does not allow creating new browser profiles.'
            : 'Could not create a destination profile for this import.'
        entry.status = 'failed'
        entry.error = { code: destFailure, message }
        entry.items = entry.items.map((item) => ({
          item: item.item,
          status: 'failed',
          reason: 'destination_unavailable',
          importedCount: 0,
        }))
        emitBatchSnapshot(entryIndex, undefined)
        if (queuePos + 1 < targetIndices.length) {
          schedule(() => runEntryAt(queuePos + 1), MOCK_STEP_DELAY_MS)
        } else {
          isImporting = false
        }
        return
      }

      const pendingIndices = entry.items
        .map((item, idx) => (item.status === 'pending' ? idx : -1))
        .filter((idx) => idx >= 0)

      if (pendingIndices.length === 0) {
        entry.status = computeEntryStatus(entry.items, false)
        emitBatchSnapshot(entryIndex, undefined)
        runEntryAt(queuePos + 1)
        return
      }

      entry.status = 'importing'
      const firstPending = entry.items[pendingIndices[0]].item
      entry.items[pendingIndices[0]] = {
        item: firstPending,
        status: 'importing',
      }
      emitBatchSnapshot(entryIndex, firstPending)

      const runItemAt = (itemPos: number) => {
        if (!batchEntries || !isImporting) return
        if (itemPos >= pendingIndices.length) {
          entry.status = computeEntryStatus(entry.items, false)
          emitBatchSnapshot(entryIndex, undefined)
          runEntryAt(queuePos + 1)
          return
        }

        const idx = pendingIndices[itemPos]
        const outcome = evaluateItemOutcome(
          entry.sourceId,
          entry.items[idx].item,
          isRetry,
        )
        entry.items[idx] = outcome
        if ((outcome.importedCount ?? 0) > 0) {
          entry.destination.retained = true
          canStartBatch = false
          batchKeptRecord = true
        }

        const nextPos = itemPos + 1
        if (nextPos < pendingIndices.length) {
          const nextIdx = pendingIndices[nextPos]
          entry.items[nextIdx] = {
            item: entry.items[nextIdx].item,
            status: 'importing',
          }
          emitBatchSnapshot(entryIndex, entry.items[nextIdx].item)
          schedule(() => runItemAt(nextPos), MOCK_STEP_DELAY_MS)
        } else {
          entry.status = computeEntryStatus(entry.items, false)
          emitBatchSnapshot(entryIndex, undefined)
          if (queuePos + 1 < targetIndices.length) {
            schedule(() => runEntryAt(queuePos + 1), MOCK_STEP_DELAY_MS)
          } else {
            isImporting = false
          }
        }
      }

      schedule(() => runItemAt(0), MOCK_STEP_DELAY_MS)
    }

    runEntryAt(0)
  }

  function validateBatchEntrySyntax(
    entries: readonly BrowserOSBatchImportEntry[],
  ): { readonly code: string; readonly message: string } | null {
    if (entries.length === 0) {
      return {
        code: 'invalid_request',
        message: 'Select at least one profile to copy.',
      }
    }
    if (entries.length === 1 && entries[0].destination.kind === 'current') {
      return {
        code: 'invalid_request',
        message:
          'Single-profile import into the current profile uses START_IMPORT.',
      }
    }
    const seen = new Set<string>()
    let currentCount = 0
    for (const entry of entries) {
      if (
        !entry.sourceId ||
        seen.has(entry.sourceId) ||
        entry.items.length === 0 ||
        (entry.destination.kind !== 'current' &&
          entry.destination.kind !== 'new')
      ) {
        return {
          code: 'invalid_request',
          message:
            'Each selected profile must include at least one valid item.',
        }
      }
      for (const item of entry.items) {
        if (!KNOWN_IMPORT_ITEMS.has(item)) {
          return {
            code: 'invalid_request',
            message: 'Request contained an unknown import item.',
          }
        }
      }
      seen.add(entry.sourceId)
      if (entry.destination.kind === 'current') currentCount += 1
    }
    if (currentCount > 1) {
      return {
        code: 'invalid_request',
        message: 'Only one profile can target the current profile.',
      }
    }
    return null
  }

  function validateBatchEntries(
    entries: readonly BrowserOSBatchImportEntry[],
  ): { readonly code: string; readonly message: string } | null {
    if (isImporting) {
      return {
        code: 'import_in_progress',
        message: 'An import is already running.',
      }
    }
    if (!canStartBatch) {
      return {
        code: 'batch_already_applied',
        message: 'A batch has already been applied in this session.',
      }
    }
    const syntaxError = validateBatchEntrySyntax(entries)
    if (syntaxError) return syntaxError
    if (entries.length > maxEntries) {
      return {
        code: 'too_many_sources',
        message: `You can copy at most ${maxEntries} profiles at once.`,
      }
    }
    for (const entry of entries) {
      const source = sources.find((s) => s.id === entry.sourceId)
      if (!source) {
        return {
          code: 'invalid_source',
          message: 'One of the selected profiles is no longer available.',
        }
      }
      const supportedSet = new Set(source.supportedItems)
      const runnable = entry.items.filter(
        (item) =>
          MOCK_BATCH_ALLOWED_ITEMS.includes(item) && supportedSet.has(item),
      )
      if (runnable.length === 0) {
        return {
          code: 'no_supported_items',
          message: 'None of the selected items are supported for batch import.',
        }
      }
      if (source.isManaged && entry.managedConfirmed !== true) {
        return {
          code: 'managed_source_unconfirmed',
          message: 'Confirm managed profiles before starting the import.',
        }
      }
    }
    return null
  }

  function emitRejection(error: {
    readonly code: string
    readonly message: string
  }) {
    const base = lastSnapshot ?? {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready' as const,
      ...baseFields(),
      sources: [...sources],
    }
    notifySubscribers({ ...base, error })
  }

  function handleStartBatchImport(request: BrowserOSStartBatchImportRequest) {
    const validationError = validateBatchEntries(request.entries)
    if (validationError) {
      emitRejection(validationError)
      return
    }

    clearPendingTimers()
    activeLegacyRun = null
    const usedNames = new Set<string>()
    const firstCurrent = request.entries.find(
      (entry) => entry.destination.kind === 'current',
    )
    const currentSource = firstCurrent
      ? sources.find((s) => s.id === firstCurrent.sourceId)
      : undefined
    const resolvedCurrentName =
      request.entries.length >= 2 &&
      currentProfileName === 'Person 1' &&
      currentSource
        ? sourceDisplayLabel(currentSource)
        : currentProfileName
    usedNames.add(resolvedCurrentName)

    batchEntries = request.entries.map((entry) => {
      const source = sources.find((s) => s.id === entry.sourceId)
      const label = source ? sourceDisplayLabel(source) : entry.sourceId
      const displayName = source?.displayName ?? entry.sourceId
      const destination =
        entry.destination.kind === 'current'
          ? {
              kind: 'current' as const,
              profileName: resolvedCurrentName,
              retained: false,
            }
          : {
              kind: 'new' as const,
              profileName: makeUniqueProfileName(
                entry.destination.profileName?.trim() || label,
                usedNames,
              ),
              retained: false,
            }

      const supported = new Set(source?.supportedItems ?? [])
      // Binding r4 §4: drop known unsupported items silently when runnable items remain.
      const runnableItems: BrowserOSImportItem[] = []
      const seenItems = new Set<BrowserOSImportItem>()
      for (const item of entry.items) {
        if (
          seenItems.has(item) ||
          !MOCK_BATCH_ALLOWED_ITEMS.includes(item) ||
          !supported.has(item)
        ) {
          continue
        }
        seenItems.add(item)
        runnableItems.push(item)
      }

      return {
        sourceId: entry.sourceId,
        displayName,
        destination,
        status: 'queued',
        items: runnableItems.map((item) => ({ item, status: 'pending' })),
      }
    })

    runBatchQueue(
      batchEntries.map((_, idx) => idx),
      false,
    )
  }

  function handleCancelImport() {
    clearPendingTimers()
    if (!isImporting) return
    isImporting = false

    if (activeLegacyRun) {
      const { sourceId, displayName, items, completedItems } = activeLegacyRun
      activeLegacyRun = null
      const anyEnded = completedItems.length > 0
      emit({
        apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
        status: anyEnded ? 'succeeded' : 'failed',
        ...baseFields(),
        sources: [...sources],
        progress: {
          currentSourceId: sourceId,
          currentSourceName: displayName,
          completedItems: [...completedItems],
          totalItems: items.length,
          completedSources: anyEnded ? 1 : 0,
          totalSources: 1,
        },
        results: [
          {
            sourceId,
            displayName,
            status: anyEnded ? 'succeeded' : 'failed',
          },
        ],
        ...(anyEnded
          ? {}
          : {
              error: {
                code: 'import_cancelled',
                message: 'Import was cancelled.',
              },
            }),
      })
      return
    }

    if (!batchEntries) return
    for (const entry of batchEntries) {
      if (entry.status === 'importing' || entry.status === 'queued') {
        entry.items = entry.items.map((item) =>
          item.status === 'pending' || item.status === 'importing'
            ? { item: item.item, status: 'cancelled' }
            : item,
        )
        entry.status = computeEntryStatus(entry.items, true)
      }
    }
    emitBatchSnapshot(null, undefined)
  }

  function hasMockRetryableItem(entry: MutableBatchEntry): boolean {
    const incomplete =
      entry.status === 'partial' ||
      entry.status === 'failed' ||
      entry.status === 'cancelled'
    if (!incomplete || entry.error?.code === 'profile_creation_not_allowed') {
      return false
    }
    return entry.items.some(
      (item) =>
        (item.status === 'failed' ||
          item.status === 'cancelled' ||
          item.status === 'pending') &&
        (item.importedCount ?? 0) === 0,
    )
  }

  function validateRetryRequest(sourceIds: readonly string[] | undefined):
    | {
        readonly ok: false
        readonly error: { readonly code: string; readonly message: string }
      }
    | { readonly ok: true; readonly requested: ReadonlySet<string> | null } {
    if (isImporting) {
      return {
        ok: false,
        error: {
          code: 'import_in_progress',
          message: 'An import is already running.',
        },
      }
    }
    if (!batchEntries || setupState !== undefined) {
      return {
        ok: false,
        error: {
          code: 'nothing_to_retry',
          message: 'There is no batch import to retry.',
        },
      }
    }
    if (!sourceIds) return { ok: true, requested: null }
    const knownIds = new Set(batchEntries.map((entry) => entry.sourceId))
    for (const id of sourceIds) {
      if (!knownIds.has(id)) {
        return {
          ok: false,
          error: {
            code: 'invalid_source',
            message: 'One of the requested profiles is not in this batch.',
          },
        }
      }
    }
    return { ok: true, requested: new Set(sourceIds) }
  }

  function handleRetryImport(sourceIds: readonly string[] | undefined) {
    const validated = validateRetryRequest(sourceIds)
    if (!validated.ok) {
      emitRejection(validated.error)
      return
    }
    if (!batchEntries) return
    clearPendingTimers()

    const targetIndices: number[] = []
    for (let i = 0; i < batchEntries.length; i += 1) {
      const entry = batchEntries[i]
      if (validated.requested && !validated.requested.has(entry.sourceId)) {
        continue
      }
      if (!hasMockRetryableItem(entry)) continue
      entry.status = 'queued'
      entry.error = undefined
      entry.items = entry.items.map((item) =>
        item.status === 'succeeded' ||
        item.status === 'empty' ||
        (item.importedCount ?? 0) > 0
          ? item
          : { item: item.item, status: 'pending' },
      )
      targetIndices.push(i)
    }

    if (targetIndices.length === 0) {
      emitRejection({
        code: 'nothing_to_retry',
        message: 'There are no failed or cancelled items left to retry.',
      })
      return
    }
    runBatchQueue(targetIndices, true)
  }

  function handleLegacyStartImport(request: BrowserOSStartImportRequest) {
    if (isImporting) {
      emitRejection({
        code: 'import_in_progress',
        message: 'An import is already running.',
      })
      return
    }
    if (batchKeptRecord) {
      emitRejection({
        code: 'batch_already_applied',
        message: 'A batch has already been applied in this session.',
      })
      return
    }

    clearPendingTimers()
    batchEntries = null
    const source = sources.find((s) => s.id === request.sourceId)
    const items = request.items?.length
      ? [...request.items]
      : [...(source?.recommendedItems ?? [])]
    const displayName = source?.displayName ?? request.sourceId
    isImporting = true
    activeLegacyRun = {
      sourceId: request.sourceId,
      displayName,
      items,
      completedItems: [],
    }

    // Binding r4 §5: START_IMPORT keeps v1 reporting (no `destination`, no `items`).
    const makeLegacyState = (
      status: 'importing' | 'succeeded',
      completedItems: readonly BrowserOSImportItem[],
      currentItem?: BrowserOSImportItem,
    ): BrowserOSOnboardingState => ({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status,
      ...baseFields(),
      sources: [...sources],
      progress: {
        ...(currentItem ? { currentItem } : {}),
        currentSourceId: request.sourceId,
        currentSourceName: displayName,
        completedItems: [...completedItems],
        totalItems: items.length,
        completedSources: status === 'succeeded' ? 1 : 0,
        totalSources: 1,
      },
      results: [
        {
          sourceId: request.sourceId,
          displayName,
          status,
        },
      ],
    })

    emit(makeLegacyState('importing', [], items[0]))
    schedule(() => {
      if (!isImporting || !activeLegacyRun) return
      const firstDone = items.slice(0, 1)
      activeLegacyRun.completedItems = firstDone
      if (firstDone.length > 0) canStartBatch = false
      emit(makeLegacyState('importing', firstDone, items[1]))
      schedule(() => {
        if (!isImporting || !activeLegacyRun) return
        activeLegacyRun.completedItems = [...items]
        if (items.length > 0) canStartBatch = false
        isImporting = false
        activeLegacyRun = null
        emit(makeLegacyState('succeeded', items))
      }, MOCK_STEP_DELAY_MS)
    }, MOCK_STEP_DELAY_MS)
  }

  function handleSetupCommand() {
    if (isImporting) {
      emitRejection({
        code: 'import_in_progress',
        message: 'Wait for the current import to finish or cancel it first.',
      })
      return
    }
    canStartBatch = false
    setupState = 'preparing'
    const base = lastSnapshot ?? {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready' as const,
      ...baseFields(),
      sources: [...sources],
    }
    emit({ ...base, ...baseFields(), setupState: 'preparing' })
    if (options.mockSetupResult && options.mockSetupResult !== 'preparing') {
      setupState = options.mockSetupResult
      emit({ ...base, ...baseFields(), setupState })
    }
  }

  function handlePageOrRefresh(isRefresh: boolean) {
    if (isRefresh && isImporting) {
      emitRejection({
        code: 'import_in_progress',
        message: 'An import is already running.',
      })
      return
    }
    if (
      !isRefresh &&
      lastSnapshot &&
      lastSnapshot.status !== 'idle' &&
      lastSnapshot.status !== 'detecting' &&
      lastSnapshot.status !== 'ready'
    ) {
      emit(lastSnapshot)
      return
    }
    clearPendingTimers()
    const preservedResults =
      batchKeptRecord && batchEntries ? { results: snapshotResults() } : {}
    emit({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'detecting',
      ...baseFields(),
      sources: [...sources],
      ...preservedResults,
    })
    schedule(
      () =>
        emit({
          apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
          status: 'ready',
          ...baseFields(),
          sources: [...sources],
          ...preservedResults,
        }),
      MOCK_READY_DELAY_MS,
    )
  }

  return {
    kind: 'mock',
    send(command: OnboardingWireCommand) {
      switch (command.kind) {
        case 'PAGE_READY':
          handlePageOrRefresh(false)
          return
        case 'REFRESH_SOURCES':
          handlePageOrRefresh(true)
          return
        case 'START_IMPORT':
          handleLegacyStartImport(command.request)
          return
        case 'START_BATCH_IMPORT':
          handleStartBatchImport(command.request)
          return
        case 'CANCEL_IMPORT':
          handleCancelImport()
          return
        case 'RETRY_IMPORT':
          handleRetryImport(command.request.sourceIds)
          return
        case 'COMPLETE':
        case 'RETRY_SETUP':
          handleSetupCommand()
          return
        default: {
          const exhaustive: never = command
          throw new Error(`Unhandled wire command: ${String(exhaustive)}`)
        }
      }
    },
    subscribe(onSnapshot) {
      const wasEmpty = subscribers.size === 0
      hasHadSubscriber = true
      subscribers.add(onSnapshot)
      if (wasEmpty) {
        resumePendingTimers()
      }
      return () => {
        if (!subscribers.delete(onSnapshot)) return
        if (subscribers.size === 0) {
          pausePendingTimers()
        }
      }
    },
  }
}
