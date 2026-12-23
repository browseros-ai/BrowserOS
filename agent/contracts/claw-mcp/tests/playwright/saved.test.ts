import { expect, test } from 'bun:test'
import ledger from '../../../../resources/skills/browserclaw/run-coverage.json'
import { coverageCases } from './cases-coverage'
import { supportsSavedActions } from './cases-saved'

test('saved examples all have a live case in the desktop contract', () => {
  const cases = new Set(coverageCases.map(({ name }) => name))
  for (const family of ['credentials', 'payment_cards'] as const) {
    expect(ledger[family].map(({ action }) => action)).toEqual([
      'list',
      'add',
      'fill',
    ])
    for (const row of ledger[family]) {
      expect(row.status).toBe('host-method')
      expect(row.example).toContain(`${row.method}({`)
      expect(
        cases.has(`coverage: ${family} ${row.action} via ${row.method}`),
      ).toBe(true)
    }
  }
})

test('native contract requires the entire matching domain, including cancellation', () => {
  for (const [domain, noun, family, other] of [
    ['Passwords', 'Credential', 'credentials', 'payment_cards'],
    ['Payments', 'Card', 'payment_cards', 'credentials'],
  ] as const) {
    const commands = [
      'getContext',
      `list${noun}s`,
      `add${noun}`,
      `fill${noun}`,
      'cancelOperation',
    ].map((name) => ({ name }))
    const protocol = { domains: [{ domain, commands }] }
    expect(supportsSavedActions(protocol, family)).toBe(true)
    expect(supportsSavedActions(protocol, other)).toBe(false)
    commands.pop()
    expect(supportsSavedActions(protocol, family)).toBe(false)
  }
})
