/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { Check, LoaderCircle, Plus } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { cn } from '@/lib/utils'
import { importChipsForItems, importItemLabel } from '../import-selection'
import {
  type ImportRunView,
  itemReasonCopy,
  type RunEntryView,
} from '../import-session/model'
import type {
  BrowserOSImportDestination,
  BrowserOSImportItem,
  BrowserOSImportItemResult,
  BrowserOSImportSourceResultStatus,
} from '../import-session/wire'
import type { ChatBubble, ChatTurn } from '../onboarding-chat'
import type { ChatReveal } from '../use-chat-reveal'
import { FlightScene } from './FlightScene'
import { MacKeychainPreview } from './MacKeychainPreview'
import { NeoMark } from './NeoMark'

export interface ChatThreadProps {
  turns: readonly ChatTurn[]
  reveal: ChatReveal
  onToggleSource: (sourceId: string) => void
  onConfirmManaged: (sourceId: string) => void
  onDismissManaged: () => void
  onToggleItem: (sourceId: string, item: BrowserOSImportItem) => void
  onSetDestination: (
    sourceId: string,
    destination: BrowserOSImportDestination,
  ) => void
  onToggleRetrySource: (sourceId: string) => void
}

interface ThreadActions {
  onToggleSource: (sourceId: string) => void
  onConfirmManaged: (sourceId: string) => void
  onDismissManaged: () => void
  onToggleItem: (sourceId: string, item: BrowserOSImportItem) => void
  onSetDestination: (
    sourceId: string,
    destination: BrowserOSImportDestination,
  ) => void
  onToggleRetrySource: (sourceId: string) => void
}

/**
 * The scrolling transcript. It always follows the newest line, and once older
 * lines scroll away a fade at the top keeps them readable as history.
 */
export function ChatThread({
  turns,
  reveal,
  onToggleSource,
  onConfirmManaged,
  onDismissManaged,
  onToggleItem,
  onSetDestination,
  onToggleRetrySource,
}: ChatThreadProps) {
  const scrollRef = useRef<HTMLDivElement>(null)
  const trackRef = useRef<HTMLDivElement>(null)
  const [scrolled, setScrolled] = useState(false)

  useEffect(() => {
    const scroller = scrollRef.current
    const track = trackRef.current
    if (!scroller || !track) return
    const followEnd = () => {
      const reduced = window.matchMedia(
        '(prefers-reduced-motion: reduce)',
      ).matches
      scroller.scrollTo({
        top: scroller.scrollHeight,
        behavior: reduced ? 'auto' : 'smooth',
      })
    }
    const observer = new ResizeObserver(followEnd)
    observer.observe(track)
    observer.observe(scroller)
    return () => observer.disconnect()
  }, [])

  const actions: ThreadActions = {
    onToggleSource,
    onConfirmManaged,
    onDismissManaged,
    onToggleItem,
    onSetDestination,
    onToggleRetrySource,
  }

  return (
    <div className="relative min-h-0 flex-1">
      <div
        ref={scrollRef}
        onScroll={(event) => setScrolled(event.currentTarget.scrollTop > 2)}
        className="absolute inset-y-0 -right-3.5 -left-3.5 overflow-y-auto overflow-x-hidden px-3.5 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
      >
        <div
          ref={trackRef}
          className="flex flex-col gap-[18px] pt-1 pb-3"
          aria-live="polite"
        >
          {turns.map((turn, index) => (
            <Turn
              key={turn.id}
              turn={turn}
              first={index === 0}
              reveal={reveal}
              actions={actions}
            />
          ))}
        </div>
      </div>
      <div
        aria-hidden
        className={cn(
          'pointer-events-none absolute -inset-x-5 -top-2 z-10 h-24 bg-linear-to-b from-35% from-bg-canvas to-bg-canvas/0 transition-opacity duration-400',
          scrolled ? 'opacity-100' : 'opacity-0',
        )}
      />
    </div>
  )
}

interface TurnProps {
  turn: ChatTurn
  first: boolean
  reveal: ChatReveal
  actions: ThreadActions
}

function Turn({ turn, first, reveal, actions }: TurnProps) {
  const bubbles = turn.bubbles.filter((bubble) =>
    reveal.revealed.has(bubble.id),
  )
  const typing = reveal.typingTurnId === turn.id

  if (turn.from === 'you') {
    if (bubbles.length === 0) return null
    return (
      <div className="flex shrink-0 animate-fade-up justify-end">
        {bubbles.map((bubble) => (
          <div
            key={bubble.id}
            className="rounded-[20px_20px_6px_20px] bg-primary px-5 py-3 font-medium text-[19px] text-primary-foreground leading-[27px]"
          >
            {bubble.kind === 'text' ? bubble.text : null}
          </div>
        ))}
      </div>
    )
  }

  if (bubbles.length === 0 && !typing) return null
  return (
    <div className={cn('flex shrink-0 items-start', first ? 'gap-4' : 'gap-3')}>
      <NeoMark
        className={cn(
          'origin-[50%_60%] transition-transform duration-400 ease-out motion-reduce:transition-none',
          first ? 'size-20' : 'size-10',
          typing && '-rotate-8',
        )}
      />
      <div className="flex min-w-0 flex-col items-start gap-1.5">
        {bubbles.map((bubble, index) => (
          <div
            key={bubble.id}
            className="max-w-full animate-fade-up motion-reduce:animate-none"
          >
            <Bubble bubble={bubble} lead={index === 0} actions={actions} />
          </div>
        ))}
        {typing && (
          <output
            aria-label="neo is typing"
            className="flex animate-fade-up gap-1.5 rounded-[20px] bg-secondary px-5 py-[21px] first:rounded-tl-[6px]"
          >
            {[0, 200, 400].map((delay) => (
              <i
                key={delay}
                style={{ animationDelay: `${delay}ms` }}
                className="size-2 animate-typing rounded-full bg-ink-3 motion-reduce:animate-none"
              />
            ))}
          </output>
        )}
      </div>
    </div>
  )
}

const BUBBLE =
  'rounded-[20px] bg-secondary px-[18px] py-3 text-[19px] text-ink-deep leading-[27px]'

const BATCH_EXCLUSION_NOTICE =
  'Multi-profile import copies bookmarks and history only. Passwords and signed-in sites stay excluded — pick one profile to bring logins, or sign in directly in each profile.'

const SEPARATE_PROFILES_NOTE =
  'Other profiles stay separate. Your AI uses the first profile unless profile choice is on.'

const NEW_PROFILES_MENU_NOTE =
  'Other profiles stay separate in the profile menu. Your AI uses the first profile unless profile choice is on. The profile picker may appear on a new launch, and you can turn it off there.'

interface BubbleProps {
  bubble: ChatBubble
  /** The first bubble in a turn points at neo with a tighter corner. */
  lead: boolean
  actions: ThreadActions
}

function Bubble({ bubble, lead, actions }: BubbleProps) {
  const corner = lead && 'rounded-tl-[6px]'
  switch (bubble.kind) {
    case 'hero':
      return (
        <h1
          className={cn(
            BUBBLE,
            corner,
            'm-0 px-6 pt-3.5 pb-4 font-extrabold text-[36px] leading-[42px] tracking-[-0.035em]',
          )}
        >
          Hi, I’m BrowserOS{' '}
          <em className="font-medium font-serif text-[38px] tracking-[-0.01em]">
            neo
          </em>
          .
        </h1>
      )
    case 'scene':
      return <FlightScene live={bubble.live} />
    case 'text':
      return (
        <p
          className={cn(
            BUBBLE,
            corner,
            'm-0',
            bubble.tone === 'display' &&
              'px-5 font-bold text-[25px] leading-8 tracking-[-0.02em]',
            bubble.tone === 'quiet' && 'text-[15px] text-ink-3 leading-[22px]',
          )}
        >
          {bubble.text}
        </p>
      )
    case 'chips':
      return (
        <ImportChips
          bubble={bubble}
          className={cn(corner)}
          onToggleItem={actions.onToggleItem}
        />
      )
    case 'profilePicker':
      return (
        <ProfilePickerBubble
          bubble={bubble}
          className={cn(corner)}
          onToggleSource={actions.onToggleSource}
          onConfirmManaged={actions.onConfirmManaged}
          onDismissManaged={actions.onDismissManaged}
        />
      )
    case 'batchReview':
      return (
        <BatchReviewBubble
          bubble={bubble}
          className={cn(corner)}
          onSetDestination={actions.onSetDestination}
          onToggleItem={actions.onToggleItem}
        />
      )
    case 'keychain':
      return (
        // Paper rounds this bubble on every corner: it carries a picture.
        <div className={cn(BUBBLE, 'flex flex-col gap-3.5 pb-[18px]')}>
          <p className="m-0">
            Your Mac will ask for its password. Click{' '}
            <b className="font-bold">Allow</b>.
          </p>
          {/* Half-size picture of the real prompt, so the sheet macOS shows
              next is recognisable rather than alarming. */}
          {/* zoom, unlike a transform, also halves the layout box. */}
          <MacKeychainPreview className="[zoom:0.5]" />
        </div>
      )
    case 'progress':
      return (
        <div
          role="status"
          className={cn(
            BUBBLE,
            corner,
            'flex w-[380px] max-w-full flex-col gap-3 pb-4',
          )}
        >
          <span>{bubble.text}</span>
          <span className="h-1 overflow-hidden rounded-sm bg-accent-tint-2">
            <span
              className="block h-full rounded-sm bg-primary transition-[width] duration-150 ease-linear"
              style={{ width: `${bubble.value * 100}%` }}
            />
          </span>
        </div>
      )
    case 'batchProgress':
      return <BatchProgressBubble bubble={bubble} className={cn(corner)} />
    case 'batchSummary':
      return (
        <BatchSummaryBubble
          bubble={bubble}
          className={cn(corner)}
          onToggleRetrySource={actions.onToggleRetrySource}
        />
      )
    case 'working':
      return (
        <p
          role="status"
          className={cn(BUBBLE, corner, 'm-0 flex items-center gap-3')}
        >
          <LoaderCircle
            aria-hidden
            className="size-5 text-primary motion-safe:animate-spin"
          />
          {bubble.text}
        </p>
      )
  }
}

interface ImportChipsProps {
  bubble: Extract<ChatBubble, { kind: 'chips' }>
  className?: string
  onToggleItem: (sourceId: string, item: BrowserOSImportItem) => void
}

/** Single-profile item chips. On/off groups never reflow on toggle. */
function ImportChips({ bubble, className, onToggleItem }: ImportChipsProps) {
  const groups = [
    bubble.chips.filter((chip) => !chip.optional),
    bubble.chips.filter((chip) => chip.optional),
  ].filter((group) => group.length > 0)
  return (
    <div
      className={cn(
        BUBBLE,
        className,
        'flex w-[508px] max-w-full flex-col gap-3.5 pt-3.5 pb-[18px]',
      )}
    >
      <p className="m-0">I’ll bring these from {bubble.browser}:</p>
      <div className="flex flex-col gap-2">
        {groups.map((group) => (
          <div key={group[0].item} className="flex flex-wrap gap-2">
            {group.map((chip) => (
              <button
                key={chip.item}
                type="button"
                aria-pressed={chip.on}
                disabled={!bubble.editable}
                onClick={() => onToggleItem(bubble.sourceId, chip.item)}
                className={cn(
                  'inline-flex h-10 items-center gap-[7px] whitespace-nowrap rounded-full border-[1.5px] pr-4 pl-3 font-medium text-[17px] leading-[22px] outline-none transition-colors duration-150 focus-visible:ring-4 focus-visible:ring-primary/25 enabled:cursor-pointer',
                  chip.on
                    ? 'border-ink-deep bg-ink-deep text-white enabled:hover:border-ink-deep/90 enabled:hover:bg-ink-deep/90'
                    : 'border-[#B9C9E6] bg-card text-ink-deep enabled:hover:border-ink-4',
                )}
              >
                {chip.on ? (
                  <Check aria-hidden className="size-4" strokeWidth={2} />
                ) : (
                  <Plus aria-hidden className="size-4" strokeWidth={1.8} />
                )}
                {chip.label}
              </button>
            ))}
          </div>
        ))}
      </div>
      {bubble.caption && (
        <p className="m-0 text-[14px] text-ink-3 leading-[20px]">
          {bubble.caption}
        </p>
      )}
    </div>
  )
}

interface ProfilePickerBubbleProps {
  bubble: Extract<ChatBubble, { kind: 'profilePicker' }>
  className?: string
  onToggleSource: (sourceId: string) => void
  onConfirmManaged: (sourceId: string) => void
  onDismissManaged: () => void
}

function ProfilePickerBubble({
  bubble,
  className,
  onToggleSource,
  onConfirmManaged,
  onDismissManaged,
}: ProfilePickerBubbleProps) {
  const showLimit =
    bubble.maxEntries !== null && bubble.rows.length > bubble.maxEntries
  return (
    <div
      className={cn(
        BUBBLE,
        className,
        'flex w-[508px] max-w-full flex-col gap-3 pt-3.5 pb-4',
      )}
    >
      <p className="m-0 text-[16px] text-ink-2 leading-[22px]">
        {showLimit
          ? `Choose up to ${bubble.maxEntries} profiles:`
          : 'Choose one or more profiles:'}
      </p>
      <div className="flex flex-col gap-2">
        {bubble.rows.map((row) => {
          const isPendingManaged =
            bubble.editable && bubble.pendingManaged?.sourceId === row.sourceId
          const disabled = !bubble.editable || !row.canToggle
          return (
            <div key={row.sourceId} className="flex flex-col gap-1.5">
              <label
                className={cn(
                  'flex w-full items-center gap-3 rounded-2xl border px-3.5 py-2.5 text-left transition-colors duration-150 has-focus-visible:ring-4 has-focus-visible:ring-primary/25',
                  row.selected
                    ? 'border-primary/40 bg-card'
                    : 'border-border-2 bg-card/85',
                  disabled
                    ? 'cursor-default opacity-70'
                    : 'cursor-pointer hover:border-border-strong',
                )}
              >
                <input
                  type="checkbox"
                  checked={row.selected}
                  disabled={disabled}
                  onChange={() => onToggleSource(row.sourceId)}
                  className="sr-only"
                />
                <span
                  aria-hidden
                  className={cn(
                    'flex size-5 shrink-0 items-center justify-center rounded-md border-[1.5px] transition-colors',
                    row.selected
                      ? 'border-primary bg-primary text-white'
                      : 'border-border-strong bg-card',
                  )}
                >
                  {row.selected && (
                    <Check className="size-3.5" strokeWidth={2.5} />
                  )}
                </span>
                <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="flex flex-wrap items-center gap-2">
                    <span className="truncate font-semibold text-[16px] text-ink-deep leading-[22px]">
                      {row.label}
                    </span>
                    <span className="text-[13px] text-ink-3 leading-[18px]">
                      {row.browserShortName}
                    </span>
                    {row.isManaged && (
                      <span className="rounded-full bg-amber-tint px-2 py-0.5 font-medium text-[12px] text-amber leading-[16px]">
                        Managed
                      </span>
                    )}
                  </span>
                  {row.accountName && (
                    <span className="truncate text-[13px] text-ink-3 leading-[18px]">
                      {row.accountName}
                    </span>
                  )}
                  {bubble.editable &&
                    row.disabledReason === 'no_supported_items' && (
                      <span className="text-[12px] text-ink-3 leading-[16px]">
                        Nothing available to bring over
                      </span>
                    )}
                  {bubble.editable && row.disabledReason === 'max_entries' && (
                    <span className="text-[12px] text-ink-3 leading-[16px]">
                      Limit reached
                    </span>
                  )}
                </span>
              </label>
              {isPendingManaged && (
                <div className="flex flex-col gap-2.5 rounded-2xl border border-amber/30 bg-amber-tint/70 px-3.5 py-3 text-[14px] text-ink-deep leading-[20px]">
                  <p className="m-0">
                    This is a managed profile. Bring it over only if your
                    organization allows it.
                  </p>
                  <div className="flex items-center justify-end gap-2">
                    <button
                      type="button"
                      onClick={onDismissManaged}
                      className="cursor-pointer rounded-full border border-border-strong bg-card px-3.5 py-1 font-semibold text-[13px] text-ink-2 transition-colors hover:text-ink-deep focus-visible:ring-4 focus-visible:ring-primary/25"
                    >
                      Cancel
                    </button>
                    <button
                      type="button"
                      onClick={() => onConfirmManaged(row.sourceId)}
                      className="cursor-pointer rounded-full bg-primary px-3.5 py-1 font-semibold text-[13px] text-primary-foreground transition-colors hover:bg-accent-ink focus-visible:ring-4 focus-visible:ring-primary/25"
                    >
                      Include
                    </button>
                  </div>
                </div>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}

interface BatchReviewBubbleProps {
  bubble: Extract<ChatBubble, { kind: 'batchReview' }>
  className?: string
  onSetDestination: (
    sourceId: string,
    destination: BrowserOSImportDestination,
  ) => void
  onToggleItem: (sourceId: string, item: BrowserOSImportItem) => void
}

function BatchReviewBubble({
  bubble,
  className,
  onSetDestination,
  onToggleItem,
}: BatchReviewBubbleProps) {
  return (
    <div
      className={cn(
        BUBBLE,
        className,
        'flex w-[508px] max-w-full flex-col gap-3 pt-3.5 pb-4',
      )}
    >
      <p className="m-0 text-[16px] text-ink-2 leading-[22px]">
        Where your profiles will go:
      </p>
      <div className="flex flex-col gap-2.5">
        {bubble.rows.map((row) => {
          const isCurrent = row.destination?.kind === 'current'
          const chips = importChipsForItems(row.offeredItems)
          const destinationText = isCurrent
            ? `this profile (${bubble.currentProfileName})`
            : `new profile ${row.previewDestinationName || row.label}`
          return (
            <div
              key={row.sourceId}
              className="flex flex-col gap-2 rounded-2xl border border-border-2 bg-card px-3.5 py-3"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex min-w-0 flex-col gap-0.5">
                  <div className="flex flex-wrap items-center gap-1.5 text-[15px] leading-[21px]">
                    <span className="font-semibold text-ink-deep">
                      {row.label}
                    </span>
                    <span aria-hidden className="text-ink-4">
                      →
                    </span>
                    <span className="text-ink-2">{destinationText}</span>
                    {row.isManaged && (
                      <span className="rounded-full bg-amber-tint px-2 py-0.5 font-medium text-[11px] text-amber leading-[15px]">
                        Managed
                      </span>
                    )}
                  </div>
                  {row.accountName && (
                    <span className="truncate text-[12px] text-ink-3 leading-[16px]">
                      {row.accountName}
                    </span>
                  )}
                </div>
                {isCurrent ? (
                  <span className="shrink-0 rounded-full bg-accent-tint px-2.5 py-1 font-semibold text-[12px] text-primary leading-[16px]">
                    Your AI works in this one
                  </span>
                ) : (
                  bubble.editable &&
                  row.canSetCurrent && (
                    <button
                      type="button"
                      onClick={() =>
                        onSetDestination(row.sourceId, { kind: 'current' })
                      }
                      className="shrink-0 cursor-pointer rounded-full border border-border-strong bg-card-tint px-2.5 py-1 font-semibold text-[12px] text-ink-deep leading-[16px] transition-colors hover:border-primary hover:text-primary focus-visible:ring-4 focus-visible:ring-primary/25"
                    >
                      Use for AI
                    </button>
                  )
                )}
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                {chips.map((chip) => {
                  const on = row.selectedItems.includes(chip.item)
                  return (
                    <button
                      key={chip.item}
                      type="button"
                      aria-pressed={on}
                      disabled={!bubble.editable}
                      onClick={() => onToggleItem(row.sourceId, chip.item)}
                      className={cn(
                        'inline-flex h-8 items-center gap-1.5 whitespace-nowrap rounded-full border px-3 font-medium text-[14px] leading-[18px] outline-none transition-colors duration-150 focus-visible:ring-4 focus-visible:ring-primary/25 enabled:cursor-pointer',
                        on
                          ? 'border-ink-deep bg-ink-deep text-white'
                          : 'border-border-strong bg-card-tint text-ink-deep enabled:hover:border-ink-4',
                      )}
                    >
                      {on ? (
                        <Check
                          aria-hidden
                          className="size-3.5"
                          strokeWidth={2}
                        />
                      ) : (
                        <Plus
                          aria-hidden
                          className="size-3.5"
                          strokeWidth={1.8}
                        />
                      )}
                      {chip.label}
                    </button>
                  )
                })}
              </div>
              {bubble.editable && row.selectedItems.length === 0 && (
                <p className="m-0 text-[12px] text-amber leading-[16px]">
                  Pick at least one item to bring over.
                </p>
              )}
            </div>
          )
        })}
      </div>
      <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
        {SEPARATE_PROFILES_NOTE}
      </p>
      {bubble.sensitiveExcluded && (
        <p className="m-0 rounded-xl border border-border-2 bg-card/80 px-3 py-2 text-[13px] text-ink-2 leading-[19px]">
          {BATCH_EXCLUSION_NOTICE}
        </p>
      )}
    </div>
  )
}

function entryStatusMeta(status: BrowserOSImportSourceResultStatus): {
  readonly label: string
  readonly className: string
} {
  switch (status) {
    case 'queued':
      return { label: 'Waiting', className: 'bg-muted text-ink-3' }
    case 'importing':
      return { label: 'Importing…', className: 'bg-accent-tint text-primary' }
    case 'succeeded':
      return { label: 'Done', className: 'bg-green-tint text-green' }
    case 'partial':
      return {
        label: 'Partially copied',
        className: 'bg-amber-tint text-amber',
      }
    case 'failed':
      return { label: 'Failed', className: 'bg-red-tint text-red' }
    case 'cancelled':
      return { label: 'Cancelled', className: 'bg-muted text-ink-2' }
  }
}

function itemPillTone(status: BrowserOSImportItemResult['status']): string {
  switch (status) {
    case 'succeeded':
      return 'bg-green-tint text-green'
    case 'importing':
      return 'bg-accent-tint text-primary'
    case 'failed':
      return 'bg-red-tint text-red'
    case 'skipped':
      return 'bg-amber-tint text-amber'
    case 'empty':
    case 'cancelled':
    case 'pending':
      return 'bg-muted text-ink-3'
  }
}

function allItemsForEntry(
  entry: RunEntryView,
): readonly BrowserOSImportItemResult[] {
  return [
    ...entry.succeededItems,
    ...entry.emptyItems,
    ...entry.failedItems,
    ...entry.skippedItems,
    ...entry.cancelledItems,
    ...entry.pendingItems,
  ]
}

interface BatchProgressBubbleProps {
  bubble: Extract<ChatBubble, { kind: 'batchProgress' }>
  className?: string
}

function BatchProgressBubble({ bubble, className }: BatchProgressBubbleProps) {
  const { run } = bubble
  const activeNumber = Math.min(
    Math.max(1, run.progress.totalSources),
    run.progress.completedSources + 1,
  )
  const headline = run.cancelling
    ? 'Stopping import…'
    : run.progress.totalSources > 1
      ? `Bringing profiles over… Profile ${activeNumber} of ${run.progress.totalSources}`
      : 'Bringing them over…'
  const itemFraction =
    run.progress.totalItems > 0
      ? run.progress.finishedItems / run.progress.totalItems
      : 0
  const progressValue =
    run.progress.totalSources > 1
      ? Math.min(
          1,
          (run.progress.completedSources + itemFraction) /
            run.progress.totalSources,
        )
      : Math.min(1, itemFraction)

  return (
    <div
      role="status"
      className={cn(
        BUBBLE,
        className,
        'flex w-[508px] max-w-full flex-col gap-3 pt-3.5 pb-4',
      )}
    >
      <div className="flex flex-col gap-2">
        <span className="font-medium text-[17px] text-ink-deep leading-[23px]">
          {headline}
        </span>
        <span className="h-1 overflow-hidden rounded-sm bg-accent-tint-2">
          <span
            className="block h-full rounded-sm bg-primary transition-[width] duration-150 ease-linear"
            style={{ width: `${progressValue * 100}%` }}
          />
        </span>
      </div>
      <div className="flex flex-col gap-2">
        {run.entries.map((entry) => {
          const meta = entryStatusMeta(entry.status)
          const items = allItemsForEntry(entry)
          return (
            <div
              key={entry.sourceId}
              className="flex flex-col gap-1.5 rounded-xl border border-border-2 bg-card px-3 py-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[14px] leading-[20px]">
                  <span className="font-semibold text-ink-deep">
                    {entry.label}
                  </span>
                  {entry.destination?.profileName && (
                    <>
                      <span aria-hidden className="text-ink-4">
                        →
                      </span>
                      <span className="text-ink-2">
                        {entry.destination.profileName}
                      </span>
                    </>
                  )}
                </div>
                <span
                  className={cn(
                    'inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 font-medium text-[12px] leading-[16px]',
                    meta.className,
                  )}
                >
                  {entry.status === 'importing' && (
                    <LoaderCircle
                      aria-hidden
                      className="size-3 motion-safe:animate-spin"
                    />
                  )}
                  {meta.label}
                </span>
              </div>
              {entry.hasItemOutcomes && items.length > 0 && (
                <div className="flex flex-wrap gap-1.5">
                  {items.map((item) => (
                    <span
                      key={item.item}
                      className={cn(
                        'rounded-full px-2 py-0.5 font-medium text-[12px] leading-[16px]',
                        itemPillTone(item.status),
                      )}
                    >
                      {importItemLabel(item.item)}
                    </span>
                  ))}
                </div>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}

function summaryHeadline(run: ImportRunView): string {
  switch (run.status) {
    case 'succeeded':
      return run.summary.isAllEmpty
        ? 'Done. Nothing saved was found to bring over.'
        : 'Done. Your profiles are ready.'
    case 'partial':
      return run.summary.wasCancelled
        ? 'Import stopped. Some items were brought over.'
        : 'Brought over what I could.'
    case 'cancelled':
      return run.summary.hasRetainedInterruptedData
        ? 'Import stopped. Some data was kept.'
        : 'Import stopped before any data was kept.'
    case 'failed':
      return run.summary.hasRetainedInterruptedData
        ? 'Import did not finish. Some data was kept.'
        : 'I couldn’t bring them over.'
    case 'importing':
      return 'Bringing profiles over…'
  }
}

function summaryEntryStatusMeta(entry: RunEntryView): {
  readonly label: string
  readonly className: string
} {
  if (
    entry.isAllEmpty ||
    (entry.status === 'succeeded' && !entry.destinationRetained)
  ) {
    return { label: 'Nothing saved', className: 'bg-muted text-ink-3' }
  }
  if (
    (entry.status === 'failed' || entry.status === 'cancelled') &&
    entry.destinationRetained
  ) {
    return { label: 'Some data kept', className: 'bg-amber-tint text-amber' }
  }
  return entryStatusMeta(entry.status)
}

function summaryDestinationBadge(entry: RunEntryView): string | null {
  if (!entry.destination) return null
  if (entry.destination.kind === 'current') return 'This profile'
  return entry.destinationRetained ? 'New profile' : 'Not created'
}

function formatRetainedItem(item: BrowserOSImportItemResult): string {
  const label = importItemLabel(item.item)
  if (item.importedCount && item.importedCount > 0) {
    return `${label} (${item.importedCount})`
  }
  return label
}

function BatchSummaryEntryCard({
  entry,
  showSubsetRetry,
  onToggleRetrySource,
}: {
  entry: RunEntryView
  showSubsetRetry: boolean
  onToggleRetrySource: (sourceId: string) => void
}) {
  const meta = summaryEntryStatusMeta(entry)
  const destinationBadge = summaryDestinationBadge(entry)
  const problemItems = [...entry.failedItems, ...entry.skippedItems]
  const isInterrupted =
    entry.status === 'failed' || entry.status === 'cancelled'
  const showNoProfileCreated =
    entry.destination?.kind === 'new' && !entry.destinationRetained
  const isAllDestinationUnavailable =
    Boolean(entry.error) &&
    entry.failedItems.length > 0 &&
    entry.skippedItems.length === 0 &&
    entry.failedItems.every((item) => item.reason === 'destination_unavailable')
  const unretainedCancelled = entry.cancelledItems.filter(
    (item) => (item.importedCount ?? 0) === 0,
  )
  const retainedCancelled = !isInterrupted
    ? entry.cancelledItems.filter((item) => (item.importedCount ?? 0) > 0)
    : []

  return (
    <div className="flex flex-col gap-1.5 rounded-2xl border border-border-2 bg-card px-3.5 py-3 text-[14px] leading-[20px]">
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {showSubsetRetry && entry.retryable && (
            <label className="relative inline-flex shrink-0 cursor-pointer items-center justify-center rounded-md has-focus-visible:ring-4 has-focus-visible:ring-primary/25">
              <input
                type="checkbox"
                checked={entry.retrySelected}
                aria-label={`Include ${entry.label} in retry`}
                onChange={() => onToggleRetrySource(entry.sourceId)}
                className="sr-only"
              />
              <span
                aria-hidden
                className={cn(
                  'flex size-5 items-center justify-center rounded-md border-[1.5px] transition-colors',
                  entry.retrySelected
                    ? 'border-primary bg-primary text-white'
                    : 'border-border-strong bg-card',
                )}
              >
                {entry.retrySelected && (
                  <Check className="size-3.5" strokeWidth={2.5} />
                )}
              </span>
            </label>
          )}
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <span className="font-semibold text-ink-deep">{entry.label}</span>
            {entry.destination?.profileName && (
              <>
                <span aria-hidden className="text-ink-4">
                  →
                </span>
                <span className="text-ink-2">
                  {entry.destination.profileName}
                </span>
              </>
            )}
            {destinationBadge && (
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-ink-3 leading-[15px]">
                {destinationBadge}
              </span>
            )}
          </div>
        </div>
        <span
          className={cn(
            'shrink-0 rounded-full px-2 py-0.5 font-medium text-[12px] leading-[16px]',
            meta.className,
          )}
        >
          {meta.label}
        </span>
      </div>

      {entry.succeededItems.length > 0 && (
        <p className="m-0 text-[13px] text-ink-2 leading-[19px]">
          Copied:{' '}
          {entry.succeededItems
            .map((item) => importItemLabel(item.item))
            .join(', ')}
        </p>
      )}

      {(entry.isAllEmpty ||
        (entry.status === 'succeeded' && !entry.destinationRetained)) && (
        <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
          Nothing saved in this profile to bring over.
        </p>
      )}

      {!entry.isAllEmpty && entry.emptyItems.length > 0 && (
        <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
          Nothing saved:{' '}
          {entry.emptyItems
            .map((item) => importItemLabel(item.item))
            .join(', ')}
        </p>
      )}

      {isInterrupted && entry.destinationRetained && (
        <p className="m-0 text-[13px] text-amber leading-[19px]">
          Did not finish. Some data was kept
          {entry.retainedInterruptedItems.length > 0
            ? `: ${entry.retainedInterruptedItems.map(formatRetainedItem).join(', ')}.`
            : '.'}
        </p>
      )}

      {entry.error?.message && (
        <p className="m-0 text-[13px] text-red leading-[19px]">
          {entry.error.message}
        </p>
      )}

      {!isAllDestinationUnavailable &&
        problemItems.map((item) => (
          <p
            key={`${item.item}:${item.status}`}
            className="m-0 text-[13px] text-amber leading-[19px]"
          >
            {importItemLabel(item.item)}:{' '}
            {item.importedCount && item.importedCount > 0
              ? `Did not finish (${item.importedCount} kept). ${itemReasonCopy(item.reason, item.item)}`
              : itemReasonCopy(item.reason, item.item)}
          </p>
        ))}

      {retainedCancelled.map((item) => (
        <p
          key={`${item.item}:cancelled-retained`}
          className="m-0 text-[13px] text-amber leading-[19px]"
        >
          {importItemLabel(item.item)}: Did not finish ({item.importedCount}{' '}
          kept).
        </p>
      ))}

      {unretainedCancelled.length > 0 && (
        <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
          Cancelled:{' '}
          {unretainedCancelled
            .map((item) => importItemLabel(item.item))
            .join(', ')}
        </p>
      )}

      {showNoProfileCreated && (
        <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
          No profile was created.
        </p>
      )}

      {entry.needsManualSignIn && (
        <p className="m-0 text-[13px] text-ink-2 leading-[19px]">
          Sign in to your accounts directly in{' '}
          {entry.destination?.profileName || 'this profile'}.
        </p>
      )}
    </div>
  )
}

interface BatchSummaryBubbleProps {
  bubble: Extract<ChatBubble, { kind: 'batchSummary' }>
  className?: string
  onToggleRetrySource: (sourceId: string) => void
}

function BatchSummaryBubble({
  bubble,
  className,
  onToggleRetrySource,
}: BatchSummaryBubbleProps) {
  const { run } = bubble
  const showSubsetRetry = run.summary.retryableSourceIds.length >= 2

  return (
    <div
      className={cn(
        BUBBLE,
        className,
        'flex w-[508px] max-w-full flex-col gap-3 pt-3.5 pb-4',
      )}
    >
      <p className="m-0 font-semibold text-[18px] text-ink-deep leading-[25px]">
        {summaryHeadline(run)}
      </p>
      <div className="flex flex-col gap-2">
        {run.entries.map((entry) => (
          <BatchSummaryEntryCard
            key={entry.sourceId}
            entry={entry}
            showSubsetRetry={showSubsetRetry}
            onToggleRetrySource={onToggleRetrySource}
          />
        ))}
      </div>

      {bubble.rejectionMessage && (
        <p
          role="alert"
          className="m-0 rounded-xl border border-amber/30 bg-amber-tint/70 px-3 py-2 text-[13px] text-ink-deep leading-[19px]"
        >
          {bubble.rejectionMessage}
        </p>
      )}

      {run.summary.batchExcludedSensitiveData && (
        <p className="m-0 rounded-xl border border-border-2 bg-card/80 px-3 py-2 text-[13px] text-ink-2 leading-[19px]">
          {BATCH_EXCLUSION_NOTICE}
        </p>
      )}

      {run.summary.createdNewProfileCount > 0 && (
        <p className="m-0 text-[13px] text-ink-3 leading-[19px]">
          {NEW_PROFILES_MENU_NOTE}
        </p>
      )}
    </div>
  )
}
