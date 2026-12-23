/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Shared URL and copy for the manual Password Manager handoff used by both
 * BrowserOS (`apps/app`) and BrowserClaw (`apps/claw-app`). Keeping every
 * claim about the browser's CSV password import in one place ensures both
 * home apps stay accurate and never describe the step as automatic or report
 * counts or completion state the extension cannot observe.
 */

/**
 * Built-in Password Manager settings page. Deliberately omits `?import=true`:
 * that parameter opens the file picker immediately before the user has
 * exported a CSV from Chrome, and asserts the import row exists even when a
 * browser policy hides it.
 */
export const PASSWORD_MANAGER_SETTINGS_URL =
  'chrome://password-manager/settings'

export const PASSWORD_IMPORT_GUIDE = {
  title: 'Bring your saved passwords',
  intro:
    'Saved passwords come over through Password Manager, one Chrome profile at a time. You do this step yourself; nothing is copied automatically.',
  steps: [
    'In Chrome, open the profile, then Password Manager, Settings, Export passwords. Chrome asks for your computer password and saves a file.',
    'Here, open Password Manager, Settings, Import passwords, and choose that file.',
    'Repeat for each Chrome profile you want.',
  ],
  notes: [
    'Different accounts for the same site are kept apart. A password you already have here is not added twice.',
    'If a file has a different password for an account already saved here, Password Manager shows it and asks before replacing.',
    'The export file is not encrypted. Delete it when you finish.',
    'Importing passwords does not sign you in. You sign in on each site once.',
    "If you don't see Import passwords, your organization has turned off saving passwords in this browser.",
  ],
  action: 'Open Password Manager',
} as const
