import { Eye, Hand, Square, UserRound } from 'lucide-react'
import { useId } from 'react'
import { AgentProgress } from '@/components/agents/loading-states/agent-progress'
import { SiteChip } from '@/components/favicon/SiteChip'
import { AgentMark } from '@/components/harness/AgentMark'
import {
  AnimatedBadge,
  type AnimatedBadgeStatus,
} from '@/components/motion/animated-badge'
import { AspectRatio } from '@/components/motion/aspect-ratio'
import { Button } from '@/components/motion/button/base'
import { Card } from '@/components/motion/card'
import { describeIdleStep, describeLiveStep } from '@/lib/step-sentences'
import { cn } from '@/lib/utils'
import type { LiveSessionCardRecord } from '@/screens/cockpit/cockpit.helpers'
import {
  helpRequestSite,
  siteOf,
  taskProfilePhrase,
} from '@/screens/cockpit/cockpit.helpers'
import { MiniScreencast } from './MiniScreencast'
import { type GoToTab, TabCountChip } from './TabCountChip'

interface AgentRunningCardProps {
  session: LiveSessionCardRecord
  /** True while the person is in control of this session's page. */
  inControl?: boolean
  /** Brings one of the session's browser tabs to the front. */
  onGoToTab: GoToTab
  onTakeOver?: () => void
  onStop: () => void
  isFocusPending?: boolean
  isCancelPending?: boolean
}

/** The corner badge: the one thing about this task a person should notice first. */
function cardBadge(
  inControl: boolean | undefined,
  waiting: boolean,
  idle: boolean,
): { status: AnimatedBadgeStatus; label: string } {
  const status = waiting ? 'warning' : idle ? 'neutral' : 'loading'
  if (inControl) return { status, label: 'You’re in control' }
  if (waiting) return { status, label: 'Waiting for you' }
  return { status, label: idle ? 'Idle' : 'Working' }
}

/**
 * One task an agent is doing right now: a framed live picture of the page,
 * what it is doing in a sentence, which agent, and the tabs it is working in.
 */
export function AgentRunningCard({
  session,
  inControl,
  onGoToTab,
  onTakeOver,
  onStop,
  isFocusPending,
  isCancelPending,
}: AgentRunningCardProps) {
  // browserTabs is sorted by activity, so the first tab is the one in use.
  const tab = session.browserTabs[0]
  const descriptionId = useId()
  const help = session.helpRequest
  const waiting = help !== undefined
  const profile = taskProfilePhrase(session.browserTabs)
  const actionTab =
    help && !inControl && onTakeOver
      ? session.browserTabs.find((t) => t.browserTabId === help.browserTabId)
      : tab
  const describedBy = actionTab?.browserProfile ? descriptionId : undefined
  // No tool call for a minute: the agent may be thinking or already finished. The card stays
  // until the session ends, but stops claiming the agent is busy.
  const idle = !waiting && !inControl && session.state === 'idle'
  const badge = cardBadge(inControl, waiting, idle)
  const site = help
    ? helpRequestSite(help)
    : tab
      ? siteOf(tab.url)
      : 'No page yet'
  const pageUrl = help?.url ?? tab?.url
  const startedSeconds = Math.max(0, (Date.now() - session.startedAt) / 1000)

  return (
    <Card
      data-session-card={session.sessionId}
      data-needs-you={waiting ? session.sessionId : undefined}
      size="compact"
      className={cn(
        'gap-0 border-border-2 p-3 shadow-card',
        // Working cards take the same calm blue as Home's promotion bar;
        // waiting ones stay plain so amber alone says "needs you".
        waiting || inControl || idle ? 'bg-card' : 'bg-accent-tint',
      )}
    >
      <AspectRatio
        ratio={16 / 9}
        animated={false}
        className="rounded-md bg-bg-sunken shadow-shot"
      >
        <MiniScreencast
          site={site}
          live={session.state === 'active'}
          sessionId={session.sessionId}
          browserTabId={tab?.browserTabId}
          className="h-full w-full"
        />
        <AnimatedBadge
          status={badge.status}
          size="sm"
          className="absolute top-2 left-2 shadow-card"
        >
          {badge.label}
        </AnimatedBadge>
        {pageUrl ? (
          <SiteChip
            site={pageUrl}
            size="md"
            className="absolute bottom-2 left-2"
          />
        ) : null}
      </AspectRatio>
      <div className="flex flex-1 flex-col gap-1 px-1 pt-3 pb-0.5">
        <h3 className="font-bold text-[15.5px] text-cyanotype-ink leading-[1.3] tracking-[-0.01em]">
          {session.name || tab?.title || site}
        </h3>
        {waiting ? (
          <p className="text-[14px] text-ink-2">{help.reason}</p>
        ) : (
          <AgentProgress
            label={idle ? describeIdleStep(tab) : describeLiveStep(tab)}
            initialSeconds={startedSeconds}
            running={session.state === 'active'}
            className="min-w-0 gap-2 font-sans text-[14px] text-ink-2 [&>span:last-child]:whitespace-nowrap [&>span:nth-child(2)]:min-w-0 [&>span:nth-child(2)]:truncate"
          />
        )}
        <p className="flex flex-wrap items-center gap-2 text-[13.5px] text-ink-3">
          <AgentMark
            harness={session.harness}
            label={session.label}
            color={session.color}
          />
          {session.browserTabs.length > 1 ? (
            <>
              <span aria-hidden className="text-ink-4">
                ·
              </span>
              <TabCountChip
                browserTabs={session.browserTabs}
                onScreenBrowserTabId={tab?.browserTabId}
                onGoToTab={onGoToTab}
              />
            </>
          ) : null}
        </p>
        {profile && <ProfileLine id={descriptionId} profile={profile} />}
        <div className="mt-auto flex gap-2 pt-2.5">
          {waiting && !inControl && onTakeOver ? (
            <Button
              size="sm"
              aria-describedby={describedBy}
              data-take-over={session.sessionId}
              onClick={onTakeOver}
              disabled={isFocusPending}
              className="h-[34px] px-3.5 font-semibold text-[13.5px]"
            >
              <Hand aria-hidden className="size-[15px]" />
              Help now
            </Button>
          ) : tab ? (
            <Button
              size="sm"
              variant="secondary"
              aria-describedby={describedBy}
              data-watch-browser-tab={tab.browserTabId}
              onClick={(event) => onGoToTab(tab, event)}
              disabled={isFocusPending}
              className="h-[34px] px-3.5 font-semibold text-[13.5px]"
            >
              <Eye aria-hidden className="size-[15px]" />
              {inControl ? 'Go to the page' : 'Watch'}
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            data-stop-session={session.sessionId}
            onClick={onStop}
            disabled={isCancelPending}
            aria-label={isCancelPending ? 'Stopping the task' : 'Stop the task'}
            className="h-[34px] px-3 font-semibold text-[13.5px]"
          >
            <Square aria-hidden className="size-[15px]" />
            {isCancelPending ? 'Stopping' : 'Stop'}
          </Button>
        </div>
      </div>
    </Card>
  )
}

function ProfileLine({
  id,
  profile,
}: {
  id: string
  profile: NonNullable<ReturnType<typeof taskProfilePhrase>>
}) {
  return (
    <p
      id={id}
      title={profile.text}
      className="flex min-w-0 items-center gap-1.5 text-[13.5px] text-ink-2"
    >
      <span
        aria-hidden
        className="grid size-[22px] shrink-0 place-items-center rounded-full border border-border-2 bg-card"
      >
        <UserRound className="size-[13px] text-ink-3" />
      </span>
      <span className="sr-only">{profile.text}</span>
      <span aria-hidden className="flex min-w-0 gap-[0.28em] whitespace-nowrap">
        <span className="shrink-0">{profile.prefix}</span>
        {profile.name && (
          <bdi className="min-w-0 truncate font-semibold text-ink">
            {profile.name}
          </bdi>
        )}
        {profile.suffix && <span className="shrink-0">{profile.suffix}</span>}
      </span>
    </p>
  )
}
