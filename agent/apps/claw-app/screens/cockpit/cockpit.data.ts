import { useEffect, useRef } from 'react'
import { useLiveSessions } from '@/modules/api/audit.hooks'
import {
  type LiveSessionCardRecord,
  sessionsToLiveCards,
} from './cockpit.helpers'
import { liveSessionsPollInterval, usePageVisible } from './cockpit.polling'

export interface CockpitData {
  sessions: LiveSessionCardRecord[]
  isPending: boolean
}

/** Builds Running now exclusively from the complete live-session snapshot. */
export function useCockpitData(): CockpitData {
  const visible = usePageVisible()
  // Running now needs a live snapshot: keep background polling so the Home
  // tab title follows help while hidden, but back off once idle.
  const liveSessions = useLiveSessions({
    refetchInterval: (query) =>
      liveSessionsPollInterval(
        visible,
        (query.state.data?.items.length ?? 0) > 0,
      ),
    refetchIntervalInBackground: true,
  })
  const selectedTabBySessionRef = useRef<Map<string, number>>(new Map())
  const sessions = sessionsToLiveCards(liveSessions.data?.items ?? [], {
    stickySelection: selectedTabBySessionRef.current,
  })

  useEffect(() => {
    selectedTabBySessionRef.current = new Map(
      sessions.flatMap((session) =>
        session.selectedTab
          ? [[session.sessionId, session.selectedTab.browserTabId] as const]
          : [],
      ),
    )
  }, [sessions])

  return { sessions, isPending: liveSessions.isPending }
}
