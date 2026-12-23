/** Verify the CI registry and endpoint selection without starting the live suite. */
import { expect, test } from 'bun:test'
import { catalogCases } from './cases'
import { contractCases } from './playwright/cases'
import { decisionsPort } from './rust-server'

const pairs = [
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
  expect(parityNames(contractCases)).toEqual(pairs)
  expect(parityNames(catalogCases('hosted'))).toEqual([])
})

// legacy-desktop-surface: the temporary matrix entry must run the matching cases.
test('the catalog job has the other half of every pair', () => {
  expect(parityNames(catalogCases('catalog'))).toEqual(pairs)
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
