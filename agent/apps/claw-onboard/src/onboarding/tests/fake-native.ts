/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportItemResult,
  type BrowserOSImportItemStatus,
  type BrowserOSImportProgress,
  type BrowserOSImportSource,
  type BrowserOSImportSourceResult,
  type BrowserOSImportSourceResultStatus,
  type BrowserOSImportStatus,
  type BrowserOSOnboardingCapability,
  type BrowserOSOnboardingChrome,
  type BrowserOSOnboardingError,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
  type BrowserOSSetupState,
} from '../browseros-onboarding-api'
import { COMBINE_ITEMS, type CombineItem } from '../import-combine'

export type FakeItemScript =
  | 'succeeded'
  | 'empty'
  | 'unreadable'
  | 'crash-after-records'
  | 'crash-before-records'

export interface FakeNativeOptions {
  sources: BrowserOSImportSource[]
  combine?: boolean
  maxEntries?: number
  allowedItems?: CombineItem[]
  script?: Record<string, Partial<Record<CombineItem, FakeItemScript>>>
  interaction?: () => boolean
}

export interface FakeNative {
  chrome: BrowserOSOnboardingChrome
  sent: Array<[message: string, args: unknown[] | undefined]>
  step(): void
  finish(): void
  repair(sourceId: string, item: CombineItem): void
  setAllowedItems(items: CombineItem[]): void
  itemRuns(sourceId: string, item: CombineItem): number
  loginItemsRequested: number
}

/** Synthetic seven-source fixture covering Chrome, managed, duplicate-name, unreadable, non-Chrome, and empty profiles. */
export const COMBINE_FIXTURE: Record<
  'A' | 'B' | 'C' | 'D' | 'E' | 'F' | 'G',
  BrowserOSImportSource
> = {
  A: {
    id: 'src-a-personal',
    displayName: 'Google Chrome - Personal',
    browserName: 'Google Chrome',
    profileName: '',
    profileLabel: 'Personal',
    accountName: 'personal@example.test',
    isManaged: false,
    supportedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'autofill',
    ],
    recommendedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
  },
  B: {
    id: 'src-b-work-managed',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    profileLabel: 'Work',
    accountName: 'work@corp.example.test',
    isManaged: true,
    supportedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
    recommendedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
  },
  C: {
    id: 'src-c-work-extra',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    accountName: 'work-extra@example.test',
    isManaged: false,
    supportedItems: ['bookmarks'],
    recommendedItems: ['bookmarks'],
  },
  D: {
    id: 'src-d-side',
    displayName: 'Google Chrome - Side',
    browserName: 'Google Chrome',
    profileName: 'Side',
    accountName: '',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  E: {
    id: 'src-e-edge',
    displayName: 'Microsoft Edge - Default',
    browserName: 'Microsoft Edge',
    profileName: 'Default',
    accountName: '',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  F: {
    id: 'src-f-chrome-beta',
    displayName: 'Chrome Beta - Beta',
    browserName: 'Chrome Beta',
    profileName: 'Beta',
    accountName: '',
    isManaged: false,
    supportedItems: ['history', 'bookmarks'],
    recommendedItems: ['history', 'bookmarks'],
  },
  G: {
    id: 'src-g-empty',
    displayName: 'Google Chrome - Empty',
    browserName: 'Google Chrome',
    profileName: 'Empty',
    accountName: '',
    isManaged: false,
    supportedItems: ['extensions'],
    recommendedItems: ['extensions'],
  },
}

export const COMBINE_FIXTURE_SOURCES: BrowserOSImportSource[] = [
  COMBINE_FIXTURE.A,
  COMBINE_FIXTURE.B,
  COMBINE_FIXTURE.C,
  COMBINE_FIXTURE.D,
  COMBINE_FIXTURE.E,
  COMBINE_FIXTURE.F,
  COMBINE_FIXTURE.G,
]

export const COMBINE_FIXTURE_SCRIPT: Record<
  string,
  Partial<Record<CombineItem, FakeItemScript>>
> = {
  [COMBINE_FIXTURE.D.id]: { history: 'unreadable' },
}

const CHROME_BROWSER_RE = /^(Google )?Chrome$/i
const CURRENT_PROFILE_NAME = 'Profile 1'

const KNOWN_IMPORT_ITEMS: ReadonlySet<string> = new Set<BrowserOSImportItem>([
  'history',
  'bookmarks',
  'cookies',
  'passwords',
  'searchEngines',
  'autofill',
  'extensions',
])

const COMBINE_ITEM_SET: ReadonlySet<string> = new Set<string>(COMBINE_ITEMS)

interface InternalBatchItem {
  item: CombineItem
  status: BrowserOSImportItemStatus
  reason?: string
  importedCount: number
  queuedForRun: boolean
}

interface InternalBatchEntry {
  sourceId: string
  displayName: string
  retained: boolean
  status: BrowserOSImportSourceResultStatus
  items: InternalBatchItem[]
  error?: BrowserOSOnboardingError
}

interface InternalBatchRun {
  status: 'importing' | 'succeeded' | 'partial' | 'failed' | 'cancelled'
  entries: InternalBatchEntry[]
  wasCancelled: boolean
  currentEntryIndex: number | null
  currentItemIndex: number | null
}

interface InternalSingleRun {
  sourceId: string
  displayName: string
  items: BrowserOSImportItem[]
  completedItems: BrowserOSImportItem[]
  currentIndex: number
  status: 'importing' | 'succeeded' | 'cancelled' | 'failed'
}

interface ParsedBatchEntry {
  sourceId: string
  items: BrowserOSImportItem[]
  destinationKind: 'current' | 'new'
  managedConfirmed: boolean
}

interface ResolvedBatchEntry {
  entry: ParsedBatchEntry
  source: BrowserOSImportSource
}

interface MaskedBatchEntry extends ResolvedBatchEntry {
  items: CombineItem[]
}

interface RunSnapshotFields {
  status: BrowserOSImportStatus
  progress?: BrowserOSImportProgress
  results?: BrowserOSImportSourceResult[]
  stateError?: BrowserOSOnboardingError
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function cloneSource(source: BrowserOSImportSource): BrowserOSImportSource {
  return {
    ...source,
    supportedItems: [...source.supportedItems],
    recommendedItems: [...source.recommendedItems],
  }
}

function normalizeAllowedItems(items: readonly CombineItem[]): CombineItem[] {
  const allowed = new Set<string>(items)
  return COMBINE_ITEMS.filter((item) => allowed.has(item))
}

function emitToWindow(state: BrowserOSOnboardingState): void {
  if (typeof window === 'undefined') return
  window.browserosOnboarding?.receiveState(state)
}

function computeEntryStatus(
  entry: InternalBatchEntry,
): BrowserOSImportSourceResultStatus {
  const { items } = entry
  if (
    items.every(
      (item) => item.status === 'succeeded' || item.status === 'empty',
    )
  ) {
    return 'succeeded'
  }
  if (items.some((item) => item.status === 'succeeded')) return 'partial'
  if (items.some((item) => item.status === 'failed')) return 'failed'
  if (items.some((item) => item.status === 'cancelled')) return 'cancelled'
  return 'failed'
}

function computeBatchStatus(
  batch: InternalBatchRun,
): Exclude<InternalBatchRun['status'], 'importing'> {
  if (batch.entries.every((entry) => entry.status === 'succeeded')) {
    return 'succeeded'
  }
  if (
    batch.entries.some(
      (entry) => entry.status === 'succeeded' || entry.status === 'partial',
    )
  ) {
    return 'partial'
  }
  return batch.wasCancelled ? 'cancelled' : 'failed'
}

function countNonCombineKnownEntries(args: unknown[] | undefined): number {
  const req = args?.[0]
  if (!isPlainObject(req) || !Array.isArray(req.entries)) return 0
  let count = 0
  for (const rawEntry of req.entries) {
    if (!isPlainObject(rawEntry) || !Array.isArray(rawEntry.items)) continue
    const hasNonCombineKnown = rawEntry.items.some(
      (item) =>
        typeof item === 'string' &&
        KNOWN_IMPORT_ITEMS.has(item) &&
        !COMBINE_ITEM_SET.has(item),
    )
    if (hasNonCombineKnown) count += 1
  }
  return count
}

function parseSingleBatchEntry(
  rawEntry: unknown,
  seenIds: Set<string>,
): ParsedBatchEntry | null {
  if (!isPlainObject(rawEntry)) return null
  const { sourceId, items, destination, managedConfirmed } = rawEntry
  if (typeof sourceId !== 'string' || sourceId.length === 0) return null
  if (seenIds.has(sourceId)) return null
  seenIds.add(sourceId)

  if (!Array.isArray(items) || items.length === 0) return null
  if (
    !items.every(
      (item) => typeof item === 'string' && KNOWN_IMPORT_ITEMS.has(item),
    )
  ) {
    return null
  }
  if (!isPlainObject(destination)) return null
  const kind = destination.kind
  if (kind !== 'current' && kind !== 'new') return null

  return {
    sourceId,
    items: items as BrowserOSImportItem[],
    destinationKind: kind,
    managedConfirmed: managedConfirmed === true,
  }
}

function parseBatchStructure(
  args: unknown[] | undefined,
  combineEnabled: boolean,
):
  | { ok: true; entries: ParsedBatchEntry[]; currentCount: number }
  | { ok: false; code: string } {
  const req = args?.[0]
  if (
    !isPlainObject(req) ||
    !Array.isArray(req.entries) ||
    req.entries.length === 0
  ) {
    return { ok: false, code: 'invalid_request' }
  }

  const seenIds = new Set<string>()
  const parsed: ParsedBatchEntry[] = []
  let currentCount = 0
  let newCount = 0

  for (const rawEntry of req.entries) {
    const entry = parseSingleBatchEntry(rawEntry, seenIds)
    if (!entry) return { ok: false, code: 'invalid_request' }
    if (entry.destinationKind === 'current') currentCount += 1
    else newCount += 1
    parsed.push(entry)
  }

  if (parsed.length === 1 && currentCount === 1) {
    return { ok: false, code: 'invalid_request' }
  }
  if (currentCount >= 2 && newCount >= 1) {
    return { ok: false, code: 'invalid_request' }
  }
  if (!combineEnabled && currentCount > 1) {
    return { ok: false, code: 'invalid_request' }
  }
  return { ok: true, entries: parsed, currentCount }
}

function maskEntryItems(
  entry: ParsedBatchEntry,
  source: BrowserOSImportSource,
  allowedItems: readonly CombineItem[],
): CombineItem[] {
  const supported = new Set<string>(source.supportedItems)
  const allowed = new Set<string>(allowedItems)
  const seenItem = new Set<string>()
  const masked: CombineItem[] = []
  for (const item of entry.items) {
    if (seenItem.has(item)) continue
    seenItem.add(item)
    if (
      COMBINE_ITEM_SET.has(item) &&
      supported.has(item) &&
      allowed.has(item)
    ) {
      masked.push(item as CombineItem)
    }
  }
  return masked
}

function validateResolvedBatch(
  resolved: readonly ResolvedBatchEntry[],
  currentCount: number,
  allowedItems: readonly CombineItem[],
): { ok: true; entries: MaskedBatchEntry[] } | { ok: false; code: string } {
  if (
    currentCount >= 2 &&
    resolved.some(({ source }) => !CHROME_BROWSER_RE.test(source.browserName))
  ) {
    return { ok: false, code: 'invalid_request' }
  }
  const maskedEntries: MaskedBatchEntry[] = []
  for (const { entry, source } of resolved) {
    const items = maskEntryItems(entry, source, allowedItems)
    if (items.length === 0) return { ok: false, code: 'no_supported_items' }
    maskedEntries.push({ entry, source, items })
  }
  if (
    maskedEntries.some(
      ({ entry, source }) => source.isManaged && !entry.managedConfirmed,
    )
  ) {
    return { ok: false, code: 'managed_source_unconfirmed' }
  }
  if (maskedEntries.some(({ entry }) => entry.destinationKind === 'new')) {
    return { ok: false, code: 'profile_creation_not_allowed' }
  }
  return { ok: true, entries: maskedEntries }
}

function parseRetryTargetIds(
  args: unknown[] | undefined,
  batch: InternalBatchRun,
): { ok: true; targetIds: Set<string> | null } | { ok: false; code: string } {
  const payload = args?.[0]
  if (payload === undefined) return { ok: true, targetIds: null }
  if (!isPlainObject(payload)) return { ok: false, code: 'invalid_request' }
  if (payload.sourceIds === undefined) return { ok: true, targetIds: null }
  if (
    !Array.isArray(payload.sourceIds) ||
    !payload.sourceIds.every((id) => typeof id === 'string')
  ) {
    return { ok: false, code: 'invalid_request' }
  }
  const batchIds = new Set(batch.entries.map((entry) => entry.sourceId))
  for (const id of payload.sourceIds) {
    if (!batchIds.has(id)) return { ok: false, code: 'invalid_source' }
  }
  return { ok: true, targetIds: new Set(payload.sourceIds) }
}

function isRetryEligibleItem(
  itemState: InternalBatchItem,
  allowed: ReadonlySet<string>,
): boolean {
  const retryableStatus =
    itemState.status === 'pending' ||
    itemState.status === 'failed' ||
    itemState.status === 'cancelled'
  return (
    retryableStatus &&
    itemState.importedCount === 0 &&
    allowed.has(itemState.item)
  )
}

function queueEligibleRetryItems(
  batch: InternalBatchRun,
  targetIds: ReadonlySet<string> | null,
  allowedItems: readonly CombineItem[],
): number {
  const allowed = new Set<string>(allowedItems)
  let eligibleCount = 0
  for (const entry of batch.entries) {
    if (targetIds && !targetIds.has(entry.sourceId)) continue
    let entryHasEligible = false
    for (const itemState of entry.items) {
      if (!isRetryEligibleItem(itemState, allowed)) continue
      entryHasEligible = true
      eligibleCount += 1
      itemState.queuedForRun = true
      itemState.status = 'pending'
      itemState.reason = undefined
    }
    if (entryHasEligible) entry.status = 'queued'
  }
  return eligibleCount
}

function batchProgressFor(batch: InternalBatchRun): BrowserOSImportProgress {
  const completedSources = batch.entries.filter(
    (entry) => entry.status !== 'queued' && entry.status !== 'importing',
  ).length
  const totalSources = batch.entries.length

  if (
    batch.status === 'importing' &&
    batch.currentEntryIndex !== null &&
    batch.currentItemIndex !== null
  ) {
    const entry = batch.entries[batch.currentEntryIndex]
    const currentItem = entry.items[batch.currentItemIndex]
    const completedItems = entry.items
      .filter(
        (item) => item.status !== 'pending' && item.status !== 'importing',
      )
      .map((item) => item.item)
    return {
      currentItem: currentItem.item,
      currentSourceId: entry.sourceId,
      currentSourceName: entry.displayName,
      completedItems,
      totalItems: entry.items.length,
      completedSources,
      totalSources,
    }
  }

  return {
    completedItems: [],
    totalItems: 0,
    completedSources,
    totalSources,
  }
}

function batchResultsFor(
  batch: InternalBatchRun,
): BrowserOSImportSourceResult[] {
  return batch.entries.map((entry) => ({
    sourceId: entry.sourceId,
    displayName: entry.displayName,
    status: entry.status,
    destination: {
      kind: 'current',
      profileName: CURRENT_PROFILE_NAME,
      retained: entry.retained,
    },
    items: entry.items.map<BrowserOSImportItemResult>((item) => ({
      item: item.item,
      status: item.status,
      ...(item.reason ? { reason: item.reason } : {}),
      importedCount: item.importedCount,
    })),
    ...(entry.error ? { error: { ...entry.error } } : {}),
  }))
}

function batchRunSnapshotFields(batch: InternalBatchRun): RunSnapshotFields {
  return {
    status: batch.status,
    progress: batchProgressFor(batch),
    results: batchResultsFor(batch),
    ...(batch.status === 'failed'
      ? { stateError: { code: 'import_failed', message: 'Import failed.' } }
      : {}),
  }
}

function singleRunSnapshotFields(single: InternalSingleRun): RunSnapshotFields {
  const progress: BrowserOSImportProgress =
    single.status === 'importing'
      ? {
          currentItem: single.items[single.currentIndex],
          currentSourceId: single.sourceId,
          currentSourceName: single.displayName,
          completedItems: [...single.completedItems],
          totalItems: single.items.length,
          completedSources: 0,
          totalSources: 1,
        }
      : {
          completedItems: [...single.completedItems],
          totalItems: single.items.length,
          completedSources: single.status === 'succeeded' ? 1 : 0,
          totalSources: 1,
        }

  const stateError: BrowserOSOnboardingError | undefined =
    single.status === 'cancelled'
      ? { code: 'import_cancelled', message: 'Import cancelled.' }
      : single.status === 'failed'
        ? { code: 'import_failed', message: 'Import failed.' }
        : undefined

  return {
    status: single.status,
    progress,
    results: [
      {
        sourceId: single.sourceId,
        displayName: single.displayName,
        status: single.status,
      },
    ],
    ...(stateError ? { stateError } : {}),
  }
}

/** Strict deterministic stand-in for Chromium's onboarding WebUI contract. */
export function createFakeNative(options: FakeNativeOptions): FakeNative {
  const sources = options.sources.map(cloneSource)
  const combineEnabled = options.combine !== false
  const maxEntries = options.maxEntries ?? 8
  let allowedItems = normalizeAllowedItems(
    options.allowedItems ?? COMBINE_ITEMS,
  )
  const scriptMap = new Map<
    string,
    Partial<Record<CombineItem, FakeItemScript>>
  >()
  if (options.script) {
    for (const [sourceId, items] of Object.entries(options.script)) {
      scriptMap.set(sourceId, { ...items })
    }
  }
  const interaction = options.interaction ?? (() => true)

  const sent: Array<[message: string, args: unknown[] | undefined]> = []
  const runCounts = new Map<string, number>()
  let loginItemsRequestedCount = 0

  let sessionEnded = false
  let setupState: BrowserOSSetupState | undefined
  let singleFinishedAnyItem = false
  let batchRun: InternalBatchRun | null = null
  let singleRun: InternalSingleRun | null = null

  function isRunning(): boolean {
    return batchRun?.status === 'importing' || singleRun?.status === 'importing'
  }

  function hasBatchKeptRecord(): boolean {
    return Boolean(batchRun?.entries.some((entry) => entry.retained))
  }

  function findSource(sourceId: string): BrowserOSImportSource | undefined {
    return sources.find((source) => source.id === sourceId)
  }

  function capabilitiesFields(): Pick<
    BrowserOSOnboardingState,
    'capabilities' | 'canStartBatch' | 'batchLimits'
  > {
    if (allowedItems.length === 0) {
      return { capabilities: ['cancelImport'] }
    }
    const capabilities: BrowserOSOnboardingCapability[] = combineEnabled
      ? ['cancelImport', 'combineImport', 'retryImport', 'itemOutcomes']
      : ['cancelImport', 'multiProfileImport', 'retryImport', 'itemOutcomes']
    return {
      capabilities,
      canStartBatch:
        !isRunning() &&
        !hasBatchKeptRecord() &&
        !singleFinishedAnyItem &&
        !sessionEnded,
      batchLimits: {
        maxEntries,
        items: [...allowedItems],
      },
    }
  }

  function activeRunFields(
    overrideStatus?: BrowserOSImportStatus,
  ): RunSnapshotFields {
    if (overrideStatus) return { status: overrideStatus }
    if (batchRun) return batchRunSnapshotFields(batchRun)
    if (singleRun) return singleRunSnapshotFields(singleRun)
    return { status: 'ready' }
  }

  function buildSnapshot(
    refusalError?: BrowserOSOnboardingError,
    override?: {
      status?: BrowserOSImportStatus
      sources?: BrowserOSImportSource[]
    },
  ): BrowserOSOnboardingState {
    const runFields = activeRunFields(override?.status)
    const effectiveError = refusalError ?? runFields.stateError
    return {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: runFields.status,
      sources: (override?.sources ?? sources).map(cloneSource),
      currentProfile: { name: CURRENT_PROFILE_NAME },
      ...capabilitiesFields(),
      ...(setupState ? { setupState } : {}),
      ...(runFields.progress ? { progress: runFields.progress } : {}),
      ...(runFields.results ? { results: runFields.results } : {}),
      ...(effectiveError ? { error: effectiveError } : {}),
    }
  }

  function reject(code: string): void {
    emitToWindow(buildSnapshot({ code, message: code }))
  }

  function startNextBatchItem(
    batch: InternalBatchRun,
    fromEntryIndex: number,
    fromItemIndex: number,
  ): boolean {
    for (let eIdx = fromEntryIndex; eIdx < batch.entries.length; eIdx += 1) {
      const entry = batch.entries[eIdx]
      const startItem = eIdx === fromEntryIndex ? fromItemIndex : 0
      let hadQueued = false
      for (let iIdx = startItem; iIdx < entry.items.length; iIdx += 1) {
        const itemState = entry.items[iIdx]
        if (!itemState.queuedForRun) continue
        hadQueued = true
        if (!allowedItems.includes(itemState.item)) {
          itemState.queuedForRun = false
          continue
        }
        entry.status = 'importing'
        itemState.status = 'importing'
        itemState.reason = undefined
        batch.currentEntryIndex = eIdx
        batch.currentItemIndex = iIdx
        return true
      }
      if (
        hadQueued ||
        entry.status === 'importing' ||
        entry.status === 'queued'
      ) {
        entry.status = computeEntryStatus(entry)
      }
    }
    batch.currentEntryIndex = null
    batch.currentItemIndex = null
    batch.status = computeBatchStatus(batch)
    return false
  }

  function applyScriptOutcome(
    entry: InternalBatchEntry,
    itemState: InternalBatchItem,
  ): void {
    const key = `${entry.sourceId}\0${itemState.item}`
    runCounts.set(key, (runCounts.get(key) ?? 0) + 1)
    const outcome: FakeItemScript =
      scriptMap.get(entry.sourceId)?.[itemState.item] ?? 'succeeded'

    switch (outcome) {
      case 'succeeded':
        itemState.status = 'succeeded'
        itemState.importedCount = 1
        itemState.reason = undefined
        entry.retained = true
        break
      case 'empty':
        itemState.status = 'empty'
        itemState.importedCount = 0
        itemState.reason = undefined
        break
      case 'unreadable':
        itemState.status = 'failed'
        itemState.importedCount = 0
        itemState.reason = 'source_unreadable'
        break
      case 'crash-after-records':
        itemState.status = 'failed'
        itemState.importedCount = 1
        itemState.reason = 'internal_error'
        entry.retained = true
        break
      case 'crash-before-records':
        itemState.status = 'failed'
        itemState.importedCount = 0
        itemState.reason = 'internal_error'
        break
    }
    itemState.queuedForRun = false
  }

  /**
   * Validates a batch start in Chromium's exact precedence order: interaction,
   * active run, already applied, structure/destinations, entry limit, listed
   * sources, Chrome-only combine, item masking, managed confirmation, then
   * profile-creation policy.
   */
  function validateStartBatch(
    args: unknown[] | undefined,
  ): { ok: true; entries: MaskedBatchEntry[] } | { ok: false; code: string } {
    if (!interaction()) return { ok: false, code: 'user_interaction_required' }
    if (isRunning()) return { ok: false, code: 'import_in_progress' }
    if (hasBatchKeptRecord() || singleFinishedAnyItem || sessionEnded) {
      return { ok: false, code: 'batch_already_applied' }
    }
    const parsed = parseBatchStructure(args, combineEnabled)
    if (!parsed.ok) return parsed
    if (parsed.entries.length > maxEntries) {
      return { ok: false, code: 'too_many_sources' }
    }
    const resolved: ResolvedBatchEntry[] = []
    for (const entry of parsed.entries) {
      const source = findSource(entry.sourceId)
      if (!source) return { ok: false, code: 'invalid_source' }
      resolved.push({ entry, source })
    }
    return validateResolvedBatch(resolved, parsed.currentCount, allowedItems)
  }

  function handleStartBatch(args: unknown[] | undefined): void {
    loginItemsRequestedCount += countNonCombineKnownEntries(args)
    const validated = validateStartBatch(args)
    if (!validated.ok) {
      reject(validated.code)
      return
    }

    singleRun = null
    const entries: InternalBatchEntry[] = validated.entries.map(
      ({ source, items }) => ({
        sourceId: source.id,
        displayName: source.displayName,
        retained: false,
        status: 'queued',
        items: items.map((item) => ({
          item,
          status: 'pending',
          importedCount: 0,
          queuedForRun: true,
        })),
      }),
    )

    batchRun = {
      status: 'importing',
      entries,
      wasCancelled: false,
      currentEntryIndex: null,
      currentItemIndex: null,
    }
    startNextBatchItem(batchRun, 0, 0)
    emitToWindow(buildSnapshot())
  }

  function handleRetryImport(args: unknown[] | undefined): void {
    if (!interaction()) {
      reject('user_interaction_required')
      return
    }
    if (isRunning()) {
      reject('import_in_progress')
      return
    }
    if (sessionEnded) {
      reject('batch_already_applied')
      return
    }
    if (!batchRun) {
      reject('nothing_to_retry')
      return
    }

    const targets = parseRetryTargetIds(args, batchRun)
    if (!targets.ok) {
      reject(targets.code)
      return
    }

    const eligibleCount = queueEligibleRetryItems(
      batchRun,
      targets.targetIds,
      allowedItems,
    )
    if (eligibleCount === 0) {
      reject('nothing_to_retry')
      return
    }

    batchRun.status = 'importing'
    batchRun.wasCancelled = false
    startNextBatchItem(batchRun, 0, 0)
    emitToWindow(buildSnapshot())
  }

  function handleCancelImport(): void {
    if (!isRunning()) return
    if (batchRun && batchRun.status === 'importing') {
      batchRun.wasCancelled = true
      for (const entry of batchRun.entries) {
        for (const itemState of entry.items) {
          if (itemState.status === 'importing' || itemState.queuedForRun) {
            itemState.status = 'cancelled'
            itemState.queuedForRun = false
          }
        }
        if (entry.status === 'importing' || entry.status === 'queued') {
          entry.status = computeEntryStatus(entry)
        }
      }
      batchRun.currentEntryIndex = null
      batchRun.currentItemIndex = null
      batchRun.status = computeBatchStatus(batchRun)
      emitToWindow(buildSnapshot())
      return
    }
    if (singleRun && singleRun.status === 'importing') {
      singleRun.status = 'cancelled'
      emitToWindow(buildSnapshot())
    }
  }

  function handleStartSingle(args: unknown[] | undefined): void {
    if (isRunning()) {
      reject('import_in_progress')
      return
    }
    if (!interaction()) {
      reject('user_interaction_required')
      return
    }
    if (sessionEnded || hasBatchKeptRecord()) {
      reject('batch_already_applied')
      return
    }
    const req = args?.[0]
    if (!isPlainObject(req) || typeof req.sourceId !== 'string') {
      reject('invalid_source')
      return
    }
    const source = findSource(req.sourceId)
    if (!source) {
      reject('invalid_source')
      return
    }
    const supported = new Set<string>(source.supportedItems)
    const items: BrowserOSImportItem[] = Array.isArray(req.items)
      ? req.items.filter(
          (item): item is BrowserOSImportItem =>
            typeof item === 'string' && supported.has(item),
        )
      : source.supportedItems.filter((item) => item !== 'extensions')
    if (items.length === 0) {
      reject('no_supported_items')
      return
    }

    batchRun = null
    singleRun = {
      sourceId: source.id,
      displayName: source.displayName,
      items,
      completedItems: [],
      currentIndex: 0,
      status: 'importing',
    }
    emitToWindow(buildSnapshot())
  }

  function handleRefreshSources(): void {
    if (isRunning()) {
      reject('import_in_progress')
      return
    }
    if (batchRun && hasBatchKeptRecord()) {
      emitToWindow(buildSnapshot())
      return
    }
    batchRun = null
    singleRun = null
    emitToWindow(buildSnapshot(undefined, { status: 'detecting', sources: [] }))
    emitToWindow(buildSnapshot())
  }

  function handleCompleteOrRetrySetup(): void {
    if (isRunning()) {
      reject('import_in_progress')
      return
    }
    sessionEnded = true
    setupState = 'preparing'
    emitToWindow(buildSnapshot())
  }

  function step(): void {
    if (
      batchRun &&
      batchRun.status === 'importing' &&
      batchRun.currentEntryIndex !== null &&
      batchRun.currentItemIndex !== null
    ) {
      const entryIdx = batchRun.currentEntryIndex
      const itemIdx = batchRun.currentItemIndex
      const entry = batchRun.entries[entryIdx]
      const itemState = entry.items[itemIdx]
      applyScriptOutcome(entry, itemState)
      startNextBatchItem(batchRun, entryIdx, itemIdx + 1)
      emitToWindow(buildSnapshot())
      return
    }
    if (singleRun && singleRun.status === 'importing') {
      const currentItem = singleRun.items[singleRun.currentIndex]
      if (currentItem) {
        singleRun.completedItems.push(currentItem)
        singleFinishedAnyItem = true
      }
      singleRun.currentIndex += 1
      if (singleRun.currentIndex >= singleRun.items.length) {
        singleRun.status = 'succeeded'
      }
      emitToWindow(buildSnapshot())
    }
  }

  const chrome: BrowserOSOnboardingChrome = {
    send(message, args) {
      sent.push([message, args])
      switch (message) {
        case BrowserOSOnboardingMessage.PAGE_READY:
          emitToWindow(buildSnapshot())
          break
        case BrowserOSOnboardingMessage.REFRESH_SOURCES:
          handleRefreshSources()
          break
        case BrowserOSOnboardingMessage.START_IMPORT:
          handleStartSingle(args)
          break
        case BrowserOSOnboardingMessage.START_BATCH_IMPORT:
          handleStartBatch(args)
          break
        case BrowserOSOnboardingMessage.CANCEL_IMPORT:
          handleCancelImport()
          break
        case BrowserOSOnboardingMessage.RETRY_IMPORT:
          handleRetryImport(args)
          break
        case BrowserOSOnboardingMessage.COMPLETE:
        case BrowserOSOnboardingMessage.RETRY_SETUP:
          handleCompleteOrRetrySetup()
          break
      }
    },
  }

  return {
    chrome,
    sent,
    step,
    finish() {
      let guard = 0
      while (isRunning() && guard < 1000) {
        step()
        guard += 1
      }
    },
    repair(sourceId, item) {
      const current = scriptMap.get(sourceId) ?? {}
      current[item] = 'succeeded'
      scriptMap.set(sourceId, current)
    },
    setAllowedItems(items) {
      allowedItems = normalizeAllowedItems(items)
    },
    itemRuns(sourceId, item) {
      return runCounts.get(`${sourceId}\0${item}`) ?? 0
    },
    get loginItemsRequested() {
      return loginItemsRequestedCount
    },
  }
}
