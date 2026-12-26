/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { ConnectorAccess, ConnectorAccount } from '@browseros/claw-api'
import { useQueryClient } from '@tanstack/react-query'
import { MoreHorizontal } from 'lucide-react'
import { useRef, useState } from 'react'
import {
  MorphPopover,
  MorphPopoverContent,
  MorphPopoverTrigger,
} from '@/components/motion/popover-morph'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/motion/select'
import {
  rereadConnectors,
  storeConnectors,
  useCheckConnectorAddress,
  useUpdateConnectorAccount,
} from '@/modules/api/connectors.hooks'
import { toast, toastSuccess } from '@/modules/toast/toast'
import { accountChangeFailure, checkedAddress } from './connect.helpers'
import { ACCESS_LABEL } from './connectors.helpers'

interface AccountControlProps {
  account: ConnectorAccount
  connectorName: string
}

/** The chosen option is always tinted, so focus needs a mark of its own. */
const OPTION =
  'text-[13.5px] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset'

/** What agents may do with one account. A choice is saved as it is made. */
export function AccessControl({ account, connectorName }: AccountControlProps) {
  const queryClient = useQueryClient()
  const update = useUpdateConnectorAccount({
    onSuccess: (next) => storeConnectors(queryClient, next),
    onError: (error) => {
      rereadConnectors(queryClient)
      toast({
        title: 'Couldn’t change the access',
        description: accountChangeFailure(error),
        status: 'error',
      })
    },
  })
  // The choice shows while it is being saved; a refusal puts the old one back.
  const saving = update.isPending ? update.variables.access : undefined
  const access = saving ?? account.access

  const choose = (next: string) => {
    if (update.isPending || next === access) return
    update.mutate({ id: account.id, access: next as ConnectorAccess })
  }

  return (
    <Select value={access} onValueChange={choose} className="w-[196px]">
      <SelectTrigger className="border-border-2 bg-card py-1.5 text-[13.5px] text-cyanotype-ink focus-visible:ring-ring">
        <span className="sr-only">
          Access for {account.label} on {connectorName}:
        </span>
        <SelectValue />
      </SelectTrigger>
      <SelectContent className="border-border-2 bg-card">
        <SelectItem value="read_and_change" className={OPTION}>
          {ACCESS_LABEL.read_and_change}
        </SelectItem>
        <SelectItem value="read" className={OPTION}>
          {ACCESS_LABEL.read}
        </SelectItem>
      </SelectContent>
    </Select>
  )
}

interface AccountMenuProps extends AccountControlProps {
  /** False when the app can't be asked: the sign-in expired or the key doesn't work. */
  canCheck: boolean
  onRename: () => void
  onDisconnect: () => void
}

/** The `…` menu of one account. */
export function AccountMenu({
  account,
  connectorName,
  canCheck,
  onRename,
  onDisconnect,
}: AccountMenuProps) {
  const queryClient = useQueryClient()
  const trigger = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  const check = useCheckConnectorAddress({
    onSuccess: async (next) => {
      await storeConnectors(queryClient, next)
      const address = checkedAddress(next, account.id)
      if (address) toastSuccess('Address confirmed', address)
      else toast(`${connectorName} didn’t give an address`)
    },
    onError: (error) => {
      rereadConnectors(queryClient)
      toast({
        title: 'Couldn’t check the address',
        description: accountChangeFailure(error),
        status: 'error',
      })
    },
  })

  /** Focus goes back to the button first, so a dialog knows where to return it. */
  const pick = (action: () => void) => () => {
    trigger.current?.focus()
    setOpen(false)
    action()
  }

  return (
    <MorphPopover open={open} onOpenChange={setOpen}>
      <MorphPopoverTrigger>
        <button
          ref={trigger}
          type="button"
          aria-label={`More for ${account.label} on ${connectorName}`}
          className="grid size-8 shrink-0 cursor-pointer place-items-center rounded-md text-ink-2 outline-none transition-colors hover:bg-bg-sunken focus-visible:ring-2 focus-visible:ring-ring"
        >
          <MoreHorizontal aria-hidden className="size-4" />
        </button>
      </MorphPopoverTrigger>
      <MorphPopoverContent
        sideOffset={6}
        className="flex w-[176px] flex-col border-border-2 bg-card p-1"
      >
        <MenuItem onClick={pick(onRename)}>Rename</MenuItem>
        {canCheck ? (
          <MenuItem
            onClick={pick(() => {
              if (!check.isPending) check.mutate({ id: account.id })
            })}
          >
            Check address
          </MenuItem>
        ) : null}
        <MenuItem onClick={pick(onDisconnect)}>Disconnect</MenuItem>
      </MorphPopoverContent>
    </MorphPopover>
  )
}

function MenuItem({
  onClick,
  children,
}: {
  onClick: () => void
  children: string
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="rounded-md px-2.5 py-1.5 text-left font-medium text-[14px] text-cyanotype-ink outline-none hover:bg-bg-sunken focus-visible:bg-bg-sunken focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      {children}
    </button>
  )
}
