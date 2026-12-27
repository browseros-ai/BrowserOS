/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterEach, describe, expect, it } from 'bun:test'
import type { ConnectorsOverview } from '@browseros/claw-api'
import {
  useConnectorSearch,
  useConnectors,
  useConnectorsCatalog,
  useConnectorsPage,
} from './connectors.hooks'
import { queryClient } from './queryClient'

afterEach(() => queryClient.clear())

// What the Connectors page does about it is tested with the page. This is about
// the one client the app runs on, which no screen has to be open for.
describe("the app's own query client", () => {
  const overview = (
    hosted: ConnectorsOverview['hosted'],
    setup: ConnectorsOverview['setup'],
  ): ConnectorsOverview => ({
    hosted,
    setup,
    providerName: 'Composio',
    accountLimit: 5,
    connectors: [],
    request: null,
    ended: null,
  })
  const LIST = { setup: 'ready', connect: 'allowed', apps: [] }
  const search = [...useConnectorSearch.getKey(), { query: 'jira' }]

  function fill() {
    queryClient.setQueryData(
      useConnectorsPage.getKey(),
      overview('on', 'ready'),
    )
    queryClient.setQueryData(['api', 'connectors-catalog'], LIST)
    queryClient.setQueryData(search, overview('on', 'ready'))
  }
  const poll = (next: ConnectorsOverview) =>
    queryClient.setQueryData(useConnectors.getKey(), next)
  const list = () => queryClient.getQueryState(useConnectorsCatalog.getKey())

  it('tests that a poll that finds connectors off drops what was read while they were on', () => {
    for (const hosted of ['needs_plan', 'off'] as const) {
      fill()
      poll(overview(hosted, 'not_set_up'))
      expect(list()).toBeUndefined()
      expect(queryClient.getQueryState(search)).toBeUndefined()
      expect(queryClient.getQueryData(useConnectorsPage.getKey())?.hosted).toBe(
        hosted,
      )
      // Coming back brings none of it with it.
      poll(overview('on', 'ready'))
      expect(list()).toBeUndefined()
    }
  })

  it('tests that an outage only has the list read again, and a quiet poll does nothing', () => {
    fill()
    poll(overview('on', 'ready'))
    expect(list()?.isInvalidated).toBe(false)
    poll(overview('on', 'unreachable'))
    expect(list()?.data as unknown).toEqual(LIST)
    expect(list()?.isInvalidated).toBe(true)
  })

  it('tests that someone who never opened the page gets nothing put aside for it', () => {
    poll(overview('needs_plan', 'not_set_up'))
    expect(
      queryClient.getQueryState(useConnectorsPage.getKey()),
    ).toBeUndefined()
  })

  it('tests that a fresh off-plan search updates idle and page overviews and drops both lists', () => {
    for (const hosted of ['needs_plan', 'off'] as const) {
      fill()
      poll(overview('on', 'ready'))
      const offPlan = overview(hosted, 'not_set_up')
      queryClient.setQueryData(search, offPlan)

      expect(queryClient.getQueryData(useConnectors.getKey())?.hosted).toBe(
        hosted,
      )
      expect(queryClient.getQueryData(useConnectorsPage.getKey())?.hosted).toBe(
        hosted,
      )
      expect(list()).toBeUndefined()
      expect(queryClient.getQueryState(search)).toBeUndefined()
    }
  })

  it('tests that a stale off-plan search and an isolated outage search leave the ready overview intact', () => {
    fill()
    poll(overview('on', 'ready'))

    // Stale off-plan reply older than the current overview is ignored.
    queryClient.setQueryData(search, overview('needs_plan', 'not_set_up'), {
      updatedAt: Date.now() - 60_000,
    })
    expect(queryClient.getQueryData(useConnectors.getKey())?.hosted).toBe('on')
    expect(queryClient.getQueryData(useConnectorsPage.getKey())?.hosted).toBe(
      'on',
    )
    expect(list()?.data as unknown).toEqual(LIST)

    // Isolated outage on search does not touch idle, page, or catalog.
    queryClient.setQueryData(search, overview('on', 'unreachable'))
    expect(queryClient.getQueryData(useConnectors.getKey())?.setup).toBe(
      'ready',
    )
    expect(queryClient.getQueryData(useConnectorsPage.getKey())?.setup).toBe(
      'ready',
    )
    expect(list()?.isInvalidated).toBe(false)
  })
})
