import { describe, expect, it } from 'bun:test'
import type { Connector, ConnectorAccount } from '@browseros/claw-api'
import { ApiResponseError } from '@browseros/claw-api-client'
import {
  accountCountLine,
  connectedOn,
  differentProjectLine,
  isLoginKey,
  matchConnectors,
  sameAccountLabels,
  saveKeyFailure,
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

function refusal(status: number, body: Record<string, unknown>) {
  return new ApiResponseError(new Response(null, { status }), {
    message: 'words from the server',
    ...body,
  })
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

describe('the words for a key that was not saved', () => {
  it('tests that a login key is told apart from a project key', () => {
    expect(isLoginKey('uak_synthetic')).toBe(true)
    expect(isLoginKey('ak_synthetic')).toBe(false)
  })

  it('tests that each refusal has its own text and none repeats the server', () => {
    const lines = [
      refusal(422, { code: 'key_rejected' }),
      refusal(503, { code: 'provider_unreachable' }),
      refusal(409, { code: 'request_open' }),
      refusal(500, { code: 'internal' }),
      new TypeError('Failed to fetch'),
    ].map((error) => saveKeyFailure(error, 'Composio'))

    expect(lines).toEqual([
      'Composio didn’t accept that key. Copy it again and paste it here.',
      'Couldn’t reach Composio, so the key wasn’t saved. Try again.',
      'Finish or cancel the open sign-in first, then save the key.',
      'Couldn’t save the key. Check that BrowserOS is running, then try again.',
      'Couldn’t save the key. Check that BrowserOS is running, then try again.',
    ])
  })

  it('tests that another project’s key counts the accounts it would cost', () => {
    const line = (accountCount?: number) =>
      differentProjectLine(
        refusal(409, { code: 'different_project', accountCount }),
      )
    expect(line(3)).toBe(
      'This key belongs to a different project. Your 3 accounts would need to be connected again.',
    )
    expect(line(1)).toContain('Your 1 account would')
    expect(line()).toContain('Your accounts would')
  })
})
