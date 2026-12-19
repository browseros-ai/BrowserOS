/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Deep runtime session for startup multi-profile import. Exposes a 3-method
 * interface (`getView`, `subscribe`, `dispatch`) compatible directly with
 * React `useSyncExternalStore`, while isolating transport, timers, platform
 * fallback, and privacy-safe diagnostics behind explicit ports.
 */

import {
  applyIntent,
  createSessionModel,
  type DispatchOptions,
  type DispatchResult,
  type OnboardingIntent,
  type OnboardingSessionModel,
  type OnboardingView,
  projectOnboardingView,
  reduceSessionModel,
} from './model'
import type { OnboardingSessionPolicy } from './policy'
import type {
  BrowserOSOnboardingState,
  HostPlatform,
  OnboardingWireCommand,
} from './wire'

export interface OnboardingTransportPort {
  readonly kind: 'chromium' | 'mock'
  /**
   * Synchronous dispatch on caller's stack. MAY synchronously re-enter `onSnapshot`
   * (e.g., native synchronous rejection); that snapshot overwrites optimistic state.
   */
  send(command: OnboardingWireCommand): void
  subscribe(onSnapshot: (state: BrowserOSOnboardingState) => void): () => void
}

export interface OnboardingClockPort {
  setTimeout(fn: () => void, delayMs: number): () => void
}

/** Privacy-by-construction: structurally excludes profile names, emails, display names, and source IDs. */
export type OnboardingDiagnosticEvent =
  | {
      readonly kind: 'import_submitted'
      readonly wireMode: 'legacy-single' | 'batch'
      readonly entryCount: number
      readonly managedCount: number
      readonly chromeLoginPromptCount: number
    }
  | { readonly kind: 'import_cancel_requested' }
  | { readonly kind: 'import_retry_requested'; readonly targetCount: number }
  | {
      readonly kind: 'import_terminal'
      readonly status: 'succeeded' | 'partial' | 'failed' | 'cancelled'
      readonly entryCount: number
      readonly succeededCategoryCount: number
      readonly emptyItemCount: number
      readonly wasCancelled: boolean
      readonly errorCode?: string
    }
  | { readonly kind: 'setup_requested'; readonly retry: boolean }

export interface OnboardingDiagnosticsPort {
  emit(event: OnboardingDiagnosticEvent): void
}

export interface OnboardingSessionPorts {
  readonly transport: OnboardingTransportPort
  readonly clock: OnboardingClockPort
  readonly fallbackPlatform: HostPlatform
  readonly diagnostics?: OnboardingDiagnosticsPort
}

/** Minimal 3-method runtime interface compatible with React `useSyncExternalStore`. */
export interface OnboardingSession {
  /** Referentially stable cached view; SSR-safe and never reads globals. */
  getView(): OnboardingView
  /** Attaches transport on 0->1 subscribers (before PAGE_READY once); detaches & cancels timers on 1->0. */
  subscribe(listener: () => void): () => void
  /** Enforces invariants, publishes optimistic state (via optional `flush`), and sends synchronously. */
  dispatch(intent: OnboardingIntent, options?: DispatchOptions): DispatchResult
}

function isTerminalStatus(
  status: BrowserOSOnboardingState['status'],
): status is 'succeeded' | 'partial' | 'failed' | 'cancelled' {
  return (
    status === 'succeeded' ||
    status === 'partial' ||
    status === 'failed' ||
    status === 'cancelled'
  )
}

export function createOnboardingSession(
  ports: OnboardingSessionPorts,
  policy: OnboardingSessionPolicy,
): OnboardingSession {
  let model: OnboardingSessionModel = createSessionModel(
    policy,
    ports.fallbackPlatform,
    { isMock: ports.transport.kind === 'mock' },
  )
  let cachedView: OnboardingView = projectOnboardingView(model)

  const listeners = new Set<() => void>()
  let detachTransport: (() => void) | null = null
  let didSendPageReady = false
  let cancelAutoContinueTimer: (() => void) | null = null

  function setModel(next: OnboardingSessionModel) {
    if (next === model) return
    model = next
    cachedView = projectOnboardingView(model)
  }

  function notifyListeners() {
    for (const listener of [...listeners]) {
      listener()
    }
  }

  function clearAutoContinue(updateFlag: boolean) {
    if (cancelAutoContinueTimer) {
      cancelAutoContinueTimer()
      cancelAutoContinueTimer = null
    }
    if (updateFlag && model.autoContinuePending) {
      setModel(
        reduceSessionModel(model, {
          type: 'autoContinueChanged',
          pending: false,
        }),
      )
    }
  }

  function maybeArmAutoContinue(
    previousStatus: BrowserOSOnboardingState['status'],
    nextStatus: BrowserOSOnboardingState['status'],
  ) {
    const canArm =
      policy.autoContinueDelayMs !== null &&
      previousStatus === 'importing' &&
      nextStatus === 'succeeded' &&
      cachedView.run !== null &&
      cachedView.run.wireMode === 'legacy-single' &&
      cachedView.run.entryCount === 1 &&
      !cachedView.setup.active &&
      !model.completionRequested &&
      listeners.size > 0

    if (!canArm) {
      if (
        nextStatus !== 'succeeded' ||
        cachedView.setup.active ||
        model.completionRequested ||
        cachedView.run?.wireMode !== 'legacy-single' ||
        cachedView.run?.entryCount !== 1
      ) {
        clearAutoContinue(true)
      }
      return
    }

    clearAutoContinue(false)
    setModel(
      reduceSessionModel(model, {
        type: 'autoContinueChanged',
        pending: true,
      }),
    )
    cancelAutoContinueTimer = ports.clock.setTimeout(() => {
      cancelAutoContinueTimer = null
      dispatch({ type: 'complete' })
    }, policy.autoContinueDelayMs)
  }

  function emitTerminalDiagnostic(
    previousStatus: BrowserOSOnboardingState['status'],
    incomingStatus: BrowserOSOnboardingState['status'],
  ) {
    if (!ports.diagnostics) return
    if (
      !isTerminalStatus(incomingStatus) ||
      previousStatus === incomingStatus
    ) {
      return
    }
    const run = cachedView.run
    if (!run || run.status === 'importing') return
    const emptyItemCount = run.entries.reduce(
      (sum, entry) => sum + entry.emptyItems.length,
      0,
    )
    ports.diagnostics.emit({
      kind: 'import_terminal',
      status: run.status,
      entryCount: run.entryCount,
      succeededCategoryCount: run.summary.succeededCategoryCount,
      emptyItemCount,
      wasCancelled: run.summary.wasCancelled,
      ...(run.error?.code ? { errorCode: run.error.code } : {}),
    })
  }

  function handleNativeSnapshot(incoming: BrowserOSOnboardingState) {
    const previousStatus = model.state.status
    setModel(
      reduceSessionModel(model, {
        type: 'snapshotReceived',
        state: incoming,
      }),
    )
    maybeArmAutoContinue(previousStatus, model.state.status)
    emitTerminalDiagnostic(previousStatus, incoming.status)
    notifyListeners()
  }

  function dispatch(
    intent: OnboardingIntent,
    options?: DispatchOptions,
  ): DispatchResult {
    const execution = applyIntent(model, intent)
    if (!execution.result.ok) return execution.result

    if (execution.cancelAutoContinue) {
      clearAutoContinue(false)
    }

    if (execution.changed) {
      setModel(execution.model)
      // Commit optimistic UI (e.g. macOS Keychain heads-up) strictly before
      // transport.send runs on the same user-interaction stack.
      if (execution.shouldFlush && options?.flush) {
        options.flush(notifyListeners)
      } else {
        notifyListeners()
      }
    }

    if (execution.diagnostic) {
      ports.diagnostics?.emit(execution.diagnostic)
    }

    if (execution.command) {
      ports.transport.send(execution.command)
    }

    return execution.result
  }

  return {
    getView() {
      return cachedView
    },

    subscribe(listener) {
      const wasIdle = listeners.size === 0
      listeners.add(listener)

      if (wasIdle) {
        // Attach receiver BEFORE sending PAGE_READY so synchronous native
        // replies (e.g. reload hydration or live setup state) are never missed.
        detachTransport = ports.transport.subscribe(handleNativeSnapshot)
        if (!didSendPageReady) {
          didSendPageReady = true
          ports.transport.send({ kind: 'PAGE_READY' })
        }
      }

      return () => {
        if (!listeners.delete(listener)) return
        if (listeners.size === 0) {
          clearAutoContinue(true)
          detachTransport?.()
          detachTransport = null
        }
      }
    },

    dispatch,
  }
}
