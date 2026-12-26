/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { ConnectorsOverview } from '@browseros/claw-api'
import { useQueryClient } from '@tanstack/react-query'
import { CircleCheck, TriangleAlert } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { Button } from '@/components/motion/button/base'
import { Card } from '@/components/motion/card'
import { cn } from '@/lib/utils'
import {
  storeConnectors,
  useConnectors,
  useRemoveConnectorsKey,
} from '@/modules/api/connectors.hooks'
import { toastSuccess } from '@/modules/toast/toast'
import { connectorErrorCode, keyRefused } from './connectors.helpers'
import { focusOnMount, KeyForm } from './KeyForm'

const TEXT_BUTTON =
  'rounded-sm font-semibold text-primary outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50'

/**
 * The provider key: asked for on first use, asked for again when the provider
 * refuses it, and otherwise one line that says it is saved. The key itself is
 * never part of the overview, so nothing here can show it.
 */
export function SetupSection({ overview }: { overview: ConnectorsOverview }) {
  const { keySource, providerName, setup } = overview
  if (keySource === 'environment') {
    return (
      <EnvironmentKeyLine
        providerName={providerName}
        refused={setup === 'key_rejected'}
      />
    )
  }
  if (setup === 'not_set_up') {
    return (
      <SetupCard title="Connect your apps">
        <p className="text-[14.5px] text-ink-2">
          Neo uses {providerName} to sign in to your apps and act in them. Paste
          a {providerName} project key to start.
        </p>
        <KeyForm providerName={providerName} />
      </SetupCard>
    )
  }
  if (setup === 'key_rejected') {
    return (
      <SetupCard title={`Your ${providerName} key stopped working`}>
        <KeyForm
          providerName={providerName}
          notice={keyRefused(providerName)}
        />
      </SetupCard>
    )
  }
  return <SavedKey overview={overview} />
}

function SetupCard({
  title,
  children,
}: {
  title: string
  children: ReactNode
}) {
  return (
    <Card
      size="compact"
      className="gap-4 border-border-2 bg-card px-[22px] py-5 shadow-card"
    >
      <h2 className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em]">
        {title}
      </h2>
      {children}
    </Card>
  )
}

/** Set by a developer when starting neo, so there is nothing to change on the page. */
function EnvironmentKeyLine({
  providerName,
  refused,
}: {
  providerName: string
  refused: boolean
}) {
  return refused ? (
    <SetupLine icon="warning" title="Key from the environment refused">
      {providerName} didn’t accept the key in CLAW_CONNECTORS_KEY. Change it
      there, then restart neo.
    </SetupLine>
  ) : (
    <SetupLine icon="saved" title="Key from the environment">
      Connectors run through {providerName}, with the key in
      CLAW_CONNECTORS_KEY.
    </SetupLine>
  )
}

function SetupLine({
  icon,
  title,
  children,
}: {
  icon: 'saved' | 'warning'
  title: string
  children: ReactNode
}) {
  const Icon = icon === 'saved' ? CircleCheck : TriangleAlert
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 text-[13.5px] text-ink-3">
      <span
        className={cn(
          'inline-flex items-center gap-1.5 font-semibold',
          icon === 'saved' ? 'text-green-ink' : 'text-amber-ink',
        )}
      >
        <Icon aria-hidden className="size-4 shrink-0" />
        {title}
      </span>
      <span className="wrap-anywhere min-w-0">{children}</span>
    </div>
  )
}

type KeyChange = 'replace' | 'remove'

/** One line once a key is saved. Replace opens the form in its place; Remove asks first. */
function SavedKey({ overview }: { overview: ConnectorsOverview }) {
  const { providerName, request } = overview
  const queryClient = useQueryClient()
  const [changing, setChanging] = useState<KeyChange | null>(null)
  /** The change asked for during a sign-in, which the server would refuse. */
  const [held, setHeld] = useState<KeyChange | null>(null)
  /** Where focus goes when the form or the question closes. */
  const [last, setLast] = useState<KeyChange | null>(null)
  const remove = useRemoveConnectorsKey({
    onSuccess: async (next) => {
      await storeConnectors(queryClient, next)
      toastSuccess(
        'Key removed',
        'Agents can’t use your apps until you add one.',
      )
    },
    onError: (error) => {
      // The sign-in may have started elsewhere; read it so the page shows it too.
      if (connectorErrorCode(error) === 'request_open') {
        void queryClient.invalidateQueries({ queryKey: useConnectors.getKey() })
      }
    },
  })

  const start = (change: KeyChange) => {
    remove.reset()
    setLast(change)
    setHeld(request ? change : null)
    setChanging(request ? null : change)
  }
  const close = () => {
    remove.reset()
    setChanging(null)
  }

  if (changing === 'replace') {
    return (
      <SetupCard title={`Replace the ${providerName} key`}>
        <KeyForm
          providerName={providerName}
          focusField
          onSaved={close}
          onCancel={close}
        />
      </SetupCard>
    )
  }

  if (changing === 'remove') {
    const failure = remove.isError
      ? connectorErrorCode(remove.error) === 'request_open'
        ? heldLine('remove')
        : 'Couldn’t remove the key. Check that BrowserOS is running, then try again.'
      : null
    return (
      <SetupCard title={`Remove the ${providerName} key?`}>
        <p className="text-[14.5px] text-ink-2">
          Agents can’t use your apps until you add a key again. Your accounts
          stay saved.
        </p>
        {failure ? (
          <p role="alert" className="text-[13.5px] text-red-ink">
            {failure}
          </p>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <Button
            ref={focusOnMount}
            variant="secondary"
            disabled={remove.isPending}
            onClick={close}
            className="font-semibold"
          >
            Keep it
          </Button>
          <Button
            disabled={remove.isPending}
            onClick={() => remove.mutate()}
            className="font-semibold"
          >
            Remove key
          </Button>
        </div>
      </SetupCard>
    )
  }

  return (
    <div className="flex flex-col gap-1.5 text-[13.5px]">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5">
        <SetupLine icon="saved" title="Key saved">
          Connectors run through {providerName}.
        </SetupLine>
        <button
          type="button"
          ref={last === 'replace' ? focusOnMount : undefined}
          aria-label={`Replace the ${providerName} key`}
          onClick={() => start('replace')}
          className={TEXT_BUTTON}
        >
          Replace
        </button>
        <button
          type="button"
          ref={last === 'remove' ? focusOnMount : undefined}
          aria-label={`Remove the ${providerName} key`}
          onClick={() => start('remove')}
          className={TEXT_BUTTON}
        >
          Remove
        </button>
      </div>
      {held && request ? (
        <p role="alert" className="text-amber-ink">
          {heldLine(held)}
        </p>
      ) : null}
    </div>
  )
}

function heldLine(change: KeyChange): string {
  return `Finish or cancel the open sign-in first, then ${change} the key.`
}
