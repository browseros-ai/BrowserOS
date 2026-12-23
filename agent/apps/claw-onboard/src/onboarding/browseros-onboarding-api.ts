/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

export const BROWSEROS_ONBOARDING_API_VERSION = 1 as const

export type BrowserOSImportItem =
  | 'history'
  | 'bookmarks'
  | 'cookies'
  | 'passwords'
  | 'searchEngines'
  | 'autofill'
  | 'extensions'

export type BrowserOSImportStatus =
  | 'idle'
  | 'detecting'
  | 'ready'
  | 'importing'
  | 'succeeded'
  | 'failed'
  | 'completed'
  | 'partial'
  | 'cancelled'

export type BrowserOSOnboardingCapability =
  | 'multiProfileImport'
  | 'cancelImport'
  | 'retryImport'
  | 'itemOutcomes'
  | 'combineImport'

/** Native owns extension preparation independently of the browser-data importer. */
export type BrowserOSSetupState = 'idle' | 'preparing' | 'failed' | 'ready'

export const BrowserOSOnboardingMessage = {
  PAGE_READY: 'browserosOnboardingPageReady',
  REFRESH_SOURCES: 'browserosOnboardingRefreshSources',
  START_IMPORT: 'browserosOnboardingStartImport',
  COMPLETE: 'browserosOnboardingComplete',
  RETRY_SETUP: 'browserosOnboardingRetrySetup',
  START_BATCH_IMPORT: 'browserosOnboardingStartBatchImport',
  CANCEL_IMPORT: 'browserosOnboardingCancelImport',
  RETRY_IMPORT: 'browserosOnboardingRetryImport',
} as const

export type BrowserOSOnboardingMessage =
  (typeof BrowserOSOnboardingMessage)[keyof typeof BrowserOSOnboardingMessage]

export interface BrowserOSImportSource {
  id: string
  displayName: string
  browserName: string
  profileName: string
  /** Chrome's own profile name. */
  profileLabel?: string
  accountName: string
  isManaged: boolean
  supportedItems: BrowserOSImportItem[]
  recommendedItems: BrowserOSImportItem[]
}

export interface BrowserOSImportProgress {
  currentItem?: BrowserOSImportItem
  currentSourceId?: string
  currentSourceName?: string
  completedItems: BrowserOSImportItem[]
  totalItems: number
  completedSources?: number
  totalSources?: number
}

export interface BrowserOSOnboardingError {
  code: string
  message: string
}

export type BrowserOSImportSourceResultStatus =
  | 'importing'
  | 'succeeded'
  | 'failed'
  | 'queued'
  | 'partial'
  | 'cancelled'

export type BrowserOSImportItemStatus =
  | 'pending'
  | 'importing'
  | 'succeeded'
  | 'empty'
  | 'failed'
  | 'cancelled'
  | 'skipped'

export interface BrowserOSImportItemResult {
  item: BrowserOSImportItem
  status: BrowserOSImportItemStatus
  reason?: string
  importedCount?: number
  skippedCount?: number
}

export interface BrowserOSImportDestinationResult {
  kind: 'current' | 'new'
  profileName: string
  retained: boolean
}

export interface BrowserOSImportSourceResult {
  sourceId: string
  displayName: string
  status: BrowserOSImportSourceResultStatus
  destination?: BrowserOSImportDestinationResult
  items?: BrowserOSImportItemResult[]
  error?: BrowserOSOnboardingError
}

export interface BrowserOSOnboardingState {
  apiVersion: typeof BROWSEROS_ONBOARDING_API_VERSION
  status: BrowserOSImportStatus
  /** Optional under API v1 because Chromium and these resources ship separately. */
  setupState?: BrowserOSSetupState
  sources: BrowserOSImportSource[]
  progress?: BrowserOSImportProgress
  error?: BrowserOSOnboardingError
  /** Single-source imports report one per-source result; batches report per-entry outcomes. */
  results?: BrowserOSImportSourceResult[]
  capabilities?: BrowserOSOnboardingCapability[]
  platform?: 'mac' | 'windows' | 'linux'
  currentProfile?: { name: string }
  canStartBatch?: boolean
  batchLimits?: { maxEntries: number; items: BrowserOSImportItem[] }
}

/** Starts one source import from the visible Import action; Chromium rejects hidden/non-interactive requests for macOS keychain safety. */
export interface BrowserOSStartImportRequest {
  sourceId: string
  items?: BrowserOSImportItem[]
}

export interface BrowserOSBatchImportEntry {
  sourceId: string
  items: BrowserOSImportItem[]
  destination: { kind: 'current' } | { kind: 'new'; profileName?: string }
  managedConfirmed?: boolean
}

export interface BrowserOSStartBatchImportRequest {
  entries: BrowserOSBatchImportEntry[]
}

export interface BrowserOSOnboardingClient {
  receiveState(state: BrowserOSOnboardingState): void
}

export interface BrowserOSOnboardingChrome {
  send(message: BrowserOSOnboardingMessage, args?: unknown[]): void
}

declare global {
  interface Window {
    browserosOnboarding?: BrowserOSOnboardingClient
  }

  const chrome: BrowserOSOnboardingChrome
}
