import { describe, expect, it } from 'bun:test'
import type {
  Connector,
  ConnectorAccount,
  ConnectorsOverview,
} from '@browseros/claw-api'
import {
  accountCountLine,
  connectedOn,
  connectorsAreOff,
  connectorsState,
  matchConnectors,
  sameAccountLabels,
  unconnectedApps,
} from './connectors.helpers'

function account(overrides: Partial<ConnectorAccount> = {}): ConnectorAccount {
  return {
    id: 'acc_1',
    label: 'work',
    address: 'work@example.test',
    addressConfirmed: true,
    status: 'connected',
    access: 'read',
    connectedAt: '2026-12-03T12:00:00Z',
    ...overrides,
  }
}

function connector(overrides: Partial<Connector> = {}): Connector {
  return {
    id: 'gmail',
    name: 'Gmail',
    summary: 'Read mail.',
    addAccount: 'allowed',
    accounts: [],
    ...overrides,
  }
}

describe('connectorsState', () => {
  const HOSTED: ConnectorsOverview['hosted'][] = ['on', 'needs_plan', 'off']
  const SETUP: ConnectorsOverview['setup'][] = [
    'ready',
    'unreachable',
    'not_set_up',
  ]

  it('tests that only a plan with the service in reach is ready, whatever pair arrives', () => {
    const table = HOSTED.map((hosted) =>
      SETUP.map((setup) => connectorsState({ hosted, setup })),
    )
    expect(table).toEqual([
      ['ready', 'unreachable', 'unreachable'],
      ['needs_plan', 'needs_plan', 'needs_plan'],
      ['unavailable', 'unavailable', 'unavailable'],
    ])
  })

  it('tests that a value this page doesn’t know offers no apps', () => {
    // What a server from before this page would say about someone's own key.
    const hosted = 'ready' as ConnectorsOverview['hosted']
    expect(connectorsState({ hosted, setup: 'ready' })).toBe('unavailable')
  })

  it('tests that an outage is not the same as off', () => {
    expect(connectorsAreOff('unreachable')).toBe(false)
    expect(connectorsAreOff(undefined)).toBe(false)
    expect(connectorsAreOff('needs_plan')).toBe(true)
    expect(connectorsAreOff('unavailable')).toBe(true)
  })
})

describe('unconnectedApps', () => {
  it('tests that it keeps the order, leaves out connected apps, and gives each the plan’s answer', () => {
    const app = (id: string) => ({ id, name: id, summary: '' })
    const list = unconnectedApps(
      {
        setup: 'ready',
        connect: 'plan_required',
        apps: [app('slack'), app('gmail'), app('jira')],
      },
      [connector({ accounts: [account()] })],
    )
    expect(list.map(({ id }) => id)).toEqual(['slack', 'jira'])
    for (const { addAccount, accounts } of list) {
      expect([addAccount, accounts]).toEqual(['plan_required', []])
    }
  })
})

describe('matchConnectors', () => {
  const byId = connector({ id: 'mailbox', name: 'Inbox', summary: '' })
  const byCategory = connector({ id: 'a', name: 'A', category: 'Email' })
  const byName = connector({ id: 'b', name: 'Émail Café', summary: '' })
  const all = [byId, byCategory, byName]

  it('tests that names come first and each group keeps its order', () => {
    expect(matchConnectors(all, 'mail')).toEqual([byName, byId, byCategory])
  })

  it('tests that case and accents make no difference on either side', () => {
    expect(matchConnectors(all, 'cafe')).toEqual([byName])
    expect(matchConnectors(all, 'CAFÉ')).toEqual([byName])
    expect(matchConnectors(all, 'cafe\u0301')).toEqual([byName])
  })

  it('tests that no search keeps everything, and a missing category is no word', () => {
    expect(matchConnectors(all, '')).toEqual(all)
    expect(matchConnectors(all, 'undefined')).toEqual([])
  })
})

describe('accountCountLine', () => {
  const statuses = (...list: ConnectorAccount['status'][]) =>
    accountCountLine(
      list.map((status, index) => account({ id: `acc_${index}`, status })),
    )

  it('tests that it counts each state in words', () => {
    expect(statuses('connected', 'connected')).toBe('2 connected')
    expect(statuses('connected', 'expired')).toBe(
      '1 connected, 1 needs sign-in',
    )
    expect(statuses('expired', 'expired')).toBe('2 need sign-in')
    expect(statuses('connected', 'removing')).toBe(
      '1 connected, 1 being removed',
    )
  })
})

describe('sameAccountLabels', () => {
  const work = account()

  it('tests that a confirmed address shared by two accounts names the other, whatever its case', () => {
    const personal = account({
      id: 'acc_2',
      label: 'personal',
      address: 'Work@Example.test',
    })
    expect(sameAccountLabels(work, [work, personal])).toEqual(['personal'])
    expect(sameAccountLabels(personal, [work, personal])).toEqual(['work'])
  })

  it('tests that an unconfirmed address is never taken as proof', () => {
    const personal = account({
      id: 'acc_2',
      label: 'personal',
      addressConfirmed: false,
    })
    expect(sameAccountLabels(work, [work, personal])).toEqual([])
    expect(sameAccountLabels(personal, [work, personal])).toEqual([])
  })

  it('tests that two accounts without an address, or one being removed, are not the same', () => {
    const unknown = { address: undefined, addressConfirmed: false }
    const first = account({ id: 'acc_2', ...unknown })
    const second = account({ id: 'acc_3', ...unknown })
    expect(sameAccountLabels(first, [first, second])).toEqual([])

    const leaving = account({ id: 'acc_4', status: 'removing' })
    expect(sameAccountLabels(work, [work, leaving])).toEqual([])
  })
})

describe('connectedOn', () => {
  it('tests that the year shows only when it is not this one', () => {
    const now = new Date('2026-12-26T12:00:00Z')
    expect(connectedOn('2026-12-03T12:00:00Z', now)).not.toContain('2026')
    expect(connectedOn('2025-12-03T12:00:00Z', now)).toContain('2025')
  })
})
