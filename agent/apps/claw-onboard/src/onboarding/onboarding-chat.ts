/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The onboarding conversation as pure data. neo walks the person through setup
 * in a short chat driven directly by `OnboardingView` (from `import-session/`)
 * and minimal local narrative state (`hi` vs `logins` + optional exit reply).
 *
 *   Hi ──Set me up──► Single source (chips) ──► [Mac heads-up] ► progress ► Done ─┐
 *    │            └── Multi-profile (pick + review) ► batchProgress ► batchSummary ├─► Setup
 *    └──Reconnect / Not now────────────────────────────────────────────────────────┘
 *
 * Keeping `buildOnboardingChat` 100% pure (zero React/DOM/globals) lets every
 * product state, reload-hydration path, and jargon check run deterministically
 * in unit tests.
 */

import {
  type ImportChip,
  importChipsForItems,
  importDoneLine,
  includesLogins,
} from './import-selection'
import {
  type ImportRunView,
  itemReasonCopy,
  type OnboardingView,
  type PickerSourceRow,
  type PickerView,
  rejectionErrorCopy,
} from './import-session/model'

/** Minimal presentation state not owned by `import-session/`. */
export interface ChatNarrative {
  readonly step: 'hi' | 'logins'
  /** The reply that ended the chat before an import ("Reconnect", "Not now"). */
  readonly exitReply?: string
}

export const initialChatNarrative: ChatNarrative = {
  step: 'hi',
}

export type ChatNarrativeEvent =
  | { readonly type: 'start' }
  | { readonly type: 'exit'; readonly reply: string }

export function chatNarrativeReducer(
  narrative: ChatNarrative,
  event: ChatNarrativeEvent,
): ChatNarrative {
  switch (event.type) {
    case 'start':
      return narrative.step === 'logins'
        ? narrative
        : { ...narrative, step: 'logins' }
    case 'exit':
      return { ...narrative, exitReply: event.reply }
  }
}

export type ChatBubble =
  | { readonly id: string; readonly kind: 'hero'; readonly instant?: boolean }
  | {
      readonly id: string
      readonly kind: 'scene'
      readonly live: boolean
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'text'
      readonly text: string
      readonly tone?: 'display' | 'quiet'
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'chips'
      readonly sourceId: string
      readonly browser: string
      readonly chips: readonly (ImportChip & { readonly on: boolean })[]
      readonly caption?: string
      readonly editable: boolean
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'profilePicker'
      readonly rows: readonly PickerSourceRow[]
      readonly pendingManaged: PickerView['pendingManagedConfirmation']
      readonly maxEntries: number | null
      readonly editable: boolean
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'batchReview'
      readonly rows: readonly PickerSourceRow[]
      readonly currentProfileName: string
      readonly editable: boolean
      readonly sensitiveExcluded: boolean
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'keychain'
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'progress'
      readonly text: string
      readonly value: number
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'batchProgress'
      readonly run: ImportRunView
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'batchSummary'
      readonly run: ImportRunView
      readonly rejectionMessage?: string
      readonly instant?: boolean
    }
  | {
      readonly id: string
      readonly kind: 'working'
      readonly text: string
      readonly instant?: boolean
    }

export interface ChatTurn {
  readonly id: string
  readonly from: 'neo' | 'you'
  bubbles: ChatBubble[]
  /** neo is still thinking (e.g. looking for browsers): show typing, no bubble. */
  readonly pending?: boolean
}

export type ChatAction =
  | 'start'
  | 'reconnect'
  | 'skip'
  | 'import'
  | 'refresh'
  | 'cancelImport'
  | 'retryFailed'
  | 'editSelection'
  | 'complete'
  | 'retrySetup'

export type DockItem =
  | {
      readonly kind: 'primary' | 'secondary' | 'quiet'
      readonly label: string
      /** Muted lead-in before a quiet label: "Already set up? Reconnect". */
      readonly prefix?: string
      readonly action: ChatAction
      readonly disabled?: boolean
    }
  | {
      readonly kind: 'profile'
      readonly sources: readonly PickerSourceRow[]
      readonly selectedId: string
    }

export interface OnboardingChat {
  /** Lit dashes in the top progress strip: Hi, Logins/Import, then Setup. */
  readonly progress: 1 | 2 | 3
  readonly turns: readonly ChatTurn[]
  readonly dock: readonly DockItem[]
}

const HI_DOCK: readonly DockItem[] = [
  {
    kind: 'quiet',
    prefix: 'Already set up?',
    label: 'Reconnect',
    action: 'reconnect',
  },
  { kind: 'primary', label: 'Set me up', action: 'start' },
]

function instantFlag(instant?: true): { readonly instant?: true } {
  return instant ? { instant } : {}
}

function hiBubbles(live: boolean, instant?: true): ChatBubble[] {
  const flag = instantFlag(instant)
  return [
    { id: 'hi-hero', kind: 'hero', ...flag },
    {
      id: 'hi-line',
      kind: 'text',
      text: 'I’m the browser your AI uses.',
      ...flag,
    },
    { id: 'hi-scene', kind: 'scene', live, ...flag },
  ]
}

function pushNeo(turns: ChatTurn[], ...bubbles: ChatBubble[]) {
  const last = turns.at(-1)
  if (last?.from === 'neo' && !last.pending) {
    last.bubbles.push(...bubbles)
    return
  }
  turns.push({ id: bubbles[0]?.id ?? 'neo', from: 'neo', bubbles })
}

function pushYou(turns: ChatTurn[], id: string, text: string) {
  turns.push({ id, from: 'you', bubbles: [{ id, kind: 'text', text }] })
}

function chipsForRow(row: PickerSourceRow) {
  return importChipsForItems(row.offeredItems).map((chip) => ({
    ...chip,
    on: row.selectedItems.includes(chip.item),
  }))
}

function singleProfileAskText(row: PickerSourceRow): string {
  return includesLogins(row.offeredItems)
    ? 'Want your AI to use your logins?'
    : `Want your ${row.browserShortName} things here?`
}

function primaryImportLabel(
  view: OnboardingView,
  isRetryAfterError: boolean,
): string {
  if (isRetryAfterError) return 'Try again'
  if (view.picker.isBatchImport) {
    return view.picker.selectedCount === 1
      ? 'Bring 1 profile'
      : `Bring ${view.picker.selectedCount} profiles`
  }
  const selected = view.picker.selectedRows[0]
  return selected?.hasLoginsSelected ? 'Bring my logins' : 'Bring them over'
}

/** Immutable user reply bubble derived strictly from `ImportRunView` so post-failure edits never rewrite history. */
function runReplyLabel(run: ImportRunView): string {
  if (run.wireMode === 'batch' || run.entryCount > 1) {
    return run.entryCount === 1
      ? 'Bring 1 profile'
      : `Bring ${run.entryCount} profiles`
  }
  return run.attemptedIncludesLogins ? 'Bring my logins' : 'Bring them over'
}

function singleProgressView(run: ImportRunView) {
  const done = run.progress.finishedItems
  const total = run.progress.totalItems
  const lead = run.attemptedIncludesLogins
    ? 'Bringing your logins…'
    : 'Bringing them over…'
  return {
    text: total > 0 ? `${lead} ${done} of ${total}` : lead,
    value: total > 0 ? Math.min(1, done / total) : 0,
  }
}

function singleFailureDetail(run: ImportRunView): string | undefined {
  if (run.error?.message) return run.error.message
  const firstFailed = run.entries[0]?.failedItems[0]
  if (firstFailed) return itemReasonCopy(firstFailed.reason, firstFailed.item)
  return undefined
}

function buildPickerDock(
  view: OnboardingView,
  showProfileChip: boolean,
  isRetryAfterError: boolean,
): DockItem[] {
  const dock: DockItem[] = [{ kind: 'quiet', label: 'Not now', action: 'skip' }]
  if (showProfileChip) {
    const selectedId =
      view.picker.selectedRows[0]?.sourceId ?? view.picker.rows[0]?.sourceId
    if (selectedId) {
      dock.push({
        kind: 'profile',
        sources: view.picker.rows,
        selectedId,
      })
    }
  }
  dock.push({
    kind: 'primary',
    label: primaryImportLabel(view, isRetryAfterError),
    action: 'import',
    disabled: !view.picker.canSubmit,
  })
  return dock
}

function importingDock(view: OnboardingView, run: ImportRunView): DockItem[] {
  if (!view.capabilities.cancelImport) return []
  if (run.cancelling) {
    return [
      {
        kind: 'secondary',
        label: 'Cancelling…',
        action: 'cancelImport',
        disabled: true,
      },
    ]
  }
  return run.canCancel
    ? [{ kind: 'secondary', label: 'Cancel', action: 'cancelImport' }]
    : []
}

function batchTerminalDock(
  view: OnboardingView,
  run: ImportRunView,
): DockItem[] {
  const anythingArrived =
    run.summary.succeededCategoryCount > 0 ||
    run.summary.succeededEntryCount > 0 ||
    run.summary.createdNewProfileCount > 0 ||
    run.summary.hasRetainedInterruptedData
  const hasRetryable =
    view.capabilities.retryImport && run.summary.retryableSourceIds.length > 0

  if (hasRetryable) {
    const dock: DockItem[] = [
      anythingArrived
        ? { kind: 'quiet', label: 'Continue', action: 'complete' }
        : { kind: 'quiet', label: 'Not now', action: 'skip' },
    ]
    if (run.canEditSelection) {
      dock.push({
        kind: 'secondary',
        label: 'Pick different profiles',
        action: 'editSelection',
      })
    }
    dock.push({
      kind: 'primary',
      label: 'Retry failed',
      action: 'retryFailed',
      disabled: !run.canRetryImport,
    })
    return dock
  }

  if (run.canEditSelection) {
    return [
      { kind: 'quiet', label: 'Not now', action: 'skip' },
      {
        kind: 'primary',
        label: 'Pick different profiles',
        action: 'editSelection',
      },
    ]
  }

  return [{ kind: 'primary', label: 'Continue', action: 'complete' }]
}

function pushFailureLines(
  turns: ChatTurn[],
  detail: string | undefined,
  flag: { readonly instant?: true },
) {
  pushNeo(turns, {
    id: 'import-failed',
    kind: 'text',
    text: 'I couldn’t bring them over.',
    ...flag,
  })
  if (detail) {
    pushNeo(turns, {
      id: 'import-error',
      kind: 'text',
      tone: 'quiet',
      text: detail,
      ...flag,
    })
  }
}

function addSucceededRun(
  turns: ChatTurn[],
  run: ImportRunView,
  rejectionMessage: string | undefined,
  suppressDock: boolean,
  flag: { readonly instant?: true },
): DockItem[] {
  if (run.wireMode === 'legacy-single') {
    pushNeo(turns, {
      id: 'import-progress',
      kind: 'progress',
      text: importDoneLine(run.summary.succeededItems, {
        isAllEmpty: run.summary.isAllEmpty,
      }),
      value: 1,
      ...flag,
    })
    if (rejectionMessage) {
      pushNeo(turns, {
        id: 'import-rejection',
        kind: 'text',
        tone: 'quiet',
        text: rejectionMessage,
        ...flag,
      })
    }
    if (suppressDock || run.autoContinuePending) return []
    return [{ kind: 'primary', label: 'Continue', action: 'complete' }]
  }

  pushNeo(turns, {
    id: 'import-batch-summary',
    kind: 'batchSummary',
    run,
    ...(rejectionMessage ? { rejectionMessage } : {}),
    ...flag,
  })
  return suppressDock
    ? []
    : [{ kind: 'primary', label: 'Continue', action: 'complete' }]
}

function addSingleFailedRun(
  turns: ChatTurn[],
  view: OnboardingView,
  run: ImportRunView,
  rejectionMessage: string | undefined,
  suppressDock: boolean,
  showProfileChipOnSingleFailure: boolean,
  flag: { readonly instant?: true },
): DockItem[] {
  pushFailureLines(turns, singleFailureDetail(run), flag)
  if (rejectionMessage) {
    pushNeo(turns, {
      id: 'import-rejection',
      kind: 'text',
      tone: 'quiet',
      text: rejectionMessage,
      ...flag,
    })
  }
  if (view.picker.requiresConfirmation) {
    pushNeo(turns, {
      id: 'import-confirm-selection',
      kind: 'text',
      tone: 'quiet',
      text: 'Pick your profile and what to bring over before trying again.',
      ...flag,
    })
    return suppressDock
      ? []
      : [
          { kind: 'quiet', label: 'Not now', action: 'skip' },
          {
            kind: 'primary',
            label: 'Review and try again',
            action: 'editSelection',
          },
        ]
  }
  return suppressDock
    ? []
    : buildPickerDock(view, showProfileChipOnSingleFailure, true)
}

function addRun(
  turns: ChatTurn[],
  view: OnboardingView,
  options: {
    readonly includeYouReply: boolean
    readonly showProfileChipOnSingleFailure: boolean
    readonly instant?: true
  },
): DockItem[] {
  const run = view.run
  if (!run) return []

  const flag = instantFlag(options.instant)
  if (options.includeYouReply) {
    pushYou(turns, 'you-import', runReplyLabel(run))
  }

  // Only single-profile macOS Chrome logins trigger Keychain; batch never does.
  if (run.keychainNotice.required) {
    pushNeo(turns, { id: 'import-keychain', kind: 'keychain', ...flag })
  }

  const suppressDock = view.setup.active || view.phase === 'setup'

  if (run.status === 'importing') {
    pushNeo(
      turns,
      run.wireMode === 'legacy-single'
        ? {
            id: 'import-progress',
            kind: 'progress',
            ...singleProgressView(run),
            ...flag,
          }
        : { id: 'import-batch-progress', kind: 'batchProgress', run, ...flag },
    )
    return suppressDock ? [] : importingDock(view, run)
  }

  const rejectionMessage =
    view.rejectionError && !suppressDock
      ? rejectionErrorCopy(view.rejectionError)
      : undefined

  if (run.status === 'succeeded') {
    return addSucceededRun(turns, run, rejectionMessage, suppressDock, flag)
  }

  if (run.status === 'failed' && run.wireMode === 'legacy-single') {
    return addSingleFailedRun(
      turns,
      view,
      run,
      rejectionMessage,
      suppressDock,
      options.showProfileChipOnSingleFailure,
      flag,
    )
  }

  pushNeo(turns, {
    id: 'import-batch-summary',
    kind: 'batchSummary',
    run,
    ...(rejectionMessage ? { rejectionMessage } : {}),
    ...flag,
  })
  return suppressDock ? [] : batchTerminalDock(view, run)
}

function addSingleV3PickerBubbles(
  turns: ChatTurn[],
  view: OnboardingView,
  editable: boolean,
  flag: { readonly instant?: true },
) {
  const row = view.picker.selectedRows[0] ?? view.picker.rows[0]
  if (!row) return
  pushNeo(
    turns,
    {
      id: 'logins-ask',
      kind: 'text',
      tone: 'display',
      text: singleProfileAskText(row),
      ...flag,
    },
    {
      id: 'logins-chips',
      kind: 'chips',
      sourceId: row.sourceId,
      browser: row.browserShortName,
      chips: chipsForRow(row),
      editable,
      ...flag,
    },
  )
}

function addMultiProfilePickerBubbles(
  turns: ChatTurn[],
  view: OnboardingView,
  editable: boolean,
  flag: { readonly instant?: true },
) {
  const soleSelected =
    view.picker.selectedCount === 1 && !view.picker.isBatchImport
      ? view.picker.selectedRows[0]
      : undefined
  const askText = soleSelected
    ? singleProfileAskText(soleSelected)
    : 'Pick which profiles to bring over.'

  pushNeo(
    turns,
    {
      id: 'logins-ask',
      kind: 'text',
      tone: 'display',
      text: askText,
      ...flag,
    },
    {
      id: 'logins-picker',
      kind: 'profilePicker',
      rows: view.picker.rows,
      pendingManaged: view.picker.pendingManagedConfirmation,
      maxEntries: view.picker.maxEntries,
      editable,
      ...flag,
    },
  )

  if (soleSelected) {
    pushNeo(turns, {
      id: 'logins-chips',
      kind: 'chips',
      sourceId: soleSelected.sourceId,
      browser: soleSelected.browserShortName,
      chips: chipsForRow(soleSelected),
      caption: view.currentProfileName
        ? `Your AI works in this profile (${view.currentProfileName}).`
        : 'Your AI works in this profile.',
      editable,
      ...flag,
    })
  } else if (view.picker.isBatchImport) {
    pushNeo(turns, {
      id: 'logins-review',
      kind: 'batchReview',
      rows: view.picker.selectedRows,
      currentProfileName: view.currentProfileName || 'Default',
      editable,
      sensitiveExcluded: view.picker.sensitiveItemsExcludedForBatch,
      ...flag,
    })
  }
}

function addLogins(
  turns: ChatTurn[],
  view: OnboardingView,
  narrative: ChatNarrative,
  options: { readonly includeYouStart: boolean; readonly instant?: true },
): DockItem[] {
  const flag = instantFlag(options.instant)
  if (options.includeYouStart) {
    pushYou(turns, 'you-start', 'Set me up')
  }

  if (!view.picker.hasSources && !view.run) {
    if (view.picker.isDetecting) {
      turns.push({ id: 'logins-wait', from: 'neo', bubbles: [], pending: true })
      return []
    }
    pushNeo(turns, {
      id: 'logins-none',
      kind: 'text',
      text: 'I didn’t find another browser to bring things from.',
      ...flag,
    })
    if (narrative.exitReply || view.setup.active) return []
    return [
      { kind: 'quiet', label: 'Look again', action: 'refresh' },
      { kind: 'primary', label: 'Continue', action: 'skip' },
    ]
  }

  const editable =
    !view.picker.locked && !narrative.exitReply && !view.setup.active
  const useSingleV3Layout =
    view.mode === 'single' ||
    (view.mode === 'batch' &&
      view.picker.rows.length === 1 &&
      !view.picker.rows[0].isManaged)

  if (useSingleV3Layout) {
    addSingleV3PickerBubbles(turns, view, editable, flag)
  } else {
    addMultiProfilePickerBubbles(turns, view, editable, flag)
  }

  if (view.run) {
    const runDock = addRun(turns, view, {
      includeYouReply: options.includeYouStart,
      showProfileChipOnSingleFailure: useSingleV3Layout,
      instant: options.instant,
    })
    return narrative.exitReply ? [] : runDock
  }

  if (view.rejectionError) {
    pushFailureLines(turns, rejectionErrorCopy(view.rejectionError), flag)
  }

  return editable
    ? buildPickerDock(view, useSingleV3Layout, Boolean(view.rejectionError))
    : []
}

/** Native prepares the product after COMPLETE and navigates on success. */
function addSetup(
  turns: ChatTurn[],
  view: OnboardingView,
  instant?: true,
): DockItem[] {
  const flag = instantFlag(instant)
  const failed = view.setup.failed
  pushNeo(turns, {
    id: failed ? 'setup-failed' : 'setup',
    kind: failed ? 'text' : 'working',
    text: failed
      ? 'Setup didn’t finish. Let’s try that again.'
      : 'Getting your cockpit ready…',
    ...flag,
  })
  return failed
    ? [{ kind: 'primary', label: 'Try again', action: 'retrySetup' }]
    : []
}

export function buildOnboardingChat(
  view: OnboardingView,
  narrative: ChatNarrative,
): OnboardingChat {
  const instant = view.hydratedFromReload ? true : undefined
  const onHi =
    narrative.step === 'hi' &&
    !narrative.exitReply &&
    view.resumeRoute === 'start'

  const turns: ChatTurn[] = [
    { id: 'hi', from: 'neo', bubbles: hiBubbles(onHi, instant) },
  ]
  if (onHi) return { progress: 1, turns, dock: HI_DOCK }

  let dock: DockItem[] = []
  if (narrative.step === 'logins') {
    dock = addLogins(turns, view, narrative, {
      includeYouStart: true,
      instant,
    })
  } else if (view.run) {
    dock =
      !view.picker.locked && view.picker.hasSources
        ? addLogins(turns, view, narrative, { includeYouStart: false, instant })
        : addRun(turns, view, {
            includeYouReply: false,
            showProfileChipOnSingleFailure: false,
            instant,
          })
  } else if (view.phase === 'picker') {
    dock = addLogins(turns, view, narrative, {
      includeYouStart: false,
      instant,
    })
  }

  if (narrative.exitReply) {
    pushYou(turns, 'you-exit', narrative.exitReply)
    dock = []
  }

  if (view.phase === 'setup') {
    dock = []
  }
  if (view.setup.active) {
    dock = addSetup(turns, view, instant)
  }

  return {
    progress: view.setup.active || view.phase === 'setup' ? 3 : 2,
    turns,
    dock,
  }
}
