/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * `claw-onboard`-specific display helpers for import item chips and completion
 * copy. Source filtering, platform rules, selection state, and Keychain logic
 * live in `./import-session/`; this module formats only what the chat shows.
 */

import { isLoginItem, OPTIONAL_IMPORT_ITEMS } from './import-session/model'
import type { BrowserOSImportItem } from './import-session/wire'

/** Display order: logins first, then everyday data, then opt-ins. */
const CHIP_ORDER: readonly BrowserOSImportItem[] = [
  'cookies',
  'passwords',
  'bookmarks',
  'history',
  'autofill',
  'extensions',
  'searchEngines',
]

const IMPORT_ITEM_LABELS: Record<BrowserOSImportItem, string> = {
  cookies: 'Signed-in sites',
  passwords: 'Passwords',
  bookmarks: 'Bookmarks',
  history: 'History',
  autofill: 'Autofill',
  extensions: 'Extensions',
  searchEngines: 'Search engines',
}

/** Chromium and these resources ship separately, so a newer native item still
 * needs a readable label rather than its camelCase id. */
function humanizeImportItem(item: string): string {
  const label = item
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[-_]+/g, ' ')
    .trim()
  if (!label) return 'Other data'
  return label.charAt(0).toUpperCase() + label.slice(1).toLowerCase()
}

export function importItemLabel(item: string): string {
  return (
    IMPORT_ITEM_LABELS[item as BrowserOSImportItem] ?? humanizeImportItem(item)
  )
}

export interface ImportChip {
  readonly item: BrowserOSImportItem
  readonly label: string
  /** Optional chips sit in their own row so toggling never moves a chip. */
  readonly optional: boolean
}

export function importChipsForItems(
  items: readonly BrowserOSImportItem[],
): ImportChip[] {
  const rank = (item: BrowserOSImportItem) => {
    const index = CHIP_ORDER.indexOf(item)
    return index === -1 ? CHIP_ORDER.length : index
  }
  return [...new Set(items)]
    .sort((a, b) => rank(a) - rank(b))
    .map((item) => ({
      item,
      label: importItemLabel(item),
      optional: OPTIONAL_IMPORT_ITEMS.includes(item),
    }))
}

export function includesLogins(items: readonly BrowserOSImportItem[]): boolean {
  return items.some(isLoginItem)
}

/** The line neo ends a single-profile import on. Names only items native reported succeeded. */
export function importDoneLine(
  completedItems: readonly BrowserOSImportItem[],
  options?: { readonly isAllEmpty?: boolean },
): string {
  if (completedItems.length === 0) {
    return options?.isAllEmpty
      ? 'Done. Nothing saved was found to bring over.'
      : 'Done.'
  }
  if (includesLogins(completedItems)) return 'Done. Your logins are here.'
  const done = new Set(completedItems)
  // Round 4's line for every import without logins, whenever it is true.
  if (done.has('bookmarks') && done.has('history')) {
    return 'Done. Your bookmarks and history are here.'
  }
  const labels = [...done].map((item) => importItemLabel(item).toLowerCase())
  if (labels.length === 1) {
    // "history" and "autofill" are mass nouns; the other labels are plural.
    const verb = labels[0].endsWith('s') ? 'are' : 'is'
    return `Done. Your ${labels[0]} ${verb} here.`
  }
  const list = `${labels.slice(0, -1).join(', ')} and ${labels.at(-1)}`
  return `Done. Your ${list} are here.`
}
