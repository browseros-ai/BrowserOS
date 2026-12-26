/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { ConnectorAccount } from '@browseros/claw-api'
import {
  type FormEvent,
  type Ref,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react'
import { AccountLabel } from './AccountLabel'
import {
  ANOTHER_REQUEST_OPEN,
  beforeSignIn,
  type ConnectFailure,
  labelProblem,
  otherAccountsAdvice,
  readOnlyNote,
  SUGGESTED_LABELS,
  signInPlace,
} from './connect.helpers'
import type { FormStep } from './connect.steps'
import {
  AccessChoice,
  ActionButton,
  DialogActions,
  DialogTitle,
  FailureLine,
  LabelField,
} from './dialog.parts'

interface ConnectFormProps {
  step: FormStep
  providerName: string
  isBusy: boolean
  isOpening: boolean
  failureFor: (label: string) => ConnectFailure
  titleRef: Ref<HTMLHeadingElement>
}

/**
 * The start of every connect, whoever asked for it: the label, what agents may
 * do, and what the next two pages will look like, said before the button.
 */
export function ConnectForm({
  step,
  providerName,
  isBusy,
  isOpening,
  failureFor,
  titleRef,
}: ConnectFormProps) {
  const { connector, asked, isBlocked, taken } = step
  const field = useRef<HTMLInputElement>(null)
  const [label, setLabel] = useState(step.label ?? '')
  const [access, setAccess] = useState(step.access)
  /** An empty field is only a mistake once someone tries to go on with it. */
  const [tried, setTried] = useState(false)
  /** The label the server last refused; its answer stands until that changes. */
  const [sent, setSent] = useState<string | null>(null)

  const isFixed = step.label !== undefined
  const problem = isFixed ? null : labelProblem(label, connector.name, taken)
  const failure = failureFor(sent ?? label)
  const shownProblem =
    problem && (tried || label !== '')
      ? problem
      : sent === label
        ? failure.field
        : null
  // A refusal of the label brings the person to the field it is about.
  useEffect(() => {
    if (failure.field) field.current?.focus()
  }, [failure.field])
  const place = signInPlace(connector)
  const suggestions = SUGGESTED_LABELS.filter((name) => !taken.includes(name))

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (isBusy || isBlocked) return
    setTried(true)
    if (problem) {
      field.current?.focus()
      return
    }
    setSent(label)
    step.submit(label, access)
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      <DialogTitle ref={titleRef}>
        {step.reconnects ? 'Reconnect' : 'Connect'} {connector.name}
      </DialogTitle>
      {asked ? <AskedBy asked={asked} /> : null}

      <div className="flex flex-col gap-2">
        <LabelField
          ref={field}
          value={label}
          onChange={setLabel}
          readOnly={isFixed}
          problem={shownProblem}
          hint={
            isFixed
              ? undefined
              : `Agents use this label, as in “check my work ${connector.name}”.`
          }
        />
        {isFixed || suggestions.length === 0 ? null : (
          <div className="flex flex-wrap gap-2">
            {suggestions.map((name) => (
              <button
                key={name}
                type="button"
                aria-label={`Use the label ${name}`}
                onClick={() => setLabel(name)}
                className="rounded-full border border-border-2 bg-card-tint px-3 py-0.5 font-mono text-[13px] text-cyanotype-ink outline-none hover:border-border-strong focus-visible:ring-2 focus-visible:ring-ring"
              >
                {name}
              </button>
            ))}
          </div>
        )}
      </div>

      <AccessChoice legend="Access" value={access} onChange={setAccess} />

      <div className="flex flex-col gap-1.5 text-[13.5px] text-ink-2">
        <p>{beforeSignIn(providerName, place)}</p>
        {access === 'read' ? <p>{readOnlyNote(place)}</p> : null}
      </div>
      <FailureLine>
        {isBlocked ? ANOTHER_REQUEST_OPEN : failure.line}
      </FailureLine>
      <DialogActions>
        <ActionButton variant="ghost" isBusy={isBusy} onClick={step.decline}>
          {asked ? 'Not now' : 'Cancel'}
        </ActionButton>
        <ActionButton type="submit" isBusy={isBusy}>
          {isOpening ? 'Opening sign-in' : 'Continue to sign in'}
        </ActionButton>
      </DialogActions>
    </form>
  )
}

/** Who asked and why, and the accounts the agent may not know the labels of. */
function AskedBy({ asked }: { asked: NonNullable<FormStep['asked']> }) {
  const { by, reason, others } = asked
  const listTitle = useId()
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-border-2 bg-card-tint px-3.5 py-3 text-[14px] text-ink-2">
      <p className="wrap-anywhere">
        <span className="font-semibold text-cyanotype-ink">{by}</span>{' '}
        {reason ? `asked: ${reason}` : 'asked for this account.'}
      </p>
      {others.length > 0 ? (
        <div className="flex flex-col gap-1.5">
          <p id={listTitle}>Already connected:</p>
          <ul aria-labelledby={listTitle} className="flex flex-col gap-1.5">
            {others.map((account) => (
              <OtherAccount key={account.id} account={account} />
            ))}
          </ul>
          <p>{otherAccountsAdvice(others, by)}</p>
        </div>
      ) : null}
    </div>
  )
}

function OtherAccount({ account }: { account: ConnectorAccount }) {
  return (
    <li className="flex flex-wrap items-center gap-x-2 gap-y-1">
      <AccountLabel>{account.label}</AccountLabel>
      {account.address ? (
        <span className="wrap-anywhere min-w-0">{account.address}</span>
      ) : null}
      {account.status === 'expired' ? (
        <span className="text-amber-ink">Sign-in expired</span>
      ) : null}
    </li>
  )
}
