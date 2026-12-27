/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * What the connect dialog shows at each moment, worked out from the request the
 * server reports. Pure, so every step can be checked without a page.
 */

import type {
  Connector,
  ConnectorAccess,
  ConnectorAccount,
  ConnectorConnectRequest,
  ConnectorEndedRequest,
} from '@browseros/claw-api'
import { sameAccountLabels } from './connectors.helpers'

/** Preselected for a new account. A reconnect starts from the account's own. */
export const DEFAULT_ACCESS: ConnectorAccess = 'read_and_change'

/** A connect the person is still filling in. Nothing has been sent. */
export interface ConnectDraft {
  connector: Connector
  access: ConnectorAccess
  /** Set when the label is already decided, by a reconnect or an earlier ask. */
  label?: string
  /** The account that gets a new sign-in, instead of a new account. */
  accountId?: string
}

/** What the dialog still has to say about a request that is over. */
export type ConnectResult =
  | {
      kind: 'unfinished'
      connector: Connector
      ended: ConnectorEndedRequest
      retry: ConnectDraft
    }
  | {
      kind: 'duplicate'
      connector: Connector
      account: ConnectorAccount
      sameAs: string[]
    }

/** Choosing a label and an access level, before anything opens. */
export interface FormStep {
  kind: 'form'
  connector: Connector
  reconnects: boolean
  /** Set when the label isn't the person's to choose here. */
  label?: string
  access: ConnectorAccess
  /** Labels this connector's other accounts hold. */
  taken: string[]
  /** Set when an agent asked: who, why, and the accounts it may have meant. */
  asked?: { by: string; reason?: string; others: ConnectorAccount[] }
  /** Another request is open, so this one can't be sent yet. */
  isBlocked: boolean
  submit: (label: string, access: ConnectorAccess) => void
  decline: () => void
}

/** The sign-in page is open in another tab, or was closed before it finished. */
export interface SignInStep {
  kind: 'waiting' | 'paused'
  connector: Connector
  request: ConnectorConnectRequest
  /** Missing when no access was ever chosen, so there is nothing to send. */
  reopen?: () => void
  cancel: () => void
}

/** A reconnect came back, and only the person can say which account it is. */
export interface IdentityStep {
  kind: 'identity'
  request: ConnectorConnectRequest
  connector: Connector
  /** Labels already on the address that just signed in. */
  sameAs: string[]
  answer: (sameAccount: boolean, access: ConnectorAccess) => void
  reopen?: () => void
  cancel: () => void
}

/** `key` changes with the step and never with a poll, so what was typed stays. */
export type ConnectStep = { key: string } & (
  | FormStep
  | SignInStep
  | IdentityStep
  | (Extract<ConnectResult, { kind: 'unfinished' }> & { again: () => void })
  | Extract<ConnectResult, { kind: 'duplicate' }>
)

export interface RequestActions {
  proceed: (access: ConnectorAccess) => void
  answer: (sameAccount: boolean, access: ConnectorAccess) => void
  cancel: () => void
}

export function requestStep(
  request: ConnectorConnectRequest,
  connector: Connector,
  { proceed, answer, cancel }: RequestActions,
): ConnectStep {
  const { access, askedBy, reason, status } = request
  const base = { key: momentOf(request), connector, request, cancel }
  // The server swaps the open sign-in for one new link, keeping the access the
  // person already chose. Without a recorded choice, nothing is assumed.
  const reopen = access ? () => proceed(access) : undefined

  if (status === 'authorizing') return { ...base, kind: 'waiting', reopen }
  if (status === 'confirm_identity') {
    const sameAs = labelsSignedInTo(request, connector)
    return { ...base, kind: 'identity', sameAs, answer, reopen }
  }
  if (request.pausedBy && reopen) return { ...base, kind: 'paused', reopen }

  const account = connector.accounts.find(({ id }) => id === request.accountId)
  return {
    kind: 'form',
    key: base.key,
    connector,
    reconnects: account !== undefined,
    label: request.label,
    access: access ?? account?.access ?? DEFAULT_ACCESS,
    taken: [],
    asked: askedBy
      ? {
          by: askedBy,
          reason,
          others: connector.accounts.filter(
            (other) =>
              other.label !== request.label && other.status !== 'removing',
          ),
        }
      : undefined,
    isBlocked: false,
    submit: (_label, chosen) => proceed(chosen),
    decline: cancel,
  }
}

/** Other labels on the address that just signed in, if the app confirmed it. */
function labelsSignedInTo(
  { accountId, signedIn }: ConnectorConnectRequest,
  { accounts }: Connector,
): string[] {
  const before = accounts.find(({ id }) => id === accountId)
  if (!before) return []
  return sameAccountLabels(
    {
      ...before,
      address: signedIn?.address,
      addressConfirmed: signedIn?.confirmed ?? false,
    },
    accounts,
  )
}

/**
 * One step of one request. A dialog is put aside for a step, not for good: when
 * the sign-in moves on, there is something new to say and it comes back.
 */
export function momentOf({
  id,
  status,
  pausedBy,
}: ConnectorConnectRequest): string {
  return `${id}-${status}-${pausedBy ?? 'open'}`
}

/** The same connector and label again: a new sign-in when the account exists. */
export function draftAgain(
  connector: Connector,
  label: string,
  access?: ConnectorAccess,
): ConnectDraft {
  const account = connector.accounts.find(
    (candidate) => candidate.label === label && candidate.status !== 'removing',
  )
  return {
    connector,
    label,
    accountId: account?.id,
    access: access ?? account?.access ?? DEFAULT_ACCESS,
  }
}
