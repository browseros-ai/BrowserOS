/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * What the page says about where connectors run. BrowserOS's service is the
 * one way they do, and it comes with the plan, so there is never anything to
 * set up here: a card when they are off, a quiet line while they are on.
 */

import type { ReactNode, Ref } from 'react'
import { UltrafastWordmark } from '@/components/audit/UltrafastMarks'
import { Card } from '@/components/motion/card'
import { UpgradeLink } from './ConnectorCard'
import { trafficLine } from './connectors.helpers'

interface OffCardProps {
  /** Takes focus when what had it left with the apps. */
  titleRef: Ref<HTMLHeadingElement>
}

/** In place of the apps while this computer's plan doesn't include them. */
export function PlanCard({
  providerName,
  titleRef,
}: OffCardProps & { providerName: string }) {
  return (
    <OffCard title="Connect your apps" titleRef={titleRef}>
      <p className="text-[14.5px] text-ink-2">
        Connectors come with <UltrafastWordmark />. There’s nothing to set up:
        sign in to an app and choose what your agents may do.
      </p>
      <p className="text-[13.5px] text-ink-3">{trafficLine(providerName)}</p>
      <UpgradeLink />
    </OffCard>
  )
}

/** In place of the apps in a build that has none to offer, on any plan. */
export function UnavailableCard({ titleRef }: OffCardProps) {
  return (
    <OffCard title="Connectors aren’t available" titleRef={titleRef}>
      <p className="text-[14.5px] text-ink-2">
        This version of BrowserOS neo doesn’t include them. Your agents can
        still use your apps by opening their pages.
      </p>
    </OffCard>
  )
}

/** After the apps: why they work without a setup, and who sees the traffic. */
export function HostedLine({ providerName }: { providerName: string }) {
  return (
    <p className="text-[13.5px] text-ink-3">
      Included with <UltrafastWordmark />.{' '}
      {`Connectors run through ${providerName}. ${trafficLine(providerName)}`}
    </p>
  )
}

function OffCard({
  title,
  titleRef,
  children,
}: OffCardProps & { title: string; children: ReactNode }) {
  return (
    <Card
      size="compact"
      className="items-start gap-3 border-border-2 bg-card px-[22px] py-5 shadow-card"
    >
      <h2
        ref={titleRef}
        tabIndex={-1}
        className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em] outline-none"
      >
        {title}
      </h2>
      {children}
    </Card>
  )
}
