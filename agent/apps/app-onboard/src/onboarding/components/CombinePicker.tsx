/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { ChevronDown, Download, RefreshCw, User } from 'lucide-react'
import { type RefObject, useId, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { cn } from '@/lib/utils'
import type { BrowserOSOnboardingState } from '../browseros-onboarding-api'
import type { CombineDraft } from '../combine-draft'
import {
  type CombinableSource,
  type CombineItem,
  type CombinePlan,
  type CombineSupport,
  readCombineRejection,
} from '../import-combine'

interface CombinePickerProps {
  state: BrowserOSOnboardingState
  draft: CombineDraft
  support: CombineSupport
  sources: readonly CombinableSource[]
  plan: CombinePlan
  onToggleSource: (sourceId: string) => void
  onToggleItem: (item: CombineItem) => void
  onRefresh: () => void
  onStart: () => void
  onContinue: () => void
  startButtonRef?: RefObject<HTMLButtonElement | null>
}

const COMBINE_ITEM_LABELS: Record<CombineItem, string> = {
  bookmarks: 'Bookmarks',
  history: 'History',
}

function formatProfileNames(sources: readonly CombinableSource[]): string {
  const labels = sources.map((entry) => entry.label)
  if (labels.length === 0) return ''
  if (labels.length === 1) return labels[0]
  if (labels.length === 2) return `${labels[0]} and ${labels[1]}`
  return `${labels.slice(0, -1).join(', ')}, and ${labels[labels.length - 1]}`
}

/** Collapses the Chrome profile list to four rows while never hiding any ticked row. */
function visibleCombinableSources(
  sources: readonly CombinableSource[],
  tickedIds: ReadonlySet<string>,
  expanded: boolean,
): readonly CombinableSource[] {
  if (expanded || sources.length <= 4) return sources
  const visibleIds = new Set<string>()
  for (const entry of sources) {
    if (tickedIds.has(entry.source.id)) visibleIds.add(entry.source.id)
  }
  for (const entry of sources) {
    if (visibleIds.size >= 4) break
    visibleIds.add(entry.source.id)
  }
  return sources.filter((entry) => visibleIds.has(entry.source.id))
}

function startButtonLabelFor(
  plan: CombinePlan,
  support: CombineSupport,
): string {
  if (plan.ok || plan.reason === 'managed-unconfirmed') {
    return `Combine ${plan.sources.length} profiles`
  }
  if (plan.reason === 'too-few') return 'Pick two or more profiles'
  if (plan.reason === 'too-many' && support.kind !== 'unsupported') {
    return `Pick up to ${support.limits.maxEntries} profiles`
  }
  if (plan.reason === 'nothing-selected') return 'Select what to copy'
  return plan.sources.length >= 2
    ? `Combine ${plan.sources.length} profiles`
    : 'Pick two or more profiles'
}

/** Renders the multi-profile Chrome combine picker without login items or counts. */
export function CombinePicker({
  state,
  draft,
  support,
  sources,
  plan,
  onToggleSource,
  onToggleItem,
  onRefresh,
  onStart,
  onContinue,
  startButtonRef,
}: CombinePickerProps) {
  const [showAllProfiles, setShowAllProfiles] = useState(false)
  const profileListId = useId()
  const checklistId = useId()

  const isDetecting = state.status === 'detecting'
  const tickedSet = new Set(draft.selection.sourceIds)
  const visibleSources = visibleCombinableSources(
    sources,
    tickedSet,
    showAllProfiles,
  )
  const hiddenCount = sources.length - visibleSources.length
  const effectiveItems: CombineItem[] =
    support.kind === 'unsupported'
      ? []
      : draft.selection.items === null
        ? [...support.limits.items]
        : support.limits.items.filter((item) =>
            draft.selection.items?.includes(item),
          )
  const showBookmarksOrder =
    plan.sources.length >= 2 && effectiveItems.includes('bookmarks')
  const rejection = readCombineRejection(state)
  const canStart =
    !isDetecting && (plan.ok || plan.reason === 'managed-unconfirmed')
  const startLabel = startButtonLabelFor(plan, support)

  return (
    <>
      <div className="mb-2.5 flex items-center justify-between gap-3">
        <div className="font-bold text-[12.5px] text-ink-2">
          {isDetecting ? 'Looking for profiles' : 'Pick profiles to combine'}
        </div>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          onClick={onRefresh}
          disabled={isDetecting}
        >
          <RefreshCw
            className={`size-3.5 ${isDetecting ? 'animate-spin' : ''}`}
          />
          Refresh
        </Button>
      </div>

      {support.kind === 'unsupported' && rejection?.kind !== 'unsupported' && (
        <div className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4 text-[12.5px] text-ink-2">
          This version of the browser can&apos;t combine profiles. Switch to One
          profile to import.
        </div>
      )}

      {support.kind === 'closed' && rejection?.kind !== 'closed' && (
        <div className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4 text-[12.5px] text-ink-2">
          An import already ran in this setup, so profiles can&apos;t be
          combined now.
        </div>
      )}

      {support.kind !== 'unsupported' && (
        <>
          <fieldset
            id={profileListId}
            aria-label="Chrome profiles to combine"
            className="mb-3 flex flex-col gap-2"
          >
            {visibleSources.map((entry, index) => {
              const checked = tickedSet.has(entry.source.id)
              const controlId = `${profileListId}-${index}`
              return (
                <label
                  key={entry.source.id}
                  htmlFor={controlId}
                  className={cn(
                    'flex w-full cursor-pointer items-center gap-3 rounded-xl border px-4 py-2.5 text-left transition-colors has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-accent has-[:focus-visible]:ring-offset-2',
                    checked
                      ? 'border-accent bg-accent-tint'
                      : 'border-border-2 bg-card hover:border-border-strong',
                  )}
                >
                  <Checkbox
                    id={controlId}
                    checked={checked}
                    onCheckedChange={() => onToggleSource(entry.source.id)}
                  />
                  <span className="flex size-[30px] shrink-0 items-center justify-center rounded-lg border border-border-2 bg-card text-ink-2">
                    <User className="size-[15px]" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate font-bold text-[13.5px] text-ink">
                        {entry.label}
                      </span>
                      {entry.managed && (
                        <span className="shrink-0 rounded-md border border-border-2 bg-bg-sunken px-1.5 py-0.5 font-medium text-[11px] text-ink-2">
                          Managed
                        </span>
                      )}
                    </div>
                    <div className="truncate text-[11.5px] text-ink-3">
                      {entry.source.browserName}
                    </div>
                  </div>
                </label>
              )
            })}
            {!isDetecting && sources.length === 0 && (
              <div className="rounded-xl border border-border-2 bg-card p-4 text-[12.5px] text-ink-2">
                No profiles found.
              </div>
            )}
          </fieldset>

          {(hiddenCount > 0 || (showAllProfiles && sources.length > 4)) && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="mb-4 text-ink-2"
              aria-expanded={showAllProfiles}
              aria-controls={profileListId}
              onClick={() => setShowAllProfiles(!showAllProfiles)}
            >
              <ChevronDown
                aria-hidden
                className={`size-3.5 ${showAllProfiles ? 'rotate-180' : ''}`}
              />
              {showAllProfiles
                ? 'Show fewer profiles'
                : `Show ${hiddenCount} more profiles`}
            </Button>
          )}

          {showBookmarksOrder && (
            <p className="mb-4 text-[12.5px] text-ink-2 leading-relaxed">
              Profiles are copied in the order shown. Bookmarks from the first
              one that has any go onto your bookmarks bar if the bar is empty.
              All other bookmarks go into a folder per profile.
            </p>
          )}

          <div className="mb-5 border-border-2 border-t pt-5">
            <div className="mb-3 font-bold text-[12.5px] text-ink-2">
              What to copy
            </div>
            <div className="grid grid-cols-1 gap-x-4 gap-y-2.5 min-[420px]:grid-cols-2">
              {support.limits.items.map((item) => {
                const controlId = `${checklistId}-${item}`
                return (
                  <label
                    key={item}
                    htmlFor={controlId}
                    className="flex cursor-pointer items-center gap-2.5"
                  >
                    <Checkbox
                      id={controlId}
                      checked={effectiveItems.includes(item)}
                      onCheckedChange={() => onToggleItem(item)}
                    />
                    <span className="text-[12.5px] text-ink">
                      {COMBINE_ITEM_LABELS[item]}
                    </span>
                  </label>
                )
              })}
            </div>
          </div>
        </>
      )}

      <div className="mb-5 space-y-2 rounded-xl border border-border-2 bg-card p-4 text-[12.5px] text-ink-2 leading-relaxed">
        <p>
          Combining copies bookmarks and history into this profile. Nothing
          already here is changed. Saved passwords and signed-in sites are not
          copied, so an account saved in two profiles is never mixed up.
        </p>
        <p>
          You can bring saved passwords in after setup with Password Manager.
          That is a separate step you do yourself. To copy one profile with its
          logins, switch to One profile.
        </p>
      </div>

      <div className="sticky -bottom-6 z-10 border-border-2 border-t bg-bg-canvas py-4">
        {!plan.ok && plan.reason === 'profile-has-nothing' && (
          <p className="mb-3 text-[12.5px] text-amber">
            {formatProfileNames(plan.without)}{' '}
            {plan.without.length > 1 ? 'have' : 'has'} none of the selected
            data. Untick {plan.without.length > 1 ? 'them' : 'it'}.
          </p>
        )}
        {rejection && (
          <div className="mb-3 rounded-xl border border-amber/30 bg-amber-tint p-3.5 text-[12.5px] text-ink-2">
            {rejection.text}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-3">
          <Button
            type="button"
            size="lg"
            ref={startButtonRef}
            onClick={onStart}
            disabled={!canStart}
          >
            <Download className="size-4" />
            {startLabel}
          </Button>
          <Button type="button" size="lg" variant="ghost" onClick={onContinue}>
            Skip for now
          </Button>
        </div>
      </div>
    </>
  )
}
