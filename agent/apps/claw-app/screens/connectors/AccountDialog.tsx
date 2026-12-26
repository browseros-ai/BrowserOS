/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { Connector, ConnectorAccount } from '@browseros/claw-api'
import { useQueryClient } from '@tanstack/react-query'
import { type FormEvent, useRef, useState } from 'react'
import {
  rereadConnectors,
  storeConnectors,
  useDisconnectConnectorAccount,
  useUpdateConnectorAccount,
} from '@/modules/api/connectors.hooks'
import { toastSuccess } from '@/modules/toast/toast'
import {
  accountChangeFailure,
  disconnectFacts,
  labelProblem,
  labelRefusal,
  takenLabels,
} from './connect.helpers'
import {
  ActionButton,
  DialogActions,
  DialogPanel,
  DialogTitle,
  FailureLine,
  LabelField,
} from './dialog.parts'

/** The account a dialog is about, and what the person picked in its menu. */
export interface AccountTarget {
  action: 'rename' | 'disconnect'
  connector: Connector
  account: ConnectorAccount
}

interface AccountDialogProps {
  target: AccountTarget | null
  providerName: string
  onClose: () => void
}

/** Rename and Disconnect: the two account actions that need a word first. */
export function AccountDialog({
  target,
  providerName,
  onClose,
}: AccountDialogProps) {
  return (
    <DialogPanel
      viewId={target ? `${target.action}-${target.account.id}` : null}
      onClose={onClose}
    >
      {target?.action === 'rename' ? (
        <Rename {...target} onClose={onClose} />
      ) : target ? (
        <Disconnect {...target} providerName={providerName} onClose={onClose} />
      ) : null}
    </DialogPanel>
  )
}

type AccountViewProps = Omit<AccountTarget, 'action'> & { onClose: () => void }

function Rename({ connector, account, onClose }: AccountViewProps) {
  const queryClient = useQueryClient()
  const field = useRef<HTMLInputElement>(null)
  const [label, setLabel] = useState(account.label)
  const rename = useUpdateConnectorAccount({
    onSuccess: async (next) => {
      await storeConnectors(queryClient, next)
      toastSuccess(`Renamed ${account.label} to ${label}`)
      onClose()
    },
    onError: (error) => {
      rereadConnectors(queryClient)
      if (labelRefusal(error, label, connector.name)) field.current?.focus()
    },
  })

  const others = takenLabels(connector).filter((name) => name !== account.label)
  const problem = labelProblem(label, connector.name, others)
  const refusal =
    rename.isError && rename.variables.label === label
      ? labelRefusal(rename.error, label, connector.name)
      : undefined

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (rename.isPending) return
    if (problem) field.current?.focus()
    else if (label === account.label) onClose()
    else rename.mutate({ id: account.id, label })
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      <DialogTitle>
        Rename {account.label} on {connector.name}
      </DialogTitle>
      <LabelField
        ref={field}
        value={label}
        onChange={setLabel}
        // What was sent is what the toast names, so it can't change meanwhile.
        readOnly={rename.isPending}
        problem={problem ?? refusal}
        hint={`Scripts and instructions that say “${account.label}” won’t find this account after you rename it.`}
      />
      <FailureLine>
        {rename.isError && !refusal
          ? accountChangeFailure(rename.error)
          : undefined}
      </FailureLine>
      <DialogActions>
        <ActionButton variant="ghost" onClick={onClose}>
          Cancel
        </ActionButton>
        <ActionButton type="submit" isBusy={rename.isPending}>
          {rename.isPending ? 'Renaming' : 'Rename'}
        </ActionButton>
      </DialogActions>
    </form>
  )
}

function Disconnect({
  connector,
  account,
  providerName,
  onClose,
}: AccountViewProps & { providerName: string }) {
  const queryClient = useQueryClient()
  const disconnect = useDisconnectConnectorAccount({
    onSuccess: async (next) => {
      await storeConnectors(queryClient, next)
      const isGone = !next.connectors.some(({ accounts }) =>
        accounts.some(({ id }) => id === account.id),
      )
      // Until the provider has let it go, the row itself says "Removing".
      if (isGone) {
        toastSuccess(`Disconnected ${account.label} from ${connector.name}`)
      }
      onClose()
    },
    onError: () => rereadConnectors(queryClient),
  })

  return (
    <div className="flex flex-col gap-4">
      <DialogTitle>
        Disconnect {account.label} from {connector.name}?
      </DialogTitle>
      <ul className="flex flex-col gap-2 text-[14.5px] text-ink-2">
        {disconnectFacts(connector, account, providerName).map((fact) => (
          <li key={fact} className="wrap-anywhere">
            {fact}
          </li>
        ))}
      </ul>
      <FailureLine>
        {disconnect.isError
          ? accountChangeFailure(disconnect.error)
          : undefined}
      </FailureLine>
      <DialogActions>
        <ActionButton variant="ghost" onClick={onClose}>
          Cancel
        </ActionButton>
        <ActionButton
          isBusy={disconnect.isPending}
          onClick={() => {
            if (!disconnect.isPending) disconnect.mutate({ id: account.id })
          }}
          className="bg-red text-white hover:bg-red/90"
        >
          {disconnect.isPending ? 'Disconnecting' : 'Disconnect'}
        </ActionButton>
      </DialogActions>
    </div>
  )
}
