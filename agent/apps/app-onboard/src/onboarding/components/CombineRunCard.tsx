/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { AlertTriangle, ArrowRight, Check, RefreshCw } from 'lucide-react'
import { Button } from '@/components/ui/button'
import type { BrowserOSImportItem } from '../browseros-onboarding-api'
import {
  COMBINE_ITEM_LINE_TEXT,
  COMBINE_ITEMS,
  type CombineItem,
  type CombineItemLine,
  type CombineRejection,
  type CombineRun,
} from '../import-combine'
import { importItemLabel } from '../onboarding-v2.helpers'

interface CombineRunCardProps {
  run: CombineRun
  rejection: CombineRejection | null
  stopping: boolean
  onCancel: () => void
  onRetry: () => void
  onChooseAgain: () => void
  onContinue: () => void
}

const COMBINE_ITEM_LABELS: Record<CombineItem, string> = {
  bookmarks: 'Bookmarks',
  history: 'History',
}

function itemLabelFor(item: BrowserOSImportItem): string {
  if (item in COMBINE_ITEM_LABELS) {
    return COMBINE_ITEM_LABELS[item as CombineItem]
  }
  return importItemLabel(item)
}

function copiedCombineItems(run: CombineRun): CombineItem[] {
  const copied = new Set<string>()
  for (const row of run.rows) {
    for (const line of row.lines) {
      if (line.kind === 'copied') copied.add(line.item)
    }
  }
  return COMBINE_ITEMS.filter((item) => copied.has(item))
}

function doneHeadlineFor(run: CombineRun): string {
  switch (run.outcome) {
    case 'succeeded': {
      const copied = copiedCombineItems(run)
      if (copied.length === 0) return 'Nothing to copy.'
      const allContributed =
        run.rows.length > 1 &&
        run.rows.every((row) =>
          copied.every((item) =>
            row.lines.some(
              (line) => line.item === item && line.kind === 'copied',
            ),
          ),
        )
      if (allContributed) return `Combined ${run.rows.length} profiles.`
      const hasBookmarks = copied.includes('bookmarks')
      const hasHistory = copied.includes('history')
      if (hasBookmarks && hasHistory) return 'Bookmarks and history copied.'
      if (hasBookmarks) return 'Bookmarks copied.'
      if (hasHistory) return 'History copied.'
      return 'Nothing to copy.'
    }
    case 'partial':
      return "Some things didn't copy."
    case 'cancelled':
      return 'Stopped.'
    default:
      return run.keptAnything
        ? "Some things didn't copy."
        : 'Nothing was copied.'
  }
}

function lineStatusClassFor(kind: CombineItemLine['kind']): string {
  switch (kind) {
    case 'copied':
      return 'text-green'
    case 'copying':
      return 'text-accent'
    case 'unreadable':
    case 'kept-part':
      return 'text-amber'
    default:
      return 'text-ink-3'
  }
}

/** Renders the live progress and settled summary views for a Chrome profile combine run. */
export function CombineRunCard({
  run,
  rejection,
  stopping,
  onCancel,
  onRetry,
  onChooseAgain,
  onContinue,
}: CombineRunCardProps) {
  const isRunning = run.phase === 'running'
  const runningLine = run.current
    ? `Profile ${run.current.index + 1} of ${run.rows.length}: ${run.current.label}`
    : 'Starting…'

  return (
    <>
      <div
        role={isRunning ? 'status' : undefined}
        aria-live={isRunning ? 'polite' : undefined}
        className="mb-[18px] rounded-xl border border-border-2 bg-card p-5"
      >
        {isRunning ? (
          <>
            <div className="mb-2 flex items-center gap-2.5">
              <RefreshCw className="size-[18px] animate-spin text-accent" />
              <span className="font-bold text-[14px] text-ink">
                Combining profiles…
              </span>
            </div>
            {rejection && (
              <div className="mb-3 rounded-lg border border-amber/30 bg-amber-tint px-3.5 py-2.5 text-[12.5px] text-ink-2">
                {rejection.text}
              </div>
            )}
            <div className="mb-3.5 font-medium text-[12.5px] text-ink-2">
              {runningLine}
            </div>
          </>
        ) : (
          <>
            <div className="mb-2.5 flex items-center gap-2.5">
              {run.outcome === 'succeeded' ? (
                <span className="flex size-7 items-center justify-center rounded-lg bg-green-tint text-green">
                  <Check className="size-4" />
                </span>
              ) : (
                <span className="flex size-7 items-center justify-center rounded-lg bg-amber-tint text-amber">
                  <AlertTriangle className="size-4" />
                </span>
              )}
              <span className="font-bold text-[14px] text-ink">
                {doneHeadlineFor(run)}
              </span>
            </div>
            {rejection && (
              <div className="mb-3 rounded-lg border border-amber/30 bg-amber-tint px-3.5 py-2.5 text-[12.5px] text-ink-2">
                {rejection.text}
              </div>
            )}
            {run.keptAnything && run.outcome !== 'succeeded' && (
              <p className="mb-3 text-[12.5px] text-ink-2">
                What was copied stays.
              </p>
            )}
          </>
        )}

        <ul className="mb-4 divide-y divide-border-2 rounded-lg border border-border-2 bg-bg-canvas/50">
          {run.rows.map((row) => (
            <li key={row.sourceId} className="px-3.5 py-2.5">
              <div className="mb-1 font-semibold text-[13px] text-ink">
                {row.label}
              </div>
              <ul className="space-y-1">
                {row.lines.map((line) => (
                  <li
                    key={line.item}
                    className="flex items-center justify-between gap-3 text-[12.5px]"
                  >
                    <span className="text-ink-2">
                      {itemLabelFor(line.item)}
                    </span>
                    <span className={lineStatusClassFor(line.kind)}>
                      {COMBINE_ITEM_LINE_TEXT[line.kind]}
                    </span>
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ul>

        {isRunning ? (
          <p className="text-[12px] text-ink-3">
            Saved passwords and signed-in sites are not copied.
          </p>
        ) : (
          <div className="space-y-1.5 border-border-2 border-t pt-3.5 text-[12.5px] text-ink-2 leading-relaxed">
            <p>Nothing in this profile was removed or replaced.</p>
            <p>
              Saved passwords and signed-in sites were not copied. To bring
              saved passwords in after setup, use Password Manager. The Import
              your data card on your new tab page shows how.
            </p>
          </div>
        )}
      </div>

      {isRunning ? (
        <div className="flex flex-wrap items-center gap-2.5">
          <Button
            type="button"
            size="lg"
            variant="outline"
            onClick={onCancel}
            disabled={stopping}
          >
            {stopping ? 'Stopping…' : 'Cancel'}
          </Button>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-2.5">
          {run.canRetry && (
            <Button type="button" size="lg" variant="outline" onClick={onRetry}>
              Try again
            </Button>
          )}
          {run.canChooseAgain && (
            <Button
              type="button"
              size="lg"
              variant="ghost"
              onClick={onChooseAgain}
            >
              Choose profiles again
            </Button>
          )}
          <Button type="button" size="lg" onClick={onContinue}>
            <ArrowRight className="size-4" />
            Continue
          </Button>
        </div>
      )}
    </>
  )
}
