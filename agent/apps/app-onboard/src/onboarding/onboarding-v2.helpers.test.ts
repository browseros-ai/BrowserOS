import { describe, expect, it } from 'bun:test'
import {
  importItemLabel,
  importItemListLabel,
  splitImportSelection,
} from './onboarding-v2.helpers'

describe('import item display helpers', () => {
  it('formats known import item labels for checklists and summaries', () => {
    expect(importItemLabel('history')).toBe('History')
    expect(importItemLabel('bookmarks')).toBe('Bookmarks')
    expect(importItemLabel('cookies')).toBe('Signed-in sessions (cookies)')
    expect(importItemLabel('passwords')).toBe('Saved passwords')
    expect(importItemLabel('searchEngines')).toBe('Search engines')
    expect(importItemLabel('autofill')).toBe('Autofill')
    expect(importItemLabel('extensions')).toBe('Extensions')
    expect(importItemListLabel(['history', 'bookmarks', 'cookies'])).toBe(
      'History, Bookmarks, Signed-in sessions (cookies)',
    )
  })

  it('handles empty lists and falls back to readable labels for unknown item ids', () => {
    expect(importItemListLabel([])).toBe('No supported data')
    expect(importItemLabel('savedWindows')).toBe('Saved Windows')
    expect(importItemLabel('custom_items-list')).toBe('Custom items list')
    expect(importItemLabel('')).toBe('Unknown data')
    expect(importItemListLabel(['history', 'savedWindows'])).toBe(
      'History, Saved Windows',
    )
  })

  it('splits default and optional items without changing their order', () => {
    expect(
      splitImportSelection([
        'history',
        'searchEngines',
        'cookies',
        'extensions',
        'passwords',
      ]),
    ).toEqual({
      defaultItems: ['history', 'cookies', 'passwords'],
      optionalItems: ['searchEngines', 'extensions'],
    })
  })
})
