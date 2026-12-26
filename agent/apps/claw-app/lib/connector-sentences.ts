/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * History's words for the connector calls a script makes: which app was used,
 * as which account, and what came of it.
 *
 * The server records each `neo.*Connector*` call as a child row of its run and
 * puts an allow-listed set of fields in the row's `resultMeta`. Only those
 * fields are read here, so an address, an input or a result can never reach a
 * sentence, even if a row were to carry one. The rule for the wording is that
 * no sentence claims more than the row proves: only a finished `change` says
 * "Changed".
 */

import type { ReplayVerb } from '@/modules/api/replay.hooks'

type ConnectorMethod =
  | 'neo.searchConnectors'
  | 'neo.callConnector'
  | 'neo.connectAccount'

/**
 * How the server classed the action. An `unreviewed_read` is only hinted to be
 * a read by the provider, so its sentences say neither "Read" nor "Changed".
 */
type ActionClass = 'read' | 'unreviewed_read' | 'change'

/** The fields a connector row may be described from, and no others. */
export interface ConnectorStep {
  method: ConnectorMethod
  /** "Google Calendar as work"; missing when the row lacks either half. */
  target?: string
  actionTitle?: string
  class?: ActionClass
  status?: string
  reason?: string
}

const METHODS: ReadonlySet<string> = new Set<ConnectorMethod>([
  'neo.searchConnectors',
  'neo.callConnector',
  'neo.connectAccount',
])

const CLASSES: ReadonlySet<string> = new Set<ActionClass>([
  'read',
  'unreviewed_read',
  'change',
])

/** Outcomes History marks as a problem. A refusal the script can act on is not one. */
const FAILED: ReadonlySet<string> = new Set([
  'refused',
  'failed',
  'unknown',
  'timed_out',
  'busy',
])

/** The connector call a row's `resultMeta` records, or undefined for any other step. */
export function connectorStepOf(
  meta: Record<string, unknown>,
): ConnectorStep | undefined {
  const text = (value: unknown) =>
    typeof value === 'string' && value.trim() ? value.trim() : undefined
  const method = text(meta.method)
  if (!method || !METHODS.has(method)) return undefined
  const name = text(meta.connectorName)
  const label = text(meta.label)
  const actionClass = text(meta.class)
  return {
    method: method as ConnectorMethod,
    target: name && label ? `${name} as ${label}` : undefined,
    actionTitle: text(meta.actionTitle),
    class:
      actionClass && CLASSES.has(actionClass)
        ? (actionClass as ActionClass)
        : undefined,
    status: text(meta.status),
    reason: text(meta.reason),
  }
}

/** The step as a past-tense sentence, naming the account that was really used. */
export function describeConnectorStep(step: ConnectorStep): string {
  switch (step.method) {
    case 'neo.searchConnectors':
      return connectorStepFailed(step)
        ? 'Could not look up app actions'
        : 'Looked up app actions'
    case 'neo.connectAccount':
      return describeConnect(step)
    case 'neo.callConnector':
      return describeCall(step)
  }
}

function describeCall({
  target,
  actionTitle,
  class: actionClass,
  status,
  reason,
}: ConnectorStep): string {
  // A call refused before its account or class was known has nothing to name.
  if (!target || !actionClass) return 'Could not use a connector'
  switch (status) {
    case 'done': {
      if (actionClass === 'read') return `Read ${target}`
      const did = actionClass === 'change' ? 'Changed' : 'Used'
      return actionTitle
        ? `${did} ${target}: ${actionTitle}`
        : `${did} ${target}`
    }
    case 'already_done':
      return `Already done in ${target}`
    case 'needs_account':
      return reason === 'changes_off'
        ? `${target} is read only`
        : `${target} needs connecting`
    case 'write_unresolved':
    case 'unknown':
      return actionClass === 'change'
        ? `Could not confirm a change in ${target}`
        : `Could not confirm what happened in ${target}`
    case 'refused':
    case 'failed':
      if (actionClass === 'read') return `Could not read ${target}`
      return actionClass === 'change'
        ? `Did not change ${target}`
        : `Could not use ${target}`
    default:
      return 'Could not use a connector'
  }
}

function describeConnect({ target = 'an account', status }: ConnectorStep) {
  switch (status) {
    case 'waiting':
      return `Asked you to connect ${target}`
    case 'connected':
      return `Connected ${target}`
    // Only the person's own Not now or Cancel ends an ask as cancelled.
    case 'cancelled':
      return `You declined to connect ${target}`
    // Neither says who or what stopped it, so the sentence doesn't guess.
    case 'timed_out':
    case 'failed':
      return 'The sign-in didn’t finish'
    case 'busy':
      return 'Could not ask you to connect: another request is open'
    default:
      return `Could not ask you to connect ${target}`
  }
}

/** Whether History shows the step as a problem. */
export function connectorStepFailed(step: ConnectorStep): boolean {
  return step.status !== undefined && FAILED.has(step.status)
}

/** The icon family: only a finished change is drawn as something sent. */
export function connectorStepVerb(step: ConnectorStep): ReplayVerb {
  return step.class === 'change' && step.status === 'done' ? 'submit' : 'read'
}
