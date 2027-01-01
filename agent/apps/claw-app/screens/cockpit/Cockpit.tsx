import { skipToken } from '@tanstack/react-query'
import { CockpitOnboarding } from '@/components/cockpit/CockpitOnboarding'
import { InControlBar } from '@/components/cockpit/InControlBar'
import { NeedsYouBanner } from '@/components/cockpit/NeedsYouBanner'
import { PromoSlot, usePromoSlot } from '@/components/cockpit/PromoSlot'
import { RecentActivity } from '@/components/cockpit/RecentActivity'
import { RunningGrid } from '@/components/cockpit/RunningGrid'
import { SavingsCard } from '@/components/cockpit/SavingsCard'
import { UltrafastSummary } from '@/components/cockpit/UltrafastSummary'
import { isUserFacingHarness } from '@/components/harness/harness.types'
import { Page } from '@/components/layout/Page'
import { PageHeader } from '@/components/layout/PageHeader'
import { useSessions } from '@/modules/api/audit.hooks'
import { useCockpitStats } from '@/modules/api/cockpit.hooks'
import { useConnections } from '@/modules/api/connections.hooks'
import { usePlan, usePlanSavings } from '@/modules/api/plan.hooks'
import { useWaitingConnectAsk } from '@/modules/attention/attention.hooks'
import { hasUltrafast } from '@/modules/plan/plan.helpers'
import { useCockpitData } from './cockpit.data'
import { homeLede, partOfDay } from './cockpit.helpers'
import { useCurrentHour, useHelpTakeover } from './cockpit.hooks'
import { COCKPIT_CONNECTIONS_POLL_MS } from './cockpit.polling'
import { getOnboardingState } from './cockpit-onboarding.helpers'

const ONBOARDING_PROBE_LIMIT = 1

export function Cockpit() {
  const { sessions } = useCockpitData()
  const takeover = useHelpTakeover(sessions)
  // Home already follows help while its tab is hidden, which keeps the tab title true.
  const connectAsk = useWaitingConnectAsk({ inBackground: true })
  const hour = useCurrentHour()
  const promo = usePromoSlot()

  // When no live session is connected, these probes decide which onboarding
  // shell to show. Their stable keys are shared with RecentActivity and MCP.
  const connections = useConnections({
    refetchInterval: COCKPIT_CONNECTIONS_POLL_MS,
  })
  const taskProbe = useSessions({
    variables: { limit: ONBOARDING_PROBE_LIMIT },
    // Scoped to the onboarding shells: poll every 4s while the
    // reader has no activity yet so the 'ready' handoff lands
    // within a few seconds of their first agent write. Once any
    // task appears, the function returns `false` and react-query
    // stops polling this key; the paginated `RecentActivity` query
    // takes over. Elsewhere in the app react-query's default
    // no-polling behaviour is unchanged.
    refetchInterval: (query) => {
      const pages = query.state.data?.pages ?? []
      const hasAnyActivity = pages.some((p) => p.items.length > 0)
      return hasAnyActivity ? false : 4000
    },
  })
  // Only count harnesses that appear on the /mcp screen. Hidden ones
  // (Hermes, OpenClaw, Gemini CLI, retired Claude Desktop) may be
  // preinstalled but are never something the reader intentionally
  // connected, so lighting up 'MCP installed' for them is misleading.
  const hasConnection =
    connections.data?.items.some(
      (c) => c.installed && isUserFacingHarness(c.harness),
    ) ?? false
  const connectedHarnesses =
    connections.data?.items
      .filter((c) => c.installed && isUserFacingHarness(c.harness))
      .map((c) => c.harness) ?? []
  const hasHistoricalActivity = (taskProbe.data?.pages ?? []).some(
    (p) => p.items.length > 0,
  )
  const hasLiveSessions = sessions.length > 0

  // Wait for both probes to resolve at least once before deciding
  // which shell to render. Otherwise the onboarding block flashes on
  // first paint for returning users whose tasks are still in-flight.
  const probesResolved =
    connections.data !== undefined && taskProbe.data !== undefined
  const state = hasLiveSessions
    ? 'ready'
    : probesResolved
      ? getOnboardingState({
          hasConnection,
          hasActivity: hasHistoricalActivity,
        })
      : 'ready'
  const stats = useCockpitStats({
    enabled: probesResolved && state === 'ready',
    refetchInterval: 60_000,
  })
  const plan = usePlan()
  const ultrafast = hasUltrafast(plan.data)
  const savings = usePlanSavings({
    variables: ultrafast && state === 'ready' ? undefined : skipToken,
    refetchInterval: 60_000,
  })

  const content =
    state !== 'ready' ? (
      <Page>
        <CockpitOnboarding connectedHarnesses={connectedHarnesses} />
      </Page>
    ) : (
      <Page>
        <PromoSlot {...promo} />
        <PageHeader
          title={`Good ${partOfDay(hour)}`}
          lede={homeLede(
            sessions,
            takeover.inControlSession,
            connectAsk?.agent,
          )}
        />
        {ultrafast ? (
          <UltrafastSummary savings={savings} />
        ) : stats.data && stats.data.allTime.sessionCount > 0 ? (
          // Pulled up so the strip reads as part of the greeting, not the next section.
          <SavingsCard stats={stats.data} className="-mt-3" />
        ) : null}
        <NeedsYouBanner
          sessions={sessions}
          connectAsk={connectAsk}
          onTakeOver={takeover.takeOver}
          onStop={takeover.stop}
          pendingTakeOverSessionId={takeover.pendingTakeOverSessionId}
          cancelPendingSessionId={takeover.stopPendingSessionId}
        />
        <RunningGrid
          sessions={sessions}
          onTakeOver={takeover.takeOver}
          takeOverPendingSessionId={takeover.pendingTakeOverSessionId}
          inControlSessionId={takeover.inControlSession?.sessionId}
        />
        <RecentActivity hasLiveSessions={hasLiveSessions} />
      </Page>
    )

  return (
    <>
      {content}
      {takeover.inControlSession && (
        <InControlBar
          session={takeover.inControlSession}
          onHandBack={takeover.handBack}
          onCancel={takeover.cancelControl}
          isHandingBack={takeover.isHandingBack}
        />
      )}
    </>
  )
}
