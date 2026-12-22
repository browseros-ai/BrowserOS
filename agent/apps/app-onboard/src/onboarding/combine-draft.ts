/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type {
  BrowserOSImportItem,
  BrowserOSOnboardingState,
} from './browseros-onboarding-api'
import type { BrowserOSOnboardingBridge } from './browseros-onboarding-bridge'
import {
  COMBINE_ITEMS,
  type CombineItem,
  type CombineLimits,
  type CombineMemory,
  type CombinePlan,
  type CombineRun,
  type CombineSelection,
  combinableSources,
  combineSupportFor,
  planCombine,
  readCombineRun,
  recallCombine,
  selectionForRun,
} from './import-combine'
import {
  selectedSourceById,
  startImportRequestFor,
} from './onboarding-v2.helpers'
import type { Step } from './onboarding-v2.types'

export interface CombineDraft {
  active: boolean
  selection: CombineSelection
  cancelRequested: boolean
  /** Snapshot whose error is hidden because the user switched mode while it was current. */
  hiddenErrorOf: BrowserOSOnboardingState | null
  /** Tracks whether combine mode has been entered during this page's lifetime. */
  hasEntered: boolean
}

export type CombineDraftEvent =
  | {
      type: 'enter'
      preselect: string | null
      state: BrowserOSOnboardingState
    }
  | { type: 'leave'; state: BrowserOSOnboardingState }
  | { type: 'toggleSource'; sourceId: string }
  | { type: 'toggleItem'; item: CombineItem; limits: CombineLimits }
  | { type: 'adoptRun'; run: CombineRun }
  | { type: 'started' }
  | { type: 'cancelRequested' }

function isCombineItem(value: string): value is CombineItem {
  return (COMBINE_ITEMS as readonly string[]).includes(value)
}

function preselectedIdsFor(
  preselect: string | null,
  state: BrowserOSOnboardingState,
): string[] {
  if (!preselect) return []
  const support = combineSupportFor(state)
  if (support.kind === 'unsupported') return []
  const match = combinableSources(state, support.limits).find(
    (entry) => entry.source.id === preselect && !entry.managed,
  )
  return match ? [match.source.id] : []
}

/** Builds the initial combine draft, restoring combine mode and ticks from session memory. */
export function createInitialCombineDraft(
  memory: CombineMemory | null,
): CombineDraft {
  const recalled = recallCombine(memory)
  if (recalled) {
    return {
      active: true,
      selection: recalled,
      cancelRequested: false,
      hiddenErrorOf: null,
      hasEntered: true,
    }
  }
  return {
    active: false,
    selection: { sourceIds: [], items: null },
    cancelRequested: false,
    hiddenErrorOf: null,
    hasEntered: false,
  }
}

/** Pure reducer for the wizard's combine mode, profile ticks, and cancel/error state. */
export function combineDraftReducer(
  draft: CombineDraft,
  event: CombineDraftEvent,
): CombineDraft {
  switch (event.type) {
    case 'enter': {
      if (draft.active) {
        return { ...draft, hiddenErrorOf: event.state }
      }
      const selection: CombineSelection = draft.hasEntered
        ? draft.selection
        : {
            sourceIds: preselectedIdsFor(event.preselect, event.state),
            items: draft.selection.items,
          }
      return {
        ...draft,
        active: true,
        selection,
        hiddenErrorOf: event.state,
        hasEntered: true,
      }
    }
    case 'leave':
      return {
        ...draft,
        active: false,
        hiddenErrorOf: event.state,
      }
    case 'toggleSource': {
      const exists = draft.selection.sourceIds.includes(event.sourceId)
      const sourceIds = exists
        ? draft.selection.sourceIds.filter((id) => id !== event.sourceId)
        : [...draft.selection.sourceIds, event.sourceId]
      return {
        ...draft,
        selection: {
          ...draft.selection,
          sourceIds,
        },
      }
    }
    case 'toggleItem': {
      if (!isCombineItem(event.item)) return draft
      const allowed = event.limits.items
      const current =
        draft.selection.items === null
          ? [...allowed]
          : draft.selection.items.filter((item) => allowed.includes(item))
      const exists = current.includes(event.item)
      const next = exists
        ? current.filter((item) => item !== event.item)
        : COMBINE_ITEMS.filter(
            (item) => current.includes(item) || item === event.item,
          )
      return {
        ...draft,
        selection: {
          ...draft.selection,
          items: next,
        },
      }
    }
    case 'adoptRun':
      if (draft.active) return draft
      return {
        ...draft,
        active: true,
        hasEntered: true,
        selection: selectionForRun(event.run),
      }
    case 'started':
      return {
        ...draft,
        cancelRequested: false,
        hiddenErrorOf: null,
      }
    case 'cancelRequested':
      return {
        ...draft,
        cancelRequested: true,
      }
  }
}

/** Strips a stale snapshot error when the user switched modes while that snapshot was current. */
export function visibleCombineState(
  state: BrowserOSOnboardingState,
  draft: CombineDraft,
): BrowserOSOnboardingState {
  if (state === draft.hiddenErrorOf) {
    return { ...state, error: undefined }
  }
  return state
}

/** True only after Cancel was clicked and while the run snapshot is still importing. */
export function isStoppingCombine(
  state: BrowserOSOnboardingState,
  draft: CombineDraft,
): boolean {
  return draft.cancelRequested && state.status === 'importing'
}

/** Starts on the import step when combine mode was restored from session memory. */
export function initialWizardStepFor(draft: CombineDraft): Step {
  return draft.active ? 1 : 0
}

/** Latches adoption of a live or finished combine run on reload and moves Welcome to Import. */
export function resumeWizardOnCombineRun(
  state: BrowserOSOnboardingState,
  currentStep: Step,
  alreadyResumed: boolean,
  dispatch: (event: CombineDraftEvent) => void,
  setStep: (step: Step) => void,
): boolean {
  if (alreadyResumed) return true
  const run = readCombineRun(state)
  if (!run) return false
  dispatch({ type: 'adoptRun', run })
  if (currentStep === 0) setStep(1)
  return true
}

/** Plans a combine click; starts immediately when valid, returning the plan for managed confirmation. */
export function startCombineFromClick(
  state: BrowserOSOnboardingState,
  draft: CombineDraft,
  bridge: Pick<BrowserOSOnboardingBridge, 'startCombine'>,
  dispatch: (event: CombineDraftEvent) => void,
  options?: { managedConfirmed?: boolean },
): CombinePlan {
  const plan = planCombine(state, draft.selection, {
    managedConfirmed: Boolean(options?.managedConfirmed),
  })
  if (!plan.ok) return plan
  dispatch({ type: 'started' })
  bridge.startCombine(plan.request)
  return plan
}

/** Sends RETRY_IMPORT without arguments when the current combine run has retryable work. */
export function retryCombineFromClick(
  state: BrowserOSOnboardingState,
  bridge: Pick<BrowserOSOnboardingBridge, 'retryImport'>,
  dispatch: (event: CombineDraftEvent) => void,
): boolean {
  const run = readCombineRun(state)
  if (!run?.canRetry) return false
  dispatch({ type: 'started' })
  bridge.retryImport()
  return true
}

/** Sends CANCEL_IMPORT while a run is importing and marks Stopping… until a settled snapshot arrives. */
export function cancelCombineFromClick(
  state: BrowserOSOnboardingState,
  bridge: Pick<BrowserOSOnboardingBridge, 'cancelImport'>,
  dispatch: (event: CombineDraftEvent) => void,
): boolean {
  if (state.status !== 'importing') return false
  dispatch({ type: 'cancelRequested' })
  bridge.cancelImport()
  return true
}

/** Returns from a combine run that kept nothing back to the combine picker via REFRESH_SOURCES. */
export function chooseAgainFromClick(
  state: BrowserOSOnboardingState,
  bridge: Pick<BrowserOSOnboardingBridge, 'refreshSources'>,
): boolean {
  const run = readCombineRun(state)
  if (!run?.canChooseAgain) return false
  bridge.refreshSources()
  return true
}

/** Starts a one-profile import, refusing to send if combine mode or any combine run is active. */
export function startSingleImportFromClick(
  state: BrowserOSOnboardingState,
  draft: CombineDraft,
  selectedSourceId: string,
  selectedItems: readonly BrowserOSImportItem[],
  bridge: Pick<BrowserOSOnboardingBridge, 'startImport'>,
): boolean {
  if (readCombineRun(state) !== null || draft.active) return false
  const source = selectedSourceById(state.sources, selectedSourceId)
  if (!source) return false
  const request = startImportRequestFor(source, selectedItems)
  if (!request) return false
  bridge.startImport(request)
  return true
}
