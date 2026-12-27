/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { describe, expect, it } from 'bun:test'
import type { Connector, ConnectorAccount } from '@browseros/claw-api'
import {
  connectedLine,
  disconnectFacts,
  labelProblem,
  otherAccountsAdvice,
  signInPlace,
  takenLabels,
} from './connect.helpers'

const account = (
  changes: Partial<ConnectorAccount> = {},
): ConnectorAccount => ({
  id: 'acc_1',
  label: 'work',
  address: 'work@example.test',
  addressConfirmed: true,
  status: 'connected',
  access: 'read',
  connectedAt: '2026-12-03T14:30:00Z',
  ...changes,
})

const slack: Connector = {
  id: 'slack',
  name: 'Slack',
  summary: '',
  addAccount: 'allowed',
  accounts: [],
}

describe('labels', () => {
  it('tests that the page accepts what the server does', () => {
    for (const label of ['a', 'work', 'work-2', 'a'.repeat(24), 'a-']) {
      expect(labelProblem(label, 'Slack', [])).toBeNull()
      expect(label).toMatch(/^[a-z][a-z0-9-]{0,23}$/)
    }
    for (const label of ['', '-a', '1a', 'Work', 'a b', 'é', 'a'.repeat(25)]) {
      expect(labelProblem(label, 'Slack', [])).not.toBeNull()
      expect(label).not.toMatch(/^[a-z][a-z0-9-]{0,23}$/)
    }
  })

  it('tests that an account being removed has given its label up', () => {
    const accounts = [account(), account({ label: 'old', status: 'removing' })]
    expect(takenLabels({ ...slack, accounts })).toEqual(['work'])
  })
})

describe('words that depend on the app or the account', () => {
  it('tests that Google’s apps sign in at Google and others at their own page', () => {
    expect(signInPlace({ ...slack, id: 'googledrive' })).toBe('Google')
    expect(signInPlace({ ...slack, id: 'gmail' })).toBe('Google')
    expect(signInPlace(slack)).toBe('Slack')
  })

  it('tests that disconnecting another app points at that app, with or without an address', () => {
    const facts = disconnectFacts(
      slack,
      account({ address: undefined }),
      'Composio',
    )
    expect(facts[0]).toBe('Agents lose this account now.')
    expect(facts[2]).toBe(
      'To remove the permission at Slack too, open Slack’s own security settings and look for Composio.',
    )
  })

  it('tests that an address the app has not confirmed is never passed off as sure', () => {
    expect(connectedLine('Slack', account({ addressConfirmed: false }))).toBe(
      'Connected Slack as work · work@example.test (unconfirmed)',
    )
    expect(connectedLine('Slack', account({ address: undefined }))).toBe(
      'Connected Slack as work',
    )
  })

  it('tests that several other accounts are not mistaken for one', () => {
    const others = [account(), account({ label: 'office' })]
    expect(otherAccountsAdvice(others, 'Codex')).toBe(
      'If it’s one of these, choose Not now and tell Codex which label to use.',
    )
  })
})
