/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Per-source destination and item review list shown when submitting a
 * multi-profile or new-profile batch import (`START_BATCH_IMPORT`).
 */

import { Info } from 'lucide-react'
import { useId } from 'react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import type { OnboardingIntent, PickerSourceRow } from '../import-session/model'
import { importItemLabel } from '../onboarding-v2.helpers'

export interface BatchReviewSectionProps {
  rows: readonly PickerSourceRow[]
  currentProfileName?: string
  sensitiveItemsExcludedForBatch: boolean
  onIntent: (intent: OnboardingIntent) => void
}

function BatchReviewRow({
  row,
  currentProfileLabel,
  idPrefix,
  onIntent,
}: {
  row: PickerSourceRow
  currentProfileLabel: string
  idPrefix: string
  onIntent: (intent: OnboardingIntent) => void
}) {
  const checkedSet = new Set(row.selectedItems)
  const isCurrent = row.destination?.kind === 'current'
  const newProfileName =
    row.destination?.kind === 'new' ? (row.destination.profileName ?? '') : ''

  return (
    <div className="rounded-xl border border-border-2 bg-card p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <span className="font-bold text-[13px] text-ink">{row.label}</span>
          {row.accountName && (
            <span className="truncate text-[11.5px] text-ink-3">
              {row.accountName}
            </span>
          )}
          <span className="text-[12px] text-ink-3">→</span>
          {isCurrent ? (
            <span className="font-medium text-[12.5px] text-ink-2">
              this profile ({currentProfileLabel})
            </span>
          ) : (
            <span className="inline-flex items-center gap-1.5 text-[12.5px] text-ink-2">
              <span>new profile</span>
              <input
                type="text"
                aria-label={
                  row.accountName
                    ? `New profile name for ${row.label} (${row.accountName})`
                    : `New profile name for ${row.label}`
                }
                value={newProfileName}
                placeholder={row.label}
                onChange={(event) =>
                  onIntent({
                    type: 'setDestination',
                    sourceId: row.sourceId,
                    destination: {
                      kind: 'new',
                      profileName: event.target.value,
                    },
                  })
                }
                className="h-7 w-36 rounded-md border border-border-2 bg-background px-2 text-[12px] text-ink outline-none transition-colors placeholder:text-ink-4 focus-visible:border-accent focus-visible:ring-2 focus-visible:ring-accent/20"
              />
            </span>
          )}
        </div>
        {isCurrent && row.canSetNew && (
          <Button
            type="button"
            size="xs"
            variant="ghost"
            className="text-ink-2"
            onClick={() =>
              onIntent({
                type: 'setDestination',
                sourceId: row.sourceId,
                destination: { kind: 'new' },
              })
            }
          >
            Use new profile
          </Button>
        )}
        {!isCurrent && row.canSetCurrent && (
          <Button
            type="button"
            size="xs"
            variant="ghost"
            className="text-ink-2"
            onClick={() =>
              onIntent({
                type: 'setDestination',
                sourceId: row.sourceId,
                destination: { kind: 'current' },
              })
            }
          >
            Use this profile
          </Button>
        )}
      </div>

      <div className="mt-2.5 flex flex-wrap items-center gap-x-4 gap-y-2 border-border-2 border-t pt-2.5">
        <span className="font-mono text-[11.5px] text-ink-3">
          {row.selectedItems.length}{' '}
          {row.selectedItems.length === 1 ? 'item' : 'items'}
        </span>
        {row.offeredItems.map((item) => {
          const controlId = `${idPrefix}-${row.sourceId}-${item}`
          return (
            <label
              key={item}
              htmlFor={controlId}
              className="flex cursor-pointer items-center gap-2"
            >
              <Checkbox
                id={controlId}
                checked={checkedSet.has(item)}
                onCheckedChange={() =>
                  onIntent({ type: 'toggleItem', sourceId: row.sourceId, item })
                }
              />
              <span className="text-[12px] text-ink">
                {importItemLabel(item)}
              </span>
            </label>
          )
        })}
        {row.selectedItems.length === 0 && (
          <span className="text-[11.5px] text-amber">
            Select at least one item
          </span>
        )}
      </div>
    </div>
  )
}

export function BatchReviewSection({
  rows,
  currentProfileName,
  sensitiveItemsExcludedForBatch,
  onIntent,
}: BatchReviewSectionProps) {
  const idPrefix = useId()
  const currentProfileLabel = currentProfileName || 'Person 1'

  return (
    <div className="mb-5 border-border-2 border-t pt-5">
      <div className="mb-3 flex items-center justify-between gap-3">
        <div className="font-bold text-[12.5px] text-ink-2">
          Destinations &amp; items
        </div>
        <div className="font-mono text-[11.5px] text-ink-3">
          {rows.length} {rows.length === 1 ? 'profile' : 'profiles'}
        </div>
      </div>

      <div className="flex flex-col gap-2.5">
        {rows.map((row) => (
          <BatchReviewRow
            key={row.sourceId}
            row={row}
            currentProfileLabel={currentProfileLabel}
            idPrefix={idPrefix}
            onIntent={onIntent}
          />
        ))}
      </div>

      {sensitiveItemsExcludedForBatch && (
        <div className="mt-3 flex items-start gap-2.5 rounded-xl border border-border-2 bg-bg-sunken/70 px-3.5 py-2.5 text-[12px] text-ink-2 leading-relaxed">
          <Info
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-ink-3"
          />
          <span>
            Multi-profile import copies bookmarks and history only. Passwords
            and signed-in sessions are excluded so you can sign in directly, or
            pick a single profile to copy logins.
          </span>
        </div>
      )}
    </div>
  )
}
