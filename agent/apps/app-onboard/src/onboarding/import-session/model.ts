/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Pure immutable state machine for startup multi-profile import. Owns source
 * filtering, selection reconciliation across refreshes, managed-profile
 * consent, destination policies, Keychain prompt calculation, optimistic
 * snapshots, and truthful per-item outcome projection. Contains zero globals,
 * timers, React, DOM, or Zod dependencies.
 */

import type { OnboardingSessionPolicy } from './policy'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSBatchImportEntry,
  type BrowserOSImportDestination,
  type BrowserOSImportItem,
  type BrowserOSImportItemReason,
  type BrowserOSImportItemResult,
  type BrowserOSImportProgress,
  type BrowserOSImportResultDestination,
  type BrowserOSImportSource,
  type BrowserOSImportSourceResult,
  type BrowserOSImportSourceResultStatus,
  type BrowserOSImportStatus,
  type BrowserOSOnboardingError,
  type BrowserOSOnboardingState,
  type BrowserOSSetupState,
  type HostPlatform,
  type OnboardingWireCommand,
} from './wire'

/** Opt-in categories stay unchecked by default because they change browser behavior. */
export const OPTIONAL_IMPORT_ITEMS: readonly BrowserOSImportItem[] = [
  'searchEngines',
  'extensions',
]

/**
 * Multi-profile batch import targets non-sensitive browser data only
 * (`history` and `bookmarks`). Existing single-profile import keeps its
 * full platform-supported item set intact.
 */
const BATCH_ALLOWED_ITEMS: readonly BrowserOSImportItem[] = [
  'history',
  'bookmarks',
]

export function isLoginItem(item: BrowserOSImportItem): boolean {
  return item === 'cookies' || item === 'passwords'
}

function resolveBatchAllowedItems(
  state: BrowserOSOnboardingState,
): readonly BrowserOSImportItem[] {
  const wireAllowed = state.batchLimits?.items
  if (!wireAllowed) return BATCH_ALLOWED_ITEMS
  return dedupeItems(wireAllowed.filter((item) => !isLoginItem(item)))
}

export function isChromeSource(
  source: Pick<BrowserOSImportSource, 'browserName'>,
): boolean {
  return /^(Google )?Chrome$/i.test(source.browserName)
}

/** Short human-readable browser label ("Google Chrome" -> "Chrome"). */
export function browserShortName(
  source: Pick<BrowserOSImportSource, 'browserName'>,
): string {
  return source.browserName.replace(/^Google /, '').trim() || 'your browser'
}

/** Preferred profile display label, falling back cleanly for v1 first-profile snapshots. */
export function sourceDisplayLabel(
  source: Pick<
    BrowserOSImportSource,
    'profileLabel' | 'profileName' | 'displayName'
  >,
): string {
  return (
    source.profileLabel?.trim() ||
    source.profileName.trim() ||
    source.displayName
  )
}

const REQUEST_REJECTION_CODES: ReadonlySet<string> = new Set([
  'user_interaction_required',
  'import_in_progress',
  'batch_already_applied',
  'invalid_request',
  'too_many_sources',
  'invalid_source',
  'no_supported_items',
  'managed_source_unconfirmed',
  'profile_creation_not_allowed',
  'nothing_to_retry',
])

function isRejectionErrorOnState(state: BrowserOSOnboardingState): boolean {
  if (!state.error) return false
  return (
    state.status !== 'failed' || REQUEST_REJECTION_CODES.has(state.error.code)
  )
}

function clearStaleRejection(
  model: OnboardingSessionModel,
): OnboardingSessionModel {
  if (!isRejectionErrorOnState(model.state)) return model
  const { error: _ignored, ...rest } = model.state
  return { ...model, state: rest }
}

/** Plain, jargon-free explanation for a rejected onboarding command. */
export function rejectionErrorCopy(error: BrowserOSOnboardingError): string {
  const trimmed = error.message.trim()
  if (trimmed.length > 0) return trimmed
  switch (error.code) {
    case 'nothing_to_retry':
      return 'There is nothing left to retry for the selected profiles.'
    case 'invalid_source':
      return 'That profile is no longer available to import.'
    case 'user_interaction_required':
      return 'Click the action button to continue.'
    case 'batch_already_applied':
      return 'An import has already been applied in this session.'
    case 'import_in_progress':
      return 'Wait for the current import to finish or cancel it first.'
    case 'too_many_sources':
      return 'Too many profiles were selected for one import.'
    case 'no_supported_items':
      return 'None of the selected items can be copied in a multi-profile import.'
    case 'managed_source_unconfirmed':
      return 'Confirm managed profiles before starting the import.'
    case 'profile_creation_not_allowed':
      return 'Creating new profiles is not allowed by your organization policy.'
    default:
      return 'Could not complete that action. Try again.'
  }
}

/** Plain, jargon-free explanation for failed or skipped import item outcomes. */
export function itemReasonCopy(
  reason: BrowserOSImportItemReason | (string & {}) | undefined,
  item?: BrowserOSImportItem,
): string {
  switch (reason) {
    case 'keychain_denied':
      return 'Skipped because macOS Keychain access was declined.'
    case 'keychain_unavailable':
      return 'Could not read your macOS Keychain item for Chrome.'
    case 'source_unreadable':
      return 'Could not read this browser data file. Close the source browser and try again.'
    case 'decrypt_failed':
      return 'Could not unlock these saved items from the source browser.'
    case 'unsupported':
      if (item === 'passwords') {
        return 'Skipped — encrypted by Chrome on Windows. Export passwords as a CSV from Chrome and import them in Password Manager.'
      }
      if (item === 'cookies') {
        return 'Not available to copy directly on Windows. Sign in to your accounts in BrowserOS.'
      }
      return 'Not available to copy directly on this system. For Chrome passwords, export them as a CSV from Chrome and import them in Password Manager.'
    case 'destination_unavailable':
      return 'The destination profile could not be created or kept.'
    case 'extensions_incomplete':
      return 'Some extensions did not finish installing.'
    case 'internal_error':
      return 'The import stopped before this item finished.'
    default:
      return 'Could not copy this item.'
  }
}

export interface MacKeychainNotice {
  readonly required: boolean
  readonly chromeLoginSourceCount: number
  readonly promptCadence: 'none' | 'single' | 'perSource'
  readonly expectedPromptCount: number
  /** Structurally restricted: UI recommends Allow, never Always Allow. */
  readonly recommendedAction: 'Allow'
}

export type SubmitBlocker =
  | 'detecting'
  | 'importing'
  | 'setup_active'
  | 'confirmation_required'
  | 'batch_already_applied'
  | 'no_sources_selected'
  | 'empty_items'
  | 'managed_unconfirmed'
  | 'over_max_entries'
  | 'missing_current_destination'

export interface PickerSourceRow {
  readonly sourceId: string
  readonly displayName: string
  readonly label: string
  readonly browserName: string
  readonly browserShortName: string
  readonly profileName: string
  readonly accountName: string
  readonly isManaged: boolean
  readonly managedConfirmed: boolean
  readonly selected: boolean
  /** Platform- and policy-filtered supported items (deduped, preserving native order). */
  readonly offeredItems: readonly BrowserOSImportItem[]
  /** Sanitized subset of `offeredItems` currently enabled for this source. */
  readonly selectedItems: readonly BrowserOSImportItem[]
  /** Null when unselected or in P-old-native `mode === 'single'`. */
  readonly destination: BrowserOSImportDestination | null
  /** Preview target name when `destination?.kind === 'new'` (trimmed profileName || label). */
  readonly previewDestinationName: string | null
  readonly canToggle: boolean
  readonly disabledReason:
    | 'locked'
    | 'no_supported_items'
    | 'max_entries'
    | null
  readonly canSetCurrent: boolean
  /** False under `'exactly-one-current'` when this row is the sole `current` target. */
  readonly canSetNew: boolean
  readonly hasLoginsSelected: boolean
}

export interface PickerView {
  readonly isDetecting: boolean
  readonly hasSources: boolean
  readonly locked: boolean
  /** True after reloading onto a failed single import whose original source/item draft is unavailable. */
  readonly requiresConfirmation: boolean
  /** True when submitting now uses multi-profile START_BATCH_IMPORT (excludes cookies/passwords). */
  readonly isBatchImport: boolean
  /** True when credentials and session cookies are excluded for multi-profile batch safety. */
  readonly sensitiveItemsExcludedForBatch: boolean
  readonly rows: readonly PickerSourceRow[]
  readonly selectedRows: readonly PickerSourceRow[]
  readonly selectedCount: number
  readonly maxEntries: number | null
  readonly atMaxEntries: boolean
  readonly pendingManagedConfirmation: {
    readonly sourceId: string
    readonly label: string
    readonly displayName: string
    readonly accountName: string
  } | null
  readonly keychainNotice: MacKeychainNotice
  readonly windowsPasswordsMayBeSkipped: boolean
  readonly canRefresh: boolean
  readonly canSubmit: boolean
  readonly submitBlockers: readonly SubmitBlocker[]
}

export interface RunEntryView {
  readonly sourceId: string
  readonly displayName: string
  readonly label: string
  readonly accountName: string
  readonly status: BrowserOSImportSourceResultStatus
  readonly destination?: BrowserOSImportResultDestination
  /** Authoritative retention flag: true iff at least one record from this entry was kept in the destination. */
  readonly destinationRetained: boolean
  readonly error?: BrowserOSOnboardingError
  readonly hasItemOutcomes: boolean
  /** Strictly `status === 'succeeded'` items. Never includes empty/failed/skipped/cancelled. */
  readonly succeededItems: readonly BrowserOSImportItemResult[]
  readonly emptyItems: readonly BrowserOSImportItemResult[]
  readonly failedItems: readonly BrowserOSImportItemResult[]
  readonly skippedItems: readonly BrowserOSImportItemResult[]
  readonly cancelledItems: readonly BrowserOSImportItemResult[]
  /** Interrupted (`failed` or `cancelled`) items that kept records (`importedCount > 0`); never retried. */
  readonly retainedInterruptedItems: readonly BrowserOSImportItemResult[]
  readonly pendingItems: readonly BrowserOSImportItemResult[]
  readonly isAllEmpty: boolean
  readonly hasImportedLogins: boolean
  /** True when logins were requested for this source and did not succeed. */
  readonly needsManualSignIn: boolean
  readonly retryable: boolean
  /** Selected for next RETRY_IMPORT call (defaults to true for every retryable entry). */
  readonly retrySelected: boolean
}

export interface ImportSummaryView {
  /** Deduped union of strictly `status === 'succeeded'` items (or v1 progress fallback). */
  readonly succeededItems: readonly BrowserOSImportItem[]
  readonly succeededCategoryCount: number
  /** True ONLY when `cookies` or `passwords` ended `status === 'succeeded'`. */
  readonly hasImportedLogins: boolean
  readonly isAllEmpty: boolean
  readonly wasCancelled: boolean
  /** True when any failed or cancelled entry retained records (`destinationRetained` or interrupted `importedCount > 0`). */
  readonly hasRetainedInterruptedData: boolean
  /** True for multi-profile batch runs where credentials and session cookies are excluded. */
  readonly batchExcludedSensitiveData: boolean
  readonly createdNewProfileCount: number
  readonly succeededEntryCount: number
  readonly partialEntryCount: number
  readonly failedEntryCount: number
  readonly cancelledEntryCount: number
  readonly retryableSourceIds: readonly string[]
  readonly selectedRetrySourceIds: readonly string[]
}

export interface ImportRunView {
  readonly status:
    | 'importing'
    | 'succeeded'
    | 'partial'
    | 'failed'
    | 'cancelled'
  readonly wireMode: 'legacy-single' | 'batch'
  readonly entryCount: number
  /** Immutable snapshot of whether the committed attempt included logins. */
  readonly attemptedIncludesLogins: boolean
  /** Active Keychain prompt expectation (reconstructed from live `results[]` on reload hydration). */
  readonly keychainNotice: MacKeychainNotice
  /** Keychain prompt expectation for the currently selected retry subset. */
  readonly retryKeychainNotice: MacKeychainNotice
  readonly cancelling: boolean
  readonly canCancel: boolean
  readonly canRetryImport: boolean
  readonly canEditSelection: boolean
  readonly autoContinuePending: boolean
  readonly progress: {
    readonly finishedItems: number
    readonly succeededItems: number
    readonly totalItems: number
    readonly completedSources: number
    readonly totalSources: number
    readonly currentSourceId?: string
    readonly currentSourceName?: string
    readonly currentItem?: BrowserOSImportItem
  }
  readonly entries: readonly RunEntryView[]
  readonly summary: ImportSummaryView
  readonly error?: BrowserOSOnboardingError
}

export interface OnboardingView {
  readonly phase:
    | 'picker'
    | 'importing'
    | 'succeeded'
    | 'partial'
    | 'failed'
    | 'cancelled'
    | 'setup'
  readonly resumeRoute: 'start' | 'import' | 'setup'
  readonly hydratedFromReload: boolean
  readonly mode: 'single' | 'batch'
  readonly platform: HostPlatform
  readonly isMock: boolean
  readonly currentProfileName?: string
  readonly canStartBatch: boolean
  readonly capabilities: {
    readonly multiProfileImport: boolean
    readonly cancelImport: boolean
    readonly retryImport: boolean
    readonly itemOutcomes: boolean
  }
  readonly picker: PickerView
  readonly run: ImportRunView | null
  readonly setup: {
    readonly state?: BrowserOSSetupState
    readonly active: boolean
    readonly failed: boolean
    readonly canComplete: boolean
    readonly canRetrySetup: boolean
  }
  /** Pre-start rejection error when `status === 'ready'` and native set `error`. */
  readonly rejectionError?: BrowserOSOnboardingError
}

export type OnboardingIntent =
  | { readonly type: 'toggleSource'; readonly sourceId: string }
  | { readonly type: 'confirmManaged'; readonly sourceId: string }
  | { readonly type: 'dismissManagedConfirmation' }
  | {
      readonly type: 'toggleItem'
      readonly sourceId: string
      readonly item: BrowserOSImportItem
    }
  | {
      readonly type: 'setDestination'
      readonly sourceId: string
      readonly destination: BrowserOSImportDestination
    }
  | { readonly type: 'toggleRetrySource'; readonly sourceId: string }
  | { readonly type: 'editSelection' }
  | { readonly type: 'refreshSources' }
  | { readonly type: 'submitImport' }
  | { readonly type: 'cancelImport' }
  | { readonly type: 'retryImport'; readonly sourceIds?: readonly string[] }
  | { readonly type: 'complete' }
  | { readonly type: 'retrySetup' }

export interface DispatchOptions {
  /**
   * Optional synchronous commit wrapper (pass React `flushSync` in `claw-onboard`).
   * Runs around optimistic state publication strictly BEFORE `transport.send`.
   */
  readonly flush?: (commit: () => void) => void
}

export type DispatchRejection =
  | SubmitBlocker
  | 'unknown_source'
  | 'unsupported_item'
  | 'destination_policy_violation'
  | 'capability_unavailable'
  | 'not_importing'
  | 'already_cancelling'
  | 'no_retryable_entries'
  | 'cannot_edit_selection'
  | 'already_completing'
  | 'setup_not_failed'
  | 'locked'

export type DispatchResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly reason: DispatchRejection }

export interface CommittedImportEntry {
  readonly sourceId: string
  readonly displayName: string
  readonly label: string
  readonly browserName: string
  readonly accountName: string
  readonly items: readonly BrowserOSImportItem[]
  readonly destination?: BrowserOSImportResultDestination
}

export interface CommittedImportAttempt {
  readonly wireMode: 'legacy-single' | 'batch'
  readonly entries: readonly CommittedImportEntry[]
  readonly includesLogins: boolean
  readonly keychainNotice: MacKeychainNotice
}

type TerminalRunStatus = 'succeeded' | 'partial' | 'failed' | 'cancelled'
type ActiveOrTerminalRunStatus = 'importing' | TerminalRunStatus

interface DraftEntry {
  readonly sourceId: string
  /** Null follows default items for the source; explicit array preserves user toggles. */
  readonly customItems: readonly BrowserOSImportItem[] | null
  readonly destination: BrowserOSImportDestination
  /** True only when the user explicitly switched this entry to `new`. */
  readonly explicitNew: boolean
  readonly managedConfirmed: boolean
}

interface DraftState {
  readonly entries: Readonly<Record<string, DraftEntry>>
  readonly hasInitializedSelection: boolean
  readonly hasUserTouchedDraft: boolean
  readonly pendingManagedConfirmationSourceId: string | null
}

export interface OnboardingSessionModel {
  readonly policy: OnboardingSessionPolicy
  readonly fallbackPlatform: HostPlatform
  readonly isMock: boolean
  readonly state: BrowserOSOnboardingState
  readonly hasReceivedFirstSnapshot: boolean
  readonly hasLocalActivity: boolean
  readonly hydratedFromReload: boolean
  readonly draft: {
    readonly entries: Readonly<
      Record<
        string,
        {
          readonly sourceId: string
          readonly customItems: readonly BrowserOSImportItem[] | null
          readonly destination: BrowserOSImportDestination
          readonly explicitNew: boolean
          readonly managedConfirmed: boolean
        }
      >
    >
    readonly hasInitializedSelection: boolean
    readonly hasUserTouchedDraft: boolean
    readonly pendingManagedConfirmationSourceId: string | null
  }
  readonly lastKnownManaged: Readonly<Record<string, boolean>>
  readonly committedAttempt: CommittedImportAttempt | null
  readonly previousCommittedAttempt: CommittedImportAttempt | null
  readonly optimisticSubmission: boolean
  readonly lastTerminalRunStatus:
    | 'succeeded'
    | 'partial'
    | 'failed'
    | 'cancelled'
    | null
  readonly lastRunResults: readonly BrowserOSImportSourceResult[] | null
  readonly lastRunProgress: BrowserOSImportProgress | undefined
  readonly excludedRetrySourceIds: readonly string[]
  readonly cancelling: boolean
  readonly completionRequested: boolean
  readonly editingAfterTerminal: boolean
  readonly autoContinuePending: boolean
}

export type OnboardingSessionEvent =
  | {
      readonly type: 'snapshotReceived'
      readonly state: BrowserOSOnboardingState
    }
  | { readonly type: 'intent'; readonly intent: OnboardingIntent }
  | { readonly type: 'autoContinueChanged'; readonly pending: boolean }

export interface IntentExecution {
  readonly result: DispatchResult
  readonly model: OnboardingSessionModel
  readonly command: OnboardingWireCommand | null
  readonly changed: boolean
  readonly shouldFlush: boolean
  readonly cancelAutoContinue: boolean
  readonly diagnostic?:
    | {
        readonly kind: 'import_submitted'
        readonly wireMode: 'legacy-single' | 'batch'
        readonly entryCount: number
        readonly managedCount: number
        readonly chromeLoginPromptCount: number
      }
    | { readonly kind: 'import_cancel_requested' }
    | { readonly kind: 'import_retry_requested'; readonly targetCount: number }
    | { readonly kind: 'setup_requested'; readonly retry: boolean }
}

const INITIAL_STATE: BrowserOSOnboardingState = {
  apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
  status: 'idle',
  sources: [],
}

export function createSessionModel(
  policy: OnboardingSessionPolicy,
  fallbackPlatform: HostPlatform,
  options?: { readonly isMock?: boolean },
): OnboardingSessionModel {
  return {
    policy,
    fallbackPlatform,
    isMock: options?.isMock ?? false,
    state: INITIAL_STATE,
    hasReceivedFirstSnapshot: false,
    hasLocalActivity: false,
    hydratedFromReload: false,
    draft: {
      entries: {},
      hasInitializedSelection: false,
      hasUserTouchedDraft: false,
      pendingManagedConfirmationSourceId: null,
    },
    lastKnownManaged: {},
    committedAttempt: null,
    previousCommittedAttempt: null,
    optimisticSubmission: false,
    lastTerminalRunStatus: null,
    lastRunResults: null,
    lastRunProgress: undefined,
    excludedRetrySourceIds: [],
    cancelling: false,
    completionRequested: false,
    editingAfterTerminal: false,
    autoContinuePending: false,
  }
}

interface DerivedCapabilities {
  readonly multiProfileImport: boolean
  readonly cancelImport: boolean
  readonly retryImport: boolean
  readonly itemOutcomes: boolean
}

function readCapabilities(
  state: BrowserOSOnboardingState,
): DerivedCapabilities {
  const caps = new Set(state.capabilities ?? [])
  return {
    multiProfileImport: caps.has('multiProfileImport'),
    cancelImport: caps.has('cancelImport'),
    retryImport: caps.has('retryImport'),
    itemOutcomes: caps.has('itemOutcomes'),
  }
}

function resolvePlatform(
  state: BrowserOSOnboardingState,
  fallbackPlatform: HostPlatform,
): HostPlatform {
  return state.platform ?? fallbackPlatform
}

function resolveMode(capabilities: DerivedCapabilities): 'single' | 'batch' {
  return capabilities.multiProfileImport ? 'batch' : 'single'
}

function resolveCanStartBatch(
  state: BrowserOSOnboardingState,
  mode: 'single' | 'batch',
): boolean {
  if (mode !== 'batch') return false
  if (state.canStartBatch !== undefined) return state.canStartBatch
  return (
    state.status === 'idle' ||
    state.status === 'detecting' ||
    state.status === 'ready' ||
    state.status === 'failed' ||
    state.status === 'cancelled'
  )
}

function dedupeItems(
  items: readonly BrowserOSImportItem[],
): BrowserOSImportItem[] {
  const seen = new Set<BrowserOSImportItem>()
  const out: BrowserOSImportItem[] = []
  for (const item of items) {
    if (seen.has(item)) continue
    seen.add(item)
    out.push(item)
  }
  return out
}

function offeredItemsFor(
  source: BrowserOSImportSource,
  platform: HostPlatform,
  policy: OnboardingSessionPolicy,
  capabilities: DerivedCapabilities,
  batchAllowedItems: readonly BrowserOSImportItem[] | null = null,
): BrowserOSImportItem[] {
  const unique = dedupeItems(source.supportedItems)
  if (batchAllowedItems !== null) {
    return unique.filter((item) => batchAllowedItems.includes(item))
  }
  if (platform !== 'windows') return unique
  if (policy.windowsLoginPolicy === 'hide-all') {
    return unique.filter((item) => !isLoginItem(item))
  }
  return unique.filter((item) => {
    if (item === 'cookies') return false
    if (item === 'passwords') return capabilities.itemOutcomes
    return true
  })
}

function isDraftBatchImport(
  model: OnboardingSessionModel,
  mode: 'single' | 'batch',
): boolean {
  if (mode !== 'batch') return false
  const selected = model.state.sources
    .map((source) => model.draft.entries[source.id])
    .filter((entry): entry is DraftEntry => entry !== undefined)
  if (selected.length >= 2) return true
  if (selected.length === 1 && selected[0].destination.kind === 'new') {
    return true
  }
  return false
}

function defaultItemsForOffered(
  offeredItems: readonly BrowserOSImportItem[],
): BrowserOSImportItem[] {
  return offeredItems.filter((item) => !OPTIONAL_IMPORT_ITEMS.includes(item))
}

function sanitizeSelectedItems(
  offeredItems: readonly BrowserOSImportItem[],
  customItems: readonly BrowserOSImportItem[] | null,
): BrowserOSImportItem[] {
  if (customItems === null) return defaultItemsForOffered(offeredItems)
  const chosen = new Set(customItems)
  return offeredItems.filter((item) => chosen.has(item))
}

function makeKeychainNotice(
  platform: HostPlatform,
  chromeLoginSourceCount: number,
  perSourceHint: boolean,
): MacKeychainNotice {
  if (platform !== 'mac' || chromeLoginSourceCount <= 0) {
    return {
      required: false,
      chromeLoginSourceCount: 0,
      promptCadence: 'none',
      expectedPromptCount: 0,
      recommendedAction: 'Allow',
    }
  }
  return {
    required: true,
    chromeLoginSourceCount,
    promptCadence:
      perSourceHint || chromeLoginSourceCount > 1 ? 'perSource' : 'single',
    expectedPromptCount: chromeLoginSourceCount,
    recommendedAction: 'Allow',
  }
}

function isSetupActiveState(
  setupState: BrowserOSSetupState | undefined,
): boolean {
  return Boolean(setupState && setupState !== 'idle')
}

function isTerminalRunStatus(
  status: BrowserOSImportStatus,
): status is TerminalRunStatus {
  return (
    status === 'succeeded' ||
    status === 'partial' ||
    status === 'failed' ||
    status === 'cancelled'
  )
}

function deriveStatusFromResults(
  results: readonly BrowserOSImportSourceResult[],
  fallback: TerminalRunStatus,
): TerminalRunStatus {
  if (results.length === 0) return fallback
  if (results.every((entry) => entry.status === 'succeeded')) return 'succeeded'
  const anySucceeded = results.some(
    (entry) => entry.status === 'succeeded' || entry.status === 'partial',
  )
  if (anySucceeded) return 'partial'
  if (results.some((entry) => entry.status === 'cancelled')) return 'cancelled'
  if (results.some((entry) => entry.status === 'failed')) return 'failed'
  return fallback
}

function pickInitialSource(
  sources: readonly BrowserOSImportSource[],
  mode: 'single' | 'batch',
  platform: HostPlatform,
  policy: OnboardingSessionPolicy,
  capabilities: DerivedCapabilities,
): BrowserOSImportSource | undefined {
  return sources.find((source) => {
    if (mode === 'batch' && source.isManaged) return false
    return offeredItemsFor(source, platform, policy, capabilities).length > 0
  })
}

function enforceDestinationPolicyOnMap(
  entries: Record<string, DraftEntry>,
  sources: readonly BrowserOSImportSource[],
  policy: OnboardingSessionPolicy,
  removedWasCurrent: boolean,
): Record<string, DraftEntry> {
  const orderedIds = sources
    .map((source) => source.id)
    .filter((id) => entries[id] !== undefined)
  if (orderedIds.length === 0) return entries

  const currentIds = orderedIds.filter(
    (id) => entries[id].destination.kind === 'current',
  )

  if (currentIds.length > 1) {
    const keeper = currentIds[0]
    const next = { ...entries }
    for (const id of currentIds.slice(1)) {
      next[id] = {
        ...next[id],
        destination: { kind: 'new' },
        explicitNew: false,
      }
    }
    return next[keeper] ? next : entries
  }

  if (currentIds.length === 1) return entries

  if (policy.destinationPolicy === 'exactly-one-current') {
    const promoted = orderedIds[0]
    return {
      ...entries,
      [promoted]: {
        ...entries[promoted],
        destination: { kind: 'current' },
        explicitNew: false,
      },
    }
  }

  if (
    removedWasCurrent &&
    orderedIds.length === 1 &&
    !entries[orderedIds[0]].explicitNew
  ) {
    const promoted = orderedIds[0]
    return {
      ...entries,
      [promoted]: {
        ...entries[promoted],
        destination: { kind: 'current' },
        explicitNew: false,
      },
    }
  }

  return entries
}

function buildManagedMap(
  sources: readonly BrowserOSImportSource[],
): Record<string, boolean> {
  const map: Record<string, boolean> = {}
  for (const source of sources) {
    map[source.id] = source.isManaged
  }
  return map
}

function makeDefaultDraftEntry(sourceId: string): DraftEntry {
  return {
    sourceId,
    customItems: null,
    destination: { kind: 'current' },
    explicitNew: false,
    managedConfirmed: false,
  }
}

function reconcileExistingEntries(
  model: OnboardingSessionModel,
  sourceById: ReadonlyMap<string, BrowserOSImportSource>,
  platform: HostPlatform,
  capabilities: DerivedCapabilities,
): {
  readonly entries: Record<string, DraftEntry>
  readonly removedWasCurrent: boolean
} {
  const nextEntries: Record<string, DraftEntry> = {}
  let removedWasCurrent = false

  for (const [sourceId, existing] of Object.entries(model.draft.entries)) {
    const source = sourceById.get(sourceId)
    const offered = source
      ? offeredItemsFor(source, platform, model.policy, capabilities)
      : []
    if (!source || offered.length === 0) {
      if (existing.destination.kind === 'current') removedWasCurrent = true
      continue
    }

    const flippedToManaged =
      model.lastKnownManaged[sourceId] === false && source.isManaged
    const managedConfirmed =
      source.isManaged && !flippedToManaged ? existing.managedConfirmed : false
    const sanitizedCustom =
      existing.customItems === null
        ? null
        : offered.filter((item) => existing.customItems?.includes(item))

    nextEntries[sourceId] = {
      ...existing,
      customItems: sanitizedCustom,
      managedConfirmed,
    }
  }

  return { entries: nextEntries, removedWasCurrent }
}

function resolveKeptPendingManagedId(
  pendingId: string | null,
  mode: 'single' | 'batch',
  sourceById: ReadonlyMap<string, BrowserOSImportSource>,
  enforced: Readonly<Record<string, DraftEntry>>,
  platform: HostPlatform,
  policy: OnboardingSessionPolicy,
  capabilities: DerivedCapabilities,
): string | null {
  if (!pendingId || mode !== 'batch') return null
  const pendingSource = sourceById.get(pendingId)
  if (!pendingSource?.isManaged) return null
  if (enforced[pendingSource.id] !== undefined) return null
  return offeredItemsFor(pendingSource, platform, policy, capabilities).length >
    0
    ? pendingId
    : null
}

function isHydratedSingleSnapshot(incoming: BrowserOSOnboardingState): boolean {
  if (incoming.status !== 'failed' && incoming.status !== 'importing') {
    return false
  }
  const results = incoming.results ?? []
  return (
    results.length <= 1 &&
    !results.some((entry) => entry.destination !== undefined)
  )
}

function pickInitialDraftEntries(
  incoming: BrowserOSOnboardingState,
  mode: 'single' | 'batch',
  platform: HostPlatform,
  policy: OnboardingSessionPolicy,
  capabilities: DerivedCapabilities,
): Readonly<Record<string, DraftEntry>> {
  if (isHydratedSingleSnapshot(incoming)) {
    const failedSourceId = incoming.results?.[0]?.sourceId
    if (!failedSourceId) return {}
    const matched = incoming.sources.find(
      (source) => source.id === failedSourceId,
    )
    if (!matched) return {}
    if (mode === 'batch' && matched.isManaged) return {}
    const offered = offeredItemsFor(
      matched,
      platform,
      policy,
      capabilities,
      null,
    )
    if (offered.length === 0) return {}
    return { [matched.id]: makeDefaultDraftEntry(matched.id) }
  }

  const initial = pickInitialSource(
    incoming.sources,
    mode,
    platform,
    policy,
    capabilities,
  )
  return initial ? { [initial.id]: makeDefaultDraftEntry(initial.id) } : {}
}

function isMissingSingleDraftAfterHydration(
  model: OnboardingSessionModel,
): boolean {
  return (
    !model.editingAfterTerminal &&
    model.committedAttempt === null &&
    model.state.status === 'failed' &&
    resolveWireMode(model, model.state.results ?? []) === 'legacy-single'
  )
}

function reconcileDraft(
  model: OnboardingSessionModel,
  incoming: BrowserOSOnboardingState,
): DraftState {
  // Never discard user selections during a transient empty `detecting` refresh.
  if (
    (incoming.status === 'detecting' || incoming.status === 'idle') &&
    incoming.sources.length === 0
  ) {
    return model.draft
  }

  const capabilities = readCapabilities(incoming)
  const mode = resolveMode(capabilities)
  const platform = resolvePlatform(incoming, model.fallbackPlatform)
  const prevMode = resolveMode(readCapabilities(model.state))

  if (incoming.sources.length === 0) {
    return {
      entries: {},
      hasInitializedSelection: model.draft.hasUserTouchedDraft,
      hasUserTouchedDraft: model.draft.hasUserTouchedDraft,
      pendingManagedConfirmationSourceId: null,
    }
  }

  const shouldInitialize =
    !model.draft.hasInitializedSelection ||
    (!model.draft.hasUserTouchedDraft &&
      (Object.keys(model.draft.entries).length === 0 || prevMode !== mode))

  if (shouldInitialize) {
    return {
      entries: pickInitialDraftEntries(
        incoming,
        mode,
        platform,
        model.policy,
        capabilities,
      ),
      hasInitializedSelection: true,
      hasUserTouchedDraft: model.draft.hasUserTouchedDraft,
      pendingManagedConfirmationSourceId: null,
    }
  }

  const sourceById = new Map(
    incoming.sources.map((source) => [source.id, source]),
  )
  const { entries: nextEntries, removedWasCurrent } = reconcileExistingEntries(
    model,
    sourceById,
    platform,
    capabilities,
  )

  // If the auto-ticked source vanished before the user touched anything on ready/detecting, re-pick cleanly.
  if (
    !model.draft.hasUserTouchedDraft &&
    Object.keys(nextEntries).length === 0 &&
    !isHydratedSingleSnapshot(incoming)
  ) {
    const fallback = pickInitialSource(
      incoming.sources,
      mode,
      platform,
      model.policy,
      capabilities,
    )
    if (fallback) {
      nextEntries[fallback.id] = makeDefaultDraftEntry(fallback.id)
    }
  }

  const enforced =
    mode === 'batch'
      ? enforceDestinationPolicyOnMap(
          nextEntries,
          incoming.sources,
          model.policy,
          removedWasCurrent,
        )
      : enforceSingleModeMap(nextEntries, incoming.sources)

  return {
    entries: enforced,
    hasInitializedSelection: true,
    hasUserTouchedDraft: model.draft.hasUserTouchedDraft,
    pendingManagedConfirmationSourceId: resolveKeptPendingManagedId(
      model.draft.pendingManagedConfirmationSourceId,
      mode,
      sourceById,
      enforced,
      platform,
      model.policy,
      capabilities,
    ),
  }
}

function enforceSingleModeMap(
  entries: Record<string, DraftEntry>,
  sources: readonly BrowserOSImportSource[],
): Record<string, DraftEntry> {
  const firstId = sources.find((source) => entries[source.id] !== undefined)?.id
  if (!firstId) return {}
  return {
    [firstId]: {
      ...entries[firstId],
      destination: { kind: 'current' },
      explicitNew: false,
    },
  }
}

function shouldHydrateFromReload(
  model: OnboardingSessionModel,
  mergedState: BrowserOSOnboardingState,
  setupActive: boolean,
): boolean {
  if (model.hydratedFromReload) return true
  if (model.hasReceivedFirstSnapshot || model.hasLocalActivity) return false
  if (
    mergedState.status === 'importing' ||
    isTerminalRunStatus(mergedState.status) ||
    setupActive
  ) {
    return true
  }
  return (
    mergedState.status === 'completed' && (mergedState.results?.length ?? 0) > 0
  )
}

function nextExcludedRetryIds(
  model: OnboardingSessionModel,
  mergedState: BrowserOSOnboardingState,
): readonly string[] {
  if (!isTerminalRunStatus(mergedState.status)) return []
  if (model.state.status === 'importing') return []
  const retryableSet = new Set(
    (mergedState.results ?? [])
      .filter(
        (r) =>
          r.status === 'partial' ||
          r.status === 'failed' ||
          r.status === 'cancelled',
      )
      .map((r) => r.sourceId),
  )
  return model.excludedRetrySourceIds.filter((id) => retryableSet.has(id))
}

function resolveAttemptHistory(
  model: OnboardingSessionModel,
  status: BrowserOSImportStatus,
): {
  readonly committedAttempt: CommittedImportAttempt | null
  readonly previousCommittedAttempt: CommittedImportAttempt | null
  readonly optimisticSubmission: boolean
} {
  // Pre-start rejection (`status: 'ready'`) restores prior attempt history.
  const isPreStartRevert = model.optimisticSubmission && status === 'ready'
  const committedAttempt = isPreStartRevert
    ? model.previousCommittedAttempt
    : model.committedAttempt
  const clearsPending = status !== 'idle' && status !== 'detecting'
  return {
    committedAttempt,
    previousCommittedAttempt: clearsPending
      ? null
      : model.previousCommittedAttempt,
    optimisticSubmission: clearsPending ? false : model.optimisticSubmission,
  }
}

function reduceSnapshotReceived(
  model: OnboardingSessionModel,
  incoming: BrowserOSOnboardingState,
): OnboardingSessionModel {
  // Older native snapshots omit setupState; preserve local handoff once active.
  const preservedSetup =
    incoming.setupState ??
    (isSetupActiveState(model.state.setupState)
      ? model.state.setupState
      : undefined)
  const mergedState: BrowserOSOnboardingState = {
    ...incoming,
    ...(preservedSetup !== undefined ? { setupState: preservedSetup } : {}),
  }

  const setupActive = isSetupActiveState(mergedState.setupState)
  const hydratedFromReload = shouldHydrateFromReload(
    model,
    mergedState,
    setupActive,
  )
  const attemptHistory = resolveAttemptHistory(model, mergedState.status)

  const lastTerminalRunStatus = isTerminalRunStatus(mergedState.status)
    ? mergedState.status
    : mergedState.status === 'importing'
      ? null
      : model.lastTerminalRunStatus

  const lastRunResults =
    mergedState.results && mergedState.results.length > 0
      ? mergedState.results
      : mergedState.status === 'ready'
        ? null
        : model.lastRunResults

  const lastRunProgress =
    mergedState.progress ??
    (mergedState.status === 'ready' ? undefined : model.lastRunProgress)

  const editingAfterTerminal =
    setupActive ||
    mergedState.status === 'importing' ||
    mergedState.status === 'succeeded' ||
    mergedState.status === 'completed' ||
    mergedState.status === 'ready' ||
    (mergedState.canStartBatch === false &&
      isTerminalRunStatus(mergedState.status))
      ? false
      : model.editingAfterTerminal

  return {
    ...model,
    state: mergedState,
    hasReceivedFirstSnapshot: true,
    hydratedFromReload,
    draft: reconcileDraft(model, mergedState),
    lastKnownManaged:
      mergedState.sources.length > 0
        ? buildManagedMap(mergedState.sources)
        : model.lastKnownManaged,
    ...attemptHistory,
    lastTerminalRunStatus,
    lastRunResults,
    lastRunProgress,
    excludedRetrySourceIds: nextExcludedRetryIds(model, mergedState),
    cancelling: mergedState.status === 'importing' ? model.cancelling : false,
    completionRequested: model.completionRequested || setupActive,
    editingAfterTerminal,
    autoContinuePending:
      mergedState.status === 'succeeded' && !setupActive
        ? model.autoContinuePending
        : false,
  }
}

function resolvePhase(
  model: OnboardingSessionModel,
  setupActive: boolean,
): OnboardingView['phase'] {
  if (setupActive || model.state.status === 'completed') return 'setup'
  if (model.editingAfterTerminal) return 'picker'
  switch (model.state.status) {
    case 'importing':
      return 'importing'
    case 'succeeded':
      return 'succeeded'
    case 'partial':
      return 'partial'
    case 'failed':
      return 'failed'
    case 'cancelled':
      return 'cancelled'
    case 'idle':
    case 'detecting':
    case 'ready':
      return 'picker'
  }
}

function resolveResumeRoute(
  model: OnboardingSessionModel,
  phase: OnboardingView['phase'],
  setupActive: boolean,
): OnboardingView['resumeRoute'] {
  if (setupActive) return 'setup'
  if (
    model.editingAfterTerminal ||
    phase === 'importing' ||
    phase === 'succeeded' ||
    phase === 'partial' ||
    phase === 'failed' ||
    phase === 'cancelled'
  ) {
    return 'import'
  }
  if (model.hydratedFromReload && model.state.status === 'completed') {
    return 'setup'
  }
  return 'start'
}

function isPickerLocked(
  model: OnboardingSessionModel,
  phase: OnboardingView['phase'],
  mode: 'single' | 'batch',
  setupActive: boolean,
): boolean {
  if (setupActive || model.state.status === 'importing') return true
  if (phase === 'picker') return false
  if (isMissingSingleDraftAfterHydration(model)) return true
  const isSingleFailure =
    model.state.status === 'failed' &&
    (mode === 'single' ||
      resolveWireMode(model, model.state.results ?? []) === 'legacy-single')
  if (isSingleFailure) return false
  return true
}

function buildPickerView(
  model: OnboardingSessionModel,
  phase: OnboardingView['phase'],
  mode: 'single' | 'batch',
  platform: HostPlatform,
  capabilities: DerivedCapabilities,
  canStartBatch: boolean,
  setupActive: boolean,
): PickerView {
  const isDetecting =
    model.state.status === 'idle' || model.state.status === 'detecting'
  const requiresConfirmation = isMissingSingleDraftAfterHydration(model)
  const locked = isPickerLocked(model, phase, mode, setupActive)
  const maxEntries =
    mode === 'batch' && model.state.batchLimits
      ? model.state.batchLimits.maxEntries
      : null

  const selectedCount = model.state.sources.filter(
    (source) => model.draft.entries[source.id] !== undefined,
  ).length
  const atMaxEntries = maxEntries !== null && selectedCount >= maxEntries
  const isBatchImport = isDraftBatchImport(model, mode)
  const batchAllowed = resolveBatchAllowedItems(model.state)

  const rows: PickerSourceRow[] = model.state.sources.map((source) => {
    const entry = model.draft.entries[source.id]
    const selected = entry !== undefined
    const label = sourceDisplayLabel(source)
    const offeredItems = offeredItemsFor(
      source,
      platform,
      model.policy,
      capabilities,
      isBatchImport ? batchAllowed : null,
    )
    const wouldBeBatchOnTick =
      mode === 'batch' && !selected && selectedCount >= 1
    const eligibleToTickItems = wouldBeBatchOnTick
      ? offeredItemsFor(
          source,
          platform,
          model.policy,
          capabilities,
          batchAllowed,
        )
      : offeredItems
    const selectedItems = selected
      ? sanitizeSelectedItems(offeredItems, entry.customItems)
      : []
    const destination = selected && mode === 'batch' ? entry.destination : null
    const previewDestinationName =
      destination?.kind === 'new'
        ? destination.profileName?.trim() || label
        : null

    let disabledReason: PickerSourceRow['disabledReason'] = null
    if (locked) {
      disabledReason = 'locked'
    } else if (!selected && eligibleToTickItems.length === 0) {
      disabledReason = 'no_supported_items'
    } else if (mode === 'batch' && !selected && atMaxEntries) {
      disabledReason = 'max_entries'
    }

    const canSetCurrent =
      selected && mode === 'batch' && !locked && destination?.kind !== 'current'
    const canSetNew =
      selected &&
      mode === 'batch' &&
      !locked &&
      !(
        model.policy.destinationPolicy === 'exactly-one-current' &&
        destination?.kind === 'current'
      )

    return {
      sourceId: source.id,
      displayName: source.displayName,
      label,
      browserName: source.browserName,
      browserShortName: browserShortName(source),
      profileName: source.profileName,
      accountName: source.accountName,
      isManaged: source.isManaged,
      managedConfirmed: entry?.managedConfirmed ?? false,
      selected,
      offeredItems,
      selectedItems,
      destination,
      previewDestinationName,
      canToggle: disabledReason === null,
      disabledReason,
      canSetCurrent,
      canSetNew,
      hasLoginsSelected: selectedItems.some(isLoginItem),
    }
  })

  const selectedRows = rows.filter((row) => row.selected)
  const submitBlockers: SubmitBlocker[] = []

  if (model.state.status === 'importing') {
    submitBlockers.push('importing')
  }
  if (setupActive) {
    submitBlockers.push('setup_active')
  }
  if (isDetecting) {
    submitBlockers.push('detecting')
  }
  if (requiresConfirmation) {
    submitBlockers.push('confirmation_required')
  }
  if (
    mode === 'batch' &&
    !canStartBatch &&
    model.state.status !== 'importing'
  ) {
    submitBlockers.push('batch_already_applied')
  }
  if (selectedRows.length === 0) {
    submitBlockers.push('no_sources_selected')
  }
  if (selectedRows.some((row) => row.selectedItems.length === 0)) {
    submitBlockers.push('empty_items')
  }
  if (
    mode === 'batch' &&
    selectedRows.some((row) => row.isManaged && !row.managedConfirmed)
  ) {
    submitBlockers.push('managed_unconfirmed')
  }
  if (maxEntries !== null && selectedRows.length > maxEntries) {
    submitBlockers.push('over_max_entries')
  }
  if (
    mode === 'batch' &&
    model.policy.destinationPolicy === 'exactly-one-current' &&
    selectedRows.length > 0 &&
    selectedRows.filter((row) => row.destination?.kind === 'current').length !==
      1
  ) {
    submitBlockers.push('missing_current_destination')
  }

  const pendingSource = model.draft.pendingManagedConfirmationSourceId
    ? model.state.sources.find(
        (source) =>
          source.id === model.draft.pendingManagedConfirmationSourceId,
      )
    : undefined

  const chromeLoginCount = isBatchImport
    ? 0
    : selectedRows.filter((row) => isChromeSource(row) && row.hasLoginsSelected)
        .length
  const keychainNotice = makeKeychainNotice(platform, chromeLoginCount, false)

  const windowsPasswordsMayBeSkipped =
    !isBatchImport &&
    platform === 'windows' &&
    model.policy.windowsLoginPolicy ===
      'hide-cookies-allow-passwords-with-item-outcomes' &&
    capabilities.itemOutcomes &&
    rows.some((row) => row.offeredItems.includes('passwords'))

  const canRefresh =
    !isDetecting &&
    model.state.status !== 'importing' &&
    !setupActive &&
    (phase === 'picker' ||
      (model.state.status === 'failed' && (mode === 'single' || canStartBatch)))

  return {
    isDetecting,
    hasSources: rows.length > 0,
    locked,
    requiresConfirmation,
    isBatchImport,
    sensitiveItemsExcludedForBatch: isBatchImport,
    rows,
    selectedRows,
    selectedCount: selectedRows.length,
    maxEntries,
    atMaxEntries,
    pendingManagedConfirmation: pendingSource
      ? {
          sourceId: pendingSource.id,
          label: sourceDisplayLabel(pendingSource),
          displayName: pendingSource.displayName,
          accountName: pendingSource.accountName,
        }
      : null,
    keychainNotice,
    windowsPasswordsMayBeSkipped,
    canRefresh,
    canSubmit: submitBlockers.length === 0 && !locked,
    submitBlockers,
  }
}

function didEntryCreateNewProfile(entry: RunEntryView): boolean {
  return entry.destination?.kind === 'new' && entry.destinationRetained
}

function resolveDestinationRetained(
  result: BrowserOSImportSourceResult,
  hasItemOutcomes: boolean,
  succeededCount: number,
  retainedInterruptedCount: number,
): boolean {
  if (result.destination?.retained !== undefined) {
    return result.destination.retained
  }
  if (hasItemOutcomes) {
    return succeededCount > 0 || retainedInterruptedCount > 0
  }
  return result.status === 'succeeded' || result.status === 'partial'
}

function hasRetryableBatchItems(
  result: BrowserOSImportSourceResult,
  hasItemOutcomes: boolean,
  incompleteItems: readonly BrowserOSImportItemResult[],
  batchAllowedSet: ReadonlySet<BrowserOSImportItem>,
): boolean {
  if (result.error?.code === 'profile_creation_not_allowed') return false
  if (!hasItemOutcomes) return true
  return incompleteItems.some(
    (item) =>
      batchAllowedSet.has(item.item) &&
      (item.importedCount ?? 0) === 0 &&
      item.reason !== 'unsupported',
  )
}

function isSourceChromeForEntry(
  sourceId: string,
  displayName: string,
  sourceById: ReadonlyMap<string, BrowserOSImportSource>,
  committedById: ReadonlyMap<string, CommittedImportEntry>,
): boolean {
  const source = sourceById.get(sourceId)
  if (source) return isChromeSource(source)
  const committed = committedById.get(sourceId)
  if (committed) return isChromeSource(committed)
  return /^(Google )?Chrome\b/i.test(displayName)
}

function partitionItemResults(
  rawItems: readonly BrowserOSImportItemResult[],
  wireMode: 'legacy-single' | 'batch',
  batchAllowedSet: ReadonlySet<BrowserOSImportItem>,
) {
  const succeededItems: BrowserOSImportItemResult[] = []
  const emptyItems: BrowserOSImportItemResult[] = []
  const failedItems: BrowserOSImportItemResult[] = []
  const skippedItems: BrowserOSImportItemResult[] = []
  const cancelledItems: BrowserOSImportItemResult[] = []
  const pendingItems: BrowserOSImportItemResult[] = []

  for (const item of rawItems) {
    switch (item.status) {
      case 'succeeded':
        if (wireMode !== 'batch' || batchAllowedSet.has(item.item)) {
          succeededItems.push(item)
        }
        break
      case 'empty':
        emptyItems.push(item)
        break
      case 'failed':
        failedItems.push(item)
        break
      case 'skipped':
        skippedItems.push(item)
        break
      case 'cancelled':
        cancelledItems.push(item)
        break
      case 'pending':
      case 'importing':
        pendingItems.push(item)
        break
    }
  }

  return {
    succeededItems,
    emptyItems,
    failedItems,
    skippedItems,
    cancelledItems,
    pendingItems,
  }
}

function buildRunEntryView(
  result: BrowserOSImportSourceResult,
  sourceById: ReadonlyMap<string, BrowserOSImportSource>,
  committedById: ReadonlyMap<string, CommittedImportEntry>,
  runStatus: ActiveOrTerminalRunStatus,
  wireMode: 'legacy-single' | 'batch',
  batchAllowedSet: ReadonlySet<BrowserOSImportItem>,
  totalEntries: number,
  progress: BrowserOSImportProgress | undefined,
  canRetryCapability: boolean,
  isTerminalAndCompletable: boolean,
  excludedRetrySet: ReadonlySet<string>,
): RunEntryView {
  const source = sourceById.get(result.sourceId)
  const committed = committedById.get(result.sourceId)
  const label = source
    ? sourceDisplayLabel(source)
    : (committed?.label ?? result.displayName)
  const accountName = source?.accountName ?? committed?.accountName ?? ''
  const rawItems = result.items ?? []
  const hasItemOutcomes = rawItems.length > 0
  const {
    succeededItems,
    emptyItems,
    failedItems,
    skippedItems,
    cancelledItems,
    pendingItems,
  } = partitionItemResults(rawItems, wireMode, batchAllowedSet)

  const retainedInterruptedItems = [...failedItems, ...cancelledItems].filter(
    (item) => (item.importedCount ?? 0) > 0,
  )
  const destinationRetained = resolveDestinationRetained(
    result,
    hasItemOutcomes,
    succeededItems.length,
    retainedInterruptedItems.length,
  )

  const isAllEmpty = hasItemOutcomes
    ? emptyItems.length > 0 &&
      succeededItems.length === 0 &&
      failedItems.length === 0 &&
      skippedItems.length === 0 &&
      cancelledItems.length === 0 &&
      pendingItems.length === 0
    : result.status === 'succeeded' && result.destination?.retained === false

  const hasImportedLogins =
    wireMode === 'batch'
      ? false
      : hasItemOutcomes
        ? succeededItems.some((item) => isLoginItem(item.item))
        : totalEntries === 1 &&
          (result.status === 'succeeded' || runStatus === 'succeeded') &&
          (progress?.completedItems.some(isLoginItem) ?? false)

  const needsManualSignIn =
    wireMode === 'batch'
      ? false
      : hasItemOutcomes
        ? [...failedItems, ...skippedItems, ...cancelledItems].some((item) =>
            isLoginItem(item.item),
          )
        : (result.status === 'failed' || result.status === 'cancelled') &&
          (committed?.items.some(isLoginItem) ?? false)

  const retryable =
    wireMode === 'batch' &&
    canRetryCapability &&
    isTerminalAndCompletable &&
    (result.status === 'partial' ||
      result.status === 'failed' ||
      result.status === 'cancelled') &&
    hasRetryableBatchItems(
      result,
      hasItemOutcomes,
      [...failedItems, ...cancelledItems, ...pendingItems],
      batchAllowedSet,
    )

  return {
    sourceId: result.sourceId,
    displayName:
      result.displayName ||
      source?.displayName ||
      committed?.displayName ||
      result.sourceId,
    label,
    accountName,
    status: result.status,
    ...(result.destination ? { destination: result.destination } : {}),
    destinationRetained,
    ...(result.error ? { error: result.error } : {}),
    hasItemOutcomes,
    succeededItems,
    emptyItems,
    failedItems,
    skippedItems,
    cancelledItems,
    retainedInterruptedItems,
    pendingItems,
    isAllEmpty,
    hasImportedLogins,
    needsManualSignIn,
    retryable,
    retrySelected: retryable && !excludedRetrySet.has(result.sourceId),
  }
}

function resolveActiveRunStatus(
  model: OnboardingSessionModel,
  effectiveResults: readonly BrowserOSImportSourceResult[],
): ActiveOrTerminalRunStatus | null {
  if (model.state.status === 'importing') return 'importing'
  if (isTerminalRunStatus(model.state.status)) return model.state.status
  if (
    model.state.status === 'completed' &&
    (effectiveResults.length > 0 ||
      model.lastTerminalRunStatus !== null ||
      model.committedAttempt !== null)
  ) {
    return deriveStatusFromResults(
      effectiveResults,
      model.lastTerminalRunStatus ?? 'succeeded',
    )
  }
  return null
}

function buildImportSummary(
  entries: readonly RunEntryView[],
  runStatus: ActiveOrTerminalRunStatus,
  wireMode: 'legacy-single' | 'batch',
  batchAllowedSet: ReadonlySet<BrowserOSImportItem>,
  effectiveProgress: BrowserOSImportProgress | undefined,
  state: BrowserOSOnboardingState,
): ImportSummaryView {
  const anyHasItemOutcomes = entries.some((entry) => entry.hasItemOutcomes)
  const rawSucceededItems = anyHasItemOutcomes
    ? dedupeItems(
        entries.flatMap((entry) =>
          entry.succeededItems.map((item) => item.item),
        ),
      )
    : dedupeItems(effectiveProgress?.completedItems ?? [])
  const summarySucceededItems =
    wireMode === 'batch'
      ? rawSucceededItems.filter((item) => batchAllowedSet.has(item))
      : rawSucceededItems

  return {
    succeededItems: summarySucceededItems,
    succeededCategoryCount: summarySucceededItems.length,
    hasImportedLogins:
      wireMode === 'batch' ? false : summarySucceededItems.some(isLoginItem),
    isAllEmpty:
      entries.length > 0 && entries.every((entry) => entry.isAllEmpty),
    wasCancelled:
      runStatus === 'cancelled' ||
      state.error?.code === 'import_cancelled' ||
      entries.some(
        (entry) =>
          entry.status === 'cancelled' || entry.cancelledItems.length > 0,
      ),
    hasRetainedInterruptedData: entries.some(
      (entry) =>
        entry.retainedInterruptedItems.length > 0 ||
        ((entry.status === 'failed' || entry.status === 'cancelled') &&
          entry.destinationRetained),
    ),
    batchExcludedSensitiveData: wireMode === 'batch',
    createdNewProfileCount: entries.filter((entry) =>
      didEntryCreateNewProfile(entry),
    ).length,
    succeededEntryCount: entries.filter((e) => e.status === 'succeeded').length,
    partialEntryCount: entries.filter((e) => e.status === 'partial').length,
    failedEntryCount: entries.filter((e) => e.status === 'failed').length,
    cancelledEntryCount: entries.filter((e) => e.status === 'cancelled').length,
    retryableSourceIds: entries
      .filter((entry) => entry.retryable)
      .map((entry) => entry.sourceId),
    selectedRetrySourceIds: entries
      .filter((entry) => entry.retrySelected)
      .map((entry) => entry.sourceId),
  }
}

function entryNeedsKeychainOnReload(
  entry: RunEntryView,
  sourceById: ReadonlyMap<string, BrowserOSImportSource>,
  committedById: ReadonlyMap<string, CommittedImportEntry>,
): boolean {
  if (entry.status !== 'importing' && entry.status !== 'queued') return false
  if (
    !isSourceChromeForEntry(
      entry.sourceId,
      entry.displayName,
      sourceById,
      committedById,
    )
  ) {
    return false
  }
  if (entry.hasItemOutcomes) {
    return entry.pendingItems.some((item) => isLoginItem(item.item))
  }
  return (
    sourceById.get(entry.sourceId)?.supportedItems.some(isLoginItem) ?? false
  )
}

function buildRunProgress(
  entries: readonly RunEntryView[],
  entryCount: number,
  effectiveProgress: BrowserOSImportProgress | undefined,
  committedAttempt: CommittedImportAttempt | null,
): ImportRunView['progress'] {
  const currentEntry =
    (effectiveProgress?.currentSourceId
      ? entries.find(
          (entry) => entry.sourceId === effectiveProgress.currentSourceId,
        )
      : undefined) ??
    entries.find((entry) => entry.status === 'importing') ??
    (entries.length === 1 ? entries[0] : undefined)

  const finishedItems = currentEntry?.hasItemOutcomes
    ? currentEntry.succeededItems.length +
      currentEntry.emptyItems.length +
      currentEntry.failedItems.length +
      currentEntry.skippedItems.length +
      currentEntry.cancelledItems.length
    : (effectiveProgress?.completedItems.length ?? 0)

  const totalItems =
    effectiveProgress?.totalItems ??
    (currentEntry?.hasItemOutcomes
      ? finishedItems + currentEntry.pendingItems.length
      : (committedAttempt?.entries[0]?.items.length ?? 0))

  const completedSources =
    effectiveProgress?.completedSources ??
    entries.filter(
      (entry) => entry.status !== 'queued' && entry.status !== 'importing',
    ).length

  const currentSourceId =
    effectiveProgress?.currentSourceId ?? currentEntry?.sourceId
  const currentSourceName =
    effectiveProgress?.currentSourceName ?? currentEntry?.displayName

  return {
    finishedItems,
    succeededItems:
      effectiveProgress?.completedItems.length ??
      currentEntry?.succeededItems.length ??
      0,
    totalItems,
    completedSources,
    totalSources: effectiveProgress?.totalSources ?? entryCount,
    ...(currentSourceId ? { currentSourceId } : {}),
    ...(currentSourceName ? { currentSourceName } : {}),
    ...(effectiveProgress?.currentItem
      ? { currentItem: effectiveProgress.currentItem }
      : {}),
  }
}

function resolveWireMode(
  model: OnboardingSessionModel,
  rawResults: readonly BrowserOSImportSourceResult[],
): 'legacy-single' | 'batch' {
  if (model.committedAttempt) return model.committedAttempt.wireMode
  if (
    rawResults.length > 1 ||
    rawResults.some((entry) => entry.destination !== undefined)
  ) {
    return 'batch'
  }
  return 'legacy-single'
}

function resolveAttemptedIncludesLogins(
  wireMode: 'legacy-single' | 'batch',
  committedAttempt: CommittedImportAttempt | null,
  entries: readonly RunEntryView[],
  summary: ImportSummaryView,
): boolean {
  if (wireMode === 'batch') return false
  if (committedAttempt) return committedAttempt.includesLogins
  if (summary.hasImportedLogins) return true
  return entries.some((entry) =>
    [
      ...entry.succeededItems,
      ...entry.emptyItems,
      ...entry.failedItems,
      ...entry.skippedItems,
      ...entry.cancelledItems,
      ...entry.pendingItems,
    ].some((item) => isLoginItem(item.item)),
  )
}

function canEditRunSelection(
  mode: 'single' | 'batch',
  wireMode: 'legacy-single' | 'batch',
  runStatus: ActiveOrTerminalRunStatus,
  canStartBatch: boolean,
  isTerminalAndActive: boolean,
  isAllEmpty: boolean,
): boolean {
  if (!isTerminalAndActive) return false
  if (mode === 'single' || wireMode === 'legacy-single') {
    return runStatus === 'failed'
  }
  return (
    canStartBatch &&
    (runStatus === 'failed' ||
      runStatus === 'cancelled' ||
      runStatus === 'partial' ||
      isAllEmpty)
  )
}

function buildRunView(
  model: OnboardingSessionModel,
  mode: 'single' | 'batch',
  platform: HostPlatform,
  capabilities: DerivedCapabilities,
  canStartBatch: boolean,
  setupActive: boolean,
): ImportRunView | null {
  if (model.editingAfterTerminal) return null

  const effectiveResults =
    model.state.results && model.state.results.length > 0
      ? model.state.results
      : model.state.status === 'completed'
        ? (model.lastRunResults ?? [])
        : []
  const effectiveProgress =
    model.state.progress ??
    (model.state.status === 'completed' ? model.lastRunProgress : undefined)

  const runStatus = resolveActiveRunStatus(model, effectiveResults)
  if (runStatus === null) return null

  const sourceById = new Map(
    model.state.sources.map((source) => [source.id, source]),
  )
  const committedById = new Map(
    (model.committedAttempt?.entries ?? []).map((entry) => [
      entry.sourceId,
      entry,
    ]),
  )

  const rawResults: readonly BrowserOSImportSourceResult[] =
    effectiveResults.length > 0
      ? effectiveResults
      : (model.committedAttempt?.entries ?? []).map((entry) => ({
          sourceId: entry.sourceId,
          displayName: entry.displayName,
          status: runStatus,
          ...(entry.destination ? { destination: entry.destination } : {}),
        }))

  const wireMode = resolveWireMode(model, rawResults)
  const batchAllowedSet = new Set(resolveBatchAllowedItems(model.state))
  const isTerminalAndActive =
    runStatus !== 'importing' &&
    model.state.status !== 'completed' &&
    !setupActive
  const excludedRetrySet = new Set(model.excludedRetrySourceIds)

  const entries = rawResults.map((result) =>
    buildRunEntryView(
      result,
      sourceById,
      committedById,
      runStatus,
      wireMode,
      batchAllowedSet,
      rawResults.length,
      effectiveProgress,
      capabilities.retryImport,
      isTerminalAndActive,
      excludedRetrySet,
    ),
  )

  const entryCount =
    entries.length > 0 ? entries.length : (effectiveProgress?.totalSources ?? 1)
  const summary = buildImportSummary(
    entries,
    runStatus,
    wireMode,
    batchAllowedSet,
    effectiveProgress,
    model.state,
  )

  const runKeychainNotice =
    wireMode === 'batch'
      ? makeKeychainNotice(platform, 0, false)
      : model.committedAttempt
        ? model.committedAttempt.keychainNotice
        : makeKeychainNotice(
            platform,
            entries.filter((entry) =>
              entryNeedsKeychainOnReload(entry, sourceById, committedById),
            ).length,
            false,
          )

  // Batch retries only rerun non-sensitive items (`history`, `bookmarks`), so they never prompt Keychain.
  const retryKeychainNotice = makeKeychainNotice(platform, 0, false)

  return {
    status: runStatus,
    wireMode,
    entryCount,
    attemptedIncludesLogins: resolveAttemptedIncludesLogins(
      wireMode,
      model.committedAttempt,
      entries,
      summary,
    ),
    keychainNotice: runKeychainNotice,
    retryKeychainNotice,
    cancelling: model.cancelling,
    canCancel:
      capabilities.cancelImport &&
      runStatus === 'importing' &&
      !model.cancelling &&
      !setupActive,
    canRetryImport:
      capabilities.retryImport &&
      isTerminalAndActive &&
      summary.selectedRetrySourceIds.length > 0,
    canEditSelection: canEditRunSelection(
      mode,
      wireMode,
      runStatus,
      canStartBatch,
      isTerminalAndActive,
      summary.isAllEmpty,
    ),
    autoContinuePending: model.autoContinuePending,
    progress: buildRunProgress(
      entries,
      entryCount,
      effectiveProgress,
      model.committedAttempt,
    ),
    entries,
    summary,
    ...(model.state.error &&
    runStatus === 'failed' &&
    !isRejectionErrorOnState(model.state)
      ? { error: model.state.error }
      : {}),
  }
}

export function projectOnboardingView(
  model: OnboardingSessionModel,
): OnboardingView {
  const capabilities = readCapabilities(model.state)
  const mode = resolveMode(capabilities)
  const platform = resolvePlatform(model.state, model.fallbackPlatform)
  const setupActive = isSetupActiveState(model.state.setupState)
  const canStartBatch = resolveCanStartBatch(model.state, mode)
  const phase = resolvePhase(model, setupActive)
  const resumeRoute = resolveResumeRoute(model, phase, setupActive)
  const picker = buildPickerView(
    model,
    phase,
    mode,
    platform,
    capabilities,
    canStartBatch,
    setupActive,
  )
  const run = buildRunView(
    model,
    mode,
    platform,
    capabilities,
    canStartBatch,
    setupActive,
  )

  return {
    phase,
    resumeRoute,
    hydratedFromReload: model.hydratedFromReload,
    mode,
    platform,
    isMock: model.isMock,
    ...(model.state.currentProfile?.name !== undefined
      ? { currentProfileName: model.state.currentProfile.name }
      : {}),
    canStartBatch,
    capabilities,
    picker,
    run,
    setup: {
      ...(model.state.setupState !== undefined
        ? { state: model.state.setupState }
        : {}),
      active: setupActive,
      failed: model.state.setupState === 'failed',
      canComplete:
        model.state.status !== 'importing' &&
        !model.completionRequested &&
        !setupActive,
      canRetrySetup: model.state.setupState === 'failed',
    },
    ...(isRejectionErrorOnState(model.state) && model.state.error
      ? { rejectionError: model.state.error }
      : {}),
  }
}

function reject(
  model: OnboardingSessionModel,
  reason: DispatchRejection,
): IntentExecution {
  return {
    result: { ok: false, reason },
    model,
    command: null,
    changed: false,
    shouldFlush: false,
    cancelAutoContinue: false,
  }
}

function acceptLocal(
  model: OnboardingSessionModel,
  changed = true,
): IntentExecution {
  return {
    result: { ok: true },
    model,
    command: null,
    changed,
    shouldFlush: false,
    cancelAutoContinue: false,
  }
}

function handleToggleSource(
  model: OnboardingSessionModel,
  view: OnboardingView,
  sourceId: string,
): IntentExecution {
  if (view.picker.locked) return reject(model, 'locked')

  const source = model.state.sources.find((item) => item.id === sourceId)
  if (!source) return reject(model, 'unknown_source')

  const row = view.picker.rows.find((item) => item.sourceId === sourceId)
  if (!row) return reject(model, 'unknown_source')

  if (view.mode === 'single') {
    if (row.offeredItems.length === 0) return reject(model, 'empty_items')
    if (model.draft.entries[sourceId] !== undefined) {
      return acceptLocal(
        {
          ...model,
          draft: {
            ...model.draft,
            hasUserTouchedDraft: true,
            pendingManagedConfirmationSourceId: null,
          },
        },
        !model.draft.hasUserTouchedDraft,
      )
    }
    return acceptLocal({
      ...model,
      draft: {
        entries: {
          [sourceId]: {
            sourceId,
            customItems: null,
            destination: { kind: 'current' },
            explicitNew: false,
            managedConfirmed: false,
          },
        },
        hasInitializedSelection: true,
        hasUserTouchedDraft: true,
        pendingManagedConfirmationSourceId: null,
      },
    })
  }

  const existing = model.draft.entries[sourceId]
  if (existing) {
    const remaining: Record<string, DraftEntry> = {}
    for (const [id, entry] of Object.entries(model.draft.entries)) {
      if (id !== sourceId) remaining[id] = entry
    }
    const enforced = enforceDestinationPolicyOnMap(
      remaining,
      model.state.sources,
      model.policy,
      existing.destination.kind === 'current',
    )
    return acceptLocal({
      ...model,
      draft: {
        entries: enforced,
        hasInitializedSelection: true,
        hasUserTouchedDraft: true,
        pendingManagedConfirmationSourceId:
          model.draft.pendingManagedConfirmationSourceId === sourceId
            ? null
            : model.draft.pendingManagedConfirmationSourceId,
      },
    })
  }

  if (row.disabledReason === 'no_supported_items') {
    return reject(model, 'empty_items')
  }
  if (view.picker.atMaxEntries) return reject(model, 'over_max_entries')

  if (source.isManaged) {
    return acceptLocal({
      ...model,
      draft: {
        ...model.draft,
        pendingManagedConfirmationSourceId: sourceId,
      },
    })
  }

  const destination: BrowserOSImportDestination =
    view.picker.selectedCount === 0 ? { kind: 'current' } : { kind: 'new' }

  return acceptLocal({
    ...model,
    draft: {
      entries: {
        ...model.draft.entries,
        [sourceId]: {
          sourceId,
          customItems: null,
          destination,
          explicitNew: false,
          managedConfirmed: false,
        },
      },
      hasInitializedSelection: true,
      hasUserTouchedDraft: true,
      pendingManagedConfirmationSourceId: null,
    },
  })
}

function handleConfirmManaged(
  model: OnboardingSessionModel,
  view: OnboardingView,
  sourceId: string,
): IntentExecution {
  if (view.picker.locked) return reject(model, 'locked')
  if (view.mode !== 'batch') return reject(model, 'capability_unavailable')

  const row = view.picker.rows.find((item) => item.sourceId === sourceId)
  if (!row) return reject(model, 'unknown_source')
  if (row.disabledReason === 'no_supported_items') {
    return reject(model, 'empty_items')
  }

  const existing = model.draft.entries[sourceId]
  if (existing) {
    return acceptLocal({
      ...model,
      draft: {
        ...model.draft,
        entries: {
          ...model.draft.entries,
          [sourceId]: {
            ...existing,
            managedConfirmed: true,
          },
        },
        hasUserTouchedDraft: true,
        pendingManagedConfirmationSourceId:
          model.draft.pendingManagedConfirmationSourceId === sourceId
            ? null
            : model.draft.pendingManagedConfirmationSourceId,
      },
    })
  }

  if (view.picker.atMaxEntries) {
    return reject(model, 'over_max_entries')
  }

  const destination: BrowserOSImportDestination =
    view.picker.selectedCount === 0 ? { kind: 'current' } : { kind: 'new' }

  return acceptLocal({
    ...model,
    draft: {
      entries: {
        ...model.draft.entries,
        [sourceId]: {
          sourceId,
          customItems: null,
          destination,
          explicitNew: false,
          managedConfirmed: true,
        },
      },
      hasInitializedSelection: true,
      hasUserTouchedDraft: true,
      pendingManagedConfirmationSourceId: null,
    },
  })
}

function handleToggleItem(
  model: OnboardingSessionModel,
  view: OnboardingView,
  sourceId: string,
  item: BrowserOSImportItem,
): IntentExecution {
  if (view.picker.locked) return reject(model, 'locked')

  const row = view.picker.rows.find(
    (candidate) => candidate.sourceId === sourceId,
  )
  if (!row) return reject(model, 'unknown_source')

  const existing = model.draft.entries[sourceId]
  if (!existing) return reject(model, 'no_sources_selected')
  if (!row.offeredItems.includes(item)) {
    return reject(model, 'unsupported_item')
  }

  const current = row.selectedItems
  const nextItems = current.includes(item)
    ? current.filter((candidate) => candidate !== item)
    : row.offeredItems.filter(
        (candidate) => candidate === item || current.includes(candidate),
      )

  return acceptLocal({
    ...model,
    draft: {
      ...model.draft,
      entries: {
        ...model.draft.entries,
        [sourceId]: {
          ...existing,
          customItems: nextItems,
        },
      },
      hasUserTouchedDraft: true,
    },
  })
}

function handleSetDestination(
  model: OnboardingSessionModel,
  view: OnboardingView,
  sourceId: string,
  destination: BrowserOSImportDestination,
): IntentExecution {
  if (view.picker.locked) return reject(model, 'locked')
  if (view.mode !== 'batch') return reject(model, 'capability_unavailable')

  const sourceExists = model.state.sources.some((s) => s.id === sourceId)
  if (!sourceExists) return reject(model, 'unknown_source')

  const existing = model.draft.entries[sourceId]
  if (!existing) return reject(model, 'no_sources_selected')

  if (destination.kind === 'current') {
    const nextEntries: Record<string, DraftEntry> = {}
    for (const [id, entry] of Object.entries(model.draft.entries)) {
      if (id === sourceId) {
        nextEntries[id] = {
          ...entry,
          destination: { kind: 'current' },
          explicitNew: false,
        }
      } else if (entry.destination.kind === 'current') {
        nextEntries[id] = {
          ...entry,
          destination: { kind: 'new' },
          explicitNew: false,
        }
      } else {
        nextEntries[id] = entry
      }
    }
    return acceptLocal({
      ...model,
      draft: {
        ...model.draft,
        entries: nextEntries,
        hasUserTouchedDraft: true,
      },
    })
  }

  if (
    model.policy.destinationPolicy === 'exactly-one-current' &&
    existing.destination.kind === 'current'
  ) {
    return reject(model, 'destination_policy_violation')
  }

  const nextDestination: BrowserOSImportDestination =
    destination.profileName !== undefined
      ? { kind: 'new', profileName: destination.profileName }
      : { kind: 'new' }

  return acceptLocal({
    ...model,
    draft: {
      ...model.draft,
      entries: {
        ...model.draft.entries,
        [sourceId]: {
          ...existing,
          destination: nextDestination,
          explicitNew: true,
        },
      },
      hasUserTouchedDraft: true,
    },
  })
}

function handleSubmitImport(
  model: OnboardingSessionModel,
  view: OnboardingView,
): IntentExecution {
  if (view.picker.submitBlockers.length > 0) {
    return reject(model, view.picker.submitBlockers[0])
  }
  if (view.picker.locked) {
    return reject(model, 'locked')
  }

  const selectedRows = view.picker.selectedRows

  if (view.picker.isBatchImport) {
    const batchAllowedSet = new Set(resolveBatchAllowedItems(model.state))
    const sanitizedBatchRows = selectedRows.map((row) => ({
      row,
      items: row.selectedItems.filter((item) => batchAllowedSet.has(item)),
    }))
    if (sanitizedBatchRows.some((entry) => entry.items.length === 0)) {
      return reject(model, 'empty_items')
    }

    const wireEntries: BrowserOSBatchImportEntry[] = sanitizedBatchRows.map(
      ({ row, items }) => {
        const destination: BrowserOSImportDestination =
          row.destination?.kind === 'new'
            ? row.destination.profileName?.trim()
              ? { kind: 'new', profileName: row.destination.profileName.trim() }
              : { kind: 'new' }
            : { kind: 'current' }
        return {
          sourceId: row.sourceId,
          items,
          destination,
          ...(row.isManaged ? { managedConfirmed: true as const } : {}),
        }
      },
    )

    const committedEntries: CommittedImportEntry[] = sanitizedBatchRows.map(
      ({ row, items }) => {
        const destKind = row.destination?.kind ?? 'current'
        const destProfileName =
          destKind === 'current'
            ? model.state.currentProfile?.name || 'Default'
            : row.previewDestinationName || row.label
        return {
          sourceId: row.sourceId,
          displayName: row.displayName,
          label: row.label,
          browserName: row.browserName,
          accountName: row.accountName,
          items,
          destination: {
            kind: destKind,
            profileName: destProfileName,
            retained: false,
          },
        }
      },
    )

    const first = committedEntries[0]
    const optimisticResults: BrowserOSImportSourceResult[] =
      committedEntries.map((entry, index) => ({
        sourceId: entry.sourceId,
        displayName: entry.displayName,
        status: index === 0 ? 'importing' : 'queued',
        destination: entry.destination,
        ...(view.capabilities.itemOutcomes
          ? {
              items: entry.items.map((item) => ({
                item,
                status: 'pending' as const,
              })),
            }
          : {}),
      }))

    const optimisticState: BrowserOSOnboardingState = {
      ...model.state,
      status: 'importing',
      canStartBatch: false,
      error: undefined,
      progress: {
        currentSourceId: first.sourceId,
        currentSourceName: first.displayName,
        currentItem: first.items[0],
        completedItems: [],
        totalItems: first.items.length,
        completedSources: 0,
        totalSources: committedEntries.length,
      },
      results: optimisticResults,
    }

    const batchKeychainNotice = makeKeychainNotice(view.platform, 0, false)
    const attempt: CommittedImportAttempt = {
      wireMode: 'batch',
      entries: committedEntries,
      includesLogins: false,
      keychainNotice: batchKeychainNotice,
    }

    return {
      result: { ok: true },
      model: {
        ...model,
        state: optimisticState,
        hasLocalActivity: true,
        committedAttempt: attempt,
        previousCommittedAttempt: model.committedAttempt,
        optimisticSubmission: true,
        excludedRetrySourceIds: [],
        cancelling: false,
        editingAfterTerminal: false,
        autoContinuePending: false,
      },
      command: {
        kind: 'START_BATCH_IMPORT',
        request: { entries: wireEntries },
      },
      changed: true,
      shouldFlush: true,
      cancelAutoContinue: true,
      diagnostic: {
        kind: 'import_submitted',
        wireMode: 'batch',
        entryCount: wireEntries.length,
        managedCount: selectedRows.filter((row) => row.isManaged).length,
        chromeLoginPromptCount: 0,
      },
    }
  }

  // Single-profile flow (`START_IMPORT`): used for P-old-native and for 1 selected source -> current on P-new.
  const target = selectedRows[0]
  const includesLogins = target.hasLoginsSelected
  const committedEntry: CommittedImportEntry = {
    sourceId: target.sourceId,
    displayName: target.displayName,
    label: target.label,
    browserName: target.browserName,
    accountName: target.accountName,
    items: [...target.selectedItems],
  }
  const optimisticState: BrowserOSOnboardingState = {
    ...model.state,
    status: 'importing',
    error: undefined,
    progress: {
      currentSourceId: target.sourceId,
      currentSourceName: target.displayName,
      currentItem: target.selectedItems[0],
      completedItems: [],
      totalItems: target.selectedItems.length,
    },
    results: [],
  }
  const attempt: CommittedImportAttempt = {
    wireMode: 'legacy-single',
    entries: [committedEntry],
    includesLogins,
    keychainNotice: view.picker.keychainNotice,
  }

  return {
    result: { ok: true },
    model: {
      ...model,
      state: optimisticState,
      hasLocalActivity: true,
      committedAttempt: attempt,
      previousCommittedAttempt: model.committedAttempt,
      optimisticSubmission: true,
      excludedRetrySourceIds: [],
      cancelling: false,
      editingAfterTerminal: false,
      autoContinuePending: false,
    },
    command: {
      kind: 'START_IMPORT',
      request: {
        sourceId: target.sourceId,
        items: [...target.selectedItems],
      },
    },
    changed: true,
    shouldFlush: true,
    cancelAutoContinue: true,
    diagnostic: {
      kind: 'import_submitted',
      wireMode: 'legacy-single',
      entryCount: 1,
      managedCount: target.isManaged ? 1 : 0,
      chromeLoginPromptCount: view.picker.keychainNotice.expectedPromptCount,
    },
  }
}

function handleRetryImport(
  model: OnboardingSessionModel,
  view: OnboardingView,
  explicitSourceIds: readonly string[] | undefined,
): IntentExecution {
  if (!view.capabilities.retryImport) {
    return reject(model, 'capability_unavailable')
  }
  if (view.setup.active) return reject(model, 'setup_active')
  if (model.state.status === 'importing') return reject(model, 'importing')
  if (!view.run) return reject(model, 'no_retryable_entries')

  const retryable = view.run.summary.retryableSourceIds
  if (retryable.length === 0) return reject(model, 'no_retryable_entries')

  const targetSourceIds =
    explicitSourceIds !== undefined
      ? retryable.filter((id) => new Set(explicitSourceIds).has(id))
      : [...view.run.summary.selectedRetrySourceIds]

  if (targetSourceIds.length === 0) {
    return reject(model, 'no_retryable_entries')
  }

  const batchAllowedSet = new Set(resolveBatchAllowedItems(model.state))
  const targetSet = new Set(targetSourceIds)
  const firstRetriedId = targetSourceIds[0]
  const existingResults = model.state.results ?? []
  const optimisticResults: BrowserOSImportSourceResult[] = existingResults.map(
    (entry) => {
      if (!targetSet.has(entry.sourceId)) return entry
      const nextItems = entry.items?.map((item) =>
        item.status === 'succeeded' ||
        item.status === 'empty' ||
        (item.importedCount ?? 0) > 0 ||
        !batchAllowedSet.has(item.item) ||
        item.reason === 'unsupported'
          ? item
          : { item: item.item, status: 'pending' as const },
      )
      return {
        sourceId: entry.sourceId,
        displayName: entry.displayName,
        status: entry.sourceId === firstRetriedId ? 'importing' : 'queued',
        ...(entry.destination ? { destination: entry.destination } : {}),
        ...(nextItems ? { items: nextItems } : {}),
      }
    },
  )

  const firstRetried = optimisticResults.find((entry) =>
    targetSet.has(entry.sourceId),
  )
  const firstPendingItem = firstRetried?.items?.find(
    (item) => item.status === 'pending',
  )?.item
  const firstSucceededItems = (firstRetried?.items ?? [])
    .filter(
      (item) => item.status === 'succeeded' && batchAllowedSet.has(item.item),
    )
    .map((item) => item.item)

  const optimisticState: BrowserOSOnboardingState = {
    ...model.state,
    status: 'importing',
    error: undefined,
    progress: {
      ...(firstRetried ? { currentSourceId: firstRetried.sourceId } : {}),
      ...(firstRetried ? { currentSourceName: firstRetried.displayName } : {}),
      ...(firstPendingItem ? { currentItem: firstPendingItem } : {}),
      completedItems: firstSucceededItems,
      totalItems: firstRetried?.items?.length ?? 0,
      completedSources: optimisticResults.filter(
        (entry) => entry.status === 'succeeded',
      ).length,
      totalSources: optimisticResults.length,
    },
    results: optimisticResults,
  }

  const sourceById = new Map(
    model.state.sources.map((source) => [source.id, source]),
  )
  const retryNotice = makeKeychainNotice(view.platform, 0, false)

  const committedAttempt: CommittedImportAttempt = {
    wireMode: 'batch',
    entries:
      model.committedAttempt?.entries ??
      view.run.entries.map((entry) => ({
        sourceId: entry.sourceId,
        displayName: entry.displayName,
        label: entry.label,
        browserName: sourceById.get(entry.sourceId)?.browserName ?? '',
        accountName: entry.accountName,
        items: [
          ...entry.succeededItems,
          ...entry.emptyItems,
          ...entry.failedItems,
          ...entry.skippedItems,
          ...entry.cancelledItems,
          ...entry.pendingItems,
        ]
          .filter((item) => batchAllowedSet.has(item.item))
          .map((item) => item.item),
        ...(entry.destination ? { destination: entry.destination } : {}),
      })),
    includesLogins: false,
    keychainNotice: retryNotice,
  }

  return {
    result: { ok: true },
    model: {
      ...model,
      state: optimisticState,
      hasLocalActivity: true,
      committedAttempt,
      previousCommittedAttempt: model.committedAttempt,
      optimisticSubmission: true,
      excludedRetrySourceIds: [],
      cancelling: false,
      editingAfterTerminal: false,
      autoContinuePending: false,
    },
    command: {
      kind: 'RETRY_IMPORT',
      request: { sourceIds: targetSourceIds },
    },
    changed: true,
    shouldFlush: true,
    cancelAutoContinue: true,
    diagnostic: {
      kind: 'import_retry_requested',
      targetCount: targetSourceIds.length,
    },
  }
}

function handleToggleRetrySource(
  model: OnboardingSessionModel,
  view: OnboardingView,
  sourceId: string,
): IntentExecution {
  if (!view.capabilities.retryImport) {
    return reject(model, 'capability_unavailable')
  }
  if (!view.run || view.run.status === 'importing') {
    return reject(model, 'no_retryable_entries')
  }
  const entry = view.run.entries.find((item) => item.sourceId === sourceId)
  if (!entry) return reject(model, 'unknown_source')
  if (!entry.retryable) return reject(model, 'no_retryable_entries')

  const excluded = model.excludedRetrySourceIds.includes(sourceId)
    ? model.excludedRetrySourceIds.filter((id) => id !== sourceId)
    : [...model.excludedRetrySourceIds, sourceId]

  return acceptLocal({
    ...model,
    excludedRetrySourceIds: excluded,
  })
}

function executeIntent(
  model: OnboardingSessionModel,
  view: OnboardingView,
  intent: OnboardingIntent,
): IntentExecution {
  switch (intent.type) {
    case 'toggleSource':
      return handleToggleSource(model, view, intent.sourceId)
    case 'confirmManaged':
      return handleConfirmManaged(model, view, intent.sourceId)
    case 'dismissManagedConfirmation':
      return acceptLocal(
        {
          ...model,
          draft: {
            ...model.draft,
            pendingManagedConfirmationSourceId: null,
          },
        },
        model.draft.pendingManagedConfirmationSourceId !== null,
      )
    case 'toggleItem':
      return handleToggleItem(model, view, intent.sourceId, intent.item)
    case 'setDestination':
      return handleSetDestination(
        model,
        view,
        intent.sourceId,
        intent.destination,
      )
    case 'toggleRetrySource':
      return handleToggleRetrySource(model, view, intent.sourceId)
    case 'editSelection':
      if (!view.run?.canEditSelection) {
        return reject(model, 'cannot_edit_selection')
      }
      return acceptLocal({
        ...model,
        editingAfterTerminal: true,
        excludedRetrySourceIds: [],
        autoContinuePending: false,
      })
    case 'refreshSources':
      if (model.state.status === 'importing') return reject(model, 'importing')
      if (view.setup.active) return reject(model, 'setup_active')
      if (model.state.status === 'detecting') return reject(model, 'detecting')
      if (!view.picker.canRefresh) return reject(model, 'locked')
      return {
        result: { ok: true },
        model,
        command: { kind: 'REFRESH_SOURCES' },
        changed: false,
        shouldFlush: false,
        cancelAutoContinue: false,
      }
    case 'submitImport':
      return handleSubmitImport(model, view)
    case 'cancelImport':
      if (!view.capabilities.cancelImport) {
        return reject(model, 'capability_unavailable')
      }
      if (model.state.status !== 'importing') {
        return reject(model, 'not_importing')
      }
      if (model.cancelling) {
        return reject(model, 'already_cancelling')
      }
      return {
        result: { ok: true },
        model: { ...model, cancelling: true },
        command: { kind: 'CANCEL_IMPORT' },
        changed: true,
        shouldFlush: false,
        cancelAutoContinue: false,
        diagnostic: { kind: 'import_cancel_requested' },
      }
    case 'retryImport':
      return handleRetryImport(model, view, intent.sourceIds)
    case 'complete':
      if (model.state.status === 'importing') return reject(model, 'importing')
      if (model.completionRequested || view.setup.active) {
        return reject(model, 'already_completing')
      }
      return {
        result: { ok: true },
        model: {
          ...model,
          state: { ...model.state, setupState: 'preparing' },
          hasLocalActivity: true,
          completionRequested: true,
          autoContinuePending: false,
        },
        command: { kind: 'COMPLETE' },
        changed: true,
        shouldFlush: true,
        cancelAutoContinue: true,
        diagnostic: { kind: 'setup_requested', retry: false },
      }
    case 'retrySetup':
      if (model.state.setupState !== 'failed') {
        return reject(model, 'setup_not_failed')
      }
      return {
        result: { ok: true },
        model: {
          ...model,
          state: { ...model.state, setupState: 'preparing' },
          hasLocalActivity: true,
          completionRequested: true,
          autoContinuePending: false,
        },
        command: { kind: 'RETRY_SETUP' },
        changed: true,
        shouldFlush: true,
        cancelAutoContinue: true,
        diagnostic: { kind: 'setup_requested', retry: true },
      }
  }
}

export function applyIntent(
  model: OnboardingSessionModel,
  intent: OnboardingIntent,
): IntentExecution {
  const view = projectOnboardingView(model)
  const execution = executeIntent(model, view, intent)
  if (
    !execution.result.ok ||
    (intent.type === 'dismissManagedConfirmation' && !execution.changed) ||
    !isRejectionErrorOnState(execution.model.state)
  ) {
    return execution
  }
  return {
    ...execution,
    model: clearStaleRejection(execution.model),
    changed: true,
  }
}

export function reduceSessionModel(
  model: OnboardingSessionModel,
  event: OnboardingSessionEvent,
): OnboardingSessionModel {
  switch (event.type) {
    case 'snapshotReceived':
      return reduceSnapshotReceived(model, event.state)
    case 'intent':
      return applyIntent(model, event.intent).model
    case 'autoContinueChanged':
      if (model.autoContinuePending === event.pending) return model
      return { ...model, autoContinuePending: event.pending }
  }
}
