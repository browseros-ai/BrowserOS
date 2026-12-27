import type { HelpRequest } from '@browseros/claw-api'
import { CircleCheck, Hand, KeyRound, ShieldCheck } from 'lucide-react'
import { Button } from '@/components/motion/button/base'
import type { OpenConnectAsk } from '@/modules/attention/attention.helpers'
import type { LiveSessionCardRecord } from '@/screens/cockpit/cockpit.helpers'
import {
  helpRequestSite,
  helpRequestTitle,
  tabProfileClause,
} from '@/screens/cockpit/cockpit.helpers'
import { ConnectAskAlert } from './ConnectAskAlert'
import { NeedsYouAlert } from './NeedsYouAlert'

interface NeedsYouBannerProps {
  /** Every live session; the banner picks out the ones waiting on a human. */
  sessions: LiveSessionCardRecord[]
  /** An agent's ask to connect an account, on pages that are not about one task. */
  connectAsk?: OpenConnectAsk | null
  onTakeOver: (sessionId: string, browserTabId: number) => void
  onStop: (sessionId: string) => void
  pendingTakeOverSessionId?: string
  cancelPendingSessionId?: string
}

const KIND_ICON = {
  login: KeyRound,
  captcha: ShieldCheck,
  approval: CircleCheck,
  other: Hand,
} as const

const KIND_HINT = {
  login: 'Sign in there, then come back here.',
  captcha: 'Finish the check there, then come back here.',
  approval: 'Look it over there, then come back here.',
  other: 'Do what it asks there, then come back here.',
} as const

/**
 * Every agent waiting on a person, oldest first, each as its own request in
 * plain words with one clear action. This is the only amber surface on Home.
 */
export function NeedsYouBanner({
  sessions,
  connectAsk,
  onTakeOver,
  onStop,
  pendingTakeOverSessionId,
  cancelPendingSessionId,
}: NeedsYouBannerProps) {
  const now = Date.now()
  const pending = sessions.flatMap((session) => {
    const help = session.helpRequest
    if (!help) return []
    return [
      {
        requestedAt: help.requestedAt,
        card: (
          <HelpRequestAlert
            key={session.sessionId}
            session={session}
            help={help}
            now={now}
            onTakeOver={onTakeOver}
            onStop={onStop}
            isTakeOverPending={pendingTakeOverSessionId === session.sessionId}
            isStopPending={cancelPendingSessionId === session.sessionId}
          />
        ),
      },
    ]
  })
  if (connectAsk) {
    pending.push({
      requestedAt: connectAsk.requestedAt,
      card: (
        <ConnectAskAlert
          key={connectAsk.requestId}
          ask={connectAsk}
          now={now}
        />
      ),
    })
  }
  if (pending.length === 0) return null
  pending.sort((left, right) => left.requestedAt - right.requestedAt)

  return (
    <section
      data-needs-you-banner
      aria-label="Waiting for you"
      className="ph-no-capture flex flex-col gap-3"
    >
      {pending.map(({ card }) => card)}
    </section>
  )
}

// ---------------------------------------------------------------------------

interface HelpRequestAlertProps {
  session: LiveSessionCardRecord
  help: HelpRequest
  now: number
  onTakeOver: (sessionId: string, browserTabId: number) => void
  onStop: (sessionId: string) => void
  isTakeOverPending: boolean
  isStopPending: boolean
}

function HelpRequestAlert({
  session,
  help,
  now,
  onTakeOver,
  onStop,
  isTakeOverPending,
  isStopPending,
}: HelpRequestAlertProps) {
  const kind = help.kind ?? 'other'
  const site = helpRequestSite(help)
  const tab = session.browserTabs.find(
    (tab) => tab.browserTabId === help.browserTabId,
  )

  return (
    <NeedsYouAlert
      icon={KIND_ICON[kind]}
      title={helpRequestTitle(session.agentName, help)}
      requestedAt={help.requestedAt}
      now={now}
      reason={help.reason}
      hint={
        <>
          We’ll bring the {site} page to the front{tabProfileClause(tab)}.{' '}
          {KIND_HINT[kind]}
        </>
      }
    >
      <Button
        data-take-over={session.sessionId}
        onClick={() => onTakeOver(session.sessionId, help.browserTabId)}
        disabled={isTakeOverPending}
        className="font-semibold"
      >
        <Hand aria-hidden className="size-4" />
        Help now
      </Button>
      <Button
        variant="ghost"
        data-stop-session={session.sessionId}
        onClick={() => onStop(session.sessionId)}
        disabled={isStopPending}
        className="font-semibold"
      >
        Stop task
      </Button>
    </NeedsYouAlert>
  )
}
