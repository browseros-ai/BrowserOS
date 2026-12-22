/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { useEffect, useReducer, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import { cn } from '@/lib/utils'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSOnboardingState,
  type BrowserOSStartImportRequest,
} from './browseros-onboarding-api'
import {
  type BrowserOSOnboardingBridge,
  createBrowserOSOnboardingBridge,
} from './browseros-onboarding-bridge'
import { ChatThread } from './components/ChatThread'
import { ReplyDock } from './components/ReplyDock'
import {
  COMBINE_ITEMS,
  type CombineItem,
  type CombineMemory,
  combineSupportFor,
  planCombine,
  readCombineRun,
  rememberCombine,
} from './import-combine'
import { detectPlatform } from './import-selection'
import {
  buildOnboardingChat,
  type ChatAction,
  type ChatChoices,
  type ChatChoicesEvent,
  chatChoicesReducer,
  chatImportRequest,
  chatSource,
  createInitialChatChoices,
  type OnboardingChatInput,
  type OnboardingChat as OnboardingChatModel,
  visibleChatState,
} from './onboarding-chat'
import { type ChatReveal, useChatReveal } from './use-chat-reveal'

const initialOnboardingState: BrowserOSOnboardingState = {
  apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
  status: 'idle',
  sources: [],
}

export type OnboardingChatBridge = Pick<
  BrowserOSOnboardingBridge,
  | 'cancelImport'
  | 'complete'
  | 'refreshSources'
  | 'retryImport'
  | 'retrySetup'
  | 'startCombine'
  | 'startImport'
>

function getSessionMemory(): CombineMemory | null {
  if (typeof window === 'undefined') return null
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}

function isCombineItem(item: BrowserOSImportItem): item is CombineItem {
  return (COMBINE_ITEMS as readonly string[]).includes(item)
}

/** Auto-continue fires only for a successful single import, never for a combine run. */
export function shouldAutoContinueImport(
  state: BrowserOSOnboardingState,
  choices: ChatChoices,
): boolean {
  return (
    choices.importRequested &&
    state.status === 'succeeded' &&
    readCombineRun(state) === null
  )
}

/**
 * Keeps the dock mounted for live combine controls: Stop stays usable at 0 ms
 * on start, retry, and reload regardless of transcript motion, and an active
 * combine profile menu stays mounted when picker notices toggle.
 */
export function isDockVisible(
  chat: OnboardingChatModel,
  reveal: Pick<ChatReveal, 'settled'>,
): boolean {
  if (reveal.settled) return true
  return chat.dock.some(
    (item) =>
      (item.kind === 'profile' && Boolean(item.combine?.active)) ||
      (item.kind !== 'profile' && item.action === 'cancelImport'),
  )
}

/**
 * The import click. The person's reply and the Mac heads-up are committed to
 * the DOM first (flushSync), so the heads-up is on screen before macOS can
 * raise the Keychain prompt; then the request goes out on the same click
 * stack, because Chromium rejects an import that is not a recent interaction.
 */
export function startImportFromClick(
  request: BrowserOSStartImportRequest,
  bridge: Pick<BrowserOSOnboardingBridge, 'startImport'>,
  commitReply: () => void,
) {
  flushSync(commitReply)
  bridge.startImport(request)
}

export function handleChatAction(
  action: ChatAction,
  label: string,
  input: OnboardingChatInput,
  bridge: OnboardingChatBridge,
  dispatch: (event: ChatChoicesEvent) => void,
): void {
  const effectiveState = visibleChatState(input.state, input.choices)
  switch (action) {
    case 'start':
      dispatch({ type: 'start' })
      return
    case 'reconnect':
    case 'skip':
    case 'continue':
      dispatch({ type: 'exit', reply: label })
      bridge.complete()
      return
    case 'import': {
      if (readCombineRun(effectiveState) !== null) return
      if (input.choices.combine === null) {
        const request = chatImportRequest({ ...input, state: effectiveState })
        if (request) {
          startImportFromClick(request, bridge, () =>
            dispatch({ type: 'importRequested' }),
          )
        }
        return
      }
      const plan = planCombine(effectiveState, input.choices.combine, {
        managedConfirmed: false,
      })
      if (plan.ok) {
        dispatch({ type: 'combineStarted' })
        bridge.startCombine(plan.request)
        return
      }
      if (plan.reason === 'managed-unconfirmed') {
        dispatch({ type: 'askManaged' })
      }
      return
    }
    case 'confirmManaged': {
      if (input.choices.combine === null) return
      if (readCombineRun(effectiveState) !== null) return
      const plan = planCombine(effectiveState, input.choices.combine, {
        managedConfirmed: true,
      })
      if (plan.ok) {
        dispatch({ type: 'combineStarted' })
        bridge.startCombine(plan.request)
      }
      return
    }
    case 'declineManaged': {
      if (input.choices.combine === null) return
      const plan = planCombine(effectiveState, input.choices.combine, {
        managedConfirmed: false,
      })
      const sourceIds =
        !plan.ok && plan.reason === 'managed-unconfirmed'
          ? plan.managed.map((entry) => entry.source.id)
          : []
      dispatch({ type: 'declineManaged', sourceIds })
      return
    }
    case 'retryImport': {
      const run = readCombineRun(effectiveState)
      if (!run?.canRetry) return
      dispatch({ type: 'combineStarted' })
      bridge.retryImport()
      return
    }
    case 'cancelImport': {
      if (effectiveState.status !== 'importing') return
      dispatch({ type: 'cancelRequested' })
      bridge.cancelImport()
      return
    }
    case 'chooseAgain': {
      const run = readCombineRun(effectiveState)
      if (!run?.canChooseAgain) return
      bridge.refreshSources()
      return
    }
    case 'refresh':
      bridge.refreshSources()
      return
    case 'retrySetup':
      bridge.retrySetup()
      return
  }
}

export function handleToggleChatItem(
  item: BrowserOSImportItem,
  input: OnboardingChatInput,
  dispatch: (event: ChatChoicesEvent) => void,
): void {
  if (input.choices.combine !== null) {
    if (!isCombineItem(item)) return
    const support = combineSupportFor(input.state)
    dispatch({
      type: 'toggleCombineItem',
      item,
      limits: support.kind === 'unsupported' ? undefined : support.limits,
    })
    return
  }
  const source = chatSource(input)
  if (source) dispatch({ type: 'toggleItem', source, item })
}

/** Long enough to read neo's "Done." line before the chat hands off. */
const HANDOFF_AFTER_IMPORT_MS = 1500

/**
 * The first-run WebUI page. It talks to the browser only through the bridge:
 * Chromium snapshots arrive via `receiveState`, and every message goes out
 * from a reply click. The page ends by asking native to COMPLETE (after the
 * import, or on Not now / Reconnect); native prepares the product, then
 * navigates to the cockpit, where neo's chat carries on.
 */
export function OnboardingChat() {
  const [bridge] = useState(createBrowserOSOnboardingBridge)
  const [state, setState] = useState(initialOnboardingState)
  const [choices, dispatch] = useReducer(chatChoicesReducer, undefined, () =>
    createInitialChatChoices(getSessionMemory()),
  )
  const [platform] = useState(detectPlatform)
  const didNotifyPageReady = useRef(false)
  const didAdoptRun = useRef(false)
  const input: OnboardingChatInput = { state, choices, platform }
  const chat = buildOnboardingChat(input)
  const reveal = useChatReveal(chat.turns, readCombineRun(state) !== null)

  useEffect(() => {
    // Install first: pageReady may synchronously restore an in-flight setup
    // after reload. Receiving it only renders state; it never sends COMPLETE.
    const cleanup = bridge.registerReceiver(setState)
    if (!didNotifyPageReady.current) {
      didNotifyPageReady.current = true
      bridge.pageReady()
    }
    return cleanup
  }, [bridge])

  useEffect(() => {
    rememberCombine(getSessionMemory(), choices.combine)
  }, [choices.combine])

  useEffect(() => {
    if (didAdoptRun.current) return
    const run = readCombineRun(state)
    if (!run) return
    didAdoptRun.current = true
    dispatch({ type: 'adoptRun', run })
  }, [state])

  const importSucceeded = shouldAutoContinueImport(state, choices)
  useEffect(() => {
    if (!importSucceeded) return
    // COMPLETE needs no gesture; the bridge latches it, so a repeat is a no-op.
    const timer = window.setTimeout(
      () => bridge.complete(),
      HANDOFF_AFTER_IMPORT_MS,
    )
    return () => window.clearTimeout(timer)
  }, [bridge, importSucceeded])

  function onAction(action: ChatAction, label: string) {
    handleChatAction(action, label, input, bridge, dispatch)
  }

  function onToggleItem(item: BrowserOSImportItem) {
    handleToggleChatItem(item, input, dispatch)
  }

  return (
    <div className="flex h-screen justify-center overflow-hidden bg-bg-canvas text-ink-deep">
      <ProgressDashes lit={chat.progress} />
      <main className="flex h-full w-[640px] max-w-[calc(100vw-32px)] flex-col pt-[100px] pb-[76px]">
        <div className="my-auto flex max-h-[700px] min-h-0 flex-auto flex-col">
          <ChatThread
            turns={chat.turns}
            reveal={reveal}
            onToggleItem={onToggleItem}
          />
          <ReplyDock
            items={chat.dock}
            visible={isDockVisible(chat, reveal)}
            onAction={onAction}
            onPickSource={(sourceId) =>
              dispatch({ type: 'pickSource', sourceId })
            }
            onEnterCombine={() =>
              dispatch({
                type: 'enterCombine',
                preselect: chatSource(input)?.id ?? null,
                state,
              })
            }
            onLeaveCombine={() => dispatch({ type: 'leaveCombine', state })}
            onToggleCombineSource={(sourceId) =>
              dispatch({ type: 'toggleCombineSource', sourceId })
            }
          />
        </div>
      </main>
    </div>
  )
}

function ProgressDashes({ lit }: { lit: number }) {
  return (
    <div
      role="progressbar"
      aria-label="Onboarding progress"
      aria-valuemin={1}
      aria-valuemax={3}
      aria-valuenow={lit}
      className="absolute top-[30px] left-1/2 flex -translate-x-1/2 gap-1.5"
    >
      {[1, 2, 3].map((dash) => (
        <i
          key={dash}
          className={cn(
            'h-1 w-9 rounded-sm transition-colors duration-500',
            dash <= lit ? 'bg-ink-deep' : 'bg-accent-tint-2',
          )}
        />
      ))}
    </div>
  )
}
