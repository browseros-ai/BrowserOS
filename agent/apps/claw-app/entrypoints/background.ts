import { registerDiagnostics } from '@browseros/diagnostics/extension'
/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { SessionSummary } from '@browseros/claw-api'
import { defineBackground } from 'wxt/utils/define-background'
import { resolveBrowserOSServerBaseUrl } from '@/modules/api/browseros-ports'
import { type Attention, registerAttention } from '@/modules/attention/register'
import { createRecordingsRelay } from '@/modules/recorder'
import { takeoverContextsByTab } from '@/modules/takeover/live-help'
import type {
  TakeoverContext,
  TakeoverResolveMessage,
  TakeoverUpdateMessage,
} from '@/modules/takeover/takeover.types'
import { createTakeoverBridge } from '@/modules/takeover/takeover-bridge'
import { registerExtensionUpdates } from '@/modules/updates/register'
import { watchTab } from '@/modules/watch/worker'

/** Supplies Chrome's trusted tab/document identity to the durable recorder relay. */
export default defineBackground(() => {
  // CDP can address this worker in one profile. Keep Watch off the message bus.
  Object.assign(globalThis, { browserosWatchTab: watchTab })
  registerExtensionUpdates()
  registerDiagnostics('browseros-neo', resolveBrowserOSServerBaseUrl)
  const relay = createRecordingsRelay({
    resolveServerBaseUrl: resolveBrowserOSServerBaseUrl,
  })
  const requestResnapshot = (tabId: number) => {
    // Tabs can disappear between recovery detection and message delivery.
    try {
      void chrome.tabs
        .sendMessage(tabId, { type: 'recorder-resnapshot' })
        .catch(() => {})
    } catch {}
  }
  const requestStop = (tabId: number) => {
    // The tab's session has ended; stop recording it through the cleanup grace.
    try {
      void chrome.tabs
        .sendMessage(tabId, { type: 'recorder-stop' })
        .catch(() => {})
    } catch {}
  }

  relay.onTabRecoveredAfterLoss(requestResnapshot)
  relay.onTabRecordingRetired(requestStop)
  void relay.start().catch((error) => {
    console.warn('[browseros-claw replay] durable outbox startup failed', error)
  })

  // Answers the in-page takeover bar: whether the sender's tab is the one a
  // parked agent is blocked on, and relays the human's Hand back.
  // Help alerts ride on every live-sessions read the takeover bar makes, and
  // look on their own when no page is polling.
  let attention: Attention | null = null

  // Push takeover changes to the exact tabs that are blocked (or were), so
  // ordinary pages need no frequent polling and no mounted UI.
  const pushedTakeover = new Map<number, TakeoverContext>()
  const sameContext = (left: TakeoverContext, right: TakeoverContext) =>
    left.sessionId === right.sessionId &&
    left.requestedAt === right.requestedAt &&
    left.agentLabel === right.agentLabel &&
    left.reason === right.reason &&
    left.resumeHint === right.resumeHint &&
    left.site === right.site
  const sendTakeoverUpdate = (
    tabId: number,
    response: TakeoverUpdateMessage['response'],
  ) => {
    try {
      void chrome.tabs
        .sendMessage(tabId, {
          type: 'takeover-update',
          response,
        } satisfies TakeoverUpdateMessage)
        .catch(() => {})
    } catch {}
  }
  const pushTakeover = (sessions: readonly SessionSummary[]) => {
    const next = takeoverContextsByTab([...sessions])
    const tabIds = new Set([...pushedTakeover.keys(), ...next.keys()])
    for (const tabId of tabIds) {
      const previous = pushedTakeover.get(tabId)
      const current = next.get(tabId)
      if (current) pushedTakeover.set(tabId, current)
      else pushedTakeover.delete(tabId)
      if (current && previous && sameContext(previous, current)) continue
      sendTakeoverUpdate(
        tabId,
        current ? { active: true, context: current } : { active: false },
      )
    }
  }

  const takeover = createTakeoverBridge({
    resolveServerBaseUrl: resolveBrowserOSServerBaseUrl,
    onLiveSessions: (sessions) => {
      attention?.sync(sessions)
      pushTakeover(sessions)
    },
  })
  attention = registerAttention({
    resolveServerBaseUrl: resolveBrowserOSServerBaseUrl,
    liveSessions: takeover.liveSessions,
  })
  chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
    const takeoverMessage = message as { type?: unknown }
    if (takeoverMessage.type === 'takeover-poll') {
      const tabId = sender.tab?.id
      if (typeof tabId !== 'number') {
        sendResponse({ active: false })
        return false
      }
      void takeover
        .pollForTab(tabId)
        .then(sendResponse)
        .catch(() => sendResponse({ active: false }))
      return true
    }
    if (takeoverMessage.type === 'takeover-resolve') {
      const { sessionId, note } = message as TakeoverResolveMessage
      void takeover
        .resolve(sessionId, note)
        .then(() => sendResponse({ ok: true }))
        .catch(() => sendResponse({ ok: false }))
      return true
    }
    return false
  })

  chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
    const recorderMessage = message as {
      type?: unknown
      ndjson?: unknown
      hasGap?: unknown
    }
    const tabId = sender.tab?.id
    const documentId = sender.documentId
    if (
      recorderMessage.type !== 'recorder-events' ||
      typeof recorderMessage.ndjson !== 'string' ||
      typeof recorderMessage.hasGap !== 'boolean' ||
      typeof tabId !== 'number' ||
      typeof documentId !== 'string'
    ) {
      return false
    }
    void relay
      .post(tabId, documentId, recorderMessage.ndjson, recorderMessage.hasGap)
      .then(() => sendResponse({ persisted: true }))
      .catch(() => sendResponse({ persisted: false }))
    return true
  })
})
