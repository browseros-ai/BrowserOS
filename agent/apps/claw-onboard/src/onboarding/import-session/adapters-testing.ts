/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Zero-global test doubles (`createFakeTransport`, `createFakeClock`) for
 * deterministic unit testing across the OnboardingSession port seam.
 */

import type { OnboardingClockPort, OnboardingTransportPort } from './session'
import type { BrowserOSOnboardingState, OnboardingWireCommand } from './wire'

export interface FakeClock extends OnboardingClockPort {
  readonly pendingCount: number
  advanceBy(ms: number): void
  runAll(): void
  clear(): void
}

interface ScheduledTask {
  readonly id: number
  readonly dueAt: number
  readonly fn: () => void
  cancelled: boolean
}

export function createFakeClock(): FakeClock {
  let now = 0
  let nextId = 1
  const tasks: ScheduledTask[] = []

  function activeTasks(): ScheduledTask[] {
    return tasks
      .filter((task) => !task.cancelled)
      .sort((a, b) => a.dueAt - b.dueAt || a.id - b.id)
  }

  return {
    get pendingCount() {
      return tasks.filter((task) => !task.cancelled).length
    },

    setTimeout(fn, delayMs) {
      const task: ScheduledTask = {
        id: nextId++,
        dueAt: now + Math.max(0, delayMs),
        fn,
        cancelled: false,
      }
      tasks.push(task)
      return () => {
        task.cancelled = true
      }
    },

    advanceBy(ms) {
      const target = now + Math.max(0, ms)
      while (true) {
        const next = activeTasks()[0]
        if (!next || next.dueAt > target) break
        next.cancelled = true
        now = next.dueAt
        next.fn()
      }
      now = target
    },

    runAll() {
      let guard = 0
      while (guard < 1000) {
        const next = activeTasks()[0]
        if (!next) return
        next.cancelled = true
        now = next.dueAt
        next.fn()
        guard += 1
      }
      throw new Error('FakeClock.runAll exceeded safety limit of 1000 timers')
    },

    clear() {
      for (const task of tasks) {
        task.cancelled = true
      }
      tasks.length = 0
    },
  }
}

export interface FakeTransportOptions {
  readonly kind?: 'chromium' | 'mock'
  /** Optional synchronous hook invoked inside `send()` to simulate synchronous native replies. */
  readonly onSend?: (
    command: OnboardingWireCommand,
    push: (state: BrowserOSOnboardingState) => void,
  ) => void
}

export interface FakeTransport extends OnboardingTransportPort {
  readonly sent: readonly OnboardingWireCommand[]
  readonly subscriberCount: number
  push(state: BrowserOSOnboardingState): void
  clearSent(): void
}

export function createFakeTransport(
  options: FakeTransportOptions = {},
): FakeTransport {
  const sent: OnboardingWireCommand[] = []
  const subscribers = new Set<(state: BrowserOSOnboardingState) => void>()

  function push(state: BrowserOSOnboardingState) {
    for (const subscriber of [...subscribers]) {
      subscriber(state)
    }
  }

  return {
    kind: options.kind ?? 'chromium',

    get sent() {
      return sent
    },

    get subscriberCount() {
      return subscribers.size
    },

    send(command) {
      sent.push(command)
      options.onSend?.(command, push)
    },

    subscribe(onSnapshot) {
      subscribers.add(onSnapshot)
      return () => {
        subscribers.delete(onSnapshot)
      }
    },

    push,

    clearSent() {
      sent.length = 0
    },
  }
}
