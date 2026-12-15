/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Remind on the existing alarm and snapshot stream. Persist the last attempt
 * so a sleeping extension worker cannot reset the reminder interval.
 */

import type { SessionSummary } from '@browseros/claw-api'
import { diffHelp, openHelpRequests } from './attention.helpers'
import type { AttentionAlerts } from './attention-alerts'

/** What the watcher remembers about a request it announced. */
export interface AnnouncedHelp {
  requestId: string
  sessionId: string
  browserTabId: number
  lastAttempt?: number
}

export interface AnnouncedStore {
  load: () => Promise<AnnouncedHelp[]>
  save: (announced: AnnouncedHelp[]) => Promise<void>
}

export interface HelpWatcherOptions {
  alerts: AttentionAlerts
  store: AnnouncedStore
  now?: () => number
}

export interface HelpWatcher {
  /** Applies one snapshot of the live sessions. */
  sync: (sessions: readonly SessionSummary[]) => Promise<void>
  /** The request behind a notification, for its buttons. */
  lookup: (requestId: string) => Promise<AnnouncedHelp | undefined>
}

const REMINDER_MS = 2 * 60_000

export function createHelpWatcher(options: HelpWatcherOptions): HelpWatcher {
  const { alerts, store, now = Date.now } = options
  // Snapshots arrive from the alarm and from page polls at once; one at a time
  // keeps a request from being announced twice.
  let queue: Promise<void> = Promise.resolve()

  const apply = async (sessions: readonly SessionSummary[]) => {
    const open = openHelpRequests(sessions)
    const announced = await store.load()
    const time = now()
    const previous = new Map(announced.map((help) => [help.requestId, help]))
    const { ended } = diffHelp([...previous.keys()], open)
    const next: AnnouncedHelp[] = []
    for (const help of open) {
      const { requestId, sessionId, browserTabId } = help
      const lastAttempt = previous.get(requestId)?.lastAttempt
      const due = lastAttempt === undefined || time - lastAttempt >= REMINDER_MS
      let attemptedAt = lastAttempt
      if (due) {
        try {
          await alerts.show(help)
          attemptedAt = time
        } catch (error) {
          console.warn('Could not announce human help', requestId, error)
        }
      }
      next.push({
        requestId,
        sessionId,
        browserTabId,
        lastAttempt: attemptedAt,
      })
    }
    for (const requestId of ended) {
      const gone = previous.get(requestId)
      if (!gone) continue
      try {
        await alerts.clear(requestId, gone.browserTabId)
      } catch (error) {
        console.warn('Could not clear human help alert', requestId, error)
        next.push(gone)
      }
    }
    await store.save(next)
    await alerts.setCount(open.length)
  }

  return {
    sync(sessions) {
      queue = queue
        .then(() => apply(sessions))
        .catch((error) => {
          console.warn('Could not sync human help alerts', error)
        })
      return queue
    },
    async lookup(requestId) {
      return (await store.load()).find((help) => help.requestId === requestId)
    },
  }
}

const ANNOUNCED_KEY = 'claw:attention:announced'

/** Session storage: survives the worker sleeping, not the browser quitting. */
export function chromeAnnouncedStore(): AnnouncedStore {
  return {
    async load() {
      const stored = await chrome.storage.session.get(ANNOUNCED_KEY)
      const value = stored[ANNOUNCED_KEY]
      return Array.isArray(value) ? (value as AnnouncedHelp[]) : []
    },
    async save(announced) {
      await chrome.storage.session.set({ [ANNOUNCED_KEY]: announced })
    },
  }
}
