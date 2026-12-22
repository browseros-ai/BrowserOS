/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { cn } from '@/lib/utils'

interface CombineModeSwitchProps {
  active: boolean
  onSelectSingle: () => void
  onSelectCombine: () => void
}

/** Two-option mode switch between one-profile import and combining Chrome profiles. */
export function CombineModeSwitch({
  active,
  onSelectSingle,
  onSelectCombine,
}: CombineModeSwitchProps) {
  return (
    <fieldset
      aria-label="Import mode"
      className="mb-4 inline-flex rounded-xl border border-border-2 bg-bg-sunken p-1"
    >
      <button
        type="button"
        aria-pressed={!active}
        onClick={() => {
          if (active) onSelectSingle()
        }}
        className={cn(
          'cursor-pointer rounded-lg px-3.5 py-1.5 font-semibold text-[12.5px] transition-colors',
          !active
            ? 'bg-card text-ink shadow-card'
            : 'text-ink-3 hover:text-ink-2',
        )}
      >
        One profile
      </button>
      <button
        type="button"
        aria-pressed={active}
        onClick={() => {
          if (!active) onSelectCombine()
        }}
        className={cn(
          'cursor-pointer rounded-lg px-3.5 py-1.5 font-semibold text-[12.5px] transition-colors',
          active
            ? 'bg-card text-ink shadow-card'
            : 'text-ink-3 hover:text-ink-2',
        )}
      >
        Combine profiles
      </button>
    </fieldset>
  )
}
