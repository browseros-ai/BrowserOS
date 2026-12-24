import { expect, test } from 'bun:test'
import inventory from '../../../../apps/claw-server/tests/fixtures/desktop-actions.json'
import ledger from '../../../../resources/skills/browserclaw/run-coverage.json'
import { type ContractCase, contractCases } from './cases'

// Check the final runner registry, including policy alternatives and actions
// beyond the frozen schemas. The catalog's run.run has its own example too.
function checkCoverage(
  answers: Record<string, { action: string; method: string }[]>,
  cases: ContractCase[],
) {
  for (const [tool, actions] of Object.entries(inventory)) {
    for (const action of actions) {
      if (!answers[tool]?.some((row) => row.action === action)) {
        throw new Error(`Missing ledger row for ${tool}.${action}`)
      }
    }
  }
  for (const [tool, rows] of Object.entries(answers)) {
    for (const { action, method } of rows) {
      const name = `coverage: ${tool} ${action} via ${method}`
      const matches = cases.filter((entry) => entry.name === name)
      if (matches.length !== 1) {
        throw new Error(
          `Expected one contract case for ${tool}.${action}, found ${matches.length}`,
        )
      }
    }
  }
}

test('every frozen action has an answer and every answer has one live case', () => {
  checkCoverage(ledger, contractCases)
})

test('the crosswalk names the missing action on either side', () => {
  expect(() => checkCoverage({ ...ledger, run: [] }, contractCases)).toThrow(
    'Missing ledger row for run.run',
  )
  for (const [tool, action] of [
    ['read', 'markdown'],
    ['tabs', 'focus'],
  ]) {
    const remaining = contractCases.filter(
      ({ name }) => !name.startsWith(`coverage: ${tool} ${action} via `),
    )
    expect(() => checkCoverage(ledger, remaining)).toThrow(
      `Expected one contract case for ${tool}.${action}, found 0`,
    )
  }
})

test('the fifteen gaps have fourteen host methods and one policy alternative', () => {
  const gaps = [
    ['read', 'markdown'],
    ['read', 'console'],
    ['screenshot', 'annotate'],
    ['tabs', 'focus'],
    ['name_session', 'category'],
    ['name_session', 'summary'],
    ['read_output', 'text'],
    ['read_output', 'image'],
    ['read_output', 'base64'],
    ['credentials', 'list'],
    ['credentials', 'add'],
    ['credentials', 'fill'],
    ['payment_cards', 'list'],
    ['payment_cards', 'add'],
    ['payment_cards', 'fill'],
  ] as const
  expect(new Set(gaps.map(([tool, action]) => `${tool}.${action}`)).size).toBe(
    15,
  )
  for (const [tool, action] of gaps) {
    const row = ledger[tool].find((entry) => entry.action === action)
    expect(row?.status, `${tool}.${action}`).toBe(
      tool === 'tabs' ? 'policy' : 'host-method',
    )
  }
})
