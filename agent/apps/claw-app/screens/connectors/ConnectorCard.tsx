/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type {
  Connector,
  ConnectorAccount,
  ConnectorAccountStatus,
} from '@browseros/claw-api'
import {
  CircleCheck,
  CircleMinus,
  type LucideIcon,
  Plus,
  TriangleAlert,
} from 'lucide-react'
import { NavLink } from 'react-router'
import { UltrafastWordmark } from '@/components/audit/UltrafastMarks'
import { Button } from '@/components/motion/button/base'
import { Card } from '@/components/motion/card'
import { cn } from '@/lib/utils'
import { ConnectorLogo } from './ConnectorLogo'
import {
  ACCESS_LABEL,
  accountCountLine,
  connectedOn,
  sameAccountLabels,
} from './connectors.helpers'

const FOCUS_RING =
  'outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-card'

/** Always an icon and a word; the colour only supports them. */
const ACCOUNT_STATUS: Record<
  ConnectorAccountStatus,
  { word: string; icon: LucideIcon; className: string }
> = {
  connected: {
    word: 'Connected',
    icon: CircleCheck,
    className: 'text-green-ink',
  },
  expired: {
    word: 'Sign-in expired',
    icon: TriangleAlert,
    className: 'text-amber-ink',
  },
  removing: { word: 'Removing', icon: CircleMinus, className: 'text-ink-3' },
}

interface ConnectorCardProps {
  connector: Connector
  accountLimit: number
  /** False while the key or the provider doesn't work, when no sign-in could start. */
  canConnect: boolean
  onAddAccount?: () => void
  onReconnect?: (account: ConnectorAccount) => void
}

/**
 * One app and every account on it, so nothing about an account needs a second
 * screen. Rows are laid out by the card's own width, because the sidebar takes
 * a different share of the window at each size.
 */
export function ConnectorCard({
  connector,
  accountLimit,
  canConnect,
  onAddAccount,
  onReconnect,
}: ConnectorCardProps) {
  const { accounts, name } = connector
  return (
    <Card
      size="compact"
      className="@container gap-0 overflow-hidden border-border-2 bg-card py-0 shadow-card"
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-[18px] py-3.5">
        <ConnectorLogo connector={connector} />
        <h3 className="wrap-anywhere min-w-0 flex-1 font-semibold text-[15.5px] text-cyanotype-ink">
          {name}
        </h3>
        <span className="text-[13.5px] text-ink-3">
          {accountCountLine(accounts)}
        </span>
      </div>
      <ul
        aria-label={`${name} accounts`}
        className="flex flex-col divide-y divide-border-2 border-border-2 border-t"
      >
        {accounts.map((account) => (
          <AccountRow
            key={account.id}
            account={account}
            connectorName={name}
            sameAs={sameAccountLabels(account, accounts)}
            canConnect={canConnect}
            onReconnect={onReconnect ? () => onReconnect(account) : undefined}
          />
        ))}
        {canConnect ? (
          <li className="px-[18px] py-2.5">
            <AddAccount
              connector={connector}
              accountLimit={accountLimit}
              onAddAccount={onAddAccount}
            />
          </li>
        ) : null}
      </ul>
    </Card>
  )
}

/**
 * Status, label, address, access. In a narrow card the label and address take
 * the first line and everything else the second, so an address is never cut.
 */
function AccountRow({
  account,
  connectorName,
  sameAs,
  canConnect,
  onReconnect,
}: {
  account: ConnectorAccount
  connectorName: string
  sameAs: string[]
  canConnect: boolean
  onReconnect?: () => void
}) {
  const status = ACCOUNT_STATUS[account.status]
  const StatusIcon = status.icon
  return (
    <li
      data-status={account.status}
      className={cn(
        'flex flex-wrap items-center gap-x-3 gap-y-2 px-[18px] py-3',
        account.status === 'expired' && 'bg-amber-tint/50',
      )}
    >
      <span
        className={cn(
          '@min-[606px]:order-1 order-2 inline-flex @min-[606px]:w-[128px] shrink-0 items-center gap-1.5 font-semibold text-[13.5px]',
          status.className,
        )}
      >
        <StatusIcon aria-hidden className="size-4 shrink-0" />
        {status.word}
      </span>
      <div className="@min-[606px]:order-2 order-1 flex min-w-0 @min-[606px]:flex-1 @min-[606px]:basis-0 basis-full flex-wrap items-center gap-x-2.5 gap-y-1">
        <Label>{account.label}</Label>
        <AccountAddress account={account} />
        {sameAs.length > 0 ? (
          <span className="basis-full text-[13px] text-ink-3">
            Same account as{' '}
            {sameAs.map((label, index) => (
              <span key={label}>
                {index > 0 ? ', ' : null}
                <Label>{label}</Label>
              </span>
            ))}
          </span>
        ) : null}
      </div>
      <span className="order-3 ml-auto flex flex-wrap items-center justify-end gap-x-3 gap-y-2 text-[13.5px] text-ink-2">
        {account.status === 'removing'
          ? 'Agents can’t use this account.'
          : ACCESS_LABEL[account.access]}
        {account.status === 'expired' && canConnect ? (
          <ConnectButton
            label="Reconnect"
            ariaLabel={`Reconnect ${account.label} on ${connectorName}`}
            onClick={onReconnect}
          />
        ) : null}
      </span>
    </li>
  )
}

/** The name scripts use for an account, set apart as something to type exactly. */
function Label({ children }: { children: string }) {
  return (
    <span className="wrap-anywhere rounded-sm border border-border-2 bg-card-tint px-1.5 py-px font-mono text-[13px] text-cyanotype-ink">
      {children}
    </span>
  )
}

function AccountAddress({ account }: { account: ConnectorAccount }) {
  if (!account.address) {
    return (
      <span className="text-[14px] text-ink-3">
        Address unavailable, connected {connectedOn(account.connectedAt)}
      </span>
    )
  }
  return (
    <>
      <span className="wrap-anywhere min-w-0 text-[14px] text-ink-2">
        {account.address}
      </span>
      {account.addressConfirmed ? null : (
        <span className="rounded-full border border-border-2 bg-card-tint px-2 text-[12px] text-ink-3 leading-[20px]">
          unconfirmed
        </span>
      )}
    </>
  )
}

/** The card's last row: another account, or the reason there can't be one. */
function AddAccount({
  connector,
  accountLimit,
  onAddAccount,
}: {
  connector: Connector
  accountLimit: number
  onAddAccount?: () => void
}) {
  if (connector.addAccount === 'limit_reached') {
    return (
      <p className="py-1.5 text-[13.5px] text-ink-3">
        {connector.accounts.length} of {accountLimit} accounts. Disconnect one
        to add another.
      </p>
    )
  }
  if (connector.addAccount === 'plan_required') {
    return (
      <p className="flex flex-wrap items-center gap-x-3 gap-y-1 py-1.5 text-[13.5px] text-ink-3">
        <span className="inline-flex items-center gap-1.5">
          <Plus aria-hidden className="size-4" />
          Add another account
        </span>
        <UpgradeLink />
      </p>
    )
  }
  return (
    <Button
      variant="ghost"
      size="sm"
      aria-label={`Add another account to ${connector.name}`}
      aria-disabled={onAddAccount ? undefined : true}
      onClick={onAddAccount}
      className={cn(
        '-ml-2 px-2 font-semibold text-[13.5px] text-primary hover:text-primary',
        FOCUS_RING,
      )}
    >
      <Plus aria-hidden className="size-4" />
      Add another account
    </Button>
  )
}

/** One app that isn't connected yet. */
export function AvailableConnector({
  connector,
  onConnect,
}: {
  connector: Connector
  onConnect?: () => void
}) {
  return (
    <li className="flex items-center gap-3 rounded-xl border border-border-2 bg-card px-4 py-3 shadow-card">
      <ConnectorLogo connector={connector} />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="wrap-anywhere font-semibold text-[15px] text-cyanotype-ink">
          {connector.name}
        </span>
        <span className="wrap-anywhere text-[13.5px] text-ink-3">
          {connector.summary}
        </span>
      </span>
      {connector.addAccount === 'plan_required' ? (
        <UpgradeLink />
      ) : (
        <ConnectButton
          label="Connect"
          ariaLabel={`Connect ${connector.name}`}
          onClick={onConnect}
        />
      )}
    </li>
  )
}

/** Without a handler the button keeps its place in the Tab order and says it does nothing. */
function ConnectButton({
  label,
  ariaLabel,
  onClick,
}: {
  label: string
  ariaLabel: string
  onClick?: () => void
}) {
  return (
    <Button
      variant="secondary"
      size="sm"
      aria-label={ariaLabel}
      aria-disabled={onClick ? undefined : true}
      onClick={onClick}
      className={cn('shrink-0 font-semibold text-[13.5px]', FOCUS_RING)}
    >
      {label}
    </Button>
  )
}

function UpgradeLink() {
  return (
    <NavLink
      to="/pro"
      className={cn(
        'shrink-0 rounded-sm font-semibold text-[13.5px] text-accent-ink hover:underline',
        FOCUS_RING,
      )}
    >
      Get <UltrafastWordmark />
    </NavLink>
  )
}
