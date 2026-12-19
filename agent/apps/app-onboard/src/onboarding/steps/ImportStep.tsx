/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { ChevronDown, Download, Lock, RefreshCw } from 'lucide-react'
import { type ReactNode, useId, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import { BatchReviewSection } from '../components/BatchReviewSection'
import { DisplayHeading, Em, StepCopy } from '../components/DisplayHeading'
import { ImportedSummaryCard } from '../components/ImportedSummaryCard'
import { ImportItemChecklist } from '../components/ImportItemChecklist'
import { ImportingProgressCard } from '../components/ImportingProgressCard'
import { ImportSourceTile } from '../components/ImportSourceTile'
import { MacKeychainDialog } from '../components/MacKeychainDialog'
import { MacKeychainReminder } from '../components/MacKeychainNotice'
import { ManagedSourceDialog } from '../components/ManagedSourceDialog'
import { StepWrap } from '../components/StepWrap'
import {
  type OnboardingIntent,
  type OnboardingView,
  type PickerSourceRow,
  rejectionErrorCopy,
} from '../import-session/model'

export interface ImportStepProps {
  view: OnboardingView
  onIntent: (intent: OnboardingIntent) => void
  onContinue: () => void
}

function importButtonLabelFor(view: OnboardingView): string {
  const { picker, mode } = view
  if (picker.submitBlockers.includes('batch_already_applied')) {
    return 'Import already applied'
  }
  if (
    picker.rows.length > 0 &&
    picker.rows.every((row) => row.disabledReason === 'no_supported_items')
  ) {
    return picker.rows.length === 1 || mode === 'single'
      ? 'Nothing to copy from this profile'
      : 'Nothing to copy'
  }
  if (picker.selectedCount === 0) {
    return mode === 'batch' ? 'Pick profiles' : 'Pick a profile'
  }
  if (picker.selectedRows.some((row) => row.offeredItems.length === 0)) {
    return 'Nothing to copy from this profile'
  }
  if (picker.selectedRows.some((row) => row.selectedItems.length === 0)) {
    return 'Select what to copy'
  }
  if (picker.isBatchImport) {
    return picker.selectedCount === 1
      ? 'Copy into new profile'
      : `Copy ${picker.selectedCount} profiles`
  }
  return `Copy from ${picker.selectedRows[0].browserShortName}`
}

/** Collapsing the list never hides any currently selected profile. */
function visibleProfiles(
  rows: readonly PickerSourceRow[],
  expanded: boolean,
): readonly PickerSourceRow[] {
  if (expanded || rows.length <= 4) return rows
  const selectedRows = rows.filter((row) => row.selected)
  if (selectedRows.length >= 4) return selectedRows

  const selectedIds = new Set(selectedRows.map((row) => row.sourceId))
  const visible: PickerSourceRow[] = []
  let unselectedSlots = 4 - selectedRows.length
  for (const row of rows) {
    if (selectedIds.has(row.sourceId)) {
      visible.push(row)
    } else if (unselectedSlots > 0) {
      visible.push(row)
      unselectedSlots -= 1
    }
  }
  return visible
}

function pickerHeadingFor(view: OnboardingView): string {
  if (view.picker.isDetecting) return 'Looking for profiles'
  if (view.mode === 'batch') {
    return view.picker.selectedCount > 0
      ? `Pick profiles (${view.picker.selectedCount} selected)`
      : 'Pick profiles'
  }
  return 'Pick a profile'
}

function ProfileListContainer({
  id,
  mode,
  children,
}: {
  id: string
  mode: 'single' | 'batch'
  children: ReactNode
}) {
  if (mode === 'batch') {
    return (
      <fieldset
        id={id}
        className="m-0 mb-3 flex flex-col gap-2 border-0 p-0"
        aria-label="Browser profiles"
      >
        {children}
      </fieldset>
    )
  }
  return (
    <div
      id={id}
      className="mb-3 flex flex-col gap-2"
      role="radiogroup"
      aria-label="Browser profiles"
    >
      {children}
    </div>
  )
}

export function ImportStep({ view, onIntent, onContinue }: ImportStepProps) {
  const [permissionOpen, setPermissionOpen] = useState(false)
  const [showAllProfiles, setShowAllProfiles] = useState(false)
  const importButtonRef = useRef<HTMLButtonElement>(null)
  const profileListId = useId()

  const { picker, run } = view
  const visibleRows = visibleProfiles(picker.rows, showAllProfiles)
  const hiddenCount = picker.rows.length - visibleRows.length
  const hasNoProfiles = !picker.isDetecting && !picker.hasSources
  const singleRow = !picker.isBatchImport ? picker.selectedRows[0] : undefined
  const importButtonLabel = importButtonLabelFor(view)
  const canOpenKeychain =
    picker.canSubmit &&
    picker.keychainNotice.required &&
    (view.phase === 'picker' ||
      (view.phase === 'failed' && run?.wireMode === 'legacy-single'))
  const isTerminalPhase =
    view.phase === 'succeeded' ||
    view.phase === 'partial' ||
    view.phase === 'cancelled' ||
    view.phase === 'failed'

  function requestImport() {
    if (!picker.canSubmit) return
    if (picker.keychainNotice.required) {
      setPermissionOpen(true)
      return
    }
    onIntent({ type: 'submitImport' })
  }

  function confirmImport() {
    setPermissionOpen(false)
    // Do not defer to an effect or animation: native import needs the recent
    // Continue gesture. The session owns the pending lock until native replies.
    if (canOpenKeychain) {
      onIntent({ type: 'submitImport' })
    }
  }

  return (
    <StepWrap className="max-w-[800px]">
      <DisplayHeading>
        Bring <Em>everything</Em> with you
      </DisplayHeading>
      <StepCopy>
        {picker.isBatchImport
          ? 'Copy your history and bookmarks from your browser profiles. Everything stays on this machine.'
          : 'Copy your history, bookmarks, and saved logins from your current browser. Everything stays on this machine.'}
      </StepCopy>

      {view.phase === 'picker' && (
        <>
          <div className="mb-2.5 flex items-center justify-between gap-3">
            <div className="font-bold text-[12.5px] text-ink-2">
              {pickerHeadingFor(view)}
            </div>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => onIntent({ type: 'refreshSources' })}
              disabled={!picker.canRefresh}
            >
              <RefreshCw
                className={`size-3.5 ${picker.isDetecting ? 'animate-spin' : ''}`}
              />
              Refresh
            </Button>
          </div>

          <ProfileListContainer id={profileListId} mode={view.mode}>
            {visibleRows.map((row) => (
              <ImportSourceTile
                key={row.sourceId}
                row={row}
                mode={view.mode}
                onToggle={() =>
                  onIntent({ type: 'toggleSource', sourceId: row.sourceId })
                }
              />
            ))}
            {hasNoProfiles && (
              <div className="rounded-xl border border-border-2 bg-card p-4 text-[12.5px] text-ink-2">
                No profiles found.
              </div>
            )}
          </ProfileListContainer>

          {picker.rows.length > 4 && (showAllProfiles || hiddenCount > 0) && (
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
                aria-hidden="true"
                className={`size-3.5 ${showAllProfiles ? 'rotate-180' : ''}`}
              />
              {showAllProfiles
                ? 'Show fewer profiles'
                : `Show ${hiddenCount} more ${hiddenCount === 1 ? 'profile' : 'profiles'}`}
            </Button>
          )}

          {singleRow && singleRow.offeredItems.length > 0 && (
            <>
              {view.mode === 'batch' && (
                <div className="mb-3 flex flex-wrap items-center justify-between gap-2 text-[12px] text-ink-3">
                  <span>
                    Copying into this profile (
                    {view.currentProfileName || 'Person 1'})
                  </span>
                  {singleRow.canSetNew && (
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      className="text-ink-2"
                      onClick={() =>
                        onIntent({
                          type: 'setDestination',
                          sourceId: singleRow.sourceId,
                          destination: { kind: 'new' },
                        })
                      }
                    >
                      Copy into a new profile
                    </Button>
                  )}
                </div>
              )}
              <ImportItemChecklist
                items={singleRow.offeredItems}
                checkedItems={singleRow.selectedItems}
                windowsPasswordsNote={picker.windowsPasswordsMayBeSkipped}
                onToggle={(item) =>
                  onIntent({
                    type: 'toggleItem',
                    sourceId: singleRow.sourceId,
                    item,
                  })
                }
              />
            </>
          )}

          {picker.isBatchImport && (
            <BatchReviewSection
              rows={picker.selectedRows}
              currentProfileName={view.currentProfileName}
              sensitiveItemsExcludedForBatch={
                picker.sensitiveItemsExcludedForBatch
              }
              onIntent={onIntent}
            />
          )}

          {view.rejectionError && (
            <div
              role="alert"
              className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4 text-[12.5px] text-ink-2"
            >
              {rejectionErrorCopy(view.rejectionError)}
            </div>
          )}

          <div className="sticky -bottom-6 z-10 border-border-2 border-t bg-bg-canvas py-4">
            {picker.keychainNotice.required && (
              <p className="mb-3 flex items-center gap-2 text-ink-3 text-xs">
                <Lock aria-hidden="true" className="size-3.5" />
                macOS may ask for your Mac login password.
              </p>
            )}
            <div className="flex flex-wrap items-center gap-3">
              <Button
                type="button"
                size="lg"
                ref={importButtonRef}
                onClick={requestImport}
                disabled={!picker.canSubmit}
              >
                <Download className="size-4" />
                {importButtonLabel}
              </Button>
              <Button
                type="button"
                size="lg"
                variant="ghost"
                onClick={onContinue}
              >
                Skip for now
              </Button>
              {singleRow && singleRow.label !== singleRow.browserName && (
                <span className="text-ink-3 text-xs">
                  From {singleRow.label}’s profile
                </span>
              )}
            </div>
          </div>
        </>
      )}

      {view.phase === 'importing' && run && (
        <>
          <ImportingProgressCard
            run={run}
            canCancelCapability={view.capabilities.cancelImport}
            onCancel={() => onIntent({ type: 'cancelImport' })}
          />
          {run.keychainNotice.required && <MacKeychainReminder />}
        </>
      )}

      {isTerminalPhase && run && (
        <ImportedSummaryCard
          view={view}
          run={run}
          onIntent={onIntent}
          onRetrySingle={requestImport}
          onContinue={onContinue}
          importButtonRef={importButtonRef}
        />
      )}

      <MacKeychainDialog
        open={permissionOpen && canOpenKeychain}
        onOpenChange={setPermissionOpen}
        onContinue={confirmImport}
        returnFocus={importButtonRef}
      />
      <ManagedSourceDialog
        pending={picker.pendingManagedConfirmation}
        onConfirm={(sourceId) => onIntent({ type: 'confirmManaged', sourceId })}
        onDismiss={() => onIntent({ type: 'dismissManagedConfirmation' })}
      />
    </StepWrap>
  )
}
