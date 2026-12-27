/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { Search, TriangleAlert } from 'lucide-react'
import {
  type ReactNode,
  type Ref,
  type RefObject,
  useEffect,
  useRef,
  useState,
} from 'react'
import { Page } from '@/components/layout/Page'
import { PageHeader } from '@/components/layout/PageHeader'
import { Button } from '@/components/motion/button/base'
import { Card } from '@/components/motion/card'
import { Skeleton } from '@/components/ui/skeleton'
import { AccountDialog, type AccountTarget } from './AccountDialog'
import { ConnectDialog } from './ConnectDialog'
import { type AccountHandlers, ConnectorCard } from './ConnectorCard'
import { useConnectFlow } from './connect.hooks'
import { type ConnectorsData, useConnectorsData } from './connectors.data'
import {
  type ConnectorsState,
  connectorsAreOff,
  STATE_CHANGE,
} from './connectors.helpers'
import { MoreApps } from './MoreApps'
import { RequestCard } from './RequestCard'
import { HostedLine, PlanCard, UnavailableCard } from './SetupSection'

/**
 * Which apps agents can use without opening a page, as whom, and what else can
 * be connected: one page, with no detail screen behind it.
 */
export function Connectors() {
  const data = useConnectorsData()
  const { overview, state } = data
  const isOff = connectorsAreOff(state)
  const flow = useConnectFlow(overview)
  const [target, setTarget] = useState<AccountTarget | null>(null)
  // An account can't be changed once connectors are off, so its dialog goes too.
  if (isOff && target) setTarget(null)
  const title = useRef<HTMLHeadingElement>(null)
  useFocusFallback(flow.step !== null || target !== null, title)
  const change = useStateChange(state)

  const handlers: AccountHandlers = {
    onConnect: flow.connect,
    onReconnect: flow.reconnect,
    onRename: (connector, account) =>
      setTarget({ action: 'rename', connector, account }),
    onDisconnect: (connector, account) =>
      setTarget({ action: 'disconnect', connector, account }),
  }

  return (
    <Page>
      <PageHeader
        title="Connectors"
        lede="Apps your agents can use without opening a page. You choose the accounts and what agents may do."
      />

      {data.isError || state === 'unreachable' ? (
        <UncheckedCard
          line={
            data.isError
              ? 'Check that BrowserOS is running, then try again.'
              : 'Your accounts are still saved.'
          }
          isRetrying={data.isRetrying}
          onRetry={data.retry}
        />
      ) : null}

      {data.isLoading ? <ListSkeleton /> : null}
      {overview && state === 'needs_plan' ? (
        <PlanCard providerName={overview.providerName} titleRef={title} />
      ) : null}
      {state === 'unavailable' ? <UnavailableCard titleRef={title} /> : null}
      <RequestCard flow={flow} />
      {overview && !isOff ? (
        <>
          <ConnectorLists
            data={data}
            accountLimit={overview.accountLimit}
            handlers={handlers}
            titleRef={title}
          />
          <HostedLine providerName={overview.providerName} />
        </>
      ) : null}

      <p role="status" className="sr-only">
        {flow.announcement}
      </p>
      <p role="status" className="sr-only">
        {change}
      </p>
      {overview ? (
        <>
          <ConnectDialog
            flow={flow}
            providerName={overview.providerName}
            accountLimit={overview.accountLimit}
          />
          <AccountDialog
            target={target}
            providerName={overview.providerName}
            onClose={() => setTarget(null)}
          />
        </>
      ) : null}
    </Page>
  )
}

/**
 * A dialog gives focus back to the button that opened it. That button can be
 * gone by then: a connected app leaves More apps, a disconnected account takes
 * its row along, and a plan that ends takes them all. Focus then goes to the
 * heading of what is there instead, not to the page's start.
 */
function useFocusFallback(
  isOpen: boolean,
  fallback: RefObject<HTMLElement | null>,
) {
  const wasOpen = useRef(isOpen)
  useEffect(() => {
    if (wasOpen.current && !isOpen) {
      const active = document.activeElement
      if (!active || active === document.body || active.closest('[inert]')) {
        fallback.current?.focus()
      }
    }
    wasOpen.current = isOpen
  }, [isOpen, fallback])
}

/** What to say when the page turns into another state, and nothing as it opens. */
function useStateChange(state: ConnectorsState | undefined): string {
  const [last, setLast] = useState(state)
  const [said, setSaid] = useState('')
  if (state !== last) {
    setLast(state)
    setSaid(last && state ? STATE_CHANGE[state] : '')
  }
  return said
}

// ---------------------------------------------------------------------------

/** Your apps, then More apps. Finding and connecting apps needs the service in reach. */
function ConnectorLists({
  data,
  accountLimit,
  handlers,
  titleRef,
}: {
  data: ConnectorsData
  accountLimit: number
  handlers: AccountHandlers
  titleRef: Ref<HTMLHeadingElement>
}) {
  const { yours, more, hasEveryApp, search } = data
  const ready = data.state === 'ready'
  const searching = search.query !== ''
  const settled = searching && !search.isPending && !search.isError
  const found = yours.length + more.length
  // Kept with its search, so another search starts short and clearing it goes
  // back to the list as it was left.
  const [openedFor, setOpenedFor] = useState<string | null>(null)

  return (
    <>
      {search.isAvailable ? (
        <AppSearch typed={search.typed} onType={search.setTyped} />
      ) : null}
      <p role="status" className="sr-only">
        {settled && !search.isTyping
          ? `${found} ${found === 1 ? 'app matches' : 'apps match'} “${search.query}”`
          : ''}
      </p>
      {search.isError ? (
        <div
          role="alert"
          className="flex flex-wrap items-center gap-x-3 gap-y-2 text-[14.5px] text-ink-2"
        >
          <p>Couldn’t search for “{search.query}”. Try again in a moment.</p>
          <Button
            variant="secondary"
            size="sm"
            aria-disabled={search.isRetrying || undefined}
            onClick={search.isRetrying ? undefined : search.retry}
            className="font-semibold text-[13.5px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            Try again
          </Button>
        </div>
      ) : settled && found === 0 ? (
        <p className="text-[14.5px] text-ink-2">
          No apps match “{search.query}”.
        </p>
      ) : null}

      {yours.length > 0 || !searching ? (
        <Group title="Your apps" titleRef={titleRef}>
          {yours.length > 0 ? (
            <div className="flex flex-col gap-3">
              {yours.map((connector) => (
                <ConnectorCard
                  key={connector.id}
                  connector={connector}
                  accountLimit={accountLimit}
                  canConnect={ready}
                  handlers={handlers}
                />
              ))}
            </div>
          ) : (
            <Card
              size="compact"
              className="border-border-2 bg-card px-[18px] py-4 text-[14.5px] text-ink-2 shadow-card"
            >
              {more.length > 0
                ? 'No apps connected yet. Pick one below.'
                : 'No apps connected yet.'}
            </Card>
          )}
        </Group>
      ) : null}

      {ready && more.length > 0 ? (
        // Only the full list is worth counting: the featured apps alone would
        // say there are six.
        <Group title="More apps" count={hasEveryApp ? more.length : undefined}>
          <MoreApps
            connectors={more}
            showsAll={openedFor === search.query}
            onShowAll={() => setOpenedFor(search.query)}
            onConnect={handlers.onConnect}
          />
        </Group>
      ) : null}
    </>
  )
}

function AppSearch({
  typed,
  onType,
}: {
  typed: string
  onType: (typed: string) => void
}) {
  return (
    <label className="relative block max-w-[380px]">
      <span className="sr-only">Search apps</span>
      <Search
        aria-hidden
        className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-ink-3"
      />
      <input
        type="search"
        defaultValue={typed}
        onInput={(event) => onType(event.currentTarget.value)}
        placeholder="Search apps"
        className="h-10 w-full rounded-lg border border-border bg-card pr-3 pl-9 text-[14.5px] text-cyanotype-ink shadow-card outline-none placeholder:text-ink-3 focus-visible:border-primary focus-visible:ring-3 focus-visible:ring-primary/20"
      />
    </label>
  )
}

function Group({
  title,
  count,
  titleRef,
  children,
}: {
  title: string
  count?: number
  titleRef?: Ref<HTMLHeadingElement>
  children: ReactNode
}) {
  return (
    <section aria-label={title} className="flex flex-col gap-3.5">
      <h2
        ref={titleRef}
        tabIndex={titleRef ? -1 : undefined}
        className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em] outline-none"
      >
        {title}
        {count === undefined ? null : (
          <span className="font-medium text-ink-3"> · {count}</span>
        )}
      </h2>
      {children}
    </section>
  )
}

function UncheckedCard({
  line,
  isRetrying,
  onRetry,
}: {
  line: string
  isRetrying: boolean
  onRetry: () => void
}) {
  return (
    <Card
      size="compact"
      role="alert"
      className="flex-row flex-wrap items-center gap-x-4 gap-y-3 border-border-2 bg-card px-[22px] py-5 shadow-card"
    >
      <span
        aria-hidden
        className="grid size-11 shrink-0 place-items-center rounded-full bg-red-tint text-red-ink"
      >
        <TriangleAlert className="size-5" />
      </span>
      <span className="flex min-w-0 flex-1 basis-48 flex-col gap-0.5">
        <span className="font-bold text-[16px] text-cyanotype-ink">
          Couldn’t check your apps
        </span>
        <span className="text-[14.5px] text-ink-2">{line}</span>
      </span>
      <Button
        variant="secondary"
        size="sm"
        aria-disabled={isRetrying || undefined}
        onClick={isRetrying ? undefined : onRetry}
        className="font-semibold text-[13.5px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        Try again
      </Button>
    </Card>
  )
}

function ListSkeleton() {
  return (
    <Card
      size="compact"
      role="status"
      aria-label="Checking your apps"
      className="gap-0 divide-y divide-border-2 border-border-2 bg-card py-0 shadow-card"
    >
      {['s1', 's2', 's3'].map((id) => (
        <div key={id} className="flex items-center gap-4 px-[18px] py-4">
          <Skeleton className="size-9 rounded-md" />
          <Skeleton className="h-4 w-32" />
          <Skeleton className="ml-auto h-4 w-24" />
        </div>
      ))}
    </Card>
  )
}
