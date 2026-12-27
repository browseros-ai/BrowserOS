/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { skipToken } from '@tanstack/react-query'
import { type ReactNode, useEffect } from 'react'
import { Link, useHref, useLocation } from 'react-router'
import { UltrafastWordmark } from '@/components/audit/UltrafastMarks'
import { HarnessIcon } from '@/components/harness/HarnessIcon'
import { isUserFacingHarness } from '@/components/harness/harness.types'
import { AnimatedBadge } from '@/components/motion/animated-badge'
import {
  AnimatedSidebar,
  AnimatedSidebarContent,
  AnimatedSidebarFooter,
  AnimatedSidebarHeader,
  AnimatedSidebarMenu,
  AnimatedSidebarMenuButton,
  AnimatedSidebarMenuItem,
} from '@/components/motion/animated-sidebar'
import { CARD_TARGET_CLASS, Card } from '@/components/motion/card'
import { cn } from '@/lib/utils'
import { useCaptureReady } from '@/modules/analytics/capture.hooks'
import {
  AnalyticsEvent,
  track,
  trackOncePerSession,
} from '@/modules/analytics/events'
import { useLiveSessions } from '@/modules/api/audit.hooks'
import { useConnections } from '@/modules/api/connections.hooks'
import { usePlan, usePlanPricing } from '@/modules/api/plan.hooks'
import { needsYouCount } from '@/modules/attention/attention.helpers'
import {
  useAttentionTitle,
  useWaitingConnectAsk,
} from '@/modules/attention/attention.hooks'
import { trialOfferDays } from '@/modules/plan/trial.helpers'
import {
  isNavItemActive,
  type NavItem,
  planTagFor,
  primaryNavItems,
  secondaryNavItemsFor,
} from './app-sidebar.data'

export function SidebarBrand() {
  return (
    <div className="flex items-center gap-2.5 px-1.5">
      <img
        src="/icons/browserclaw.svg"
        alt=""
        aria-hidden
        className="size-[30px] shrink-0 rounded-md"
      />
      <span className="truncate font-extrabold text-[16px] text-cyanotype-ink tracking-[-0.02em]">
        BrowserOS neo
      </span>
    </div>
  )
}

function NavLinkButton({
  item,
  badge,
  onSelect,
}: {
  item: NavItem
  badge?: ReactNode
  onSelect?: () => void
}) {
  const { pathname } = useLocation()
  const href = useHref(item.to)
  const active = isNavItemActive(item.to, pathname)
  const Icon = item.icon
  return (
    <AnimatedSidebarMenuButton
      href={href}
      isActive={active}
      badge={badge}
      onSelect={onSelect}
      icon={<Icon className="size-[18px]" strokeWidth={1.75} />}
      className={cn('text-[15px]', active && 'font-semibold text-primary')}
    >
      {item.name === 'ultrafast' ? <UltrafastWordmark /> : item.name}
    </AnimatedSidebarMenuButton>
  )
}

// beUI's menu clones its direct children to attach the hover pill, so each
// item must be an AnimatedSidebarMenuItem rendered right here, not wrapped.
function NavMenu({
  items,
  badges = {},
  onSelects = {},
}: {
  items: NavItem[]
  badges?: Record<string, ReactNode>
  onSelects?: Record<string, () => void>
}) {
  return (
    <AnimatedSidebarMenu>
      {items.map((item) => (
        <AnimatedSidebarMenuItem key={item.to}>
          <NavLinkButton
            item={item}
            badge={badges[item.to]}
            onSelect={onSelects[item.to]}
          />
        </AnimatedSidebarMenuItem>
      ))}
    </AnimatedSidebarMenu>
  )
}

/**
 * The one sidebar: brand, the daily destinations with words (not icon-only),
 * and Settings with the connected agents pinned to the bottom.
 */
export function AppSidebar() {
  // Loading or unreachable reads as no billing, so the ultrafast item stays hidden.
  const plan = usePlan()
  // Pricing is read only where a free trial could be offered.
  const pricing = usePlanPricing({
    variables:
      plan.data?.available && plan.data.status === 'none' && !plan.data.onKey
        ? undefined
        : skipToken,
  })
  const trialDays = trialOfferDays(plan.data, pricing.data)
  const capturing = useCaptureReady()
  const tag = planTagFor(plan.data, trialDays)

  // Reports what was on screen, which only the rendered sidebar knows; re-runs
  // when PostHog becomes ready, so an impression before then still goes out.
  useEffect(() => {
    if (trialDays > 0 && capturing) {
      trackOncePerSession(AnalyticsEvent.TrialTagShown, {
        trial_days: trialDays,
      })
    }
  }, [trialDays, capturing])

  return (
    <AnimatedSidebar
      ariaLabel="Sidebar"
      collapsible="none"
      panelClassName="bg-sidebar"
    >
      <AnimatedSidebarHeader className="pt-5 pb-4">
        <SidebarBrand />
      </AnimatedSidebarHeader>
      <AnimatedSidebarContent className="px-3">
        <nav aria-label="Main">
          <NavMenu
            items={primaryNavItems}
            badges={{ '/': <NeedsYouCount /> }}
          />
        </nav>
      </AnimatedSidebarContent>
      <AnimatedSidebarFooter className="gap-1 px-3">
        <nav aria-label="Settings">
          <NavMenu
            items={secondaryNavItemsFor(plan.data)}
            onSelects={{
              '/pro': () =>
                track(AnalyticsEvent.ProNavClicked, {
                  source: 'sidebar',
                  trial_badge: trialDays > 0,
                }),
            }}
            badges={
              tag
                ? {
                    '/pro': (
                      <AnimatedBadge
                        status={tag.status}
                        size="sm"
                        showIcon={false}
                      >
                        {tag.label}
                      </AnimatedBadge>
                    ),
                  }
                : undefined
            }
          />
        </nav>
        <ConnectedAgentsCard />
      </AnimatedSidebarFooter>
    </AnimatedSidebar>
  )
}

// ---------------------------------------------------------------------------

/** How many things wait on a person right now, shown on Home, where each has a card. */
function NeedsYouCount() {
  // Same query key as Home's live view, so this adds no extra request there.
  const live = useLiveSessions({ refetchInterval: 5000 })
  const ask = useWaitingConnectAsk()
  const count = needsYouCount(live.data?.items ?? [], ask)
  useAttentionTitle(count)
  if (count === 0) return null
  return (
    <AnimatedBadge
      status="warning"
      size="sm"
      showIcon={false}
      aria-label={`${count} ${count === 1 ? 'agent needs' : 'agents need'} you`}
    >
      {count}
    </AnimatedBadge>
  )
}

const VISIBLE_AGENT_MARKS = 3

/** The connected agents at a glance, leading to the Connected agents page. */
function ConnectedAgentsCard() {
  const connections = useConnections()
  if (!connections.data) return null
  const connected = connections.data.items
    .filter((c) => c.installed && isUserFacingHarness(c.harness))
    .map((c) => c.harness)
  const label =
    connected.length === 0
      ? 'No agents connected yet'
      : `${connected.length} ${connected.length === 1 ? 'agent' : 'agents'} connected`
  return (
    <Card variant="muted" size="compact" interactive className="mt-2 px-3">
      <div className="flex items-center gap-2.5">
        {connected.length > 0 ? (
          <span className="flex shrink-0" aria-hidden>
            {connected.slice(0, VISIBLE_AGENT_MARKS).map((harness, index) => (
              <span
                key={harness}
                className={cn(
                  'grid size-6 place-items-center rounded-full border-2 border-muted bg-card shadow-[0_0_0_1px_var(--color-border-2)]',
                  index > 0 && '-ml-1.5',
                )}
              >
                <HarnessIcon harness={harness} className="size-3.5" />
              </span>
            ))}
          </span>
        ) : null}
        <Link
          to="/mcp"
          className={cn(
            CARD_TARGET_CLASS,
            'text-[13px] text-ink-2 leading-tight outline-none focus-visible:underline',
          )}
        >
          {label}
        </Link>
      </div>
    </Card>
  )
}
