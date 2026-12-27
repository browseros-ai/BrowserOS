/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Connecting an account, from the first click to the row that appears.
 *
 *   draft ──Continue──► request (kept by the server) ──► connected: a toast
 *   an agent's ask ───►   asked, authorizing,        ──► ended: a quiet card
 *                         confirm_identity
 *
 * The server owns the request and opens the sign-in page itself, so this page
 * never sees a consent link. It renders whatever request the overview carries,
 * which the overview's own poll keeps fresh. Only three things live here: a
 * draft that hasn't been sent, a dialog the person has put aside, and how the
 * last request came out.
 */

import type {
  Connector,
  ConnectorAccount,
  ConnectorConnectRequest,
  ConnectorEndedRequest,
  ConnectorsOverview,
} from '@browseros/claw-api'
import { skipToken, useQueryClient } from '@tanstack/react-query'
import { useLayoutEffect, useRef, useState } from 'react'
import { useSearchParams } from 'react-router'
import {
  rereadConnectors,
  storeConnectors,
  useAnswerConnectorIdentity,
  useCancelConnectorRequest,
  useConnectorSearch,
  useContinueConnectorRequest,
  useStartConnectorRequest,
} from '@/modules/api/connectors.hooks'
import { toastSuccess } from '@/modules/toast/toast'
import {
  connectedLine,
  endedTitle,
  requestOutcome,
  takenLabels,
} from './connect.helpers'
import {
  type ConnectDraft,
  type ConnectResult,
  type ConnectStep,
  DEFAULT_ACCESS,
  draftAgain,
  momentOf,
  requestStep,
} from './connect.steps'
import {
  connectorsAreOff,
  connectorsState,
  sameAccountLabels,
} from './connectors.helpers'

export interface ConnectFlow {
  /** What the dialog shows, or null while it is closed. */
  step: ConnectStep | null
  /** True for a step nobody clicked for, so focus starts at its heading. */
  opensItself: boolean
  isBusy: boolean
  /** The call on its way is the one that opens the sign-in page. */
  isOpening: boolean
  /** Why the last button didn't work. */
  error: unknown
  /** Puts the dialog away. An open request stays open: this never declines. */
  close: () => void
  connect: (connector: Connector) => void
  reconnect: (connector: Connector, account: ConnectorAccount) => void
  /** An open request whose dialog was put away, and the way back to it. */
  aside: {
    connector: Connector
    request: ConnectorConnectRequest
    resume: () => void
  } | null
  /** The last request that ended without connecting. */
  ended: {
    connector: Connector
    request: ConnectorEndedRequest
    resume: () => void
    dismiss: () => void
    /** Why it couldn't be dismissed. */
    error: unknown
  } | null
  /** An ending no dialog was open to tell, for screen readers. */
  announcement: string
}

export function useConnectFlow(
  overview: ConnectorsOverview | undefined,
): ConnectFlow {
  const [draft, setDraft] = useState<ConnectDraft | null>(null)
  const calls = useConnectCalls({ onStarted: () => setDraft(null) })
  const request = overview?.request ?? null
  const ended = overview?.ended ?? null
  const connectorOf = useConnectorLookup(overview)
  const connector = request ? connectorOf(request.connector) : null
  const { isShown, putAside, bringBack } = useShownRequest(request)
  const { result, setResult, announcement } = useRequestOutcome(
    overview,
    connector,
    isShown && draft === null,
  )

  // With connectors off no app can be connected, so what was being filled in,
  // or offered to try again, ends with them. The server ends its own request.
  if (overview && connectorsAreOff(connectorsState(overview))) {
    if (draft) setDraft(null)
    if (result) setResult(null)
  }

  const open = (next: ConnectDraft) => {
    calls.forgetError()
    setResult(null)
    setDraft(next)
  }

  const close = () => {
    calls.forgetError()
    if (draft) setDraft(null)
    else if (result) setResult(null)
    else putAside()
  }

  const currentStep = (): ConnectStep | null => {
    if (draft) {
      const { accountId } = draft
      return {
        ...draft,
        kind: 'form',
        key: `draft-${draft.connector.id}-${draft.label ?? 'new'}`,
        reconnects: accountId !== undefined,
        taken: takenLabels(draft.connector),
        // While it is being sent, the request that appears is its own.
        isBlocked: request !== null && !calls.isBusy,
        submit: (label, access) =>
          calls.start(
            accountId === undefined
              ? { connector: draft.connector.id, label, access }
              : { accountId, access },
          ),
        decline: close,
      }
    }
    if (result?.kind === 'unfinished') {
      const { ended: last, retry } = result
      return { ...result, key: `over-${last.id}`, again: () => open(retry) }
    }
    if (result) return { ...result, key: `duplicate-${result.account.id}` }
    if (!request || !connector || !isShown) return null
    const { id } = request
    return requestStep(request, connector, {
      proceed: (access) => calls.proceed({ id, access }),
      answer: (sameAccount, access) =>
        calls.answer({ id, sameAccount, access }),
      cancel: () => calls.cancel({ id }),
    })
  }

  return {
    step: currentStep(),
    opensItself: draft === null,
    isBusy: calls.isBusy,
    isOpening: calls.isOpening,
    error: draft
      ? calls.startError
      : request
        ? calls.errorOf(request.id)
        : null,
    close,
    connect: (chosen) => open({ connector: chosen, access: DEFAULT_ACCESS }),
    reconnect: (chosen, account) =>
      open({
        connector: chosen,
        label: account.label,
        accountId: account.id,
        access: account.access,
      }),
    aside:
      request && connector && !isShown
        ? { connector, request, resume: bringBack }
        : null,
    // The dialog tells an ending first; the card is what stays afterwards.
    ended:
      ended && result?.kind !== 'unfinished'
        ? {
            connector: connectorOf(ended.connector),
            request: ended,
            resume: () =>
              open(draftAgain(connectorOf(ended.connector), ended.label)),
            dismiss: () => calls.cancel({ id: ended.id }),
            error: calls.errorOf(ended.id),
          }
        : null,
    announcement,
  }
}

// ---------------------------------------------------------------------------

/** The four calls a request takes, one at a time: a second press is ignored. */
function useConnectCalls({ onStarted }: { onStarted: () => void }) {
  const queryClient = useQueryClient()
  const store = (next: ConnectorsOverview) => storeConnectors(queryClient, next)
  // A refusal often means the page was behind: the request may have ended, or
  // another one opened. The fresh overview puts the dialog right.
  const onError = () => rereadConnectors(queryClient)
  const start = useStartConnectorRequest({
    onSuccess: async (next) => {
      await store(next)
      onStarted()
    },
    onError,
  })
  const proceed = useContinueConnectorRequest({ onSuccess: store, onError })
  const answer = useAnswerConnectorIdentity({ onSuccess: store, onError })
  const cancel = useCancelConnectorRequest({ onSuccess: store, onError })
  const all = [start, proceed, answer, cancel]
  const isBusy = all.some((call) => call.isPending)

  const forgetError = () => {
    for (const call of all) if (call.isError) call.reset()
  }
  const once =
    <Variables>(mutate: (variables: Variables) => void) =>
    (variables: Variables) => {
      if (isBusy) return
      forgetError()
      mutate(variables)
    }

  return {
    start: once(start.mutate),
    proceed: once(proceed.mutate),
    answer: once(answer.mutate),
    cancel: once(cancel.mutate),
    isBusy,
    isOpening: start.isPending || proceed.isPending,
    startError: start.error,
    /** Kept by request, so one request's failure never shows on the next. */
    errorOf: (id: string) =>
      [proceed, answer, cancel].find(
        (call) => call.isError && call.variables.id === id,
      )?.error ?? null,
    forgetError,
  }
}

/**
 * Whether the open request's dialog is up. It opens by itself and stays away
 * once put aside, until the request moves on or a link asks for it by name:
 * `?request=<id>` is where a notification sends the person.
 */
function useShownRequest(request: ConnectorConnectRequest | null) {
  const [params, setParams] = useSearchParams()
  const [aside, setAside] = useState<string | null>(null)
  const isLinked = request !== null && params.get('request') === request.id
  return {
    isShown: request !== null && (isLinked || aside !== momentOf(request)),
    putAside: () => {
      if (!request) return
      setAside(momentOf(request))
      if (!isLinked) return
      // Left in place, the link would bring the dialog straight back.
      setParams(
        (current) => {
          current.delete('request')
          return current
        },
        { replace: true },
      )
    },
    bringBack: () => setAside(null),
  }
}

/**
 * Tells how the request the page was following came out. A query has no
 * success callback, so this acts once, on the first overview that no longer
 * carries the request.
 */
function useRequestOutcome(
  overview: ConnectorsOverview | undefined,
  connector: Connector | null,
  isShown: boolean,
) {
  const queryClient = useQueryClient()
  const [result, setResult] = useState<ConnectResult | null>(null)
  const [announcement, setAnnouncement] = useState('')
  const followed = useRef<{
    request: ConnectorConnectRequest
    connector: Connector
    isShown: boolean
  } | null>(null)

  // Before the paint, so a dialog with something left to say doesn't blink.
  useLayoutEffect(() => {
    if (!overview) return
    const { request } = overview
    const before = followed.current
    followed.current =
      request && connector ? { request, connector, isShown } : null
    if (!before || before.request.id === request?.id) return

    const outcome = requestOutcome(before.request, overview)
    let unseen = ''
    if (outcome.kind === 'connected') {
      const { account } = outcome
      const { askedBy } = before.request
      toastSuccess(
        connectedLine(outcome.connector.name, account),
        askedBy && `If ${askedBy} stopped waiting, tell it to continue.`,
      )
      // A poll brought this in, so a search still on screen hasn't heard.
      rereadConnectors(queryClient)
      const sameAs = sameAccountLabels(account, outcome.connector.accounts)
      if (before.isShown && sameAs.length > 0) {
        setResult({ ...outcome, kind: 'duplicate', sameAs })
      }
    } else if (outcome.kind === 'ended') {
      const { ended } = outcome
      if (before.isShown && ended.status !== 'cancelled') {
        const { access, label } = before.request
        const current =
          overview.connectors.find(({ id }) => id === before.connector.id) ??
          before.connector
        setResult({
          kind: 'unfinished',
          connector: current,
          ended,
          retry: draftAgain(current, label, access),
        })
      } else {
        unseen = endedTitle(ended, before.connector.name)
      }
    }
    setAnnouncement(unseen)
  }, [overview, connector, isShown, queryClient])

  return { result, setResult, announcement }
}

/**
 * Finds a connector by id. An agent can ask for an app the overview doesn't
 * list, one with no account that isn't featured; a search for its id has its
 * name. Until that arrives the id stands in.
 */
function useConnectorLookup(
  overview: ConnectorsOverview | undefined,
): (id: string) => Connector {
  const listed = overview?.connectors ?? []
  const missing = [overview?.request, overview?.ended]
    .map((entry) => entry?.connector)
    .find((id) => id && !listed.some((connector) => connector.id === id))
  const search = useConnectorSearch({
    variables: missing ? { query: missing } : skipToken,
  })
  const known = [...listed, ...(search.data?.connectors ?? [])]
  return (id) =>
    known.find((connector) => connector.id === id) ?? {
      id,
      name: id,
      summary: '',
      addAccount: 'allowed',
      accounts: [],
    }
}
