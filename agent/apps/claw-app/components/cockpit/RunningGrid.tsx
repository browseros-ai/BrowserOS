import { useQueryClient } from '@tanstack/react-query'
import { useLiveSessions, useSessions } from '@/modules/api/audit.hooks'
import { useCancelSession } from '@/modules/api/cancel.hooks'
import { useWatchTab } from '@/modules/api/watch.hooks'
import type { LiveSessionCardRecord } from '@/screens/cockpit/cockpit.helpers'
import { AgentRunningCard } from './AgentRunningCard'

interface RunningGridProps {
  sessions: LiveSessionCardRecord[]
  /** Foreground a blocked agent's tab and open the in-control bar. */
  onTakeOver?: (sessionId: string, browserTabId: number) => void
  takeOverPendingSessionId?: string
  /** The session whose page the person is in control of, if any. */
  inControlSessionId?: string
}

/** What the agents are doing now, one compact card per task; nothing while idle. */
export function RunningGrid({
  sessions,
  onTakeOver,
  takeOverPendingSessionId,
  inControlSessionId,
}: RunningGridProps) {
  const queryClient = useQueryClient()
  const watch = useWatchTab()
  const cancel = useCancelSession()

  if (sessions.length === 0) return null

  const onStop = (sessionId: string) => {
    cancel.mutate(
      { sessionId },
      {
        onSuccess: () => {
          void queryClient.invalidateQueries({
            queryKey: useLiveSessions.getKey(),
          })
          void queryClient.invalidateQueries({
            queryKey: useSessions.getKey(),
          })
        },
        onError: (err) => {
          // eslint-disable-next-line no-console
          console.warn('cancel session failed', { sessionId, err })
        },
      },
    )
  }
  const cancelPendingSessionId =
    cancel.isPending && cancel.variables
      ? cancel.variables.sessionId
      : undefined

  return (
    <section
      aria-labelledby="happening-now"
      className="ph-no-capture flex flex-col gap-3.5"
    >
      <h2
        id="happening-now"
        className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em]"
      >
        Happening now
      </h2>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(280px,1fr))] gap-4">
        {sessions.map((session) => {
          const help = session.helpRequest
          return (
            <AgentRunningCard
              key={session.sessionId}
              session={session}
              inControl={inControlSessionId === session.sessionId}
              onGoToTab={(tab, event) =>
                watch.mutate({
                  sessionId: session.sessionId,
                  browserTabId: tab.browserTabId,
                  watchToken: tab.watchToken,
                  trusted: event.isTrusted,
                })
              }
              onTakeOver={
                help && onTakeOver
                  ? () => onTakeOver(session.sessionId, help.browserTabId)
                  : undefined
              }
              onStop={() => onStop(session.sessionId)}
              isFocusPending={
                help
                  ? takeOverPendingSessionId === session.sessionId
                  : watch.isPending &&
                    watch.variables.sessionId === session.sessionId
              }
              isCancelPending={cancelPendingSessionId === session.sessionId}
            />
          )
        })}
      </div>
    </section>
  )
}
