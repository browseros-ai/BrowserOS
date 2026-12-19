/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { Check, CheckCircle2, Circle, User } from 'lucide-react'
import { cn } from '@/lib/utils'
import type { PickerSourceRow } from '../import-session/model'

export interface ImportSourceTileProps {
  row: PickerSourceRow
  mode: 'single' | 'batch'
  onToggle: () => void
}

function disabledReasonLabel(
  reason: PickerSourceRow['disabledReason'],
): string | null {
  if (reason === 'no_supported_items') return 'Nothing to copy'
  if (reason === 'max_entries') return 'Max profiles reached'
  return null
}

/** Renders one Chromium import source option as a radio (v1) or checkbox (batch). */
export function ImportSourceTile({
  row,
  mode,
  onToggle,
}: ImportSourceTileProps) {
  const disabledText = disabledReasonLabel(row.disabledReason)
  const subtitle = row.accountName
    ? `${row.browserName} · ${row.accountName}`
    : row.browserName

  return (
    <label
      className={cn(
        'flex w-full items-center gap-3 rounded-xl border px-4 py-2.5 text-left transition-colors has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-accent has-[:focus-visible]:ring-offset-2',
        !row.canToggle
          ? 'cursor-not-allowed border-border-2 bg-bg-sunken/50 opacity-60'
          : row.selected
            ? 'cursor-pointer border-accent bg-accent-tint'
            : 'cursor-pointer border-border-2 bg-card hover:border-border-strong',
      )}
    >
      <input
        type={mode === 'batch' ? 'checkbox' : 'radio'}
        name={mode === 'single' ? 'browseros-import-source' : undefined}
        checked={row.selected}
        disabled={!row.canToggle}
        onChange={onToggle}
        className="sr-only"
      />
      {mode === 'single' ? (
        row.selected ? (
          <CheckCircle2 className="size-4 shrink-0 text-accent" />
        ) : (
          <Circle className="size-4 shrink-0 text-ink-4" />
        )
      ) : (
        <span
          aria-hidden="true"
          className={cn(
            'flex size-4 shrink-0 items-center justify-center rounded-[4px] border transition-colors',
            row.selected
              ? 'border-accent bg-accent text-accent-foreground'
              : 'border-border-strong bg-card',
          )}
        >
          {row.selected && <Check className="size-3" />}
        </span>
      )}
      <span className="flex size-[30px] shrink-0 items-center justify-center rounded-lg border border-border-2 bg-card text-ink-2">
        <User className="size-[15px]" />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <span className="truncate font-bold text-[13.5px] text-ink">
            {row.label}
          </span>
          {mode === 'batch' && row.isManaged && (
            <span className="inline-flex shrink-0 items-center rounded-full border border-border-2 bg-bg-sunken px-2 py-0.5 font-medium text-[10.5px] text-ink-2">
              Managed
            </span>
          )}
        </div>
        <div className="truncate text-[11.5px] text-ink-3">{subtitle}</div>
      </div>
      {disabledText && (
        <span className="shrink-0 text-[11.5px] text-ink-3">
          {disabledText}
        </span>
      )}
    </label>
  )
}
