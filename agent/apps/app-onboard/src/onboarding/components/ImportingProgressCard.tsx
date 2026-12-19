/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { RefreshCw } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import type { ImportRunView, RunEntryView } from '../import-session/model'
import type {
  BrowserOSImportItemResult,
  BrowserOSImportSourceResultStatus,
} from '../import-session/wire'
import { importItemLabel } from '../onboarding-v2.helpers'

export interface ImportingProgressCardProps {
  run: ImportRunView
  canCancelCapability: boolean
  onCancel: () => void
}

function sourceStatusLabel(status: BrowserOSImportSourceResultStatus): string {
  switch (status) {
    case 'queued':
      return 'Queued'
    case 'importing':
      return 'Importing…'
    case 'succeeded':
      return 'Copied'
    case 'partial':
      return 'Partially copied'
    case 'failed':
      return 'Failed'
    case 'cancelled':
      return 'Cancelled'
  }
}

function sourceStatusBadgeClass(
  status: BrowserOSImportSourceResultStatus,
): string {
  switch (status) {
    case 'succeeded':
      return 'bg-green-tint text-green'
    case 'importing':
      return 'bg-accent-tint text-accent'
    case 'partial':
    case 'failed':
      return 'bg-amber-tint text-amber'
    case 'queued':
    case 'cancelled':
      return 'bg-bg-sunken text-ink-3'
  }
}

function itemPillClass(status: BrowserOSImportItemResult['status']): string {
  switch (status) {
    case 'succeeded':
      return 'border-green/30 bg-green-tint text-green'
    case 'importing':
      return 'border-accent/30 bg-accent-tint text-accent'
    case 'failed':
      return 'border-red/30 bg-red-tint text-red'
    case 'skipped':
      return 'border-amber/30 bg-amber-tint text-amber'
    case 'empty':
    case 'cancelled':
    case 'pending':
      return 'border-border-2 bg-bg-sunken text-ink-3'
  }
}

function allEntryItems(entry: RunEntryView): BrowserOSImportItemResult[] {
  return [
    ...entry.succeededItems,
    ...entry.emptyItems,
    ...entry.failedItems,
    ...entry.skippedItems,
    ...entry.cancelledItems,
    ...entry.pendingItems,
  ]
}

function ProgressEntryRow({ entry }: { entry: RunEntryView }) {
  const items = entry.hasItemOutcomes ? allEntryItems(entry) : []

  return (
    <div className="rounded-lg border border-border-2 bg-bg-sunken/40 px-3 py-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[12.5px]">
          <span className="font-bold text-ink">{entry.label}</span>
          {entry.accountName && (
            <span className="truncate text-[11.5px] text-ink-3">
              ({entry.accountName})
            </span>
          )}
          {entry.destination && (
            <>
              <span className="text-ink-3">→</span>
              <span className="text-ink-2">
                {entry.destination.profileName}
              </span>
            </>
          )}
        </div>
        <span
          className={cn(
            'shrink-0 rounded-full px-2 py-0.5 font-medium text-[11px]',
            sourceStatusBadgeClass(entry.status),
          )}
        >
          {sourceStatusLabel(entry.status)}
        </span>
      </div>
      {items.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1.5">
          {items.map((item) => (
            <span
              key={item.item}
              className={cn(
                'inline-flex items-center rounded-md border px-2 py-0.5 text-[11px]',
                itemPillClass(item.status),
              )}
            >
              {importItemLabel(item.item)}
            </span>
          ))}
        </div>
      )}
    </div>
  )
}

/** Displays Chromium import progress for single-profile and multi-profile runs. */
export function ImportingProgressCard({
  run,
  canCancelCapability,
  onCancel,
}: ImportingProgressCardProps) {
  const { progress } = run
  const currentItemLabel = progress.currentItem
    ? importItemLabel(progress.currentItem)
    : undefined
  const percent =
    progress.totalItems === 0
      ? 0
      : Math.min(100, (progress.finishedItems / progress.totalItems) * 100)
  const showProfileCounter = progress.totalSources > 1
  const activeProfileIndex = Math.min(
    progress.completedSources + 1,
    Math.max(1, progress.totalSources),
  )
  const showEntryList =
    run.entries.length > 0 &&
    (run.wireMode === 'batch' ||
      progress.totalSources > 1 ||
      run.entries.some((entry) => entry.destination !== undefined))

  return (
    <div
      role="status"
      aria-live="polite"
      className="rounded-xl border border-border-2 bg-card p-5"
    >
      <div className="mb-3.5 flex items-center justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <RefreshCw className="size-[18px] animate-spin text-accent" />
          <span className="font-bold text-[14px]">
            Importing {currentItemLabel ?? 'data'}...
          </span>
        </div>
        {showProfileCounter && (
          <span className="font-mono text-[12px] text-ink-3">
            Profile {activeProfileIndex} of {progress.totalSources}
          </span>
        )}
      </div>

      {progress.currentSourceName && (
        <div className="mb-3 font-bold text-[12px] text-ink-2">
          {progress.currentSourceName}
        </div>
      )}

      <div className="mb-2.5 h-2 overflow-hidden rounded-full bg-bg-sunken">
        <div
          className="h-full bg-accent transition-[width] duration-100"
          style={{ width: `${percent}%` }}
        />
      </div>

      <div className="font-mono text-[12.5px] text-ink-2">
        {progress.finishedItems} / {progress.totalItems} items
      </div>

      {showEntryList && (
        <div className="mt-4 flex flex-col gap-2 border-border-2 border-t pt-4">
          {run.entries.map((entry) => (
            <ProgressEntryRow key={entry.sourceId} entry={entry} />
          ))}
        </div>
      )}

      {canCancelCapability && (
        <div className="mt-4 flex justify-end border-border-2 border-t pt-3.5">
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={onCancel}
            disabled={!run.canCancel || run.cancelling}
          >
            {run.cancelling ? 'Cancelling…' : 'Cancel'}
          </Button>
        </div>
      )}
    </div>
  )
}
