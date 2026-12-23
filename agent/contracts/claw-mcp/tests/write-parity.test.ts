/** Verify the CI registry and endpoint selection without starting the live suite. */
import { expect, test } from 'bun:test'
import { hostedCases } from './cases'
import { contractCases } from './playwright/cases'
import { decisionsPort } from './rust-server'

const shopCases = [
  'parity: pursue delay-250',
  'parity: saved flow delay-250',
  'parity: pursue nowrite-rejected',
  'parity: saved flow nowrite-rejected',
]

function parityNames(cases: { name: string }[]) {
  return cases
    .map(({ name }) => name)
    .filter((name) => name.startsWith('parity:'))
}

test('the desktop shop cases run once and stay out of hosted mode', () => {
  expect(parityNames(contractCases)).toEqual(shopCases)
  expect(parityNames(hostedCases)).toEqual([])
})

test('Pursue defaults to the stub and accepts only a loopback port number', () => {
  expect(decisionsPort({})).toBeUndefined()
  for (const port of [1, 14555, 65535])
    expect(decisionsPort({ CLAW_MCP_DECISIONS_PORT: String(port) })).toBe(port)
  for (const port of [
    '',
    '0',
    '-1',
    '65536',
    '1.5',
    ' 42',
    '42 ',
    '1e3',
    'https://example.test',
    'localhost:123',
  ]) {
    expect(() => decisionsPort({ CLAW_MCP_DECISIONS_PORT: port })).toThrow(
      'CLAW_MCP_DECISIONS_PORT',
    )
  }
})
