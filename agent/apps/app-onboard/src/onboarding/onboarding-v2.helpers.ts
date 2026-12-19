/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * App-specific display labels and grouping helpers for BrowserOS import items.
 * Selection, platform policy, and wire-state invariants live in `import-session/`.
 */

import { OPTIONAL_IMPORT_ITEMS } from './import-session/model'
import type { BrowserOSImportItem } from './import-session/wire'

const IMPORT_ITEM_LABELS: Record<string, string> = {
  history: 'History',
  bookmarks: 'Bookmarks',
  cookies: 'Signed-in sessions (cookies)',
  passwords: 'Saved passwords',
  searchEngines: 'Search engines',
  autofill: 'Autofill',
  extensions: 'Extensions',
}

function humanizeImportItem(item: string): string {
  const label = item
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[-_]+/g, ' ')
    .trim()
  if (!label) return 'Unknown data'
  return label.charAt(0).toUpperCase() + label.slice(1)
}

export function importItemLabel(item: string): string {
  return IMPORT_ITEM_LABELS[item] ?? humanizeImportItem(item)
}

export function importItemListLabel(items: readonly string[]): string {
  if (items.length === 0) return 'No supported data'
  return items.map(importItemLabel).join(', ')
}

function isOptionalImportItem(item: BrowserOSImportItem): boolean {
  return OPTIONAL_IMPORT_ITEMS.includes(item)
}

export function splitImportSelection(items: readonly BrowserOSImportItem[]): {
  defaultItems: BrowserOSImportItem[]
  optionalItems: BrowserOSImportItem[]
} {
  return {
    defaultItems: items.filter((item) => !isOptionalImportItem(item)),
    optionalItems: items.filter(isOptionalImportItem),
  }
}
