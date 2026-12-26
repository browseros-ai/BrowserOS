/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The background worker's side of an agent's ask to connect an account: reads
 * the open request, declines it, and opens the page where it is answered.
 */

import type { ConnectorsOverview } from '@browseros/claw-api'
import type { ClawApiClient } from '@browseros/claw-api-client'
import { focusBrowserTab } from '@/modules/api/focus.hooks'
import { type OpenConnectAsk, openConnectAsk } from './attention.helpers'

export interface ConnectAsksOptions {
  client: () => Promise<
    Pick<ClawApiClient, 'getConnectors' | 'cancelConnectorRequest'>
  >
  /** Called with the ask as each read finds it, null when there is none. */
  onRead: (ask: OpenConnectAsk | null) => void
}

export interface ConnectAsks {
  /** Reads the open request. An unreachable server changes nothing. */
  check: () => Promise<void>
  /** Declines one request. The agent's task carries on. */
  decline: (requestId: string) => Promise<void>
}

export function createConnectAsks({
  client,
  onRead,
}: ConnectAsksOptions): ConnectAsks {
  // The alarm, the stream and a decline can overlap. A read is dropped once
  // anything that started after it has landed; a slow one would otherwise bring
  // back an ask that has ended and announce it again.
  let started = 0
  let landed = 0
  const land = (turn: number, overview: ConnectorsOverview) => {
    if (turn < landed) return
    landed = turn
    onRead(openConnectAsk(overview))
  }

  const check = async () => {
    started += 1
    const turn = started
    try {
      land(turn, await (await client()).getConnectors())
    } catch {}
  }

  return {
    check,
    async decline(requestId) {
      try {
        const overview = await (await client()).cancelConnectorRequest({
          id: requestId,
        })
        // Counted from its answer: a read sent before that may predate it.
        started += 1
        land(started, overview)
      } catch {
        // Already ended, or the server is away. Ask what is true now.
        await check()
      }
    },
  }
}

const CONNECTORS_ROUTE = '#/connectors'

/**
 * A tab that already shows the Connectors page. Asked of the extension's own
 * documents: a cockpit opened as the new tab page reports `chrome://newtab/` as
 * its tab address on every route.
 */
async function connectorsTab(cockpit: string): Promise<number | undefined> {
  const pages = await chrome.runtime.getContexts({
    contextTypes: ['TAB' as chrome.runtime.ContextType.TAB],
  })
  return pages.find(
    (page) => page.documentUrl?.split('?')[0] === cockpit + CONNECTORS_ROUTE,
  )?.tabId
}

/**
 * Brings the Connectors page to the front on one request, reusing a tab that
 * already shows the page. The person may be in another app, with no browser
 * window open at all, so the last resort is a new window.
 */
export async function openConnectorsPage(requestId: string): Promise<void> {
  const cockpit = chrome.runtime.getURL('newtab.html')
  const url = `${cockpit}${CONNECTORS_ROUTE}?request=${encodeURIComponent(requestId)}`
  let tab: chrome.tabs.Tab | undefined
  try {
    const open = await connectorsTab(cockpit)
    // Only the route changes, so an open page keeps its state.
    tab =
      open === undefined
        ? await chrome.tabs.create({ url })
        : await chrome.tabs.update(open, { url })
  } catch {}
  if (tab?.id === undefined) await chrome.windows.create({ url, focused: true })
  else await focusBrowserTab(tab.id)
}
