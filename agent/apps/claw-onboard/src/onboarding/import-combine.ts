/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Pure contract rules for combining multiple Chrome profiles into the single
 * current first-run profile. Both onboarding apps mirror this module identically
 * so capability detection, ordering, item masking, managed checks, run parsing,
 * retry eligibility, and refusal messages stay in lockstep.
 */

import type {
  BrowserOSBatchImportEntry,
  BrowserOSImportItem,
  BrowserOSImportItemResult,
  BrowserOSImportSource,
  BrowserOSImportSourceResultStatus,
  BrowserOSOnboardingCapability,
  BrowserOSOnboardingState,
  BrowserOSStartBatchImportRequest,
} from './browseros-onboarding-api'

/** The only data a combine may carry, whatever a browser build advertises. */
export const COMBINE_ITEMS = ['bookmarks', 'history'] as const
export type CombineItem = (typeof COMBINE_ITEMS)[number]

export interface CombineLimits {
  maxEntries: number
  items: CombineItem[]
}

export type CombineSupport =
  | { kind: 'unsupported' }
  | { kind: 'ready' | 'busy' | 'closed'; limits: CombineLimits }

export interface CombinableSource {
  source: BrowserOSImportSource
  label: string
  items: CombineItem[]
  managed: boolean
}

export interface CombineSelection {
  sourceIds: readonly string[]
  items: readonly CombineItem[] | null
}

export type CombinePlan =
  | {
      ok: true
      sources: CombinableSource[]
      request: BrowserOSStartBatchImportRequest
    }
  | {
      ok: false
      sources: CombinableSource[]
      reason:
        | 'unsupported'
        | 'busy'
        | 'closed'
        | 'too-few'
        | 'too-many'
        | 'nothing-selected'
    }
  | {
      ok: false
      sources: CombinableSource[]
      reason: 'profile-has-nothing'
      without: CombinableSource[]
    }
  | {
      ok: false
      sources: CombinableSource[]
      reason: 'managed-unconfirmed'
      managed: CombinableSource[]
    }

export interface CombineItemLine {
  item: BrowserOSImportItem
  kind:
    | 'waiting'
    | 'copying'
    | 'copied'
    | 'empty'
    | 'unreadable'
    | 'kept-part'
    | 'not-copied'
  retryable: boolean
}

export const COMBINE_ITEM_LINE_TEXT: Record<CombineItemLine['kind'], string> = {
  waiting: 'Waiting',
  copying: 'Copying…',
  copied: 'Copied',
  empty: 'Nothing to copy',
  unreadable: "Couldn't be read",
  'kept-part': 'Stopped part-way. What was copied stays.',
  'not-copied': 'Not copied',
}

export interface CombineRow {
  sourceId: string
  label: string
  status: BrowserOSImportSourceResultStatus
  lines: CombineItemLine[]
  failedToStart: boolean
}

export interface CombineRun {
  phase: 'running' | 'done'
  outcome: 'succeeded' | 'partial' | 'failed' | 'cancelled' | null
  rows: CombineRow[]
  current: { sourceId: string; label: string; index: number } | null
  keptAnything: boolean
  canRetry: boolean
  canChooseAgain: boolean
}

/** Where the mode is kept across a reload: the tab's sessionStorage, or a stand-in in tests. */
export interface CombineMemory {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export interface CombineRejection {
  code: string
  kind:
    | 'again'
    | 'busy'
    | 'closed'
    | 'unsupported'
    | 'selection'
    | 'nothing-left'
  text: string
}

const REQUIRED_CAPABILITIES: readonly BrowserOSOnboardingCapability[] = [
  'combineImport',
  'retryImport',
  'itemOutcomes',
  'cancelImport',
]

const CHROME_BROWSER_RE = /^(Google )?Chrome$/i
const COMBINE_MEMORY_KEY = 'browseros-onboarding:combine:v1'

const OUTCOME_ERROR_CODES = new Set([
  'import_failed',
  'import_cancelled',
  'setup_failed',
])

const REJECTION_TABLE: Record<
  string,
  { kind: CombineRejection['kind']; text: string }
> = {
  user_interaction_required: {
    kind: 'again',
    text: 'Click the button again to start.',
  },
  import_in_progress: {
    kind: 'busy',
    text: 'An import is already running.',
  },
  batch_already_applied: {
    kind: 'closed',
    text: "An import already ran in this setup, so a new one can't start. Continue to finish.",
  },
  invalid_request: {
    kind: 'unsupported',
    text: "This version of the browser can't combine profiles. Switch to One profile to import.",
  },
  profile_creation_not_allowed: {
    kind: 'unsupported',
    text: "This version of the browser can't combine profiles. Switch to One profile to import.",
  },
  too_many_sources: {
    kind: 'selection',
    text: "That's more profiles than can be combined at once. Untick some.",
  },
  no_supported_items: {
    kind: 'selection',
    text: 'One of the ticked profiles has nothing that can be copied. Untick it.',
  },
  managed_source_unconfirmed: {
    kind: 'selection',
    text: 'Confirm the managed profile to continue.',
  },
  invalid_source: {
    kind: 'selection',
    text: 'The profile list is out of date. Refresh it and try again.',
  },
  nothing_to_retry: {
    kind: 'nothing-left',
    text: 'There is nothing left to try again.',
  },
}

const FALLBACK_REJECTION: { kind: CombineRejection['kind']; text: string } = {
  kind: 'again',
  text: "The import didn't start. Try again.",
}

function isCombineItem(value: unknown): value is CombineItem {
  return (
    typeof value === 'string' &&
    (COMBINE_ITEMS as readonly string[]).includes(value)
  )
}

function combineLabelFor(source: BrowserOSImportSource): string {
  return source.profileLabel || source.profileName || source.displayName
}

function combineItemsFrom(
  items: readonly BrowserOSImportItem[] | undefined,
): CombineItem[] {
  if (!Array.isArray(items)) return []
  const allowed = new Set<string>(items)
  return COMBINE_ITEMS.filter((item) => allowed.has(item))
}

/** Determines whether the browser supports combining profiles and whether a combine can start now. */
export function combineSupportFor(
  state: BrowserOSOnboardingState,
): CombineSupport {
  const capabilities = state.capabilities
  if (!Array.isArray(capabilities)) return { kind: 'unsupported' }
  for (const required of REQUIRED_CAPABILITIES) {
    if (!capabilities.includes(required)) return { kind: 'unsupported' }
  }
  if (typeof state.canStartBatch !== 'boolean') return { kind: 'unsupported' }
  const maxEntries = state.batchLimits?.maxEntries
  if (typeof maxEntries !== 'number' || !Number.isInteger(maxEntries)) {
    return { kind: 'unsupported' }
  }
  if (maxEntries < 2) return { kind: 'unsupported' }
  const items = combineItemsFrom(state.batchLimits?.items)
  if (items.length === 0) return { kind: 'unsupported' }

  const limits: CombineLimits = { maxEntries, items }
  if (state.status === 'importing') return { kind: 'busy', limits }
  return { kind: state.canStartBatch ? 'ready' : 'closed', limits }
}

/** Chrome profiles that can take part, in the browser's order, which is the copy order. */
export function combinableSources(
  state: BrowserOSOnboardingState,
  limits: CombineLimits,
): CombinableSource[] {
  const allowedItems = combineItemsFrom(limits.items)
  if (allowedItems.length === 0) return []
  const seenIds = new Set<string>()
  const result: CombinableSource[] = []

  for (const source of state.sources) {
    if (seenIds.has(source.id)) continue
    seenIds.add(source.id)
    if (!CHROME_BROWSER_RE.test(source.browserName)) continue
    const supported = new Set<string>(source.supportedItems)
    const items = allowedItems.filter((item) => supported.has(item))
    if (items.length === 0) continue
    result.push({
      source,
      label: combineLabelFor(source),
      items,
      managed: Boolean(source.isManaged),
    })
  }
  return result
}

/** The request for this click, or the one reason it cannot be sent. */
export function planCombine(
  state: BrowserOSOnboardingState,
  selection: CombineSelection,
  options: { managedConfirmed: boolean },
): CombinePlan {
  const support = combineSupportFor(state)
  if (support.kind === 'unsupported') {
    return { ok: false, sources: [], reason: 'unsupported' }
  }

  const ticked = new Set(selection.sourceIds)
  const sources = combinableSources(state, support.limits).filter((entry) =>
    ticked.has(entry.source.id),
  )

  if (support.kind === 'busy' || support.kind === 'closed') {
    return { ok: false, sources, reason: support.kind }
  }
  if (sources.length < 2) {
    return { ok: false, sources, reason: 'too-few' }
  }
  if (sources.length > support.limits.maxEntries) {
    return { ok: false, sources, reason: 'too-many' }
  }

  const chosenSet = new Set<string>(
    selection.items === null ? support.limits.items : selection.items,
  )
  const chosen = support.limits.items.filter((item) => chosenSet.has(item))
  if (chosen.length === 0) {
    return { ok: false, sources, reason: 'nothing-selected' }
  }

  const without = sources.filter(
    (entry) => !chosen.some((item) => entry.items.includes(item)),
  )
  if (without.length > 0) {
    return { ok: false, sources, reason: 'profile-has-nothing', without }
  }

  const managed = sources.filter((entry) => entry.managed)
  if (managed.length > 0 && !options.managedConfirmed) {
    return { ok: false, sources, reason: 'managed-unconfirmed', managed }
  }

  const entries: BrowserOSBatchImportEntry[] = sources.map((entry) => ({
    sourceId: entry.source.id,
    items: chosen.filter((item) => entry.items.includes(item)),
    destination: { kind: 'current' },
    ...(entry.managed ? { managedConfirmed: true } : {}),
  }))

  return { ok: true, sources, request: { entries } }
}

function itemLineKindFor(
  itemResult: BrowserOSImportItemResult,
  phase: CombineRun['phase'],
): CombineItemLine['kind'] {
  const keptRecords = (itemResult.importedCount ?? 0) > 0
  switch (itemResult.status) {
    case 'pending':
      return phase === 'running' ? 'waiting' : 'not-copied'
    case 'importing':
      return 'copying'
    case 'succeeded':
      return 'copied'
    case 'empty':
      return 'empty'
    case 'failed':
      if (keptRecords) return 'kept-part'
      if (itemResult.reason === 'source_unreadable') return 'unreadable'
      return 'not-copied'
    case 'cancelled':
      return keptRecords ? 'kept-part' : 'not-copied'
    default:
      return 'not-copied'
  }
}

function isItemRetryable(
  itemResult: BrowserOSImportItemResult,
  phase: CombineRun['phase'],
  allowedRetryItems: ReadonlySet<CombineItem>,
): boolean {
  if (phase !== 'done') return false
  if (
    itemResult.status !== 'pending' &&
    itemResult.status !== 'failed' &&
    itemResult.status !== 'cancelled'
  ) {
    return false
  }
  if ((itemResult.importedCount ?? 0) > 0) return false
  return (
    isCombineItem(itemResult.item) && allowedRetryItems.has(itemResult.item)
  )
}

function outcomeFor(
  state: BrowserOSOnboardingState,
  phase: CombineRun['phase'],
  rows: readonly CombineRow[],
): CombineRun['outcome'] {
  if (phase === 'running') return null
  if (
    state.status === 'succeeded' ||
    state.status === 'partial' ||
    state.status === 'failed' ||
    state.status === 'cancelled'
  ) {
    return state.status
  }
  if (rows.every((row) => row.status === 'succeeded')) return 'succeeded'
  if (rows.some((row) => row.lines.some((line) => line.kind === 'copied'))) {
    return 'partial'
  }
  if (rows.every((row) => row.status === 'cancelled')) return 'cancelled'
  return 'failed'
}

function currentRowFor(
  state: BrowserOSOnboardingState,
  phase: CombineRun['phase'],
  rows: readonly CombineRow[],
): CombineRun['current'] {
  if (phase !== 'running') return null
  const currentSourceId = state.progress?.currentSourceId
  if (currentSourceId) {
    const index = rows.findIndex((row) => row.sourceId === currentSourceId)
    if (index >= 0) {
      const row = rows[index]
      return { sourceId: row.sourceId, label: row.label, index }
    }
  }
  const importingIndex = rows.findIndex((row) => row.status === 'importing')
  if (importingIndex >= 0) {
    const row = rows[importingIndex]
    return { sourceId: row.sourceId, label: row.label, index: importingIndex }
  }
  return null
}

/** The combine a snapshot carries, or null when it carries none. */
export function readCombineRun(
  state: BrowserOSOnboardingState,
): CombineRun | null {
  if (!state.results || state.results.length === 0) return null
  if (!state.results.every((result) => result.destination !== undefined)) {
    return null
  }

  const phase: CombineRun['phase'] =
    state.status === 'importing' ? 'running' : 'done'

  const labelsById = new Map<string, string>()
  for (const source of state.sources) {
    if (!labelsById.has(source.id)) {
      labelsById.set(source.id, combineLabelFor(source))
    }
  }

  const allowedRetryItems = new Set<CombineItem>(
    combineItemsFrom(state.batchLimits?.items),
  )

  const rows: CombineRow[] = state.results.map((result) => ({
    sourceId: result.sourceId,
    label: labelsById.get(result.sourceId) || result.displayName,
    status: result.status,
    lines: (result.items ?? []).map((itemResult) => ({
      item: itemResult.item,
      kind: itemLineKindFor(itemResult, phase),
      retryable: isItemRetryable(itemResult, phase, allowedRetryItems),
    })),
    failedToStart: result.error !== undefined,
  }))

  const keptAnything = state.results.some((result) =>
    Boolean(result.destination?.retained),
  )
  const hasRetryableLine = rows.some((row) =>
    row.lines.some((line) => line.retryable),
  )
  const canRetry =
    phase === 'done' &&
    hasRetryableLine &&
    Boolean(state.capabilities?.includes('retryImport')) &&
    state.error?.code !== 'nothing_to_retry'
  const canChooseAgain = phase === 'done' && !keptAnything

  return {
    phase,
    outcome: outcomeFor(state, phase, rows),
    rows,
    current: currentRowFor(state, phase, rows),
    keptAnything,
    canRetry,
    canChooseAgain,
  }
}

/** The ticks a page takes over from a run it did not start itself (a reload). */
export function selectionForRun(run: CombineRun): CombineSelection {
  const carried = new Set<string>()
  for (const row of run.rows) {
    for (const line of row.lines) {
      carried.add(line.item)
    }
  }
  return {
    sourceIds: run.rows.map((row) => row.sourceId),
    items: COMBINE_ITEMS.filter((item) => carried.has(item)),
  }
}

/** Remembers the combine selection, or forgets it when the user leaves combine mode (null). */
export function rememberCombine(
  memory: CombineMemory | null,
  selection: CombineSelection | null,
): void {
  if (!memory) return
  try {
    if (selection === null) {
      memory.removeItem(COMBINE_MEMORY_KEY)
      return
    }
    memory.setItem(
      COMBINE_MEMORY_KEY,
      JSON.stringify({
        sourceIds: [...selection.sourceIds],
        items: selection.items === null ? null : [...selection.items],
      }),
    )
  } catch {
    // Storage unavailable or blocked; ignore.
  }
}

/** The remembered selection, or null: nothing stored, malformed, or storage unavailable. */
export function recallCombine(
  memory: CombineMemory | null,
): CombineSelection | null {
  if (!memory) return null
  try {
    const raw = memory.getItem(COMBINE_MEMORY_KEY)
    if (typeof raw !== 'string') return null
    const parsed: unknown = JSON.parse(raw)
    if (
      typeof parsed !== 'object' ||
      parsed === null ||
      Array.isArray(parsed)
    ) {
      return null
    }
    const candidate = parsed as Record<string, unknown>
    if (
      !Array.isArray(candidate.sourceIds) ||
      !candidate.sourceIds.every((id) => typeof id === 'string')
    ) {
      return null
    }
    if (candidate.items !== null) {
      if (
        !Array.isArray(candidate.items) ||
        !candidate.items.every((item) => isCombineItem(item))
      ) {
        return null
      }
    }
    return {
      sourceIds: [...candidate.sourceIds],
      items: candidate.items === null ? null : [...candidate.items],
    }
  } catch {
    return null
  }
}

/** A refused start, retry or refresh, in plain words. Null when the snapshot holds none. */
export function readCombineRejection(
  state: BrowserOSOnboardingState,
): CombineRejection | null {
  if (!state.error) return null
  const { code } = state.error
  if (OUTCOME_ERROR_CODES.has(code)) return null
  const entry = REJECTION_TABLE[code] ?? FALLBACK_REJECTION
  return { code, kind: entry.kind, text: entry.text }
}
