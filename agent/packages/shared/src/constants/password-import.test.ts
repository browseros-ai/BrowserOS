import { describe, expect, test } from 'bun:test'
import {
  PASSWORD_IMPORT_GUIDE,
  PASSWORD_MANAGER_SETTINGS_URL,
} from './password-import'

function collectGuideCopy(): string[] {
  return [
    PASSWORD_IMPORT_GUIDE.title,
    PASSWORD_IMPORT_GUIDE.intro,
    ...PASSWORD_IMPORT_GUIDE.steps,
    ...PASSWORD_IMPORT_GUIDE.notes,
    PASSWORD_IMPORT_GUIDE.action,
  ]
}

describe('password import guide constants (P1)', () => {
  test('targets Password Manager settings with no query parameters', () => {
    expect(PASSWORD_MANAGER_SETTINGS_URL).toBe(
      'chrome://password-manager/settings',
    )
    expect(PASSWORD_MANAGER_SETTINGS_URL).not.toContain('?')
  })

  test('makes no count, completion, or automatic-import claims in the guide text', () => {
    const entries = collectGuideCopy()
    expect(entries.length).toBeGreaterThan(0)

    for (const text of entries) {
      expect(text.trim().length).toBeGreaterThan(0)
      expect(text).not.toMatch(/\d/)
      expect(text).not.toMatch(/\bimported\b/i)
      expect(text).not.toMatch(/\bsaved\s+\d+/i)
      expect(text).not.toMatch(/\bdone\b/i)
    }

    const combined = entries.join('\n')
    expect(combined).not.toMatch(/\d/)
    expect(combined).not.toMatch(/\bimported\b/i)
    expect(combined).not.toMatch(/\bsaved\s+\d+/i)
    expect(combined).not.toMatch(/\bdone\b/i)
  })
})
