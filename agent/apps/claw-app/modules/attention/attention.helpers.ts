/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Pure rules for telling a person that an agent needs them: which help
 * requests and connect asks are open, which are new or finished since the last
 * look, how many there are, and what to say. The background worker's alerts and
 * the pages both count through here, so the badge, the tab title and Home agree.
 */

import type { ConnectorsOverview, SessionSummary } from '@browseros/claw-api'
import { agentIdentity } from '@/components/harness/harness.types'
import {
  helpRequestSite,
  helpRequestTitle,
} from '@/screens/cockpit/cockpit.helpers'

/** One help request an agent is waiting on, as the alerts need it. */
export interface OpenHelp {
  requestId: string
  sessionId: string
  browserTabId: number
  /** "Codex needs you to sign in to netflix.com" */
  title: string
  /** What to do, without the agent's own words, which can be private. */
  message: string
  requestedAt: number
}

/**
 * An agent's request to connect an account, for as long as it is open. Unlike
 * help it belongs to no tab and to no live session: it outlives the session
 * that raised it, and the person answers it on the Connectors page.
 */
export interface OpenConnectAsk {
  requestId: string
  agent: string
  /** "Claude Code needs Google Calendar" */
  title: string
  /** The agent's reason, which the person needs to decide, or what it asked for. */
  message: string
  /** The agent's own words, absent when it gave none. */
  reason?: string
  label: string
  requestedAt: number
  /** False while they sign in: the ask is still open but nothing waits on them. */
  waiting: boolean
}

export type AttentionItem = OpenHelp | OpenConnectAsk

export function isConnectAsk(item: AttentionItem): item is OpenConnectAsk {
  return 'waiting' in item
}

/** The open request an agent made, or null when there is none or the person started it. */
export function openConnectAsk(
  overview: ConnectorsOverview,
): OpenConnectAsk | null {
  const { request } = overview
  if (!request?.askedBy) return null
  const app =
    overview.connectors.find(({ id }) => id === request.connector)?.name ??
    request.connector
  return {
    requestId: request.id,
    agent: request.askedBy,
    title: `${request.askedBy} needs ${app}`,
    message:
      request.reason ?? `It asked to connect ${app} as ${request.label}.`,
    reason: request.reason,
    label: request.label,
    requestedAt: Date.parse(request.askedAt),
    // A sign-in that was closed goes back to `asked`, so it waits again.
    waiting: request.status === 'asked',
  }
}

/** Every open help request across the live sessions, oldest first. */
export function openHelpRequests(
  sessions: readonly SessionSummary[],
): OpenHelp[] {
  const open: OpenHelp[] = []
  for (const session of sessions) {
    const help = session.live?.helpRequest
    if (!help) continue
    const agent = agentIdentity(
      session.harness,
      session.label || session.slug,
    ).name
    open.push({
      requestId: help.requestId,
      sessionId: session.sessionId,
      browserTabId: help.browserTabId,
      title: helpRequestTitle(agent, help),
      message: `Open the ${helpRequestSite(help)} page, do what it needs, then hand control back.`,
      requestedAt: help.requestedAt,
    })
  }
  return open.sort((left, right) => left.requestedAt - right.requestedAt)
}

/** What changed since the request ids already announced. */
export function diffHelp(
  announced: readonly string[],
  open: readonly OpenHelp[],
): { started: OpenHelp[]; ended: string[] } {
  const openIds = new Set(open.map((help) => help.requestId))
  const seen = new Set(announced)
  return {
    started: open.filter((help) => !seen.has(help.requestId)),
    ended: announced.filter((requestId) => !openIds.has(requestId)),
  }
}

/** How many things wait on the person: open help requests, and an ask that is not being signed in to. */
export function needsYouCount(
  sessions: readonly SessionSummary[],
  ask: OpenConnectAsk | null,
): number {
  return openHelpRequests(sessions).length + (ask?.waiting ? 1 : 0)
}

/** The toolbar badge for a count: empty at zero, "9+" past nine. */
export function badgeText(count: number): string {
  if (count <= 0) return ''
  return count > 9 ? '9+' : String(count)
}

/** The neo tab title while agents wait: "(1) Needs you · BrowserOS neo". */
export function attentionTitle(count: number, base: string): string {
  return count > 0 ? `(${count}) Needs you · ${base}` : base
}
