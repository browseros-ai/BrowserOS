import { useMutation, useQueryClient } from '@tanstack/react-query'
import { toastApiError } from '@/modules/toast/toast'
import { useLiveSessions } from './audit.hooks'
import { managedCockpitUrl } from './browseros-ports'
import { apiClientForBaseUrl } from './client'

interface WatchSelection {
  sessionId: string
  browserTabId: number
  watchToken?: string
  trusted: boolean
}

/** Only a foreground cockpit click can request focus. Never queue it for reconnect. */
export function useWatchTab() {
  const queries = useQueryClient()
  return useMutation({
    retry: false,
    networkMode: 'always',
    mutationFn: async ({
      sessionId,
      browserTabId,
      watchToken,
      trusted,
    }: WatchSelection) => {
      const base = await managedCockpitUrl(true)
      if (!base || !trusted || !watchToken) throw new Error('Watch unavailable')
      if (!document.hasFocus() || !navigator.userActivation?.isActive) {
        throw new Error('Watch requires an active cockpit')
      }
      await apiClientForBaseUrl(base).watchSessionTab(sessionId, {
        browserTabId,
        watchToken,
      })
    },
    onError: () => {
      toastApiError('Could not bring the agent tab forward')
      void queries.invalidateQueries({ queryKey: useLiveSessions.getKey() })
    },
  })
}
