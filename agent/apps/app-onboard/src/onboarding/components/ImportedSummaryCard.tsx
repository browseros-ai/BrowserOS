/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Truthful terminal import summary and recovery actions for both single-profile
 * (`START_IMPORT`) and multi-profile batch (`START_BATCH_IMPORT`) runs.
 */

import {
  AlertTriangle,
  ArrowRight,
  Ban,
  Check,
  CreditCard,
  Download,
  Info,
  Lock,
  RefreshCw,
} from 'lucide-react'
import type { ReactNode, RefObject } from 'react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { cn } from '@/lib/utils'
import {
  type ImportRunView,
  itemReasonCopy,
  type OnboardingIntent,
  type OnboardingView,
  type RunEntryView,
  rejectionErrorCopy,
} from '../import-session/model'
import type {
  BrowserOSImportItemResult,
  BrowserOSImportSourceResultStatus,
  BrowserOSOnboardingError,
} from '../import-session/wire'
import { importItemLabel, importItemListLabel } from '../onboarding-v2.helpers'

export interface ImportedSummaryCardProps {
  view: OnboardingView
  run: ImportRunView
  onIntent: (intent: OnboardingIntent) => void
  onRetrySingle: () => void
  onContinue: () => void
  importButtonRef: RefObject<HTMLButtonElement | null>
}

function SummaryRow({ icon, text }: { icon: ReactNode; text: string }) {
  return (
    <div className="flex items-start gap-2.5 py-1 text-[12.5px] text-ink-2">
      <span className="mt-0.5 shrink-0">{icon}</span>
      <span>{text}</span>
    </div>
  )
}

function formatSucceededItem(item: BrowserOSImportItemResult): string {
  const label = importItemLabel(item.item)
  if (item.importedCount !== undefined && item.importedCount > 0) {
    return `${label} (${item.importedCount})`
  }
  return label
}

function EntryItemIssues({ entry }: { entry: RunEntryView }) {
  const issues = [...entry.failedItems, ...entry.skippedItems]
  if (issues.length === 0) return null

  return (
    <div className="mt-2 flex flex-col gap-1">
      {issues.map((item) => (
        <div
          key={`${item.item}-${item.status}`}
          className="flex items-start gap-2 text-[12px] text-ink-2"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-amber"
          />
          <span>
            <strong className="font-semibold text-ink">
              {importItemLabel(item.item)}
            </strong>{' '}
            —{' '}
            {item.importedCount && item.importedCount > 0
              ? `Did not finish (${item.importedCount} kept). ${itemReasonCopy(item.reason, item.item)}`
              : itemReasonCopy(item.reason, item.item)}
          </span>
        </div>
      ))}
    </div>
  )
}

function RejectionBanner({
  error,
}: {
  error: BrowserOSOnboardingError | undefined
}) {
  if (!error) return null
  return (
    <div
      role="alert"
      className="mb-4 flex items-start gap-2.5 rounded-xl border border-amber/30 bg-amber-tint p-4 text-[12.5px] text-ink-2"
    >
      <AlertTriangle
        aria-hidden="true"
        className="mt-0.5 size-4 shrink-0 text-amber"
      />
      <span>{rejectionErrorCopy(error)}</span>
    </div>
  )
}

function LegacySingleSummary({
  view,
  run,
  onIntent,
  onRetrySingle,
  onContinue,
  importButtonRef,
}: ImportedSummaryCardProps) {
  const entry = run.entries[0]
  const fallbackSource = view.picker.selectedRows[0]
  const sourceName =
    entry?.displayName ||
    fallbackSource?.label ||
    fallbackSource?.displayName ||
    'source'

  if (run.status === 'failed') {
    const needsConfirmation = view.picker.requiresConfirmation
    return (
      <>
        <div className="mb-4 rounded-xl border border-amber/30 bg-amber-tint p-4">
          <div className="mb-2 flex items-center gap-2 font-bold text-[13px] text-ink">
            <AlertTriangle className="size-4 text-amber" />
            {run.summary.wasCancelled
              ? 'Import cancelled'
              : 'Something went wrong.'}
          </div>
          <div className="text-[12.5px] text-ink-2">
            {run.error?.message ??
              "BrowserOS couldn't finish this import. Try again below, or refresh the profile list."}
          </div>
          {needsConfirmation && (
            <p className="mt-2 text-[12px] text-ink-2">
              Confirm your profile and items before trying again.
            </p>
          )}
          {entry && <EntryItemIssues entry={entry} />}
          {entry?.needsManualSignIn && (
            <p className="mt-2 text-[12px] text-ink-2">
              Sign in to your accounts in BrowserOS.
            </p>
          )}
        </div>
        <RejectionBanner error={view.rejectionError} />
        <div className="flex flex-wrap gap-2.5">
          {needsConfirmation ? (
            <Button
              type="button"
              size="lg"
              ref={importButtonRef}
              onClick={() => onIntent({ type: 'editSelection' })}
            >
              <Download className="size-4" />
              Review and try again
            </Button>
          ) : (
            <>
              <Button
                type="button"
                size="lg"
                ref={importButtonRef}
                onClick={onRetrySingle}
                disabled={!view.picker.canSubmit}
              >
                <Download className="size-4" />
                Try again
              </Button>
              {run.canEditSelection && (
                <Button
                  type="button"
                  size="lg"
                  variant="outline"
                  onClick={() => onIntent({ type: 'editSelection' })}
                >
                  Change selection
                </Button>
              )}
            </>
          )}
          {view.picker.canRefresh && (
            <Button
              type="button"
              size="lg"
              variant="ghost"
              onClick={() => onIntent({ type: 'refreshSources' })}
            >
              <RefreshCw className="size-4" />
              Refresh profiles
            </Button>
          )}
          <Button type="button" size="lg" variant="ghost" onClick={onContinue}>
            Skip for now
          </Button>
        </div>
      </>
    )
  }

  const itemCount = run.summary.succeededCategoryCount
  const hasReportedProgress = run.progress.totalItems > 0
  const itemSummary = run.summary.isAllEmpty
    ? 'Nothing saved in this profile to copy.'
    : run.summary.succeededItems.length > 0
      ? importItemListLabel(run.summary.succeededItems)
      : hasReportedProgress
        ? 'No completed items reported'
        : 'No item details reported'

  return (
    <>
      <div className="mb-[18px] animate-fade-up rounded-xl border border-border-2 bg-card p-[18px]">
        <div className="mb-3 flex items-center gap-2.5">
          <span
            className={cn(
              'flex size-7 items-center justify-center rounded-lg',
              run.summary.isAllEmpty
                ? 'bg-bg-sunken text-ink-2'
                : 'bg-green-tint text-green',
            )}
          >
            {run.summary.isAllEmpty ? (
              <Info className="size-4" />
            ) : (
              <Check className="size-4" />
            )}
          </span>
          <span className="font-bold text-[14px]">
            {run.summary.isAllEmpty
              ? 'Nothing saved to copy'
              : `Copied ${itemCount} ${itemCount === 1 ? 'item' : 'items'} from ${sourceName}.`}
          </span>
        </div>
        <SummaryRow
          icon={
            run.summary.isAllEmpty ? (
              <Info className="size-3.5 text-ink-3" />
            ) : (
              <Check className="size-3.5 text-green" />
            )
          }
          text={itemSummary}
        />
        {entry && <EntryItemIssues entry={entry} />}
        {entry?.needsManualSignIn && (
          <SummaryRow
            icon={<Info className="size-3.5 text-ink-3" />}
            text="Sign in to your accounts in BrowserOS."
          />
        )}
        <SummaryRow
          icon={<Lock className="size-3.5 text-ink-3" />}
          text="Stays on this machine. Never shown to you or the agent."
        />
        <SummaryRow
          icon={<CreditCard className="size-3.5 text-ink-3" />}
          text="Payment cards were skipped."
        />
      </div>
      <RejectionBanner error={view.rejectionError} />
      <Button type="button" size="lg" onClick={onContinue}>
        <ArrowRight className="size-4" />
        Continue
      </Button>
    </>
  )
}

function batchBannerCopy(run: ImportRunView): {
  tone: 'success' | 'warning' | 'neutral'
  title: string
  description: string | null
} {
  if (run.status === 'succeeded') {
    if (run.summary.isAllEmpty) {
      return {
        tone: 'neutral',
        title: 'Nothing saved to copy',
        description:
          'The selected profiles had no saved bookmarks or history to copy.',
      }
    }
    if (run.summary.succeededCategoryCount === 0) {
      return {
        tone: 'neutral',
        title: 'No items copied',
        description: 'No completed items were reported for this import.',
      }
    }
    const title =
      run.entryCount === 1
        ? `Copied from ${run.entries[0]?.label ?? 'your profile'}.`
        : `Copied ${run.entryCount} profiles.`
    return { tone: 'success', title, description: null }
  }

  if (run.status === 'partial') {
    if (run.summary.wasCancelled) {
      return {
        tone: 'warning',
        title: 'Import cancelled — some profiles copied',
        description:
          'Data already copied was kept. You can retry the remaining profiles below.',
      }
    }
    return {
      tone: 'warning',
      title: 'Partially copied',
      description:
        'Some items could not be copied. Review the details below or retry the failed profiles.',
    }
  }

  if (run.status === 'cancelled') {
    if (run.summary.hasRetainedInterruptedData) {
      return {
        tone: 'warning',
        title: 'Import cancelled — some data was kept',
        description:
          'The import did not finish, and data already copied was kept.',
      }
    }
    return {
      tone: 'neutral',
      title: 'Import cancelled',
      description: 'No data was kept before the import was cancelled.',
    }
  }

  if (run.summary.hasRetainedInterruptedData) {
    return {
      tone: 'warning',
      title: 'Did not finish — some data was kept',
      description:
        'The import stopped before finishing, and data already copied was kept.',
    }
  }

  return {
    tone: 'warning',
    title: 'Something went wrong.',
    description:
      run.error?.message ??
      "BrowserOS couldn't finish copying the selected profiles.",
  }
}

function batchEntryStatusMeta(entry: RunEntryView): {
  label: string
  className: string
} {
  if (
    entry.isAllEmpty ||
    (entry.status === 'succeeded' && !entry.destinationRetained)
  ) {
    return { label: 'Nothing saved', className: 'bg-bg-sunken text-ink-3' }
  }
  if (
    (entry.status === 'failed' || entry.status === 'cancelled') &&
    entry.destinationRetained
  ) {
    return { label: 'Some data kept', className: 'bg-amber-tint text-amber' }
  }
  const map: Record<
    BrowserOSImportSourceResultStatus,
    { label: string; className: string }
  > = {
    succeeded: { label: 'Copied', className: 'bg-green-tint text-green' },
    partial: {
      label: 'Partially copied',
      className: 'bg-amber-tint text-amber',
    },
    failed: { label: 'Failed', className: 'bg-amber-tint text-amber' },
    cancelled: { label: 'Cancelled', className: 'bg-bg-sunken text-ink-3' },
    importing: { label: 'Importing…', className: 'bg-accent-tint text-accent' },
    queued: { label: 'Queued', className: 'bg-bg-sunken text-ink-3' },
  }
  return map[entry.status]
}

function destinationBadgeForEntry(entry: RunEntryView): string | null {
  if (entry.destination?.kind === 'current') return 'this profile'
  if (entry.destination?.kind !== 'new') return null
  return entry.destinationRetained ? 'new profile' : 'not created'
}

function EntryRetainedSummary({ entry }: { entry: RunEntryView }) {
  const isInterrupted =
    entry.status === 'failed' || entry.status === 'cancelled'
  const showNoProfileCreated =
    entry.destination?.kind === 'new' && !entry.destinationRetained

  return (
    <>
      {isInterrupted && entry.destinationRetained && (
        <div className="flex items-start gap-2 text-ink">
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-amber"
          />
          <span>
            Did not finish. Some data was kept
            {entry.retainedInterruptedItems.length > 0
              ? `: ${entry.retainedInterruptedItems.map(formatSucceededItem).join(', ')}.`
              : '.'}
          </span>
        </div>
      )}

      {entry.error && (
        <div className="flex items-start gap-2 text-ink-2">
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0 text-amber"
          />
          <span>{entry.error.message}</span>
        </div>
      )}

      {showNoProfileCreated && (
        <div className="flex items-start gap-2 text-ink-3">
          <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          <span>No profile was created.</span>
        </div>
      )}
    </>
  )
}

function BatchSummaryEntryRow({
  entry,
  showRetryCheckbox,
  onToggleRetry,
}: {
  entry: RunEntryView
  showRetryCheckbox: boolean
  onToggleRetry: (sourceId: string) => void
}) {
  const statusMeta = batchEntryStatusMeta(entry)
  const destinationName = entry.destination?.profileName
  const destinationBadge = destinationBadgeForEntry(entry)
  const isAllDestinationUnavailable =
    Boolean(entry.error) &&
    entry.failedItems.length > 0 &&
    entry.skippedItems.length === 0 &&
    entry.failedItems.every((item) => item.reason === 'destination_unavailable')

  return (
    <div className="rounded-lg border border-border-2 bg-bg-sunken/35 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          {showRetryCheckbox && (
            <Checkbox
              checked={entry.retrySelected}
              onCheckedChange={() => onToggleRetry(entry.sourceId)}
              aria-label={
                destinationName
                  ? `Include ${entry.label} (${destinationName}) in retry`
                  : `Include ${entry.label} in retry`
              }
            />
          )}
          <span className="font-bold text-[13px] text-ink">{entry.label}</span>
          {entry.accountName && (
            <span className="truncate text-[11.5px] text-ink-3">
              ({entry.accountName})
            </span>
          )}
          {destinationName && (
            <>
              <span className="text-[12px] text-ink-3">→</span>
              <span className="font-medium text-[12.5px] text-ink-2">
                {destinationName}
              </span>
            </>
          )}
          {destinationBadge && (
            <span className="rounded-full border border-border-2 bg-card px-2 py-0.5 text-[10.5px] text-ink-3">
              {destinationBadge}
            </span>
          )}
        </div>
        <span
          className={cn(
            'shrink-0 rounded-full px-2 py-0.5 font-medium text-[11px]',
            statusMeta.className,
          )}
        >
          {statusMeta.label}
        </span>
      </div>

      <div className="mt-2 flex flex-col gap-1 text-[12px] text-ink-2">
        {entry.isAllEmpty ||
        (entry.status === 'succeeded' && !entry.destinationRetained) ? (
          <p className="text-ink-3">Nothing saved in this profile to copy.</p>
        ) : (
          entry.succeededItems.length > 0 && (
            <div className="flex items-start gap-2">
              <Check
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0 text-green"
              />
              <span>
                Copied:{' '}
                {entry.succeededItems.map(formatSucceededItem).join(', ')}
              </span>
            </div>
          )
        )}

        {!entry.isAllEmpty && entry.emptyItems.length > 0 && (
          <div className="flex items-start gap-2 text-ink-3">
            <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
            <span>
              Nothing saved:{' '}
              {entry.emptyItems
                .map((item) => importItemLabel(item.item))
                .join(', ')}
            </span>
          </div>
        )}

        <EntryRetainedSummary entry={entry} />

        {!isAllDestinationUnavailable && <EntryItemIssues entry={entry} />}

        {entry.cancelledItems.map((item) => (
          <div
            key={`${item.item}-cancelled`}
            className="flex items-start gap-2 text-ink-3"
          >
            <Ban aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
            <span>
              {importItemLabel(item.item)} —{' '}
              {item.importedCount && item.importedCount > 0
                ? `Did not finish (${item.importedCount} kept).`
                : 'Cancelled before copying.'}
            </span>
          </div>
        ))}

        {entry.needsManualSignIn && (
          <div className="flex items-start gap-2 text-ink-3">
            <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
            <span>
              Sign in to your accounts in {destinationName ?? 'BrowserOS'}.
            </span>
          </div>
        )}
      </div>
    </div>
  )
}

function BatchSummary({
  view,
  run,
  onIntent,
  onContinue,
}: Omit<ImportedSummaryCardProps, 'onRetrySingle' | 'importButtonRef'>) {
  const banner = batchBannerCopy(run)
  const allowRetrySubsetSelection = run.summary.retryableSourceIds.length >= 2
  const showRetryButton =
    view.capabilities.retryImport && run.summary.retryableSourceIds.length > 0
  const showContinue =
    run.summary.succeededCategoryCount > 0 ||
    run.summary.createdNewProfileCount > 0 ||
    run.summary.hasRetainedInterruptedData ||
    run.status === 'succeeded'

  return (
    <>
      <div
        className={cn(
          'mb-[18px] animate-fade-up rounded-xl border p-[18px]',
          banner.tone === 'warning'
            ? 'border-amber/30 bg-card'
            : 'border-border-2 bg-card',
        )}
      >
        <div className="mb-3 flex items-start gap-2.5">
          <span
            className={cn(
              'mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-lg',
              banner.tone === 'success'
                ? 'bg-green-tint text-green'
                : banner.tone === 'warning'
                  ? 'bg-amber-tint text-amber'
                  : 'bg-bg-sunken text-ink-2',
            )}
          >
            {banner.tone === 'success' ? (
              <Check className="size-4" />
            ) : banner.tone === 'warning' ? (
              <AlertTriangle className="size-4" />
            ) : run.status === 'cancelled' ? (
              <Ban className="size-4" />
            ) : (
              <Info className="size-4" />
            )}
          </span>
          <div>
            <div className="font-bold text-[14px] text-ink">{banner.title}</div>
            {banner.description && (
              <p className="mt-1 text-[12.5px] text-ink-2">
                {banner.description}
              </p>
            )}
          </div>
        </div>

        {run.entries.length > 0 && (
          <div className="flex flex-col gap-2.5">
            {run.entries.map((entry) => (
              <BatchSummaryEntryRow
                key={entry.sourceId}
                entry={entry}
                showRetryCheckbox={entry.retryable && allowRetrySubsetSelection}
                onToggleRetry={(sourceId) =>
                  onIntent({ type: 'toggleRetrySource', sourceId })
                }
              />
            ))}
          </div>
        )}

        {run.summary.batchExcludedSensitiveData && (
          <div className="mt-3.5 flex items-start gap-2.5 rounded-lg border border-border-2 bg-bg-sunken/70 px-3.5 py-2.5 text-[12px] text-ink-2 leading-relaxed">
            <Lock
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0 text-ink-3"
            />
            <span>
              Multi-profile import copies bookmarks and history only. Passwords
              and signed-in sessions are excluded — sign in directly in each
              profile, or pick a single profile to copy logins.
            </span>
          </div>
        )}

        {run.summary.createdNewProfileCount > 0 && (
          <div className="mt-2.5 flex items-start gap-2.5 rounded-lg border border-border-2 bg-bg-sunken/70 px-3.5 py-2.5 text-[12px] text-ink-2 leading-relaxed">
            <Info
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0 text-ink-3"
            />
            <span>
              Only this first-run profile opens after setup. Your other profiles
              live in the profile menu, and the profile picker may appear on a
              new launch (you can turn it off there).
            </span>
          </div>
        )}
      </div>

      <RejectionBanner error={view.rejectionError} />

      <div className="flex flex-wrap items-center gap-2.5">
        {showRetryButton && (
          <Button
            type="button"
            size="lg"
            onClick={() => onIntent({ type: 'retryImport' })}
            disabled={!run.canRetryImport}
          >
            <RefreshCw className="size-4" />
            Retry failed
          </Button>
        )}
        {run.canEditSelection && (
          <Button
            type="button"
            size="lg"
            variant="outline"
            onClick={() => onIntent({ type: 'editSelection' })}
          >
            Change selection
          </Button>
        )}
        {view.picker.canRefresh && (
          <Button
            type="button"
            size="lg"
            variant="ghost"
            onClick={() => onIntent({ type: 'refreshSources' })}
          >
            <RefreshCw className="size-4" />
            Refresh profiles
          </Button>
        )}
        {showContinue ? (
          <Button
            type="button"
            size="lg"
            variant={showRetryButton ? 'outline' : 'default'}
            onClick={onContinue}
          >
            <ArrowRight className="size-4" />
            Continue
          </Button>
        ) : (
          <Button type="button" size="lg" variant="ghost" onClick={onContinue}>
            Skip for now
          </Button>
        )}
      </div>
    </>
  )
}

export function ImportedSummaryCard(props: ImportedSummaryCardProps) {
  if (props.run.wireMode === 'batch') {
    return (
      <BatchSummary
        view={props.view}
        run={props.run}
        onIntent={props.onIntent}
        onContinue={props.onContinue}
      />
    )
  }
  return <LegacySingleSummary {...props} />
}
