/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The onboarding conversation as data. neo walks the person through setup in
 * a short chat, and the person only ever presses reply buttons.
 *
 *   Hi ──Set me up──► Logins (chips from the picked source)
 *    │                  │──Bring my logins──► [Mac heads-up] ► progress ► Done
 *    │                  └──Not now──┐                                    │
 *    └──Reconnect───────────────────┴──► "Getting your cockpit ready…" ◄─┘
 *
 * `buildOnboardingChat` is the whole flow: it turns the Chromium snapshot and
 * the person's local choices into the transcript and the reply dock. The view
 * only renders it and maps dock actions to bridge calls, so every branch
 * (Windows sources without logins, failures, setup retry) is tested here
 * without React. The page ends after the import; the cockpit carries the chat
 * on with the connected apps and the demo once native has prepared it.
 */

import type {
  BrowserOSImportItem,
  BrowserOSImportSource,
  BrowserOSOnboardingState,
  BrowserOSStartImportRequest,
} from './browseros-onboarding-api'
import {
  COMBINE_ITEMS,
  type CombinableSource,
  type CombineItem,
  type CombineLimits,
  type CombineMemory,
  type CombineRow,
  type CombineRun,
  type CombineSelection,
  combinableSources,
  combineSupportFor,
  planCombine,
  readCombineRejection,
  readCombineRun,
  recallCombine,
  selectionForRun,
} from './import-combine'
import {
  browserShortName,
  type ClientPlatform,
  defaultImportItemsForSource,
  type ImportChip,
  importChipsFor,
  importDoneLine,
  importItemLabel,
  includesLogins,
  needsMacKeychainPermission,
  offeredSource,
  sanitizeImportSelection,
  startImportRequestFor,
} from './import-selection'

/** What the person has done on this page; Chromium owns everything else. */
export interface ChatChoices {
  step: 'hi' | 'logins'
  /** The reply that ended the chat before an import ("Reconnect", "Not now"). */
  exitReply?: string
  /** Null follows Chromium's first source, so a refreshed list needs no sync. */
  sourceId: string | null
  /** Null means the picked source's defaults; reset whenever the source changes. */
  items: BrowserOSImportItem[] | null
  /** Set on the import click, so the person's reply shows before native answers. */
  importRequested: boolean
  /** Non-null: combine mode is on. Null: one-profile mode. */
  combine: CombineSelection | null
  /** Ticks made in combine mode, kept aside across mode switches for this page. */
  savedCombine?: CombineSelection | null
  /** neo asked about managed profiles and waits for a reply. */
  managedAsk: boolean
  cancelRequested: boolean
  /** Snapshot whose error is hidden because the user switched mode while it was current. */
  hiddenErrorOf: BrowserOSOnboardingState | null
}

export const initialChatChoices: ChatChoices = {
  step: 'hi',
  sourceId: null,
  items: null,
  importRequested: false,
  combine: null,
  managedAsk: false,
  cancelRequested: false,
  hiddenErrorOf: null,
}

export function createInitialChatChoices(
  memory: CombineMemory | null,
): ChatChoices {
  const recalled = recallCombine(memory)
  if (!recalled) return initialChatChoices
  return {
    ...initialChatChoices,
    step: 'logins',
    combine: recalled,
  }
}

export type ChatChoicesEvent =
  | { type: 'start' }
  | { type: 'exit'; reply: string }
  | { type: 'pickSource'; sourceId: string }
  | {
      type: 'toggleItem'
      source: BrowserOSImportSource
      item: BrowserOSImportItem
    }
  | { type: 'importRequested' }
  | {
      type: 'enterCombine'
      preselect: string | null
      state: BrowserOSOnboardingState
    }
  | { type: 'leaveCombine'; state: BrowserOSOnboardingState }
  | { type: 'toggleCombineSource'; sourceId: string }
  | { type: 'toggleCombineItem'; item: CombineItem; limits?: CombineLimits }
  | { type: 'adoptRun'; run: CombineRun }
  | { type: 'combineStarted' }
  | { type: 'askManaged' }
  | { type: 'declineManaged'; sourceIds: readonly string[] }
  | { type: 'cancelRequested' }

function preselectedCombine(
  state: BrowserOSOnboardingState,
  preselect: string | null,
): CombineSelection {
  if (!preselect) return { sourceIds: [], items: null }
  const support = combineSupportFor(state)
  if (support.kind === 'unsupported') return { sourceIds: [], items: null }
  const match = combinableSources(state, support.limits).find(
    (entry) => entry.source.id === preselect && !entry.managed,
  )
  return { sourceIds: match ? [match.source.id] : [], items: null }
}

export function chatChoicesReducer(
  choices: ChatChoices,
  event: ChatChoicesEvent,
): ChatChoices {
  switch (event.type) {
    case 'start':
      return { ...choices, step: 'logins' }
    case 'exit':
      return { ...choices, exitReply: event.reply }
    case 'pickSource':
      if (event.sourceId === choices.sourceId) return choices
      return { ...choices, sourceId: event.sourceId, items: null }
    case 'toggleItem': {
      const current = selectedItemsFor(event.source, choices)
      const items = current.includes(event.item)
        ? current.filter((item) => item !== event.item)
        : sanitizeImportSelection(event.source, [...current, event.item])
      return { ...choices, sourceId: event.source.id, items }
    }
    case 'importRequested':
      return { ...choices, importRequested: true }
    case 'enterCombine': {
      const combine =
        choices.combine ??
        choices.savedCombine ??
        preselectedCombine(event.state, event.preselect)
      return {
        ...choices,
        step: 'logins',
        importRequested: false,
        combine,
        savedCombine: null,
        managedAsk: false,
        hiddenErrorOf: event.state,
      }
    }
    case 'leaveCombine':
      return {
        ...choices,
        combine: null,
        savedCombine: choices.combine ?? choices.savedCombine ?? null,
        managedAsk: false,
        hiddenErrorOf: event.state,
      }
    case 'toggleCombineSource': {
      if (!choices.combine) return choices
      const has = choices.combine.sourceIds.includes(event.sourceId)
      const sourceIds = has
        ? choices.combine.sourceIds.filter((id) => id !== event.sourceId)
        : [...choices.combine.sourceIds, event.sourceId]
      return {
        ...choices,
        combine: { ...choices.combine, sourceIds },
        managedAsk: false,
      }
    }
    case 'toggleCombineItem': {
      if (!choices.combine) return choices
      const allowed: readonly CombineItem[] = event.limits
        ? COMBINE_ITEMS.filter((item) => event.limits?.items.includes(item))
        : COMBINE_ITEMS
      const current =
        choices.combine.items === null
          ? allowed
          : choices.combine.items.filter((item) => allowed.includes(item))
      const nextSet = new Set<CombineItem>(current)
      if (nextSet.has(event.item)) {
        nextSet.delete(event.item)
      } else if (allowed.includes(event.item)) {
        nextSet.add(event.item)
      }
      const items = COMBINE_ITEMS.filter((item) => nextSet.has(item))
      return {
        ...choices,
        combine: { ...choices.combine, items },
        managedAsk: false,
      }
    }
    case 'adoptRun':
      if (choices.combine !== null && choices.step === 'logins') return choices
      return {
        ...choices,
        step: 'logins',
        combine: choices.combine ?? selectionForRun(event.run),
      }
    case 'combineStarted':
      return { ...choices, cancelRequested: false, managedAsk: false }
    case 'askManaged':
      return { ...choices, managedAsk: true }
    case 'declineManaged': {
      if (!choices.combine) {
        return choices.managedAsk ? { ...choices, managedAsk: false } : choices
      }
      const removed = new Set(event.sourceIds)
      return {
        ...choices,
        combine: {
          ...choices.combine,
          sourceIds: choices.combine.sourceIds.filter((id) => !removed.has(id)),
        },
        managedAsk: false,
      }
    }
    case 'cancelRequested':
      return { ...choices, cancelRequested: true }
  }
}

/** Strips a snapshot's error after a mode switch made while that snapshot was current. */
export function visibleChatState(
  state: BrowserOSOnboardingState,
  choices: ChatChoices,
): BrowserOSOnboardingState {
  return state === choices.hiddenErrorOf
    ? { ...state, error: undefined }
    : state
}

function selectedSourceFor(
  sources: readonly BrowserOSImportSource[],
  choices: ChatChoices,
): BrowserOSImportSource | undefined {
  return sources.find((source) => source.id === choices.sourceId) ?? sources[0]
}

function selectedItemsFor(
  source: BrowserOSImportSource,
  choices: ChatChoices,
): BrowserOSImportItem[] {
  if (choices.items === null || choices.sourceId !== source.id) {
    return defaultImportItemsForSource(source)
  }
  return sanitizeImportSelection(source, choices.items)
}

export type ChatBubble =
  | { id: string; kind: 'hero' }
  | { id: string; kind: 'scene'; live: boolean }
  | {
      id: string
      kind: 'text'
      text: string
      tone?: 'display' | 'quiet'
      /** Live hints and combine status render immediately without hiding the dock. */
      instant?: boolean
    }
  | {
      id: string
      kind: 'chips'
      browser: string
      chips: Array<ImportChip & { on: boolean }>
      editable: boolean
    }
  | { id: string; kind: 'combine'; rows: CombineRow[]; instant?: boolean }
  | { id: string; kind: 'keychain' }
  | {
      id: string
      kind: 'progress'
      text: string
      value: number
      instant?: boolean
    }
  | { id: string; kind: 'working'; text: string }

export interface ChatTurn {
  id: string
  from: 'neo' | 'you'
  bubbles: ChatBubble[]
  /** neo is still thinking (e.g. looking for browsers): show typing, no bubble. */
  pending?: boolean
}

export type ChatAction =
  | 'start'
  | 'reconnect'
  | 'skip'
  | 'import'
  | 'refresh'
  | 'retrySetup'
  | 'cancelImport'
  | 'retryImport'
  | 'chooseAgain'
  | 'confirmManaged'
  | 'declineManaged'
  | 'continue'

export interface DockCombineOption {
  id: string
  label: string
  managed: boolean
  ticked: boolean
}

export interface DockCombineMenu {
  active: boolean
  options: DockCombineOption[]
  max: number
  limitNotice?: string
}

export type DockItem =
  | {
      kind: 'primary' | 'secondary' | 'quiet'
      label: string
      /** Muted lead-in before a quiet label: "Already set up? Reconnect". */
      prefix?: string
      action: ChatAction
      disabled?: boolean
    }
  | {
      kind: 'profile'
      sources: readonly BrowserOSImportSource[]
      selectedId: string
      combine?: DockCombineMenu
    }

export interface OnboardingChat {
  /** Lit dashes in the top progress strip: Hi, Logins, then setup. */
  progress: 1 | 2 | 3
  turns: ChatTurn[]
  dock: DockItem[]
}

export interface OnboardingChatInput {
  state: BrowserOSOnboardingState
  choices: ChatChoices
  platform: ClientPlatform
}

/** The picked source as this platform may offer it (no logins on Windows).
 * The transcript, chip toggles and the import request all go through here. */
export function chatSource({
  state,
  choices,
  platform,
}: OnboardingChatInput): BrowserOSImportSource | undefined {
  const source = selectedSourceFor(state.sources, choices)
  return source && offeredSource(source, platform)
}

/** What the import click sends; null when nothing is selected. */
export function chatImportRequest(
  input: OnboardingChatInput,
): BrowserOSStartImportRequest | null {
  const source = chatSource(input)
  if (!source) return null
  return startImportRequestFor(source, selectedItemsFor(source, input.choices))
}

type ImportOutcome = 'importing' | 'succeeded' | 'failed'

/**
 * Native can report a failure under any status (`SendFailure("ready", …)`),
 * and `completed` after setup keeps the import result only in `results`. A
 * requested import that native has not answered yet counts as importing: the
 * click commits that render (with the Mac heads-up) before it sends the
 * request, so the heads-up is on screen before macOS can prompt.
 */
function importOutcomeFor(
  state: BrowserOSOnboardingState,
  choices: ChatChoices,
): ImportOutcome | null {
  if (!choices.importRequested) return null
  if (state.status === 'succeeded') return 'succeeded'
  if (state.status === 'failed' || state.error) return 'failed'
  if (state.status === 'completed') {
    const result = state.results?.[0]?.status
    if (result === 'succeeded' || result === 'failed') return result
  }
  return 'importing'
}

const HI_BUBBLES = (live: boolean): ChatBubble[] => [
  { id: 'hi-hero', kind: 'hero' },
  { id: 'hi-line', kind: 'text', text: 'I’m the browser your AI uses.' },
  { id: 'hi-scene', kind: 'scene', live },
]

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

function progressText(
  state: BrowserOSOnboardingState,
  items: readonly BrowserOSImportItem[],
) {
  const done = state.progress?.completedItems.length ?? 0
  const total = state.progress?.totalItems ?? items.length
  const lead = includesLogins(items)
    ? 'Bringing your logins…'
    : 'Bringing them over…'
  return {
    text: total > 0 ? `${lead} ${done} of ${total}` : lead,
    value: total > 0 ? Math.min(1, done / total) : 0,
  }
}

const HI_DOCK: DockItem[] = [
  {
    kind: 'quiet',
    prefix: 'Already set up?',
    label: 'Reconnect',
    action: 'reconnect',
  },
  { kind: 'primary', label: 'Set me up', action: 'start' },
]

function isSetupActive(state: BrowserOSOnboardingState): boolean {
  return Boolean(state.setupState && state.setupState !== 'idle')
}

/** neo's ask and the chips; returns the logins dock while choices are open. */
function addLogins(turns: ChatTurn[], input: OnboardingChatInput): DockItem[] {
  const { state, choices, platform } = input
  pushYou(turns, 'you-start', 'Set me up')
  const source = chatSource(input)
  const isDetecting = state.status === 'detecting' || state.status === 'idle'

  if (!source && isDetecting) {
    turns.push({ id: 'logins-wait', from: 'neo', bubbles: [], pending: true })
    return []
  }
  if (!source) {
    pushNeo(turns, {
      id: 'logins-none',
      kind: 'text',
      text: 'I didn’t find another browser to bring things from.',
    })
    return [
      { kind: 'quiet', label: 'Look again', action: 'refresh' },
      { kind: 'primary', label: 'Continue', action: 'skip' },
    ]
  }

  const outcome = importOutcomeFor(state, choices)
  const items = selectedItemsFor(source, choices)
  const browser = browserShortName(source)
  const locked =
    outcome === 'importing' ||
    outcome === 'succeeded' ||
    Boolean(choices.exitReply) ||
    isSetupActive(state)
  pushNeo(
    turns,
    {
      id: 'logins-ask',
      kind: 'text',
      tone: 'display',
      // Without logins (always on Windows, or a profile with none saved) neo
      // asks the plainer question: there is nothing to sign the AI in with.
      text: includesLogins(source.supportedItems)
        ? 'Want your AI to use your logins?'
        : `Want your ${browser} things here?`,
    },
    {
      id: 'logins-chips',
      kind: 'chips',
      browser,
      chips: importChipsFor(source).map((chip) => ({
        ...chip,
        on: items.includes(chip.item),
      })),
      editable: !locked,
    },
  )

  const importLabel = includesLogins(items)
    ? 'Bring my logins'
    : 'Bring them over'
  if (outcome) {
    pushYou(turns, 'you-import', importLabel)
    if (needsMacKeychainPermission(platform === 'mac', source, items)) {
      pushNeo(turns, { id: 'import-keychain', kind: 'keychain' })
    }
    addImportResult(turns, state, outcome, items)
  }
  if (locked) return []
  const support = combineSupportFor(state)
  const combinable =
    support.kind === 'unsupported'
      ? []
      : combinableSources(state, support.limits)
  const profileItem: Extract<DockItem, { kind: 'profile' }> = {
    kind: 'profile',
    sources: state.sources,
    selectedId: source.id,
    ...(support.kind !== 'unsupported' && combinable.length >= 2
      ? {
          combine: {
            active: false,
            options: combinable.map((entry) => ({
              id: entry.source.id,
              label: entry.label,
              managed: entry.managed,
              ticked: false,
            })),
            max: support.limits.maxEntries,
          },
        }
      : {}),
  }
  return [
    { kind: 'quiet', label: 'Not now', action: 'skip' },
    profileItem,
    {
      kind: 'primary',
      label: outcome === 'failed' ? 'Try again' : importLabel,
      action: 'import',
      disabled: items.length === 0 || isDetecting,
    },
  ]
}

function formatSourceNames(sources: readonly CombinableSource[]): string {
  const labels = sources.map((entry) => entry.label)
  if (labels.length <= 1) return labels[0] ?? ''
  if (labels.length === 2) return `${labels[0]} and ${labels[1]}`
  return `${labels.slice(0, -1).join(', ')} and ${labels.at(-1)}`
}

function combineItemsPhrase(items: readonly CombineItem[]): string | null {
  const hasBookmarks = items.includes('bookmarks')
  const hasHistory = items.includes('history')
  if (hasBookmarks && hasHistory) return 'bookmarks and history'
  if (hasBookmarks) return 'bookmarks'
  if (hasHistory) return 'history'
  return null
}

function copiedCombineItems(run: CombineRun): CombineItem[] {
  const copied = new Set<string>()
  for (const row of run.rows) {
    for (const line of row.lines) {
      if (line.kind === 'copied') copied.add(line.item)
    }
  }
  return COMBINE_ITEMS.filter((item) => copied.has(item))
}

function combineOutcomeLine(run: CombineRun): string {
  switch (run.outcome) {
    case 'succeeded': {
      const copied = copiedCombineItems(run)
      if (copied.length === 0) return 'Done.'
      const allContributed =
        run.rows.length > 1 &&
        run.rows.every((row) =>
          copied.every((item) =>
            row.lines.some(
              (line) => line.item === item && line.kind === 'copied',
            ),
          ),
        )
      const hasBookmarks = copied.includes('bookmarks')
      const hasHistory = copied.includes('history')
      if (hasBookmarks && hasHistory) {
        return allContributed
          ? `Done. Bookmarks and history from ${run.rows.length} profiles are here.`
          : 'Done. Bookmarks and history are here.'
      }
      if (hasBookmarks) {
        return allContributed
          ? `Done. Bookmarks from ${run.rows.length} profiles are here.`
          : 'Done. Bookmarks are here.'
      }
      if (hasHistory) {
        return allContributed
          ? `Done. History from ${run.rows.length} profiles is here.`
          : 'Done. History is here.'
      }
      return 'Done.'
    }
    case 'partial':
      return "Some things didn't come over."
    case 'failed':
      return run.keptAnything
        ? "Some things didn't come over."
        : "I couldn't bring them over."
    case 'cancelled':
      return 'Stopped.'
    default:
      return run.keptAnything
        ? "Some things didn't come over."
        : "I couldn't bring them over."
  }
}

/** Combine run transcript built from the snapshot alone. */
function addCombineRun(
  turns: ChatTurn[],
  state: BrowserOSOnboardingState,
  choices: ChatChoices,
  run: CombineRun,
): DockItem[] {
  pushYou(turns, 'you-start', 'Set me up')
  const carried = new Set<string>()
  for (const row of run.rows) {
    for (const line of row.lines) {
      carried.add(line.item)
    }
  }
  const runItems = COMBINE_ITEMS.filter((item) => carried.has(item))
  pushNeo(
    turns,
    {
      id: 'logins-ask',
      kind: 'text',
      tone: 'display',
      text: 'Want your Chrome things here?',
    },
    {
      id: 'logins-chips',
      kind: 'chips',
      browser: `${run.rows.length} Chrome profiles`,
      chips: runItems.map((item) => ({
        item,
        label: importItemLabel(item),
        optional: false,
        on: true,
      })),
      editable: false,
    },
  )
  pushYou(turns, 'you-import', 'Bring them over')

  if (run.phase === 'running') {
    const settled = run.rows.filter(
      (row) => row.status !== 'queued' && row.status !== 'importing',
    ).length
    pushNeo(
      turns,
      { id: 'combine-rows', kind: 'combine', rows: run.rows, instant: true },
      {
        id: 'combine-progress',
        kind: 'progress',
        text: run.current
          ? `Bringing them over… profile ${run.current.index + 1} of ${run.rows.length}`
          : 'Bringing them over…',
        value: run.rows.length > 0 ? Math.min(1, settled / run.rows.length) : 0,
        instant: true,
      },
    )
    return [
      {
        kind: 'secondary',
        label: choices.cancelRequested ? 'Stopping…' : 'Stop',
        action: 'cancelImport',
        disabled: choices.cancelRequested,
      },
    ]
  }

  const bubbles: ChatBubble[] = [
    { id: 'combine-rows', kind: 'combine', rows: run.rows, instant: true },
    { id: 'combine-outcome', kind: 'text', text: combineOutcomeLine(run) },
  ]
  const rejection = readCombineRejection(state)
  if (rejection) {
    bubbles.push({
      id: 'combine-rejection',
      kind: 'text',
      tone: 'quiet',
      text: rejection.text,
    })
  }
  if (run.keptAnything && run.outcome !== 'succeeded') {
    bubbles.push({
      id: 'combine-kept',
      kind: 'text',
      tone: 'quiet',
      text: 'What I already brought stays.',
    })
  }
  bubbles.push(
    {
      id: 'combine-nothing-removed',
      kind: 'text',
      tone: 'quiet',
      text: 'Nothing here was removed or replaced.',
    },
    {
      id: 'combine-passwords-note',
      kind: 'text',
      tone: 'quiet',
      text: "Passwords and signed-in sites weren't copied. After setup, your cockpit shows you how to bring saved passwords in with Password Manager.",
    },
  )
  pushNeo(turns, ...bubbles)

  const dock: DockItem[] = []
  if (run.canChooseAgain) {
    dock.push({ kind: 'quiet', label: 'Choose again', action: 'chooseAgain' })
  }
  if (run.canRetry) {
    dock.push({ kind: 'secondary', label: 'Try again', action: 'retryImport' })
  }
  dock.push({ kind: 'primary', label: 'Continue', action: 'continue' })
  return dock
}

function combineTooManyText(maxEntries: number): string {
  return `Pick up to ${maxEntries} ${maxEntries === 1 ? 'profile' : 'profiles'} to combine at once.`
}

function combinePickerNoticeBubbles(
  plan: ReturnType<typeof planCombine>,
  support: ReturnType<typeof combineSupportFor>,
  chosenItems: readonly CombineItem[],
  rejection: ReturnType<typeof readCombineRejection>,
): ChatBubble[] {
  const dataPhrase = combineItemsPhrase(chosenItems)
  const lead = dataPhrase
    ? `I'll bring ${dataPhrase} from each one.`
    : 'Pick what to bring from each one.'
  const bubbles: ChatBubble[] = [
    {
      id: 'combine-notice',
      kind: 'text',
      tone: 'quiet',
      text: `${lead} Passwords and signed-in sites stay behind, so an account saved in two profiles never gets mixed up.`,
      instant: true,
    },
  ]
  if (plan.sources.length >= 2 && chosenItems.includes('bookmarks')) {
    bubbles.push({
      id: 'combine-order',
      kind: 'text',
      tone: 'quiet',
      text: "I'll go in the order shown. Bookmarks from the first profile that has any become your bar if it's empty; the rest get a folder per profile.",
      instant: true,
    })
  }
  if (
    !plan.ok &&
    plan.reason === 'too-many' &&
    support.kind !== 'unsupported'
  ) {
    bubbles.push({
      id: 'combine-too-many',
      kind: 'text',
      tone: 'quiet',
      text: combineTooManyText(support.limits.maxEntries),
      instant: true,
    })
  }
  if (!plan.ok && plan.reason === 'profile-has-nothing') {
    const plural = plan.without.length > 1
    bubbles.push({
      id: 'combine-profile-empty',
      kind: 'text',
      tone: 'quiet',
      text: `${formatSourceNames(plan.without)} ${plural ? 'have' : 'has'} none of the selected data. Untick ${plural ? 'them' : 'it'}.`,
      instant: true,
    })
  }
  if (support.kind === 'closed') {
    bubbles.push({
      id: 'combine-closed',
      kind: 'text',
      tone: 'quiet',
      text: "An import already ran in this setup, so profiles can't be combined now.",
      instant: true,
    })
  }
  if (support.kind === 'unsupported') {
    bubbles.push({
      id: 'combine-unsupported',
      kind: 'text',
      tone: 'quiet',
      text: "This version of the browser can't combine profiles. Switch to One profile to import.",
      instant: true,
    })
  }
  if (
    rejection &&
    !(support.kind === 'unsupported' && rejection.kind === 'unsupported') &&
    !(support.kind === 'closed' && rejection.kind === 'closed')
  ) {
    bubbles.push({
      id: 'combine-rejection',
      kind: 'text',
      tone: 'quiet',
      text: rejection.text,
      instant: true,
    })
  }
  return bubbles
}

/** Combine picker transcript and dock while combine mode is active. */
function addCombinePicker(
  turns: ChatTurn[],
  input: OnboardingChatInput,
  selection: CombineSelection,
): DockItem[] {
  const { state, choices } = input
  pushYou(turns, 'you-start', 'Set me up')

  const support = combineSupportFor(state)
  const limitsItems: CombineItem[] =
    support.kind === 'unsupported' ? [...COMBINE_ITEMS] : support.limits.items
  const combinable =
    support.kind === 'unsupported'
      ? []
      : combinableSources(state, support.limits)
  const plan = planCombine(state, selection, { managedConfirmed: false })
  const chosenSet = new Set<CombineItem>(
    selection.items === null ? limitsItems : selection.items,
  )
  const chosenItems = limitsItems.filter((item) => chosenSet.has(item))
  const setupActive = isSetupActive(state)
  const askingManaged =
    choices.managedAsk && !plan.ok && plan.reason === 'managed-unconfirmed'
  const locked = Boolean(choices.exitReply) || setupActive || askingManaged
  const rejection = readCombineRejection(state)

  pushNeo(
    turns,
    {
      id: 'logins-ask',
      kind: 'text',
      tone: 'display',
      text: 'Want your Chrome things here?',
    },
    {
      id: 'logins-chips',
      kind: 'chips',
      browser:
        plan.sources.length >= 2
          ? `${plan.sources.length} Chrome profiles`
          : 'the Chrome profiles you pick',
      chips: limitsItems.map((item) => ({
        item,
        label: importItemLabel(item),
        optional: false,
        on: chosenItems.includes(item),
      })),
      editable: !locked,
    },
    ...combinePickerNoticeBubbles(plan, support, chosenItems, rejection),
  )

  if (askingManaged) {
    const plural = plan.managed.length > 1
    const dataPhrase = combineItemsPhrase(chosenItems) ?? 'selected data'
    pushNeo(turns, {
      id: 'combine-managed-ask',
      kind: 'text',
      text: `${formatSourceNames(plan.managed)} ${plural ? 'are' : 'is'} managed by an organization. Bring ${plural ? 'their' : 'its'} ${dataPhrase} too?`,
    })
    if (choices.exitReply || setupActive) return []
    return [
      { kind: 'secondary', label: 'Leave it out', action: 'declineManaged' },
      { kind: 'primary', label: 'Bring it too', action: 'confirmManaged' },
    ]
  }

  if (choices.exitReply || setupActive) return []

  const ticked = new Set(selection.sourceIds)
  const tooManyNotice =
    !plan.ok && plan.reason === 'too-many' && support.kind !== 'unsupported'
      ? combineTooManyText(support.limits.maxEntries)
      : undefined
  const canSubmit =
    (plan.ok || (!plan.ok && plan.reason === 'managed-unconfirmed')) &&
    state.status !== 'detecting'
  const dock: DockItem[] = [{ kind: 'quiet', label: 'Not now', action: 'skip' }]
  if (rejection?.code === 'invalid_source') {
    dock.push({ kind: 'quiet', label: 'Look again', action: 'refresh' })
  }
  dock.push(
    {
      kind: 'profile',
      sources: state.sources,
      selectedId: selectedSourceFor(state.sources, choices)?.id ?? '',
      combine: {
        active: true,
        options: combinable.map((entry) => ({
          id: entry.source.id,
          label: entry.label,
          managed: entry.managed,
          ticked: ticked.has(entry.source.id),
        })),
        max: support.kind === 'unsupported' ? 0 : support.limits.maxEntries,
        ...(tooManyNotice ? { limitNotice: tooManyNotice } : {}),
      },
    },
    {
      kind: 'primary',
      label: 'Bring them over',
      action: 'import',
      disabled: !canSubmit,
    },
  )
  return dock
}

/** Counts are Chromium's import categories; native reports no site counts. */
function addImportResult(
  turns: ChatTurn[],
  state: BrowserOSOnboardingState,
  outcome: ImportOutcome,
  items: readonly BrowserOSImportItem[],
) {
  if (outcome === 'failed') {
    pushNeo(turns, {
      id: 'import-failed',
      kind: 'text',
      text: 'I couldn’t bring them over.',
    })
    if (state.error?.message) {
      pushNeo(turns, {
        id: 'import-error',
        kind: 'text',
        tone: 'quiet',
        text: state.error.message,
      })
    }
    return
  }
  pushNeo(turns, {
    id: 'import-progress',
    kind: 'progress',
    ...(outcome === 'succeeded'
      ? {
          // Only what Chromium reported done; without progress, claim nothing.
          text: importDoneLine(state.progress?.completedItems ?? []),
          value: 1,
        }
      : progressText(state, items)),
  })
}

/** Native prepares the product after COMPLETE and navigates on success. */
function addSetup(turns: ChatTurn[], state: BrowserOSOnboardingState) {
  const failed = state.setupState === 'failed'
  pushNeo(turns, {
    id: failed ? 'setup-failed' : 'setup',
    kind: failed ? 'text' : 'working',
    text: failed
      ? 'Setup didn’t finish. Let’s try that again.'
      : 'Getting your cockpit ready…',
  })
  return failed
    ? [{ kind: 'primary', label: 'Try again', action: 'retrySetup' } as const]
    : []
}

export function buildOnboardingChat(
  input: OnboardingChatInput,
): OnboardingChat {
  const effectiveState = visibleChatState(input.state, input.choices)
  const effectiveInput =
    effectiveState === input.state ? input : { ...input, state: effectiveState }
  const { choices } = effectiveInput
  const run = readCombineRun(effectiveState)
  const setupActive = isSetupActive(effectiveState)
  const onHi =
    choices.step === 'hi' && !run && !choices.exitReply && !setupActive
  const turns: ChatTurn[] = [
    { id: 'hi', from: 'neo', bubbles: HI_BUBBLES(onHi) },
  ]
  if (onHi) return { progress: 1, turns, dock: HI_DOCK }

  let dock: DockItem[]
  if (run !== null) {
    dock = addCombineRun(turns, effectiveState, choices, run)
  } else if (choices.combine !== null) {
    dock = addCombinePicker(turns, effectiveInput, choices.combine)
  } else {
    dock = choices.step === 'logins' ? addLogins(turns, effectiveInput) : []
  }

  if (choices.exitReply) {
    pushYou(turns, 'you-exit', choices.exitReply)
    dock = []
  }
  if (setupActive) dock = addSetup(turns, effectiveState)
  return { progress: setupActive ? 3 : 2, turns, dock }
}
