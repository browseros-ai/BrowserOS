/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { ConnectorAccess } from '@browseros/claw-api'
import {
  type ReactNode,
  type Ref,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { AccountLabel } from './AccountLabel'
import { ConnectForm } from './ConnectForm'
import {
  type ConnectFailure,
  connectFailure,
  endedDetail,
  endedTitle,
  identityQuestion,
} from './connect.helpers'
import type { ConnectFlow } from './connect.hooks'
import type { ConnectStep, IdentityStep, SignInStep } from './connect.steps'
import {
  AccessChoice,
  ActionButton,
  DialogActions,
  DialogPanel,
  DialogTitle,
  FailureLine,
} from './dialog.parts'

interface ConnectDialogProps {
  flow: ConnectFlow
  providerName: string
  accountLimit: number
}

/**
 * One dialog for every way an account gets connected, from the form to the
 * answer about which account came back. Escape and a click outside put it away
 * without declining: an open request goes on and the page keeps a card for it.
 */
export function ConnectDialog({
  flow,
  providerName,
  accountLimit,
}: ConnectDialogProps) {
  const { step, opensItself, isBusy, isOpening, error } = flow
  const title = useRef<HTMLHeadingElement>(null)
  const shown = step?.key

  // Focus is the DOM's, not React's. A step nobody clicked for starts at its
  // heading, so a key pressed for something else can't answer it. This runs
  // after the modal has placed focus, and noted where to return it.
  const startsAtTitle = useRef(opensItself)
  useLayoutEffect(() => {
    startsAtTitle.current = opensItself
  })
  useEffect(() => {
    if (shown && startsAtTitle.current) title.current?.focus()
  }, [shown])

  const failureFor = (label: string): ConnectFailure =>
    error && step
      ? connectFailure(error, {
          connectorName: step.connector.name,
          label,
          providerName,
          accountLimit,
        })
      : {}

  return (
    <DialogPanel
      viewId={step?.key ?? null}
      onClose={flow.close}
      announcement={announcementFor(step)}
    >
      {step?.kind === 'form' ? (
        <ConnectForm
          step={step}
          providerName={providerName}
          isBusy={isBusy}
          isOpening={isOpening}
          failureFor={failureFor}
          titleRef={title}
        />
      ) : step ? (
        <RequestView
          step={step}
          isBusy={isBusy}
          failure={failureFor('').line}
          onClose={flow.close}
          titleRef={title}
        />
      ) : null}
    </DialogPanel>
  )
}

const SIGN_IN_TEXT: Record<SignInStep['kind'], [title: string, line: string]> =
  {
    waiting: [
      'Waiting for you to finish signing in',
      'Neo opened the sign-in page in another tab.',
    ],
    paused: ['The sign-in page was closed', 'Nothing was connected.'],
  }

/**
 * Said by screen readers as the step changes. Only the detail: focus moves to
 * the step's title, which reads it, and nothing should be heard twice.
 */
function announcementFor(step: ConnectStep | null): string {
  switch (step?.kind) {
    case 'waiting':
    case 'paused':
      return SIGN_IN_TEXT[step.kind][1]
    case 'identity':
      return identityQuestion(step.request).lines[0] ?? ''
    case 'unfinished':
      return endedDetail(step.ended)
    case 'duplicate':
      return duplicateLine(step.account.address, step.sameAs)
    default:
      return ''
  }
}

// ---------------------------------------------------------------------------

interface RequestViewProps {
  step: Exclude<ConnectStep, { kind: 'form' }>
  isBusy: boolean
  failure?: string
  onClose: () => void
  titleRef: Ref<HTMLHeadingElement>
}

/** Every step after the form. */
function RequestView({
  step,
  isBusy,
  failure,
  onClose,
  titleRef,
}: RequestViewProps) {
  switch (step.kind) {
    case 'waiting':
    case 'paused': {
      const [title, line] = SIGN_IN_TEXT[step.kind]
      return (
        <View
          title={title}
          titleRef={titleRef}
          target={[step.connector.name, step.request.label]}
          failure={failure}
          actions={
            <>
              <ActionButton
                variant="ghost"
                isBusy={isBusy}
                onClick={step.cancel}
              >
                Cancel
              </ActionButton>
              {step.reopen ? (
                <ActionButton
                  variant={step.kind === 'paused' ? 'primary' : 'secondary'}
                  isBusy={isBusy}
                  onClick={step.reopen}
                >
                  Open sign-in again
                </ActionButton>
              ) : null}
            </>
          }
        >
          <p>{line}</p>
        </View>
      )
    }
    case 'identity':
      return (
        <IdentityView
          step={step}
          isBusy={isBusy}
          failure={failure}
          titleRef={titleRef}
        />
      )
    case 'unfinished':
      return (
        <View
          title={endedTitle(step.ended, step.connector.name)}
          titleRef={titleRef}
          target={[step.connector.name, step.ended.label]}
          actions={
            <>
              <ActionButton variant="ghost" onClick={onClose}>
                Cancel
              </ActionButton>
              <ActionButton onClick={step.again}>Try again</ActionButton>
            </>
          }
        >
          <p>{endedDetail(step.ended)}</p>
        </View>
      )
    case 'duplicate': {
      const { label, address } = step.account
      return (
        <View
          title="That account is already connected"
          titleRef={titleRef}
          target={[step.connector.name, label]}
          actions={<ActionButton onClick={onClose}>Done</ActionButton>}
        >
          <p className="wrap-anywhere">{duplicateLine(address, step.sameAs)}</p>
          <p>
            If you meant another account, disconnect “{label}” and connect it
            again.
          </p>
        </View>
      )
    }
  }
}

/** Which account came back, and what agents may do with it: both, or neither. */
function IdentityView({
  step,
  isBusy,
  failure,
  titleRef,
}: {
  step: IdentityStep
  isBusy: boolean
  failure?: string
  titleRef: Ref<HTMLHeadingElement>
}) {
  const { connector, request, sameAs } = step
  // The access picked before the sign-in was picked for the old account, so
  // nothing is chosen here until the person chooses it.
  const [access, setAccess] = useState<ConnectorAccess | null>(null)
  const [tried, setTried] = useState(false)
  const { title, lines } = identityQuestion(request)
  const isDifferent = request.question === 'different_account'

  const answer = (sameAccount: boolean) => {
    if (access) step.answer(sameAccount, access)
    else setTried(true)
  }

  return (
    <View
      title={title}
      titleRef={titleRef}
      target={[connector.name, request.label]}
      failure={failure}
      actions={
        <>
          <ActionButton variant="ghost" isBusy={isBusy} onClick={step.cancel}>
            Cancel
          </ActionButton>
          {isDifferent && step.reopen ? (
            <ActionButton
              variant="secondary"
              isBusy={isBusy}
              onClick={step.reopen}
            >
              Sign in again
            </ActionButton>
          ) : null}
          {isDifferent ? null : (
            <ActionButton
              variant="secondary"
              isBusy={isBusy}
              onClick={() => answer(false)}
            >
              A different account
            </ActionButton>
          )}
          <ActionButton isBusy={isBusy} onClick={() => answer(!isDifferent)}>
            {isDifferent ? 'Use this account' : 'Same account'}
          </ActionButton>
        </>
      }
    >
      {lines.map((line) => (
        <p key={line} className="wrap-anywhere">
          {line}
        </p>
      ))}
      {sameAs.length > 0 ? (
        <p>This account is already connected as {quoted(sameAs)}.</p>
      ) : null}
      <AccessChoice
        legend="What may agents do with it?"
        value={access}
        onChange={setAccess}
        problem={
          tried && !access ? 'Choose what agents may do with it first.' : null
        }
      />
    </View>
  )
}

/** Title, the app and label it is about, what is going on, then the buttons. */
function View({
  title,
  titleRef,
  target: [connectorName, label],
  failure,
  actions,
  children,
}: {
  title: string
  titleRef: Ref<HTMLHeadingElement>
  target: [connectorName: string, label: string]
  failure?: string
  actions: ReactNode
  children: ReactNode
}) {
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-2">
        <DialogTitle ref={titleRef}>{title}</DialogTitle>
        <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[14px] text-ink-3">
          {connectorName}
          <AccountLabel>{label}</AccountLabel>
        </p>
      </div>
      <div className="flex flex-col gap-3 text-[14.5px] text-ink-2">
        {children}
      </div>
      <FailureLine>{failure}</FailureLine>
      <DialogActions>{actions}</DialogActions>
    </div>
  )
}

function duplicateLine(address: string | undefined, sameAs: string[]): string {
  return `${address} is saved as ${quoted(sameAs)} too. Agents can use it under each label.`
}

function quoted(labels: string[]): string {
  return labels.map((label) => `“${label}”`).join(', ')
}
