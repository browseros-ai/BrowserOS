import {
  AlertTriangle,
  ArrowRight,
  ChevronDown,
  Download,
  Lock,
  RefreshCw,
} from 'lucide-react'
import { useId, useRef, useState } from 'react'
import type { UseFormReturn } from 'react-hook-form'
import { Button } from '@/components/ui/button'
import { FormField, FormItem, FormMessage } from '@/components/ui/form'
import type {
  BrowserOSImportItem,
  BrowserOSImportSource,
  BrowserOSOnboardingState,
} from '../browseros-onboarding-api'
import { type CombineDraft, isStoppingCombine } from '../combine-draft'
import { CombineModeSwitch } from '../components/CombineModeSwitch'
import { CombinePicker } from '../components/CombinePicker'
import { CombineRunCard } from '../components/CombineRunCard'
import { DisplayHeading, Em, StepCopy } from '../components/DisplayHeading'
import { ImportedSummaryCard } from '../components/ImportedSummaryCard'
import { ImportItemChecklist } from '../components/ImportItemChecklist'
import { ImportingProgressCard } from '../components/ImportingProgressCard'
import { ImportSourceTile } from '../components/ImportSourceTile'
import { MacKeychainDialog } from '../components/MacKeychainDialog'
import { MacKeychainReminder } from '../components/MacKeychainNotice'
import { ManagedProfilesDialog } from '../components/ManagedProfilesDialog'
import { StepWrap } from '../components/StepWrap'
import {
  type CombinableSource,
  type CombineItem,
  type CombineLimits,
  type CombinePlan,
  combinableSources,
  combineSupportFor,
  planCombine,
  readCombineRejection,
  readCombineRun,
} from '../import-combine'
import {
  completedImportItemCount,
  defaultImportItemsForSource,
  importItemLabel,
  importItemListLabel,
  importProgressTotal,
  isMacOS,
  needsMacKeychainPermission,
  sanitizeImportSelection,
  selectedSourceById,
} from '../onboarding-v2.helpers'
import type { OnboardingFormValues } from '../onboarding-v2.schemas'
import type { ImportPhase } from '../onboarding-v2.types'

export interface ImportStepCombineProps {
  draft: CombineDraft
  onEnter: (preselect: string | null) => void
  onLeave: () => void
  onToggleSource: (sourceId: string) => void
  onToggleItem: (item: CombineItem, limits: CombineLimits) => void
  onStart: (options?: { managedConfirmed?: boolean }) => CombinePlan
  onRetry: () => void
  onCancel: () => void
  onChooseAgain: () => void
}

interface ImportStepProps {
  phase: ImportPhase
  state: BrowserOSOnboardingState
  form: UseFormReturn<OnboardingFormValues>
  onImport: () => void
  onRefresh: () => void
  onContinue: () => void
  combine?: ImportStepCombineProps
}

function importButtonLabelFor(
  hasSource: boolean,
  hasSupportedItems: boolean,
  checkedItems: readonly BrowserOSImportItem[],
  browserName: string,
): string {
  if (!hasSource) return 'Pick a profile'
  if (!hasSupportedItems) return 'Nothing to copy from this profile'
  if (checkedItems.length === 0) return 'Select what to copy'

  return `Copy from ${browserName.replace(/^Google /, '')}`
}

function importedItemSummaryFor(
  progress: BrowserOSOnboardingState['progress'],
): string {
  if (!progress) return 'No item details reported'
  const importedItems = progress.completedItems ?? []
  return importedItems.length
    ? importItemListLabel(importedItems)
    : 'No completed items reported'
}

/** Collapsing the list must not hide the profile whose data will be copied. */
function visibleProfiles(
  sources: readonly BrowserOSImportSource[],
  selectedSource: BrowserOSImportSource | undefined,
  expanded: boolean,
) {
  if (expanded) return sources
  const visible = sources.slice(0, 4)
  if (selectedSource && !visible.includes(selectedSource))
    visible[3] = selectedSource
  return visible
}

/** Renders combine mode (switch, multi-profile picker, and managed confirmation dialog). */
function CombineModeView({
  state,
  combine,
  support,
  sources,
  onRefresh,
  onContinue,
}: {
  state: BrowserOSOnboardingState
  combine: ImportStepCombineProps
  support: ReturnType<typeof combineSupportFor>
  sources: readonly CombinableSource[]
  onRefresh: () => void
  onContinue: () => void
}) {
  const [managedDialog, setManagedDialog] = useState<{
    open: boolean
    managed: readonly CombinableSource[]
  }>({ open: false, managed: [] })
  const combineStartButtonRef = useRef<HTMLButtonElement>(null)
  const isDetecting = state.status === 'detecting'
  const combinePlan = planCombine(state, combine.draft.selection, {
    managedConfirmed: false,
  })

  function requestCombineStart() {
    if (isDetecting) return
    const plan = combine.onStart()
    if (!plan.ok && plan.reason === 'managed-unconfirmed') {
      setManagedDialog({ open: true, managed: plan.managed })
    }
  }

  function confirmManagedCombine() {
    setManagedDialog({ open: false, managed: [] })
    combine.onStart({ managedConfirmed: true })
  }

  return (
    <StepWrap className="max-w-[800px]">
      <DisplayHeading>
        Bring <Em>everything</Em> with you
      </DisplayHeading>
      <StepCopy>
        Copy bookmarks and history from several Chrome profiles into this one.
        Everything stays on this machine.
      </StepCopy>
      <CombineModeSwitch
        active
        onSelectSingle={combine.onLeave}
        onSelectCombine={() => undefined}
      />
      <CombinePicker
        state={state}
        draft={combine.draft}
        support={support}
        sources={sources}
        plan={combinePlan}
        onToggleSource={combine.onToggleSource}
        onToggleItem={(item) => {
          if (support.kind !== 'unsupported') {
            combine.onToggleItem(item, support.limits)
          }
        }}
        onRefresh={onRefresh}
        onStart={requestCombineStart}
        onContinue={onContinue}
        startButtonRef={combineStartButtonRef}
      />
      <ManagedProfilesDialog
        open={managedDialog.open}
        managed={managedDialog.managed}
        onOpenChange={(open) => {
          if (!open) setManagedDialog((prev) => ({ ...prev, open: false }))
        }}
        onConfirm={confirmManagedCombine}
        returnFocus={combineStartButtonRef}
      />
    </StepWrap>
  )
}

export function ImportStep({
  phase,
  state,
  form,
  onImport,
  onRefresh,
  onContinue,
  combine,
}: ImportStepProps) {
  const combineRun = readCombineRun(state)
  const combineSupport = combineSupportFor(state)
  const combinable =
    combineSupport.kind === 'unsupported'
      ? []
      : combinableSources(state, combineSupport.limits)

  if (combineRun) {
    return (
      <StepWrap className="max-w-[800px]">
        <DisplayHeading>
          Bring <Em>everything</Em> with you
        </DisplayHeading>
        <StepCopy>
          Copy bookmarks and history from several Chrome profiles into this one.
          Everything stays on this machine.
        </StepCopy>
        <CombineRunCard
          run={combineRun}
          rejection={readCombineRejection(state)}
          stopping={combine ? isStoppingCombine(state, combine.draft) : false}
          onCancel={() => combine?.onCancel()}
          onRetry={() => combine?.onRetry()}
          onChooseAgain={() => combine?.onChooseAgain()}
          onContinue={onContinue}
        />
      </StepWrap>
    )
  }

  if (combine?.draft.active) {
    return (
      <CombineModeView
        state={state}
        combine={combine}
        support={combineSupport}
        sources={combinable}
        onRefresh={onRefresh}
        onContinue={onContinue}
      />
    )
  }

  return (
    <SingleImportStepView
      phase={phase}
      state={state}
      form={form}
      onImport={onImport}
      onRefresh={onRefresh}
      onContinue={onContinue}
      onEnterCombine={
        combine &&
        phase === 'picker' &&
        combineSupport.kind !== 'unsupported' &&
        combinable.length >= 2
          ? combine.onEnter
          : undefined
      }
    />
  )
}

function SingleImportStepView({
  phase,
  state,
  form,
  onImport,
  onRefresh,
  onContinue,
  onEnterCombine,
}: Omit<ImportStepProps, 'combine'> & {
  onEnterCombine?: (preselect: string | null) => void
}) {
  const [permissionOpen, setPermissionOpen] = useState(false)
  const [showAllProfiles, setShowAllProfiles] = useState(false)
  const importButtonRef = useRef<HTMLButtonElement>(null)
  const profileListId = useId()
  const selectedSourceId = form.watch('selectedSourceId')
  const selectedSource = selectedSourceById(state.sources, selectedSourceId)
  const sourceResult = state.results?.[0]
  const checkedItems = selectedSource
    ? sanitizeImportSelection(selectedSource, form.watch('selectedItems'))
    : []
  const needsPermission = needsMacKeychainPermission(
    isMacOS(),
    selectedSource,
    checkedItems,
  )
  const visibleSources = visibleProfiles(
    state.sources,
    selectedSource,
    showAllProfiles,
  )
  const sourceName =
    sourceResult?.displayName ||
    selectedSource?.profileName ||
    selectedSource?.browserName ||
    'source'
  const isDetecting = state.status === 'detecting'
  const hasNoProfiles = !isDetecting && state.sources.length === 0
  const hasSupportedItems = (selectedSource?.supportedItems.length ?? 0) > 0
  const isPickerValid =
    Boolean(selectedSource) &&
    hasSupportedItems &&
    checkedItems.length > 0 &&
    !isDetecting
  const completedItems = completedImportItemCount(state.progress)
  const totalItems = selectedSource
    ? importProgressTotal(checkedItems.length, state.progress)
    : (state.progress?.totalItems ?? 0)
  const currentItemLabel = state.progress?.currentItem
    ? importItemLabel(state.progress.currentItem)
    : undefined
  const currentSourceLabel = state.progress?.currentSourceName
  const importedItemSummary = importedItemSummaryFor(state.progress)
  const importButtonLabel = importButtonLabelFor(
    Boolean(selectedSource),
    hasSupportedItems,
    checkedItems,
    selectedSource?.browserName ?? 'browser',
  )

  function requestImport() {
    if (!isPickerValid) return
    if (needsPermission) {
      setPermissionOpen(true)
      return
    }
    onImport()
  }

  function confirmImport() {
    setPermissionOpen(false)
    // Do not defer to an effect or animation: native import needs the recent
    // Continue gesture. The bridge owns the pending lock until native replies.
    if (isPickerValid && (phase === 'picker' || phase === 'failed')) onImport()
  }

  function toggleImportItem(item: BrowserOSImportItem) {
    if (!selectedSource) return
    const currentItems = sanitizeImportSelection(
      selectedSource,
      form.getValues('selectedItems'),
    )
    const nextItems = currentItems.includes(item)
      ? currentItems.filter((currentItem) => currentItem !== item)
      : sanitizeImportSelection(selectedSource, [...currentItems, item])
    form.setValue('selectedItems', nextItems, {
      shouldDirty: true,
      shouldValidate: true,
    })
  }

  return (
    <StepWrap className="max-w-[800px]">
      <DisplayHeading>
        Bring <Em>everything</Em> with you
      </DisplayHeading>
      <StepCopy>
        Copy your history, bookmarks, and saved logins from your current
        browser. Everything stays on this machine.
      </StepCopy>

      {phase === 'picker' && (
        <>
          {onEnterCombine && (
            <CombineModeSwitch
              active={false}
              onSelectSingle={() => undefined}
              onSelectCombine={() => onEnterCombine(selectedSourceId || null)}
            />
          )}
          <div className="mb-2.5 flex items-center justify-between gap-3">
            <div className="font-bold text-[12.5px] text-ink-2">
              {isDetecting ? 'Looking for profiles' : 'Pick a profile'}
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
          <FormField
            control={form.control}
            name="selectedSourceId"
            render={({ field }) => (
              <FormItem
                id={profileListId}
                className="mb-3 flex flex-col gap-2"
                role="radiogroup"
                aria-label="Browser profiles"
              >
                {visibleSources.map((source) => (
                  <ImportSourceTile
                    key={source.id}
                    source={source}
                    selected={field.value === source.id}
                    onSelect={() => {
                      if (field.value === source.id) return
                      field.onChange(source.id)
                      form.setValue(
                        'selectedItems',
                        defaultImportItemsForSource(source),
                        {
                          shouldDirty: true,
                          shouldValidate: true,
                        },
                      )
                    }}
                  />
                ))}
                {hasNoProfiles && (
                  <div className="rounded-xl border border-border-2 bg-card p-4 text-[12.5px] text-ink-2">
                    No profiles found.
                  </div>
                )}
                {/* Only ask for a pick when there is one to make. With no
                    sources the error is self-inflicted and unactionable:
                    OnboardingV2 clears selectedSourceId with shouldValidate
                    whenever the list is empty, including while detecting. */}
                {state.sources.length > 0 && <FormMessage />}
              </FormItem>
            )}
          />
          {state.sources.length > 4 && (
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
                : `Show ${state.sources.length - 4} more profiles`}
            </Button>
          )}
          {selectedSource && hasSupportedItems && (
            <ImportItemChecklist
              items={selectedSource.supportedItems}
              checkedItems={checkedItems}
              onToggle={toggleImportItem}
            />
          )}
          {state.error && (
            <div className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4 text-[12.5px] text-ink-2">
              {state.error.message}
            </div>
          )}
          <div className="sticky -bottom-6 z-10 border-border-2 border-t bg-bg-canvas py-4">
            {needsPermission && (
              <p className="mb-3 flex items-center gap-2 text-ink-3 text-xs">
                <Lock aria-hidden className="size-3.5" />
                macOS may ask for your Mac login password.
              </p>
            )}
            <div className="flex flex-wrap items-center gap-3">
              <Button
                type="button"
                size="lg"
                ref={importButtonRef}
                onClick={requestImport}
                disabled={!isPickerValid}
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
              {selectedSource?.profileName && (
                <span className="text-ink-3 text-xs">
                  From {selectedSource.profileName}’s profile
                </span>
              )}
            </div>
          </div>
        </>
      )}

      {phase === 'importing' && (
        <>
          <ImportingProgressCard
            currentItemLabel={currentItemLabel}
            progress={completedItems}
            sourceLabel={currentSourceLabel}
            total={totalItems}
          />
          {needsPermission && <MacKeychainReminder />}
        </>
      )}

      {phase === 'failed' && (
        <>
          <div className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4">
            <div className="mb-2 flex items-center gap-2 font-bold text-[13px] text-ink">
              <AlertTriangle className="size-4 text-amber" />
              Something went wrong.
            </div>
            <div className="text-[12.5px] text-ink-2">
              {state.error?.message ??
                "BrowserOS couldn't finish this import. Try again below, or refresh the profile list."}
            </div>
          </div>
          <div className="flex flex-wrap gap-2.5">
            <Button
              type="button"
              size="lg"
              ref={importButtonRef}
              onClick={requestImport}
              disabled={!isPickerValid}
            >
              <Download className="size-4" />
              Try again
            </Button>
            <Button type="button" size="lg" variant="ghost" onClick={onRefresh}>
              <RefreshCw className="size-4" />
              Refresh profiles
            </Button>
            <Button
              type="button"
              size="lg"
              variant="ghost"
              onClick={onContinue}
            >
              Skip for now
            </Button>
          </div>
        </>
      )}

      {phase === 'imported' && (
        <>
          <ImportedSummaryCard
            importedItemCount={completedItems}
            itemSummary={importedItemSummary}
            sourceName={sourceName}
          />
          <Button type="button" size="lg" onClick={onContinue}>
            <ArrowRight className="size-4" />
            Continue
          </Button>
        </>
      )}
      <MacKeychainDialog
        open={
          permissionOpen &&
          isPickerValid &&
          (phase === 'picker' || phase === 'failed')
        }
        onOpenChange={setPermissionOpen}
        onContinue={confirmImport}
        returnFocus={importButtonRef}
      />
    </StepWrap>
  )
}
