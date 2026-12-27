/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Connectors: the apps agents can use without a page, their accounts, and the
 * provider key they run on. Every route but the catalog answers the whole
 * overview, so a mutation's reply goes into the cache through `storeConnectors`.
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
import type { QueryClient } from '@tanstack/react-query'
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

interface SaveConnectorsKeyVariables {
  /**
   * Hands over the pasted key at the moment it is sent. The query client keeps
   * a mutation's variables, so they hold this function and never the key.
   */
  readKey: () => string
  /** Only after the person agreed to a key from a different project. */
  replaceProject?: boolean
}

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

export const useSaveConnectorsKey = createMutation<
  ConnectorsOverview,
  SaveConnectorsKeyVariables
>({
  mutationFn: async ({ readKey, replaceProject }) => {
    const key = readKey()
    const client = await apiClient()
    return client.saveConnectorsSetup(
      replaceProject ? { key, replaceProject } : { key },
    )
  },
})

export const useRemoveConnectorsKey = createMutation<ConnectorsOverview>({
  mutationFn: async () => (await apiClient()).removeConnectorsSetup(),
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
