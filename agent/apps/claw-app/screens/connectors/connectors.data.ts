/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type {
  Connector,
  ConnectorsCatalog,
  ConnectorsOverview,
  ConnectorsSetupState,
} from '@browseros/claw-api'
import {
  skipToken,
  type UseQueryResult,
  useQueryClient,
} from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { useSearchParams } from 'react-router'
import { apiClient } from '@/modules/api/client'
import {
  storeConnectors,
  useConnectorSearch,
  useConnectors,
  useConnectorsCatalog,
  useConnectorsPage,
} from '@/modules/api/connectors.hooks'
import {
  matchConnectors,
  splitConnectors,
  unconnectedApps,
} from './connectors.helpers'

const SEARCH_DEBOUNCE_MS = 250
/** While someone is signing in, the page follows along instead of waiting for focus. */
const OPEN_REQUEST_POLL_MS = 2000
/** How long the matches of a search that worked are used again without asking. */
const SEARCH_FRESH_MS = 30_000
/** How long the full list of apps is used again without asking. */
const CATALOG_FRESH_MS = 10 * 60_000

export interface ConnectorsData {
  /** Undefined until the first read arrives. */
  overview: ConnectorsOverview | undefined
  /** Connectors with accounts, narrowed to the matches while searching. */
  yours: Connector[]
  /** Connectors that can still be connected, narrowed the same way. */
  more: Connector[]
  /** Whether `more` is drawn from every app there is, or only from the featured ones. */
  hasEveryApp: boolean
  isLoading: boolean
  /** The local server didn't answer; `overview` may still hold an earlier read. */
  isError: boolean
  isRetrying: boolean
  retry: () => void
  search: {
    /** Whether the page has a search box. Without one, no search applies. */
    isAvailable: boolean
    typed: string
    setTyped: (typed: string) => void
    /** The search the lists show, empty when they show everything. */
    query: string
    /** The matches are ahead of the typing, so it is too early to speak their count. */
    isTyping: boolean
    isPending: boolean
    isError: boolean
    isRetrying: boolean
    retry: () => void
  }
}

/**
 * The Connectors page's one data hook: setup, the two lists, and the search.
 *
 *   overview ──► setup, Your apps ─────────────┐
 *   catalog ───► every app, searched here ─────┼─► the two lists
 *   no catalog ► the overview's featured apps, │
 *                searched by the server ───────┘
 *
 * The catalog only ever adds to the page. Until it arrives, or when it can't be
 * read, the overview alone fills both lists and nothing is said about it.
 */
export function useConnectorsData(): ConnectorsData {
  const queryClient = useQueryClient()
  // Sign-ins and expiry happen outside this page, so every focus reads again with 30 s freshness.
  const overview = useConnectorsPage({
    staleTime: 0,
    refetchInterval: (query) =>
      query.state.data?.request ? OPEN_REQUEST_POLL_MS : false,
  })
  useIncomingRequest(overview)
  const setup = overview.data?.setup
  const catalog = useCatalog(setup)
  const [isManualRetry, setIsManualRetry] = useState(false)
  const [typed, setTyped] = useState('')
  // What was typed last time the typing stopped.
  const [submitted, setSubmitted] = useState('')
  // Searching needs a key that works. While it can't, the box is gone and nobody
  // could clear a filter, so the search is set aside: it neither runs nor hides
  // saved accounts. It applies again when the box is back, still filled in.
  const isAvailable = setup === 'ready'
  // Matching on the page costs nothing, so it keeps up with every letter.
  const wanted = catalog ? typed.trim() : submitted
  const query = isAvailable ? wanted : ''
  const asksServer = query !== '' && !catalog
  // Its own read beside the overview, so a failed search never takes the page down.
  const results = useConnectorSearch({
    variables: asksServer ? { query } : skipToken,
    placeholderData: (previous) => previous,
    // A reply from an outage is asked for again as soon as the search is back.
    staleTime: (found) =>
      found.state.data?.setup === 'ready' ? SEARCH_FRESH_MS : 0,
  })

  // A debounce timer tied to the typed text; the next keystroke or leaving the page clears it.
  useEffect(() => {
    const next = typed.trim()
    if (!next || next === submitted) return
    const timer = setTimeout(() => setSubmitted(next), SEARCH_DEBOUNCE_MS)
    return () => clearTimeout(timer)
  }, [typed, submitted])

  const searchUnreachable =
    !results.isPlaceholderData && results.data?.setup === 'unreachable'
  const searchFailed = asksServer && (results.isError || searchUnreachable)

  const listed = overview.data?.connectors ?? []
  // Until the first matches arrive, or when a search fails, everything stays on screen.
  const shown =
    asksServer && !searchFailed ? (results.data?.connectors ?? listed) : listed
  const lists = splitConnectors(shown)

  const retry = () => {
    if (isManualRetry) return
    setIsManualRetry(true)
    void (async () => {
      try {
        const fresh = await (await apiClient()).getConnectors({
          refresh: 'retry',
        })
        await storeConnectors(queryClient, fresh)
      } catch {
        await overview.refetch()
      } finally {
        setIsManualRetry(false)
      }
      if (asksServer) void results.refetch()
      // After the overview, whose retry has the server renew a list that failed,
      // so this one doesn't send it to the provider twice. A read that the
      // recovery already set off is enough.
      void queryClient.invalidateQueries(
        { queryKey: useConnectorsCatalog.getKey() },
        { cancelRefetch: false },
      )
    })()
  }

  return {
    overview: overview.data,
    yours: catalog ? matchConnectors(lists.yours, query) : lists.yours,
    more: catalog
      ? matchConnectors(unconnectedApps(catalog, lists.yours), query)
      : lists.more,
    hasEveryApp: catalog !== undefined,
    isLoading: overview.isPending,
    isError: overview.isError,
    isRetrying: overview.isFetching || isManualRetry,
    retry,
    search: {
      isAvailable,
      typed,
      setTyped: (next) => {
        setTyped(next)
        // Clearing the box shows everything at once; only typing waits.
        if (!next.trim()) setSubmitted('')
      },
      query,
      isTyping: query !== '' && query !== submitted,
      isPending: asksServer && (results.isPending || results.isPlaceholderData),
      isError: searchFailed,
      isRetrying: asksServer && results.isFetching,
      retry: () => void results.refetch(),
    },
  }
}

/**
 * Every app there is, or undefined while the page has to do without the list.
 * That includes a list still in hand from before the key or the provider
 * stopped working: nothing on it could be connected.
 */
function useCatalog(
  setup: ConnectorsSetupState | undefined,
): ConnectorsCatalog | undefined {
  const { data, status } = useConnectorsCatalog({
    // Read beside the overview, not after it, so the page fills in once. When
    // the overview says no key works there is nothing to list until one does.
    enabled: setup === undefined || setup === 'ready',
    // A list from before the key worked, after a failed refresh, or from before
    // an upgrade is asked for again whenever the page opens or returns to focus.
    staleTime: ({ state }) =>
      state.status === 'success' &&
      state.data?.setup === 'ready' &&
      state.data.connect === 'allowed'
        ? CATALOG_FRESH_MS
        : 0,
    // Leaving the page for a while doesn't use up the ten minutes.
    gcTime: CATALOG_FRESH_MS,
  })
  return setup === 'ready' &&
    status === 'success' &&
    data.setup === 'ready' &&
    data.apps.length > 0
    ? data
    : undefined
}

/**
 * Reads the page again when a request it doesn't have turns up. The page polls
 * only while it knows of an open request, so while it stays in front, word of
 * the first one has to come from outside it:
 *
 *   sidebar's poll ──► the idle overview names a request ──┐
 *   notification ────► `?request=<id>` in the address ─────┴─► one page read
 *
 * Each read answers one of those events. The page's own reads can reach the
 * provider, so a timer here would have an idle page polling it.
 */
function useIncomingRequest({
  data,
  dataUpdatedAt,
  refetch,
}: UseQueryResult<ConnectorsOverview>): void {
  const queryClient = useQueryClient()
  const [params] = useSearchParams()
  const linked = params.get('request')
  // Disabled, so it only watches what the sidebar's poll puts in the cache.
  const idle = useConnectors({ enabled: false })
  const waiting = idle.data?.request?.id
  const shown = data?.request?.id

  // Only a newer idle read counts: an older one may name a request the page
  // already saw end. If this read fails, or one already on its way misses the
  // request, the next idle read brings it back here.
  useEffect(() => {
    if (!waiting || waiting === shown) return
    if (idle.dataUpdatedAt > dataUpdatedAt) {
      void refetch({ cancelRefetch: false })
    }
  }, [waiting, shown, idle.dataUpdatedAt, dataUpdatedAt, refetch])

  // A notification can put its link here before the sidebar's next poll. The
  // cache is read at that moment, not followed: a link stays in the address
  // after its request ends, and that is no reason to look for it again.
  useEffect(() => {
    if (!linked) return
    const page = queryClient.getQueryData<ConnectorsOverview>(
      useConnectorsPage.getKey(),
    )
    if (page?.request?.id !== linked) void refetch({ cancelRefetch: false })
  }, [linked, queryClient, refetch])
}
