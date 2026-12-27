/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Local-only full step log modal with on-demand script source inspection.
 * Scripts are never fetched on page load, modal open (except single-run View script),
 * or child expansion, and expanded state clears immediately on close or session change.
 */

import type { SessionSummary } from '@browseros/claw-api'
import { ChevronsDownUp, ChevronsUpDown, List } from 'lucide-react'
import { useCallback, useLayoutEffect, useRef, useState } from 'react'
import { CopyButton } from '@/components/copy/CopyButton'
import { Button } from '@/components/motion/button/base'
import {
  CenterMorphModal,
  CenterMorphModalContent,
  CenterMorphModalTrigger,
} from '@/components/motion/center-morph-modal'
import { Tabs, TabsList, TabsTrigger } from '@/components/motion/tabs'
import { isBehindTheScenes, repeatedScriptFailures } from '@/lib/step-sentences'
import type { ToolDispatchRow } from '@/modules/api/audit.hooks'
import { StepLogRow } from './StepLogRow'
import {
  describeChildScriptLink,
  indexParentRuns,
  isTopLevelRun,
  logEntryText,
  preciseOffset,
} from './step-log.helpers'

interface StepLogDialogProps {
  session: SessionSummary
  dispatches: readonly ToolDispatchRow[]
  /** Controlled open state. Omit to let the built-in trigger manage open and close. */
  open?: boolean
  /** Tab to land on when opened. Defaults to `'all'`. */
  initialFilter?: 'all' | 'scripts'
  onOpenChange?: (open: boolean) => void
  /** Hide the built-in trigger when external buttons own opening the dialog. */
  hideTrigger?: boolean
}

type Filter = 'all' | 'main' | 'scripts'

interface FocusTarget {
  readonly dispatchId: number
  readonly seq: number
}

interface DialogViewState {
  readonly filter: Filter
  readonly openIds: ReadonlySet<number>
  readonly focusTarget: FocusTarget | null
}

const CLOSED_VIEW_STATE: DialogViewState = {
  filter: 'all',
  openIds: new Set(),
  focusTarget: null,
}

const END_LABEL: Record<SessionSummary['status'], string> = {
  live: 'Still running',
  done: 'Task finished',
  cancelled: 'You stopped the task',
  failed: 'Task didn’t finish',
}

function initialOpenState(
  initialFilter: 'all' | 'scripts',
  runs: readonly ToolDispatchRow[],
): DialogViewState {
  if (initialFilter === 'scripts' && runs.length > 0) {
    if (runs.length === 1) {
      const only = runs[0]
      return {
        filter: 'scripts',
        openIds: new Set([only.dispatchId]),
        focusTarget: { dispatchId: only.dispatchId, seq: 1 },
      }
    }
    return {
      filter: 'scripts',
      openIds: new Set(),
      focusTarget: null,
    }
  }
  return CLOSED_VIEW_STATE
}

/** Every recorded call with its exact details, opened on purpose from the task page. */
export function StepLogDialog({
  session,
  dispatches,
  open: controlledOpen,
  initialFilter = 'all',
  onOpenChange,
  hideTrigger = false,
}: StepLogDialogProps) {
  const runs = dispatches.filter(isTopLevelRun)
  const [internalOpen, setInternalOpen] = useState(false)
  const controlled = controlledOpen !== undefined
  const isOpen = controlled ? controlledOpen : internalOpen

  const [view, setView] = useState<DialogViewState>(() =>
    isOpen ? initialOpenState(initialFilter, runs) : CLOSED_VIEW_STATE,
  )
  const [prevSessionId, setPrevSessionId] = useState(session.sessionId)
  const [prevOpen, setPrevOpen] = useState(isOpen)

  // Reset synchronously during render so RunSource never mounts for a stale
  // dispatchId across sessions or lingers after close.
  if (prevSessionId !== session.sessionId) {
    setPrevSessionId(session.sessionId)
    setPrevOpen(isOpen)
    setView(
      !prevOpen && isOpen
        ? initialOpenState(initialFilter, runs)
        : CLOSED_VIEW_STATE,
    )
  } else if (prevOpen !== isOpen) {
    setPrevOpen(isOpen)
    setView(isOpen ? initialOpenState(initialFilter, runs) : CLOSED_VIEW_STATE)
  }

  // Keep CenterMorphModal's onOpenChange reference stable so internal row toggles
  // do not re-run the modal focus effect.
  const openChangeRef = useRef({ controlled, onOpenChange })
  useLayoutEffect(() => {
    openChangeRef.current = { controlled, onOpenChange }
  })
  const handleOpenChange = useCallback((next: boolean) => {
    if (!openChangeRef.current.controlled) setInternalOpen(next)
    openChangeRef.current.onOpenChange?.(next)
  }, [])

  const activeFilter: Filter =
    view.filter === 'scripts' && runs.length === 0 ? 'all' : view.filter
  const repeated = repeatedScriptFailures(dispatches)
  const main = dispatches.filter(
    (row) => !repeated.has(row) && !isBehindTheScenes(row),
  )
  const rows =
    activeFilter === 'scripts'
      ? runs
      : activeFilter === 'main'
        ? main
        : dispatches
  const parentRuns = indexParentRuns(dispatches)
  const allOpen =
    rows.length > 0 && rows.every((row) => view.openIds.has(row.dispatchId))

  const setRowOpen = (dispatchId: number, open: boolean) =>
    setView((previous) => {
      const next = new Set(previous.openIds)
      if (open) next.add(dispatchId)
      else next.delete(dispatchId)
      return { ...previous, openIds: next }
    })

  const jumpToParent = (parent: ToolDispatchRow) => {
    const parentVisible = rows.some(
      (row) => row.dispatchId === parent.dispatchId,
    )
    setView((previous) => {
      const openIds = previous.openIds.has(parent.dispatchId)
        ? previous.openIds
        : new Set(previous.openIds).add(parent.dispatchId)
      return {
        filter: parentVisible ? previous.filter : 'all',
        openIds,
        focusTarget: {
          dispatchId: parent.dispatchId,
          seq: (previous.focusTarget?.seq ?? 0) + 1,
        },
      }
    })
  }

  return (
    <CenterMorphModal open={isOpen} onOpenChange={handleOpenChange}>
      {hideTrigger ? null : (
        <CenterMorphModalTrigger>
          <Button
            variant="secondary"
            size="sm"
            className="h-[34px] font-semibold text-[13.5px]"
          >
            <List aria-hidden className="size-[15px]" />
            Show the full step log
          </Button>
        </CenterMorphModalTrigger>
      )}
      <CenterMorphModalContent
        ariaLabel="Full step log"
        showCloseButton
        // Portaled outside the task page's ph-no-capture wrapper, so it blocks
        // its own private content from session recordings.
        className="ph-no-capture max-w-[920px] border-border-2 bg-card"
      >
        <div className="flex max-h-[min(820px,calc(100dvh-64px))] flex-col">
          <header className="flex flex-col gap-1 px-6 pt-6 pr-16 pb-4">
            <h2 className="font-bold text-[20px] text-cyanotype-ink tracking-[-0.015em]">
              Full step log
            </h2>
            <p className="text-[14px] text-ink-2">
              Expand a step to see its details. Copy scripts individually. Copy
              all keeps scripts redacted.
            </p>
          </header>
          <div className="flex flex-wrap items-center gap-2 border-border-2 border-y bg-bg-canvas px-6 py-2.5">
            <Tabs
              variant="segment"
              value={activeFilter}
              onValueChange={(value) => {
                if (
                  value === 'all' ||
                  value === 'main' ||
                  value === 'scripts'
                ) {
                  setView((previous) => ({ ...previous, filter: value }))
                }
              }}
            >
              <TabsList aria-label="Which steps">
                <TabsTrigger value="all">
                  All steps · {dispatches.length}
                </TabsTrigger>
                <TabsTrigger value="main">
                  Main steps · {main.length}
                </TabsTrigger>
                {runs.length > 0 ? (
                  <TabsTrigger value="scripts">
                    Scripts · {runs.length}
                  </TabsTrigger>
                ) : null}
              </TabsList>
            </Tabs>
            <span className="flex-1" />
            <Button
              variant="ghost"
              size="sm"
              onClick={() =>
                setView((previous) => ({
                  ...previous,
                  openIds: allOpen
                    ? new Set()
                    : new Set(rows.map((row) => row.dispatchId)),
                }))
              }
              className="h-8 font-semibold text-[13px]"
            >
              {allOpen ? (
                <ChevronsDownUp aria-hidden className="size-[15px]" />
              ) : (
                <ChevronsUpDown aria-hidden className="size-[15px]" />
              )}
              {allOpen ? 'Collapse all' : 'Expand all'}
            </Button>
            <CopyButton
              text={rows
                .map((row) => logEntryText(row, session.startedAt))
                .join('\n\n')}
              label="Copy all"
              size="sm"
              className="h-8 font-semibold text-[13px]"
            />
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto px-3 py-2">
            {rows.map((row) => (
              <StepLogRow
                key={`${row.sessionId}:${row.dispatchId}`}
                row={row}
                formatScript={activeFilter !== 'main'}
                startedAt={session.startedAt}
                open={view.openIds.has(row.dispatchId)}
                focusSeq={
                  view.focusTarget?.dispatchId === row.dispatchId
                    ? view.focusTarget.seq
                    : undefined
                }
                childScriptNotice={describeChildScriptLink(row, parentRuns)}
                onOpenChange={(open) => setRowOpen(row.dispatchId, open)}
                onJumpToParent={jumpToParent}
              />
            ))}
            <p className="flex items-center gap-3 px-3 py-3 text-[14px] text-ink-2">
              <span aria-hidden className="size-2 rounded-full bg-ink-3" />
              <span className="font-mono text-[12.5px] text-ink-3 tabular-nums">
                {preciseOffset(
                  session.endedAt ?? Date.now(),
                  session.startedAt,
                )}
              </span>
              {END_LABEL[session.status]}
            </p>
          </div>
        </div>
      </CenterMorphModalContent>
    </CenterMorphModal>
  )
}
