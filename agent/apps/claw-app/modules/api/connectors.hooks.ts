/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Connectors: the apps agents can use without a page, their accounts, and the
 * provider key they run on. Every route answers the whole overview, so a
 * mutation's reply goes into the cache through `storeConnectors`.
 */

import type { ConnectorsOverview } from '@browseros/claw-api'
import type { QueryClient } from '@tanstack/react-query'
import { createMutation, createQuery } from 'react-query-kit'
import { apiClient } from './client'

/** Setup, every connector with accounts, then the featured ones. */
export const useConnectors = createQuery<ConnectorsOverview>({
  queryKey: ['api', 'connectors'],
  fetcher: async () => (await apiClient()).getConnectors(),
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
  void queryClient.invalidateQueries({ queryKey: useConnectorSearch.getKey() })
}
