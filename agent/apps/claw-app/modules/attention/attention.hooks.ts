/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { useEffect } from 'react'
import { createQuery } from 'react-query-kit'
import { useConnectors } from '@/modules/api/connectors.hooks'
import {
  attentionTitle,
  type OpenConnectAsk,
  openConnectAsk,
} from './attention.helpers'
import { notificationPermission } from './attention-alerts'

const BASE_TITLE = 'BrowserOS neo'
/** As often as the sidebar looks for help requests, so both reach the count together. */
const ASK_POLL_MS = 5000

/** Puts "(1) Needs you" in the neo tab's title while agents are waiting. */
export function useAttentionTitle(count: number): void {
  // The tab title is document state outside React, so it is set from here.
  useEffect(() => {
    document.title = attentionTitle(count, BASE_TITLE)
    return () => {
      document.title = BASE_TITLE
    }
  }, [count])
}

/**
 * The agent's connect ask that waits on the person, or null. Every caller reads
 * the one cached overview, so the count, the title and the card change at once.
 */
export function useWaitingConnectAsk(
  options: { inBackground?: boolean } = {},
): OpenConnectAsk | null {
  const { data } = useConnectors({
    refetchInterval: ASK_POLL_MS,
    refetchIntervalInBackground: options.inBackground,
  })
  const ask = data ? openConnectAsk(data) : null
  return ask?.waiting ? ask : null
}

export const useNotificationPermission = createQuery({
  queryKey: ['attention', 'permission'],
  fetcher: notificationPermission,
  refetchOnWindowFocus: true,
})
