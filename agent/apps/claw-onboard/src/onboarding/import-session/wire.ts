/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Pure Chromium WebUI onboarding wire contract (API v1 + additive multi-profile
 * capabilities). Contains zero browser globals so both onboarding apps and all
 * unit tests can share one protocol definition across the transport seam.
 */

export const BROWSEROS_ONBOARDING_API_VERSION = 1 as const

export type BrowserOSOnboardingCapability =
  | 'multiProfileImport'
  | 'cancelImport'
  | 'retryImport'
  | 'itemOutcomes'

export type BrowserOSWirePlatform = 'mac' | 'windows' | 'linux'
export type HostPlatform = BrowserOSWirePlatform | 'other'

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
  /** Opaque source identifier that stays stable across refresh and reorder. */
  readonly id: string
  readonly displayName: string
  readonly browserName: string
  /** Empty string for Chrome's first profile in v1 compatibility snapshots. */
  readonly profileName: string
  /** Chrome's own name for the profile, populated for every Chrome profile on new native. */
  readonly profileLabel?: string
  readonly accountName: string
  readonly isManaged: boolean
  readonly supportedItems: readonly BrowserOSImportItem[]
  readonly recommendedItems: readonly BrowserOSImportItem[]
}

export type BrowserOSImportDestination =
  | { readonly kind: 'current' }
  | { readonly kind: 'new'; readonly profileName?: string }

export interface BrowserOSImportResultDestination {
  readonly kind: 'current' | 'new'
  /** Never empty in batch snapshots: final profile name from start for `new`, current name for `current`. */
  readonly profileName: string
  /** True once at least one record from this entry was handed over; a `new` profile persists after onboarding iff true. */
  readonly retained?: boolean
}

export type BrowserOSImportItemStatus =
  | 'pending'
  | 'importing'
  | 'succeeded'
  | 'empty'
  | 'failed'
  | 'skipped'
  | 'cancelled'

export type BrowserOSImportItemReason =
  | 'keychain_denied'
  | 'keychain_unavailable'
  | 'source_unreadable'
  | 'decrypt_failed'
  | 'unsupported'
  | 'destination_unavailable'
  | 'extensions_incomplete'
  | 'internal_error'

export interface BrowserOSImportItemResult {
  readonly item: BrowserOSImportItem
  readonly status: BrowserOSImportItemStatus
  readonly reason?: BrowserOSImportItemReason | (string & {})
  readonly importedCount?: number
  readonly skippedCount?: number
}

export type BrowserOSImportSourceResultStatus =
  | 'importing'
  | 'succeeded'
  | 'failed'
  | 'queued'
  | 'partial'
  | 'cancelled'

export interface BrowserOSOnboardingError {
  readonly code: string
  readonly message: string
}

export interface BrowserOSImportSourceResult {
  readonly sourceId: string
  readonly displayName: string
  readonly status: BrowserOSImportSourceResultStatus
  readonly destination?: BrowserOSImportResultDestination
  readonly items?: readonly BrowserOSImportItemResult[]
  readonly error?: BrowserOSOnboardingError
}

export interface BrowserOSImportProgress {
  readonly currentItem?: BrowserOSImportItem
  readonly currentSourceId?: string
  readonly currentSourceName?: string
  /** In batches, lists strictly `succeeded` items (>=1 record handed over). Under `START_IMPORT`, lists ended items. */
  readonly completedItems: readonly BrowserOSImportItem[]
  readonly totalItems: number
  readonly completedSources?: number
  readonly totalSources?: number
}

export interface BrowserOSBatchLimits {
  readonly maxEntries: number
  /** Allowed non-sensitive item allowlist for START_BATCH_IMPORT (e.g. ['history', 'bookmarks']). */
  readonly items?: readonly BrowserOSImportItem[]
}

export interface BrowserOSOnboardingState {
  readonly apiVersion: typeof BROWSEROS_ONBOARDING_API_VERSION
  readonly status: BrowserOSImportStatus
  /** Optional under API v1 because Chromium and these resources ship separately. */
  readonly setupState?: BrowserOSSetupState
  readonly capabilities?: readonly (
    | BrowserOSOnboardingCapability
    | (string & {})
  )[]
  readonly platform?: BrowserOSWirePlatform
  readonly currentProfile?: { readonly name: string }
  /** Present with 'multiProfileImport': true iff START_BATCH_IMPORT is currently allowed. */
  readonly canStartBatch?: boolean
  readonly batchLimits?: BrowserOSBatchLimits
  readonly sources: readonly BrowserOSImportSource[]
  readonly progress?: BrowserOSImportProgress
  /** Set by native on rejected requests (preserving current status) or terminal `status: 'failed'`. */
  readonly error?: BrowserOSOnboardingError
  readonly results?: readonly BrowserOSImportSourceResult[]
}

/** Single-source request used on v1 native and when 1 source targets `current` on v2 native. */
export interface BrowserOSStartImportRequest {
  readonly sourceId: string
  readonly items?: readonly BrowserOSImportItem[]
}

export interface BrowserOSBatchImportEntry {
  readonly sourceId: string
  /** Required and non-empty on the wire. */
  readonly items: readonly BrowserOSImportItem[]
  readonly destination: BrowserOSImportDestination
  readonly managedConfirmed?: true
}

export interface BrowserOSStartBatchImportRequest {
  readonly entries: readonly BrowserOSBatchImportEntry[]
}

export interface BrowserOSRetryImportRequest {
  /** Omit to retry all incomplete entries; pass a subset to drop unwanted entries. */
  readonly sourceIds?: readonly string[]
}

/** Closed command union crossing the OnboardingTransportPort seam. */
export type OnboardingWireCommand =
  | { readonly kind: 'PAGE_READY' }
  | { readonly kind: 'REFRESH_SOURCES' }
  | {
      readonly kind: 'START_IMPORT'
      readonly request: BrowserOSStartImportRequest
    }
  | {
      readonly kind: 'START_BATCH_IMPORT'
      readonly request: BrowserOSStartBatchImportRequest
    }
  | { readonly kind: 'CANCEL_IMPORT' }
  | {
      readonly kind: 'RETRY_IMPORT'
      readonly request: BrowserOSRetryImportRequest
    }
  | { readonly kind: 'COMPLETE' }
  | { readonly kind: 'RETRY_SETUP' }

export interface BrowserOSOnboardingClient {
  receiveState(state: BrowserOSOnboardingState): void
}

export interface BrowserOSOnboardingChrome {
  send(message: BrowserOSOnboardingMessage, args?: unknown[]): void
}
