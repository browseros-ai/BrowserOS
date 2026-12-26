/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { Connector, ConnectorsOverview } from '@browseros/claw-api'
import { skipToken } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import {
  useConnectorSearch,
  useConnectors,
} from '@/modules/api/connectors.hooks'
import { splitConnectors } from './connectors.helpers'

const SEARCH_DEBOUNCE_MS = 250
/** While someone is signing in, the page follows along instead of waiting for focus. */
const OPEN_REQUEST_POLL_MS = 2000

export interface ConnectorsData {
  /** Undefined until the first read arrives. */
  overview: ConnectorsOverview | undefined
  /** Connectors with accounts, narrowed to the matches while searching. */
  yours: Connector[]
  /** Connectors that can still be connected, narrowed the same way. */
  more: Connector[]
  isLoading: boolean
  /** The local server didn't answer; `overview` may still hold an earlier read. */
  isError: boolean
  isRetrying: boolean
  retry: () => void
  search: {
    typed: string
    setTyped: (typed: string) => void
    /** The search the lists show, empty when they show everything. */
    query: string
    isPending: boolean
    isError: boolean
  }
}

/** The Connectors page's one data hook: setup, the two lists, and the search. */
export function useConnectorsData(): ConnectorsData {
  // Sign-ins and expiry happen outside this page, so every focus reads again.
  const overview = useConnectors({
    staleTime: 0,
    refetchInterval: (query) =>
      query.state.data?.request ? OPEN_REQUEST_POLL_MS : false,
  })
  const [typed, setTyped] = useState('')
  const [query, setQuery] = useState('')
  // Its own read beside the overview, so a failed search never takes the page down.
  const results = useConnectorSearch({
    variables: query ? { query } : skipToken,
    placeholderData: (previous) => previous,
  })

  // A debounce timer tied to the typed text; the next keystroke or leaving the page clears it.
  useEffect(() => {
    const next = typed.trim()
    if (!next || next === query) return
    const timer = setTimeout(() => setQuery(next), SEARCH_DEBOUNCE_MS)
    return () => clearTimeout(timer)
  }, [typed, query])

  const all = overview.data?.connectors ?? []
  // Until the first matches arrive, everything stays on screen.
  const shown = query ? (results.data?.connectors ?? all) : all

  return {
    overview: overview.data,
    ...splitConnectors(shown),
    isLoading: overview.isPending,
    isError: overview.isError,
    isRetrying: overview.isFetching,
    retry: () => void overview.refetch(),
    search: {
      typed,
      setTyped: (next) => {
        setTyped(next)
        // Clearing the box shows everything at once; only typing waits.
        if (!next.trim()) setQuery('')
      },
      query,
      isPending:
        query !== '' && (results.isPending || results.isPlaceholderData),
      isError: query !== '' && results.isError,
    },
  }
}
