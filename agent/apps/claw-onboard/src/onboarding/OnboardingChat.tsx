/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { useReducer, useState, useSyncExternalStore } from 'react'
import { flushSync } from 'react-dom'
import { cn } from '@/lib/utils'
import { ChatThread } from './components/ChatThread'
import { ReplyDock } from './components/ReplyDock'
import { createWebUIOnboardingPorts } from './import-session/adapters-webui'
import type { DispatchResult, OnboardingIntent } from './import-session/model'
import { policyForProduct } from './import-session/policy'
import {
  createOnboardingSession,
  type OnboardingSession,
} from './import-session/session'
import type {
  BrowserOSImportDestination,
  BrowserOSImportItem,
} from './import-session/wire'
import {
  buildOnboardingChat,
  type ChatAction,
  chatNarrativeReducer,
  initialChatNarrative,
} from './onboarding-chat'
import { useChatReveal } from './use-chat-reveal'

/**
 * Click-stack import/retry dispatch. `session.dispatch` commits optimistic
 * state through `flushSync` strictly before `transport.send` runs on the same
 * user-interaction stack, so the person's reply and macOS Keychain heads-up
 * paint before macOS can raise a Keychain prompt and Chromium accepts the
 * gesture.
 */
export function startImportFromClick(
  session: Pick<OnboardingSession, 'dispatch'>,
  intent: Extract<OnboardingIntent, { type: 'submitImport' | 'retryImport' }>,
  flush: (commit: () => void) => void = flushSync,
): DispatchResult {
  return session.dispatch(intent, { flush })
}

/**
 * The first-run WebUI page. All Chromium wire traffic, selection invariants,
 * platform filtering, and the single-profile 1.5s auto-continue clock live in
 * `import-session/`; this component binds the projected `OnboardingView` via
 * `useSyncExternalStore` and maps chat/dock clicks to session intents.
 */
export function OnboardingChat() {
  const [session] = useState(() =>
    createOnboardingSession(
      createWebUIOnboardingPorts(),
      policyForProduct('claw-onboard'),
    ),
  )
  const view = useSyncExternalStore(
    session.subscribe,
    session.getView,
    session.getView,
  )
  const [narrative, dispatchNarrative] = useReducer(
    chatNarrativeReducer,
    initialChatNarrative,
  )
  const chat = buildOnboardingChat(view, narrative)
  const reveal = useChatReveal(chat.turns)

  function onAction(action: ChatAction, label: string) {
    switch (action) {
      case 'start':
        dispatchNarrative({ type: 'start' })
        return
      case 'reconnect':
      case 'skip': {
        const result = session.dispatch({ type: 'complete' })
        if (result.ok) {
          dispatchNarrative({ type: 'exit', reply: label })
        }
        return
      }
      case 'import':
        startImportFromClick(session, { type: 'submitImport' })
        return
      case 'refresh':
        session.dispatch({ type: 'refreshSources' })
        return
      case 'cancelImport':
        session.dispatch({ type: 'cancelImport' })
        return
      case 'retryFailed':
        startImportFromClick(session, { type: 'retryImport' })
        return
      case 'editSelection':
        dispatchNarrative({ type: 'start' })
        session.dispatch({ type: 'editSelection' })
        return
      case 'complete':
        session.dispatch({ type: 'complete' })
        return
      case 'retrySetup':
        session.dispatch({ type: 'retrySetup' })
        return
    }
  }

  function onToggleSource(sourceId: string) {
    session.dispatch({ type: 'toggleSource', sourceId })
  }

  function onConfirmManaged(sourceId: string) {
    session.dispatch({ type: 'confirmManaged', sourceId })
  }

  function onDismissManaged() {
    session.dispatch({ type: 'dismissManagedConfirmation' })
  }

  function onToggleItem(sourceId: string, item: BrowserOSImportItem) {
    session.dispatch({ type: 'toggleItem', sourceId, item })
  }

  function onSetDestination(
    sourceId: string,
    destination: BrowserOSImportDestination,
  ) {
    session.dispatch({ type: 'setDestination', sourceId, destination })
  }

  function onToggleRetrySource(sourceId: string) {
    session.dispatch({ type: 'toggleRetrySource', sourceId })
  }

  return (
    <div className="flex h-screen justify-center overflow-hidden bg-bg-canvas text-ink-deep">
      <ProgressDashes lit={chat.progress} />
      <main className="flex h-full w-[640px] max-w-[calc(100vw-32px)] flex-col pt-[100px] pb-[76px]">
        <div className="my-auto flex max-h-[700px] min-h-0 flex-auto flex-col">
          <ChatThread
            turns={chat.turns}
            reveal={reveal}
            onToggleSource={onToggleSource}
            onConfirmManaged={onConfirmManaged}
            onDismissManaged={onDismissManaged}
            onToggleItem={onToggleItem}
            onSetDestination={onSetDestination}
            onToggleRetrySource={onToggleRetrySource}
          />
          <ReplyDock
            items={chat.dock}
            visible={reveal.settled}
            onAction={onAction}
            onPickSource={onToggleSource}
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
