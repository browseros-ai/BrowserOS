/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The words and small decisions of the Connectors page, kept apart from its
 * markup so each can be tested on its own.
 */

import type {
  Connector,
  ConnectorAccess,
  ConnectorAccount,
  ConnectorsCatalog,
  ConnectorsOverview,
} from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'

/**
 * What the page is, worked out from the overview's plan state (`hosted`) and
 * reachability (`setup`). BrowserOS's own service is the only way to reach the
 * apps, so without it there is nothing to set up instead:
 *
 *   ready        the apps, the search and the accounts
 *   unreachable  the plan includes connectors, but the service can't be reached
 *   needs_plan   this computer's plan doesn't include them
 *   unavailable  this build has none to offer
 */
export type ConnectorsState =
  | 'ready'
  | 'unreachable'
  | 'needs_plan'
  | 'unavailable'

export function connectorsState({
  hosted,
  setup,
}: Pick<ConnectorsOverview, 'hosted' | 'setup'>): ConnectorsState {
  if (hosted === 'needs_plan') return 'needs_plan'
  // Anything but a clear yes shows no apps: none of them could be connected.
  if (hosted !== 'on') return 'unavailable'
  return setup === 'ready' ? 'ready' : 'unreachable'
}

/** Whether connectors are off here, rather than on and out of reach for now. */
export function connectorsAreOff(state: ConnectorsState | undefined): boolean {
  return state === 'needs_plan' || state === 'unavailable'
}

/** Who handles what agents do in the apps. Said before a plan is bought and after. */
export function trafficLine(providerName: string): string {
  return `What your agents search for, send and receive in these apps passes through BrowserOS’s service and ${providerName}.`
}

/**
 * Said by screen readers when the page turns into something else under the
 * person, who may be anywhere on it. An outage has its own alert.
 */
export const STATE_CHANGE: Record<ConnectorsState, string> = {
  ready: 'Your apps are ready.',
  unreachable: '',
  needs_plan: 'Connectors are off. They come with ultrafast.',
  unavailable: 'Connectors aren’t available.',
}

export const ACCESS_LABEL: Record<ConnectorAccess, string> = {
  read_and_change: 'Can read and change',
  read: 'Can read only',
}

/** Connectors with an account, whatever its state, and the rest, in the server's order. */
export function splitConnectors(connectors: Connector[]): {
  yours: Connector[]
  more: Connector[]
} {
  return {
    yours: connectors.filter((connector) => connector.accounts.length > 0),
    more: connectors.filter((connector) => connector.accounts.length === 0),
  }
}

/** Every app of the catalog that has no account yet, as the page's lists show them. */
export function unconnectedApps(
  { apps, connect }: ConnectorsCatalog,
  yours: Connector[],
): Connector[] {
  const taken = new Set(yours.map((connector) => connector.id))
  return apps
    .filter((app) => !taken.has(app.id))
    .map((app) => ({ ...app, addAccount: connect, accounts: [] }))
}

/**
 * The connectors a search finds, those found by name first. Each group keeps
 * its order, which is the provider's, most used first.
 */
export function matchConnectors(
  connectors: Connector[],
  query: string,
): Connector[] {
  const needle = folded(query)
  const holds = (value: string | undefined) =>
    value !== undefined && folded(value).includes(needle)
  const byName = connectors.filter(({ name }) => holds(name))
  const named = new Set(byName)
  const elsewhere = connectors.filter(
    (connector) =>
      !named.has(connector) &&
      [connector.id, connector.category, connector.summary].some(holds),
  )
  return [...byName, ...elsewhere]
}

/** Without case and accents, so "cafe" finds "Café". */
function folded(value: string): string {
  return value.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()
}

/** "2 connected", or "1 connected, 1 needs sign-in". */
export function accountCountLine(accounts: ConnectorAccount[]): string {
  const count = (status: ConnectorAccount['status']) =>
    accounts.filter((account) => account.status === status).length
  const connected = count('connected')
  const expired = count('expired')
  const removing = count('removing')
  return [
    connected > 0 ? `${connected} connected` : null,
    expired > 0
      ? `${expired} ${expired === 1 ? 'needs' : 'need'} sign-in`
      : null,
    removing > 0 ? `${removing} being removed` : null,
  ]
    .filter((part) => part !== null)
    .join(', ')
}

/**
 * The labels of the other accounts that are the same sign-in. Only confirmed
 * addresses count: an unconfirmed one is what the provider reports, which is
 * no proof of who the account belongs to.
 */
export function sameAccountLabels(
  account: ConnectorAccount,
  accounts: ConnectorAccount[],
): string[] {
  const address = confirmedAddress(account)
  if (!address) return []
  return accounts
    .filter(
      (other) => other.id !== account.id && confirmedAddress(other) === address,
    )
    .map((other) => other.label)
}

function confirmedAddress(account: ConnectorAccount): string | null {
  // An account on its way out no longer competes with the ones that stay.
  if (!account.addressConfirmed || account.status === 'removing') return null
  return account.address?.toLowerCase() ?? null
}

/** "Dec 3", with the year when it isn't this one, in the reader's own locale. */
export function connectedOn(connectedAt: string, now = new Date()): string {
  const date = new Date(connectedAt)
  return date.toLocaleDateString(undefined, {
    day: 'numeric',
    month: 'short',
    year: date.getFullYear() === now.getFullYear() ? undefined : 'numeric',
  })
}

/** The code of a refused request, as the connector routes name it. */
export function connectorErrorCode(error: unknown): string | undefined {
  return error instanceof ApiResponseError ? error.code : undefined
}
