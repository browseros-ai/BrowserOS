/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { ConnectorConnectRequest } from '@browseros/claw-api'
import type { ReactNode } from 'react'
import { Card } from '@/components/motion/card'
import { accountChangeFailure, endedLine, endedTitle } from './connect.helpers'
import type { ConnectFlow } from './connect.hooks'
import { ActionButton, FailureLine } from './dialog.parts'

/**
 * What is left on the page of a connect request: the open one whose dialog was
 * put aside, or the last one that ended without connecting. Quiet on purpose,
 * since neither needs an answer.
 */
export function RequestCard({ flow }: { flow: ConnectFlow }) {
  const { aside, ended, isBusy } = flow
  if (aside) {
    const { connector, request } = aside
    return (
      <QuietCard
        title={asideTitle(request)}
        line={
          request.askedBy
            ? `${request.askedBy} asked to connect ${connector.name} as ${request.label}`
            : `Connecting ${connector.name} as ${request.label}`
        }
      >
        <ActionButton variant="secondary" size="sm" onClick={aside.resume}>
          Continue
        </ActionButton>
      </QuietCard>
    )
  }
  if (!ended) return null
  const { connector, request } = ended
  return (
    <QuietCard
      title={endedTitle(request, connector.name)}
      line={endedLine(request, connector.name)}
      failure={ended.error ? accountChangeFailure(ended.error) : undefined}
    >
      <ActionButton
        variant="ghost"
        size="sm"
        isBusy={isBusy}
        onClick={ended.dismiss}
      >
        Dismiss
      </ActionButton>
      <ActionButton variant="secondary" size="sm" onClick={ended.resume}>
        Continue
      </ActionButton>
    </QuietCard>
  )
}

function asideTitle({ status, pausedBy }: ConnectorConnectRequest): string {
  if (status === 'authorizing') return 'Waiting for you to finish signing in'
  if (status === 'confirm_identity') return 'Say which account you signed in to'
  return pausedBy
    ? 'The sign-in page was closed'
    : 'An account is waiting for your answer'
}

function QuietCard({
  title,
  line,
  failure,
  children,
}: {
  title: string
  line: string
  failure?: string
  children: ReactNode
}) {
  return (
    <Card
      size="compact"
      className="flex-row flex-wrap items-center gap-x-4 gap-y-3 border-border-2 bg-card px-[18px] py-3.5 shadow-card"
    >
      <span className="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
        <span className="wrap-anywhere font-semibold text-[15px] text-cyanotype-ink">
          {title}
        </span>
        <span className="wrap-anywhere text-[13.5px] text-ink-2">{line}</span>
        <FailureLine>{failure}</FailureLine>
      </span>
      <span className="flex flex-wrap gap-2">{children}</span>
    </Card>
  )
}
