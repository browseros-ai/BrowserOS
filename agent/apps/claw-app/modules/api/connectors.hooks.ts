/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Connectors: the apps agents can use without a page, their accounts, and
 * whether this computer's plan includes them. The local server reaches the
 * provider through BrowserOS's service for all of it, searches included; the
 * page never does. Every route but the catalog answers the whole overview, so a
 * mutation's reply goes into the cache through `storeConnectors`.
 */

import type {
  ConfirmConnectorIdentityRequest,
  ConnectorAccess,
  ConnectorsCatalog,
  ConnectorsOverview,
  ReconnectConnectorAccountRequest,
  StartConnectorAccountRequest,
  UpdateConnectorAccountRequest,
} from '@browseros/claw-api'
import { hashKey, type Query, type QueryClient } from '@tanstack/react-query'
import { createMutation, createQuery } from 'react-query-kit'
import { apiClient } from './client'

/** Setup, every connector with accounts, then the featured ones (idle background reads). */
export const useConnectors = createQuery<ConnectorsOverview>({
  queryKey: ['api', 'connectors'],
  fetcher: async () => (await apiClient()).getConnectors(),
})

/**
 * Foreground Connectors page read: honors the server's 30-second account cache
 * on mount and window focus without causing idle attention polls to hit the provider.
 */
export const useConnectorsPage = createQuery<ConnectorsOverview>({
  queryKey: ['api', 'connectors', 'page'],
  fetcher: async () =>
    (await apiClient()).getConnectors({ refresh: 'foreground' }),
})

/**
 * Every app that can be connected, without accounts. It is a long list that
 * rarely changes, so only the Connectors page reads it, and its key stays
 * outside the overview's: a change to an account cancels and rereads everything
 * under that one.
 */
export const useConnectorsCatalog = createQuery<ConnectorsCatalog>({
  queryKey: ['api', 'connectors-catalog'],
  fetcher: async () =>
    (await apiClient()).getConnectorsCatalog({ refresh: 'foreground' }),
})

/** The connectors matching a search. Pass `skipToken` as the variables when there is none. */
export const useConnectorSearch = createQuery<
  ConnectorsOverview,
  { query: string }
>({
  queryKey: ['api', 'connectors', 'search'],
  fetcher: async ({ query }) => (await apiClient()).getConnectors({ query }),
})

/**
 * This page's own browser tab. The server opens the sign-in page in that tab's
 * window, so the person is offered the accounts of the profile they are in.
 * Every call that can open one asks for it here, so none can leave it out.
 */
async function ownTabId(): Promise<number> {
  const tab = await chrome.tabs.getCurrent()
  if (tab?.id === undefined) throw new Error('This page is not in a tab')
  return tab.id
}

/** A new account under a label, or a new sign-in for an account that has one. */
export type StartConnectorRequestVariables =
  | Omit<StartConnectorAccountRequest, 'tabId'>
  | Omit<ReconnectConnectorAccountRequest, 'tabId'>

export const useStartConnectorRequest = createMutation<
  ConnectorsOverview,
  StartConnectorRequestVariables
>({
  mutationFn: async (variables) => {
    const tabId = await ownTabId()
    return (await apiClient()).createConnectorRequest({ ...variables, tabId })
  },
})

/**
 * The person's Continue on an open request: it answers an agent's ask, and
 * opens the sign-in page again. The server never keeps more than one open.
 */
export const useContinueConnectorRequest = createMutation<
  ConnectorsOverview,
  { id: string; access: ConnectorAccess }
>({
  mutationFn: async ({ id, access }) => {
    const tabId = await ownTabId()
    return (await apiClient()).confirmConnectorRequest({
      id,
      body: { access, tabId },
    })
  },
})

/** Says which account a reconnect came back with, and what agents may do with it. */
export const useAnswerConnectorIdentity = createMutation<
  ConnectorsOverview,
  { id: string } & ConfirmConnectorIdentityRequest
>({
  mutationFn: async ({ id, sameAccount, access }) =>
    (await apiClient()).confirmConnectorRequest({
      id,
      body: { sameAccount, access },
    }),
})

export const useUpdateConnectorAccount = createMutation<
  ConnectorsOverview,
  { id: string } & UpdateConnectorAccountRequest
>({
  mutationFn: async ({ id, ...body }) =>
    (await apiClient()).updateConnectorAccount({ id, body }),
})

/** One more read of the account's address, from the app itself. */
export const useCheckConnectorAddress = createMutation<
  ConnectorsOverview,
  { id: string }
>({
  mutationFn: async ({ id }) =>
    (await apiClient()).checkConnectorAccountAddress({ id }),
})

export const useDisconnectConnectorAccount = createMutation<
  ConnectorsOverview,
  { id: string }
>({
  mutationFn: async ({ id }) =>
    (await apiClient()).disconnectConnectorAccount({ id }),
})

/** Declines an open request, or dismisses one that ended. Never stops the agent's task. */
export const useCancelConnectorRequest = createMutation<
  ConnectorsOverview,
  { id: string }
>({
  mutationFn: async ({ id }) =>
    (await apiClient()).cancelConnectorRequest({ id }),
})

/**
 * Puts a mutation's overview on the page and drops searches made before it.
 * A read already on its way started before the change, so it is cancelled
 * first; it would otherwise land later and put the old state back.
 */
export async function storeConnectors(
  queryClient: QueryClient,
  overview: ConnectorsOverview,
): Promise<void> {
  await queryClient.cancelQueries({ queryKey: useConnectors.getKey() })
  queryClient.setQueryData(useConnectors.getKey(), overview)
  queryClient.setQueryData(useConnectorsPage.getKey(), overview)
  void queryClient.invalidateQueries({ queryKey: useConnectorSearch.getKey() })
}

/**
 * Reads the overview and any search again. For a refused change, which usually
 * means the page was behind, and for a change that a poll brought in.
 */
export function rereadConnectors(queryClient: QueryClient): void {
  // The search key starts with the overview's, so this covers both.
  void queryClient.invalidateQueries({ queryKey: useConnectors.getKey() })
}

/**
 * Drops the list of apps and every search from under an open page, whose plan
 * turns out to have ended. `followPlan` does the same for a closed one.
 */
export function forgetConnectorLists(queryClient: QueryClient): void {
  void queryClient.resetQueries({ queryKey: useConnectorsCatalog.getKey() })
  void queryClient.resetQueries({ queryKey: useConnectorSearch.getKey() })
}

/**
 * Applies a fresh off-plan (`hosted !== 'on'`) fallback search reply to both
 * idle and page overviews and invalidates/drops cached app lists and searches.
 * Replies older than a newer idle or page overview are ignored.
 */
export function applyOffPlanSearch(
  queryClient: QueryClient,
  overview: ConnectorsOverview,
  updatedAt: number,
): void {
  if (overview.hosted === 'on') return
  const idleKey = useConnectors.getKey()
  const pageKey = useConnectorsPage.getKey()
  const newestKnown = Math.max(
    queryClient.getQueryState(idleKey)?.dataUpdatedAt ?? 0,
    queryClient.getQueryState(pageKey)?.dataUpdatedAt ?? 0,
  )
  if (updatedAt < newestKnown) return

  const hadPage = queryClient.getQueryState(pageKey) !== undefined
  const predicate = (query: Query) => query.getObserversCount() === 0
  void queryClient.cancelQueries({ queryKey: idleKey, exact: true })
  void queryClient.cancelQueries({ queryKey: pageKey, exact: true })
  queryClient.setQueryData(idleKey, overview, { updatedAt })
  if (hadPage && queryClient.getQueryData(pageKey) !== overview) {
    queryClient.setQueryData(pageKey, overview, { updatedAt })
  }
  for (const queryKey of [
    useConnectorsCatalog.getKey(),
    useConnectorSearch.getKey(),
  ]) {
    void queryClient.invalidateQueries({ queryKey, refetchType: 'none' })
    queryClient.removeQueries({ queryKey, predicate })
  }
}

/**
 * Keeps what was read under one plan from being used under the next. The cache
 * outlasts the Connectors page, and a plan that ended and came back while the
 * page was closed looks the same at both ends. So this follows every overview
 * that reaches the cache, from whichever screen (and off-plan fallback
 * searches):
 *
 *   connectors off ► what the page left behind is dropped
 *   out of reach   ► the list of apps is kept, and read again before long
 *
 * It only ever drops or marks, and never reads, so the sidebar's poll costs no
 * more than before. A change that no overview caught can't be seen here; the
 * list's own ten minutes are the limit on that.
 */
export function followPlan(queryClient: QueryClient): () => void {
  const pageKey = useConnectorsPage.getKey()
  const searchKey = useConnectorSearch.getKey()
  const idleHash = hashKey(useConnectors.getKey())
  const pageHash = hashKey(pageKey)
  // An open page swaps its own lists as it redraws; taking one from under it
  // would only have it read again while the plan is off.
  const predicate = (query: Query) => query.getObserversCount() === 0
  const isSearchKey = (queryKey: readonly unknown[]) =>
    searchKey.every((part, index) => queryKey[index] === part)

  return queryClient.getQueryCache().subscribe((event) => {
    if (event.type !== 'updated' || event.action.type !== 'success') return
    const { queryHash, queryKey, state } = event.query
    const isSearch = isSearchKey(queryKey)
    if (queryHash !== idleHash && queryHash !== pageHash && !isSearch) return
    const overview = state.data as ConnectorsOverview

    if (overview.hosted === 'on') {
      // An isolated search outage keeps the page up and the search retryable.
      if (isSearch || overview.setup === 'ready') return
      void queryClient.invalidateQueries({
        queryKey: useConnectorsCatalog.getKey(),
        refetchType: 'none',
      })
      return
    }

    if (isSearch) {
      applyOffPlanSearch(queryClient, overview, state.dataUpdatedAt)
      return
    }

    // Removing also cancels a read that set out before the plan ended.
    for (const queryKey of [
      useConnectorsCatalog.getKey(),
      useConnectorSearch.getKey(),
    ]) {
      queryClient.removeQueries({ queryKey, predicate })
    }
    if (queryHash === pageHash) return
    // The page's overview has accounts and featured apps of its own. This one
    // takes its place, so the page opens on it instead of on a blank.
    const hadPage = queryClient.getQueryData(pageKey) !== undefined
    queryClient.removeQueries({ queryKey: pageKey, exact: true, predicate })
    if (hadPage && queryClient.getQueryState(pageKey) === undefined) {
      queryClient.setQueryData(pageKey, overview, {
        updatedAt: state.dataUpdatedAt,
      })
    }
  })
}
