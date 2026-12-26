/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Turns snapshots of the live sessions and of the connect ask into alerts:
 * each new request is announced once, each finished one is cleared, and the
 * count stays current. What was announced is kept outside the worker, so a
 * restarted background never announces the same request twice.
 *
 * The two snapshots come from different reads and arrive on their own. Each
 * replaces only its own kind and takes the other kind from the store, so a read
 * of the sessions cannot drop a waiting ask from the badge or stop the dock.
 */

import type { SessionSummary } from '@browseros/claw-api'
import {
  diffHelp,
  type OpenConnectAsk,
  openHelpRequests,
} from './attention.helpers'
import type { AttentionAlerts } from './attention-alerts'

/** What the watcher remembers about a request it announced. */
export interface AnnouncedHelp {
  requestId: string
  sessionId: string
  browserTabId: number
}

/** What the watcher remembers about a connect ask it announced. */
export interface AnnouncedAsk {
  requestId: string
  /** Whether it counts now. It stays announced while the person signs in. */
  waiting: boolean
}

export type Announced = AnnouncedHelp | AnnouncedAsk

export function isAnnouncedAsk(item: Announced): item is AnnouncedAsk {
  return 'waiting' in item
}

const isAnnouncedHelp = (item: Announced): item is AnnouncedHelp =>
  !isAnnouncedAsk(item)

// Written as methods so a store that only ever sees help still fits the type.
export interface AnnouncedStore {
  load(): Promise<Announced[]>
  save(announced: Announced[]): Promise<void>
}

export interface HelpWatcherOptions {
  alerts: AttentionAlerts
  store: AnnouncedStore
}

export interface HelpWatcher {
  /** Applies one snapshot of the live sessions. */
  sync: (sessions: readonly SessionSummary[]) => Promise<void>
  /** Applies one read of the agent's open connect ask, null when there is none. */
  syncAsk: (ask: OpenConnectAsk | null) => Promise<void>
  /** The request behind a notification, for its buttons. */
  lookup: (requestId: string) => Promise<Announced | undefined>
}

export function createHelpWatcher(options: HelpWatcherOptions): HelpWatcher {
  const { alerts, store } = options
  // Snapshots arrive from the alarm and from page polls at once; one at a time
  // keeps a request from being announced twice, and keeps one kind's write to
  // the store from undoing the other's.
  let queue: Promise<void> = Promise.resolve()

  const apply = async (sessions: readonly SessionSummary[]) => {
    const open = openHelpRequests(sessions)
    const stored = await store.load()
    const announced = stored.filter(isAnnouncedHelp)
    const asks = stored.filter(isAnnouncedAsk)
    const { started, ended } = diffHelp(
      announced.map((help) => help.requestId),
      open,
    )
    for (const help of started) await alerts.show(help)
    for (const requestId of ended) {
      const gone = announced.find((help) => help.requestId === requestId)
      if (gone) await alerts.clear(requestId, gone.browserTabId)
    }
    await alerts.setCount(
      open.length + asks.filter((ask) => ask.waiting).length,
    )
    await store.save([
      ...open.map(({ requestId, sessionId, browserTabId }) => ({
        requestId,
        sessionId,
        browserTabId,
      })),
      ...asks,
    ])
  }

  const applyAsk = async (ask: OpenConnectAsk | null) => {
    const stored = await store.load()
    const help = stored.filter(isAnnouncedHelp)
    const asks = stored.filter(isAnnouncedAsk)
    for (const { requestId } of asks) {
      if (requestId !== ask?.requestId) await alerts.clear(requestId)
    }
    const known = asks.some(({ requestId }) => requestId === ask?.requestId)
    const waiting = ask?.waiting ?? false
    if (ask && waiting && !known) await alerts.show(ask)
    await alerts.setCount(help.length + Number(waiting))
    // First seen while signing in, an ask was never announced. Leaving it out
    // lets it be, should the sign-in be closed and the ask wait again.
    await store.save(
      ask && (known || waiting)
        ? [...help, { requestId: ask.requestId, waiting }]
        : help,
    )
  }

  const enqueue = (step: () => Promise<void>) => {
    queue = queue.then(step).catch(() => {})
    return queue
  }

  return {
    sync: (sessions) => enqueue(() => apply(sessions)),
    syncAsk: (ask) => enqueue(() => applyAsk(ask)),
    async lookup(requestId) {
      return (await store.load()).find((item) => item.requestId === requestId)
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
      return Array.isArray(value) ? (value as Announced[]) : []
    },
    async save(announced) {
      await chrome.storage.session.set({ [ANNOUNCED_KEY]: announced })
    },
  }
}
