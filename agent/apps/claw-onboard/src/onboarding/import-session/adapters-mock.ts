/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Synthetic mock transport implementing the startup onboarding wire contract
 * (`startup-contract-r3.md` Section 8.1 A-D fixture). Runs purely over the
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
  type BrowserOSImportResultDestination,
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
 * Section 8.1 synthetic fixture (A-D) aligned with BOSP-5 rev 2 S1:
 * non-sensitive history/bookmarks only — zero personal data, keys, autofill,
 * cookies, or passwords.
 * - A: Default / Personal
 * - B: Profile 1 / Work (managed)
 * - C: Profile 2 / Work (duplicate name with B)
 * - D: Profile 3 / Side (corrupt history in partial-failure scenarios)
 */
export const SYNTHETIC_ONBOARDING_SOURCES: readonly BrowserOSImportSource[] = [
  {
    id: 'synthetic-chrome-default',
    displayName: 'Google Chrome - Personal',
    browserName: 'Google Chrome',
    profileName: '',
    profileLabel: 'Personal',
    accountName: '',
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
    accountName: '',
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
    accountName: '',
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
  /** Source IDs whose every requested item finishes as `empty` (`completedItems: []`, `succeeded`). */
  readonly allEmptySourceIds?: readonly string[]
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

const MOCK_BATCH_ALLOWED_ITEMS: readonly BrowserOSImportItem[] = [
  'history',
  'bookmarks',
]

interface MutableBatchEntry {
  readonly sourceId: string
  readonly displayName: string
  readonly destination: BrowserOSImportResultDestination
  status: BrowserOSImportSourceResultStatus
  items: BrowserOSImportItemResult[]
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
  const failedOnce = new Set<string>()

  const subscribers = new Set<(state: BrowserOSOnboardingState) => void>()
  const activeTimers = new Set<() => void>()

  let canStartBatch = true
  let batchEntries: MutableBatchEntry[] | null = null
  let lastSnapshot: BrowserOSOnboardingState | null = null
  let isImporting = false
  let setupState: BrowserOSSetupState | undefined

  function clearPendingTimers() {
    for (const cancel of [...activeTimers]) {
      cancel()
    }
    activeTimers.clear()
  }

  function schedule(fn: () => void, delayMs: number) {
    if (isSync) {
      fn()
      return
    }
    let cancelRef: (() => void) | null = null
    const wrapped = () => {
      if (cancelRef) activeTimers.delete(cancelRef)
      fn()
    }
    cancelRef = clock.setTimeout(wrapped, delayMs)
    activeTimers.add(cancelRef)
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

  function emit(state: BrowserOSOnboardingState) {
    lastSnapshot = state
    for (const subscriber of [...subscribers]) {
      subscriber(state)
    }
  }

  function emitReady(error?: {
    readonly code: string
    readonly message: string
  }) {
    emit({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready',
      ...baseFields(),
      sources: [...sources],
      ...(error ? { error } : {}),
    })
  }

  function snapshotResults(): BrowserOSImportSourceResult[] {
    if (!batchEntries) return []
    return batchEntries.map((entry) => ({
      sourceId: entry.sourceId,
      displayName: entry.displayName,
      status: entry.status,
      destination: { ...entry.destination },
      items: entry.items.map((item) => ({ ...item })),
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
      return { item, status: 'failed', reason: 'source_unreadable' }
    }
    if (platform === 'windows' && item === 'cookies') {
      return { item, status: 'skipped', reason: 'unsupported' }
    }
    return { item, status: 'succeeded', importedCount: 5 }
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
      ...(status === 'failed'
        ? {
            error: {
              code: 'import_failed',
              message: 'Could not complete the requested import.',
            },
          }
        : {}),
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
      const pendingIndices = entry.items
        .map((item, idx) => (item.status === 'pending' ? idx : -1))
        .filter((idx) => idx >= 0)

      // No destination is created when an entry has no runnable batch items.
      if (pendingIndices.length === 0) {
        entry.status = computeEntryStatus(entry.items, false)
        emitBatchSnapshot(entryIndex, undefined)
        runEntryAt(queuePos + 1)
        return
      }

      entry.status = 'importing'
      if (entry.destination.kind === 'new') {
        canStartBatch = false
      }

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
        if (outcome.status === 'succeeded') {
          canStartBatch = false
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
    if (entries.length === 0) {
      return {
        code: 'invalid_request',
        message: 'Select at least one profile to copy.',
      }
    }
    if (entries.length > maxEntries) {
      return {
        code: 'too_many_sources',
        message: `You can copy at most ${maxEntries} profiles at once.`,
      }
    }
    const seen = new Set<string>()
    let currentCount = 0
    for (const entry of entries) {
      if (seen.has(entry.sourceId) || entry.items.length === 0) {
        return {
          code: 'invalid_request',
          message: 'Each selected profile must include at least one item.',
        }
      }
      seen.add(entry.sourceId)
      if (entry.destination.kind === 'current') currentCount += 1
      const source = sources.find((s) => s.id === entry.sourceId)
      if (!source) {
        return {
          code: 'invalid_source',
          message: 'One of the selected profiles is no longer available.',
        }
      }
      if (source.isManaged && entry.managedConfirmed !== true) {
        return {
          code: 'managed_source_unconfirmed',
          message: 'Confirm managed profiles before starting the import.',
        }
      }
      const supportedSet = new Set(source.supportedItems)
      if (!entry.items.some((item) => supportedSet.has(item))) {
        return {
          code: 'no_supported_items',
          message: 'None of the selected items are supported by this profile.',
        }
      }
    }
    if (currentCount > 1) {
      return {
        code: 'invalid_request',
        message: 'Only one profile can target the current profile.',
      }
    }
    return null
  }

  function handleStartBatchImport(request: BrowserOSStartBatchImportRequest) {
    const validationError = validateBatchEntries(request.entries)
    if (validationError) {
      emitReady(validationError)
      return
    }

    clearPendingTimers()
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
      const destination: BrowserOSImportResultDestination =
        entry.destination.kind === 'current'
          ? { kind: 'current', profileName: resolvedCurrentName }
          : {
              kind: 'new',
              profileName: makeUniqueProfileName(
                entry.destination.profileName?.trim() || label,
                usedNames,
              ),
            }

      const supported = new Set(source?.supportedItems ?? [])
      const effectiveItems = entry.items.filter((item) => supported.has(item))
      return {
        sourceId: entry.sourceId,
        displayName,
        destination,
        status: 'queued',
        items: effectiveItems.map((item) =>
          MOCK_BATCH_ALLOWED_ITEMS.includes(item)
            ? { item, status: 'pending' as const }
            : {
                item,
                status: 'skipped' as const,
                reason: 'unsupported' as const,
              },
        ),
      }
    })

    runBatchQueue(
      batchEntries.map((_, idx) => idx),
      false,
    )
  }

  function handleCancelImport() {
    clearPendingTimers()
    if (!isImporting || !batchEntries) return
    isImporting = false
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

  function handleRetryImport(sourceIds: readonly string[] | undefined) {
    if (!batchEntries || isImporting) return
    clearPendingTimers()

    const requested = sourceIds ? new Set(sourceIds) : null
    const targetIndices: number[] = []
    for (let i = 0; i < batchEntries.length; i += 1) {
      const entry = batchEntries[i]
      const incomplete =
        entry.status === 'partial' ||
        entry.status === 'failed' ||
        entry.status === 'cancelled'
      if (!incomplete) continue
      if (requested && !requested.has(entry.sourceId)) continue
      entry.status = 'queued'
      entry.items = entry.items.map((item) =>
        item.status === 'succeeded' ||
        item.status === 'empty' ||
        item.reason === 'unsupported'
          ? item
          : { item: item.item, status: 'pending' },
      )
      targetIndices.push(i)
    }

    if (targetIndices.length === 0) return
    runBatchQueue(targetIndices, true)
  }

  function handleLegacyStartImport(request: BrowserOSStartImportRequest) {
    clearPendingTimers()
    const source = sources.find((s) => s.id === request.sourceId)
    const items = request.items?.length
      ? [...request.items]
      : [...(source?.recommendedItems ?? [])]
    const displayName = source?.displayName ?? request.sourceId
    const isAllEmpty = allEmptySet.has(request.sourceId)
    isImporting = true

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
        completedItems: isAllEmpty ? [] : [...completedItems],
        totalItems: items.length,
        completedSources: status === 'succeeded' ? 1 : 0,
        totalSources: 1,
      },
      results: [
        {
          sourceId: request.sourceId,
          displayName,
          status,
          ...(mode === 'new'
            ? {
                items: items.map((item) => {
                  if (status === 'succeeded') {
                    return isAllEmpty
                      ? { item, status: 'empty' as const, importedCount: 0 }
                      : { item, status: 'succeeded' as const, importedCount: 5 }
                  }
                  if (completedItems.includes(item)) {
                    return isAllEmpty
                      ? { item, status: 'empty' as const, importedCount: 0 }
                      : { item, status: 'succeeded' as const, importedCount: 5 }
                  }
                  if (item === currentItem) {
                    return { item, status: 'importing' as const }
                  }
                  return { item, status: 'pending' as const }
                }),
              }
            : {}),
        },
      ],
    })

    emit(makeLegacyState('importing', [], items[0]))
    schedule(() => {
      if (!isImporting) return
      emit(makeLegacyState('importing', items.slice(0, 1), items[1]))
      schedule(() => {
        if (!isImporting) return
        isImporting = false
        emit(makeLegacyState('succeeded', items))
      }, MOCK_STEP_DELAY_MS)
    }, MOCK_STEP_DELAY_MS)
  }

  function handleSetupCommand() {
    setupState = 'preparing'
    const base = lastSnapshot ?? {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready' as const,
      ...baseFields(),
      sources: [...sources],
    }
    emit({ ...base, setupState: 'preparing' })
    if (options.mockSetupResult && options.mockSetupResult !== 'preparing') {
      setupState = options.mockSetupResult
      emit({ ...base, setupState })
    }
  }

  function handlePageOrRefresh(isRefresh: boolean) {
    if (!isRefresh && lastSnapshot && (isImporting || batchEntries !== null)) {
      emit(lastSnapshot)
      return
    }
    clearPendingTimers()
    emit({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'detecting',
      ...baseFields(),
      sources: [...sources],
    })
    schedule(() => emitReady(), MOCK_READY_DELAY_MS)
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
      subscribers.add(onSnapshot)
      return () => {
        subscribers.delete(onSnapshot)
        if (subscribers.size === 0) {
          clearPendingTimers()
        }
      }
    },
  }
}
