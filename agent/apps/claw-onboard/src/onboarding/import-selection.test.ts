import { describe, expect, it } from 'bun:test'
import {
  importChipsForItems,
  importDoneLine,
  importItemLabel,
  includesLogins,
} from './import-selection'
import type { BrowserOSImportItem } from './import-session/wire'

const ALL_ITEMS: readonly BrowserOSImportItem[] = [
  'history',
  'bookmarks',
  'cookies',
  'passwords',
  'searchEngines',
  'autofill',
  'extensions',
]

describe('importChipsForItems', () => {
  it('orders logins first, dedupes items, and marks opt-ins', () => {
    expect(
      importChipsForItems([...ALL_ITEMS, 'history']).map((chip) => [
        chip.label,
        chip.optional,
      ]),
    ).toEqual([
      ['Signed-in sites', false],
      ['Passwords', false],
      ['Bookmarks', false],
      ['History', false],
      ['Autofill', false],
      ['Extensions', true],
      ['Search engines', true],
    ])
  })

  it('shows only the items passed in', () => {
    expect(
      importChipsForItems(['history', 'bookmarks']).map((chip) => chip.item),
    ).toEqual(['bookmarks', 'history'])
  })

  it('keeps an unknown native item readable instead of dropping it', () => {
    const newer = [
      'history',
      'savedWindows',
    ] as unknown as readonly BrowserOSImportItem[]
    expect(importChipsForItems(newer).map((chip) => chip.label)).toEqual([
      'History',
      'Saved windows',
    ])
    expect(importItemLabel('')).toBe('Other data')
  })
})

describe('includesLogins', () => {
  it('matches cookies or passwords only', () => {
    expect(includesLogins(['cookies'])).toBe(true)
    expect(includesLogins(['passwords'])).toBe(true)
    expect(includesLogins(['history', 'bookmarks', 'autofill'])).toBe(false)
    expect(includesLogins([])).toBe(false)
  })
})

describe('importDoneLine', () => {
  it('writes the done line from completed items only', () => {
    expect(importDoneLine(['history', 'cookies'])).toBe(
      'Done. Your logins are here.',
    )
    expect(importDoneLine(['passwords'])).toBe('Done. Your logins are here.')
    expect(importDoneLine(['bookmarks', 'history'])).toBe(
      'Done. Your bookmarks and history are here.',
    )
    // Round 4's line whenever bookmarks and history both came over.
    expect(importDoneLine(['bookmarks', 'history', 'autofill'])).toBe(
      'Done. Your bookmarks and history are here.',
    )
    expect(importDoneLine(['bookmarks', 'autofill'])).toBe(
      'Done. Your bookmarks and autofill are here.',
    )
    expect(importDoneLine(['autofill'])).toBe('Done. Your autofill is here.')
    expect(importDoneLine(['bookmarks'])).toBe('Done. Your bookmarks are here.')
    expect(importDoneLine([])).toBe('Done.')
    expect(importDoneLine([], { isAllEmpty: false })).toBe('Done.')
    expect(importDoneLine([], { isAllEmpty: true })).toBe(
      'Done. Nothing saved was found to bring over.',
    )
  })
})
