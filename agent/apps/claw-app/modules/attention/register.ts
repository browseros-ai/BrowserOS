/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Background wiring for the alerts: a periodic look at the live sessions and
 * at the open connect ask, the notification buttons, and the watcher that they
 * all feed.
 *
 *   alarm, help stream ─► liveSessions ──► watcher.sync ────┐
 *                     └─► connectAsks ───► watcher.syncAsk ─┴─► one badge count
 */

import type { SessionSummary } from '@browseros/claw-api'
import { ClawApiClient } from '@browseros/claw-api-client'
import { focusBrowserTab } from '@/modules/api/focus.hooks'
import {
  CONNECT_NOTIFICATION_BUTTONS,
  createAttentionAlerts,
  HELP_NOTIFICATION_BUTTONS,
  TEST_NOTIFICATION_ID,
} from './attention-alerts'
import { createConnectAsks, openConnectorsPage } from './connect-asks'
import { createHelpStream } from './help-stream'
import {
  type AnnouncedAsk,
  type AnnouncedHelp,
  chromeAnnouncedStore,
  createHelpWatcher,
  isAnnouncedAsk,
} from './help-watcher'

const WATCH_ALARM = 'claw-help-watch'
// Chrome's shortest repeating alarm. Page polls and the help stream cover the
// time in between; this is what still notices with every page closed.
const WATCH_PERIOD_MINUTES = 0.5

export interface AttentionOptions {
  resolveServerBaseUrl: () => Promise<string>
  /** Reads the live sessions; `fresh` skips the takeover bridge's cache. */
  liveSessions: (fresh?: boolean) => Promise<SessionSummary[]>
}

export interface Attention {
  /** Feeds a fresh read of the live sessions from anywhere in the worker. */
  sync: (sessions: readonly SessionSummary[]) => void
  /** Looks right now, outside the alarm's rhythm. */
  check: () => void
}

export function registerAttention(options: AttentionOptions): Attention {
  const alerts = createAttentionAlerts()
  const watcher = createHelpWatcher({
    alerts,
    store: chromeAnnouncedStore(),
  })
  const client = async () =>
    new ClawApiClient(await options.resolveServerBaseUrl(), { fetch })

  const asks = createConnectAsks({
    client,
    onRead: (ask) => void watcher.syncAsk(ask),
  })

  const check = (fresh = false) => {
    void asks.check()
    void options
      .liveSessions(fresh)
      .then((sessions) => watcher.sync(sessions))
      .catch(() => {})
  }

  // The server says the moment a help request or a connect ask changes; the
  // alarm is the fallback while the stream is down, and it also wakes a
  // sleeping worker to reopen the stream.
  const stream = createHelpStream({
    resolveServerBaseUrl: options.resolveServerBaseUrl,
    onChange: () => check(true),
  })
  stream.ensure()

  void chrome.alarms.create(WATCH_ALARM, {
    periodInMinutes: WATCH_PERIOD_MINUTES,
  })
  chrome.alarms.onAlarm.addListener((alarm) => {
    if (alarm.name !== WATCH_ALARM) return
    stream.ensure()
    // While the SSE stream is healthy every change already triggers a fresh
    // read, so the alarm only has work to do while it is down or reconnecting.
    if (!stream.isConnected()) check()
  })

  const answerHelp = async (help: AnnouncedHelp, button: number) => {
    if (button === HELP_NOTIFICATION_BUTTONS.helpNow) {
      // The takeover bar on that tab takes it from here, Hand back included.
      await focusBrowserTab(help.browserTabId).catch(() => {})
    } else if (button === HELP_NOTIFICATION_BUTTONS.stopTask) {
      await (await client())
        .cancelSession({ sessionId: help.sessionId })
        .catch(() => {})
      check()
    }
  }

  const answerAsk = async (ask: AnnouncedAsk, button: number) => {
    if (button === CONNECT_NOTIFICATION_BUTTONS.openConnectors) {
      await openConnectorsPage(ask.requestId).catch(() => {})
    } else if (button === CONNECT_NOTIFICATION_BUTTONS.notNow) {
      await asks.decline(ask.requestId)
    }
  }

  /** Both kinds share one id space and one pair of listeners, told apart by what was announced. */
  const answer = async (requestId: string, button: number) => {
    const item = await watcher.lookup(requestId)
    await chrome.notifications.clear(requestId).catch(() => {})
    if (!item) return
    if (isAnnouncedAsk(item)) await answerAsk(item, button)
    else await answerHelp(item, button)
  }

  chrome.notifications.onClicked.addListener((notificationId) => {
    if (notificationId === TEST_NOTIFICATION_ID) {
      void chrome.notifications.clear(notificationId)
      return
    }
    // Clicking the notification itself does what its first button does.
    void answer(notificationId, 0)
  })
  chrome.notifications.onButtonClicked.addListener(
    (notificationId, buttonIndex) => void answer(notificationId, buttonIndex),
  )

  check()
  return {
    sync: (sessions) => {
      void watcher.sync(sessions)
    },
    check: () => check(true),
  }
}
