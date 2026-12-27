/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { Connector } from '@browseros/claw-api'
import { useRef } from 'react'
import { flushSync } from 'react-dom'
import { Button } from '@/components/motion/button/base'
import { ConnectButton, UpgradeLink } from './ConnectorCard'
import { ConnectorLogo } from './ConnectorLogo'

/**
 * How many tiles are drawn before anyone asks for the rest: enough to see that
 * there is a lot, few enough to stay quick. It fills whole rows of one, two and
 * three columns, so the tiles added later never join a row already on screen.
 */
const FIRST_TILES = 120

/** The tiles under More apps: the first ones, and a button for the rest. */
export function MoreApps({
  connectors,
  showsAll,
  onShowAll,
  onConnect,
}: {
  connectors: Connector[]
  showsAll: boolean
  onShowAll: () => void
  onConnect: (connector: Connector) => void
}) {
  const list = useRef<HTMLUListElement>(null)
  const isShort = connectors.length > FIRST_TILES && !showsAll
  const shown = isShort ? connectors.slice(0, FIRST_TILES) : connectors

  const showAll = () => {
    // The button leaves with this change and would take focus along, so the
    // tiles have to be there before focus can move on to the first new one.
    flushSync(onShowAll)
    list.current?.children[FIRST_TILES]
      ?.querySelector<HTMLElement>('button, a')
      ?.focus()
  }

  return (
    <div className="@container flex flex-col items-start gap-4">
      <ul
        ref={list}
        className="grid w-full @min-[560px]:grid-cols-2 @min-[860px]:grid-cols-3 gap-3"
      >
        {shown.map((connector) => (
          <AppTile
            key={connector.id}
            connector={connector}
            onConnect={() => onConnect(connector)}
          />
        ))}
      </ul>
      {isShort ? (
        <Button
          variant="secondary"
          size="sm"
          onClick={showAll}
          className="font-semibold text-[13.5px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          Show all {connectors.length} apps
        </Button>
      ) : null}
    </div>
  )
}

/**
 * One app that isn't connected yet. The summary is the provider's own and can
 * run long, so two lines of it show; all of it stays in the page for a screen
 * reader, and in the tooltip.
 */
function AppTile({
  connector,
  onConnect,
}: {
  connector: Connector
  onConnect: () => void
}) {
  const { name, summary } = connector
  return (
    // Read as name, summary, action. The action is drawn beside the name, which
    // leaves the summary the tile's full width.
    <li className="grid grid-cols-[auto_minmax(0,1fr)_auto] content-start items-center gap-x-3 gap-y-2.5 rounded-xl border border-border-2 bg-card px-4 py-3.5 shadow-card">
      <ConnectorLogo connector={connector} />
      <span className="wrap-anywhere font-semibold text-[15px] text-cyanotype-ink leading-snug">
        {name}
      </span>
      {summary ? (
        <span
          title={summary}
          className="wrap-anywhere col-span-3 row-start-2 line-clamp-2 text-[13.5px] text-ink-3"
        >
          {summary}
        </span>
      ) : null}
      <span className="col-start-3 row-start-1 flex">
        {connector.addAccount === 'plan_required' ? (
          <UpgradeLink />
        ) : (
          <ConnectButton
            label="Connect"
            ariaLabel={`Connect ${name}`}
            onClick={onConnect}
          />
        )}
      </span>
    </li>
  )
}
