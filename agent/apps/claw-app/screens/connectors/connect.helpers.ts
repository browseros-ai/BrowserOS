/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The words and small decisions of connecting and changing an account, kept
 * apart from the dialogs so each can be tested on its own. A failure is always
 * told in this page's own words, never with the server's message.
 */

import type {
  Connector,
  ConnectorAccount,
  ConnectorAccountAddress,
  ConnectorConnectRequest,
  ConnectorEndedRequest,
  ConnectorsOverview,
} from '@browseros/claw-api'
import { connectedOn, connectorErrorCode } from './connectors.helpers'

export const SUGGESTED_LABELS = ['work', 'personal']

const LABEL_MAX = 24

/** Why a label can't be used, or null when it can. The server enforces the same rule. */
export function labelProblem(
  label: string,
  connectorName: string,
  taken: readonly string[],
): string | null {
  if (label === '') return 'Give the account a label.'
  if (!/^[a-z0-9-]+$/.test(label)) {
    return 'Use only lowercase letters, numbers and hyphens.'
  }
  if (!/^[a-z]/.test(label)) return 'Start with a letter.'
  if (label.length > LABEL_MAX) return `Use ${LABEL_MAX} characters or fewer.`
  return taken.includes(label) ? labelTaken(label, connectorName) : null
}

function labelTaken(label: string, connectorName: string): string {
  return `“${label}” is already used for ${connectorName}. Pick another label.`
}

/** The labels a connector's accounts hold. One being removed has given its label up. */
export function takenLabels(connector: Connector): string[] {
  return connector.accounts
    .filter((account) => account.status !== 'removing')
    .map((account) => account.label)
}

/** Whose page the person signs in on. Google's apps all share Google's. */
export function signInPlace(connector: Connector): string {
  return isGoogle(connector) ? 'Google' : connector.name
}

function isGoogle({ id }: Connector): boolean {
  return id === 'gmail' || id.startsWith('google')
}

/** Said before the sign-in, because the two pages that follow don't mention neo. */
export function beforeSignIn(providerName: string, place: string): string {
  return `Next you’ll see ${providerName}, the service Neo uses, then ${place}. ${place}’s page may name ${providerName} too. Check which account it shows before you allow it. Agents can’t see these pages.`
}

/** Neo's own rule. What the app granted isn't known here, so it is never claimed. */
export function readOnlyNote(place: string): string {
  return `${place} may list more than this. Read only is Neo’s rule.`
}

/** What the agent should be told when the person already uses another label. */
export function otherAccountsAdvice(
  others: readonly ConnectorAccount[],
  agent: string,
): string {
  const [only] = others
  return others.length === 1 && only
    ? `If that’s the one, choose Not now and tell ${agent} to use “${only.label}”.`
    : `If it’s one of these, choose Not now and tell ${agent} which label to use.`
}

export function disconnectFacts(
  connector: Connector,
  account: ConnectorAccount,
  providerName: string,
): string[] {
  const where = isGoogle(connector)
    ? 'open your Google Account’s security page'
    : `open ${connector.name}’s own security settings`
  return [
    `Agents lose ${account.address ?? 'this account'} now.`,
    'Anything already sent or changed stays.',
    `To remove the permission at ${signInPlace(connector)} too, ${where} and look for ${providerName}.`,
  ]
}

// ---------------------------------------------------------------------------
// How a followed request came out

export type RequestOutcome =
  | { kind: 'connected'; connector: Connector; account: ConnectorAccount }
  | { kind: 'ended'; ended: ConnectorEndedRequest }
  /** No trace left: the server restarted, or the ending was dismissed elsewhere. */
  | { kind: 'gone' }

/**
 * What became of a request the overview no longer carries as open. A finished
 * sign-in leaves no message of its own; the connected account is the evidence.
 */
export function requestOutcome(
  request: ConnectorConnectRequest,
  { connectors, ended }: ConnectorsOverview,
): RequestOutcome {
  if (ended?.id === request.id) return { kind: 'ended', ended }
  const connector = connectors.find(({ id }) => id === request.connector)
  const account = connector?.accounts.find(
    ({ label, status }) => label === request.label && status === 'connected',
  )
  return connector && account
    ? { kind: 'connected', connector, account }
    : { kind: 'gone' }
}

/** "Connected Gmail as work · work@example.test" */
export function connectedLine(
  connectorName: string,
  account: ConnectorAccount,
): string {
  const line = `Connected ${connectorName} as ${account.label}`
  return account.address
    ? `${line} · ${addressText({ address: account.address, confirmed: account.addressConfirmed })}`
    : line
}

export function endedTitle(
  { status }: ConnectorEndedRequest,
  connectorName: string,
): string {
  // A failed sign-in has several causes, so it never says the person refused.
  return status === 'failed'
    ? 'Sign-in didn’t finish'
    : `${connectorName} isn’t connected`
}

export function endedLine(
  { askedBy, label, status }: ConnectorEndedRequest,
  connectorName: string,
): string {
  const line = askedBy
    ? `${askedBy} asked to connect ${connectorName} as ${label}`
    : `Connecting ${connectorName} as ${label}`
  switch (status) {
    case 'cancelled':
      return `${line} · ${askedBy ? 'declined' : 'cancelled'}`
    case 'timed_out':
      return `${line} · timed out`
    case 'failed':
      return line
  }
}

/** Under the title in the dialog, which has already named the app and label. */
export function endedDetail({ status }: ConnectorEndedRequest): string {
  return status === 'timed_out'
    ? 'The sign-in ran out of time. Nothing was connected.'
    : 'Nothing was connected.'
}

// ---------------------------------------------------------------------------
// Which account came back

export interface IdentityQuestion {
  title: string
  lines: string[]
}

/** What is known about the two sign-ins, with either address, both or neither. */
export function identityQuestion(
  request: ConnectorConnectRequest,
): IdentityQuestion {
  const { label, previous, signedIn, firstConnectedAt, question } = request
  const before = addressText(previous)
  const now = addressText(signedIn)
  const known = [
    before ? `“${label}” was ${before}.` : null,
    now ? `This is ${now}.` : null,
    before && now
      ? null
      : before
        ? 'Neo couldn’t read the address you just signed in with.'
        : now
          ? `Neo doesn’t know which address “${label}” had.`
          : 'Neo couldn’t read the address.',
  ]
  const lines = [
    known.filter((part) => part !== null).join(' '),
    firstConnectedAt
      ? `“${label}” was first connected on ${connectedOn(firstConnectedAt)}.`
      : null,
    `Agents will use this account every time they’re told “${label}”.`,
  ].filter((line) => line !== null)
  return {
    title:
      question === 'different_account'
        ? 'You signed in to a different account'
        : 'Is this the same account as before?',
    lines,
  }
}

function addressText(known: ConnectorAccountAddress | undefined): string {
  if (!known?.address) return ''
  return known.confirmed ? known.address : `${known.address} (unconfirmed)`
}

// ---------------------------------------------------------------------------
// Refusals

export interface ConnectFailure {
  /** Set when the label is at fault, so it shows on the field. */
  field?: string
  line?: string
}

/** What the words of a refusal need to know. */
export interface ConnectTarget {
  connectorName: string
  label: string
  providerName: string
  accountLimit: number
}

/** A refusal that is about the label, in words for its field. */
export function labelRefusal(
  error: unknown,
  label: string,
  connectorName: string,
): string | undefined {
  switch (connectorErrorCode(error)) {
    case 'label_taken':
      return labelTaken(label, connectorName)
    case 'invalid_label':
      return (
        labelProblem(label, connectorName, []) ?? 'That label can’t be used.'
      )
    default:
      return undefined
  }
}

export function connectFailure(
  error: unknown,
  { connectorName, label, providerName, accountLimit }: ConnectTarget,
): ConnectFailure {
  const field = labelRefusal(error, label, connectorName)
  if (field) return { field }
  switch (connectorErrorCode(error)) {
    case 'request_open':
      return { line: ANOTHER_REQUEST_OPEN }
    case 'limit_reached':
      return {
        line: `${connectorName} already has ${accountLimit} of ${accountLimit} accounts. Disconnect one to add another.`,
      }
    case 'provider_unreachable':
      return { line: `Couldn’t reach ${providerName}. Try again.` }
    default:
      return { line: accountChangeFailure(error) }
  }
}

/** Why something about an account wasn't changed, whatever it was. */
export function accountChangeFailure(error: unknown): string {
  switch (connectorErrorCode(error)) {
    case 'not_entitled':
      return 'This needs the ultrafast plan.'
    case 'not_set_up':
      return 'Add a project key on this page first.'
    case 'provider_unreachable':
      return 'The service behind your apps can’t be reached. Try again.'
    default:
      return 'That didn’t work. Check that BrowserOS is running, then try again.'
  }
}

/** The address the app itself just gave for an account, if it gave one. */
export function checkedAddress(
  { connectors }: ConnectorsOverview,
  accountId: string,
): string | undefined {
  const account = connectors
    .flatMap(({ accounts }) => accounts)
    .find(({ id }) => id === accountId)
  return account?.addressConfirmed ? account.address : undefined
}

export const ANOTHER_REQUEST_OPEN =
  'Another sign-in is open. Finish or cancel it first.'
