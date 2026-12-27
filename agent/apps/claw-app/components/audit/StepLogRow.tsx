/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Single row and on-demand script source panel inside StepLogDialog.
 * Uses useIsPresent() so script source unmounts immediately when the parent
 * modal starts its exit animation rather than lingering in the DOM or cache.
 */

import { FileCode2, Globe } from 'lucide-react'
import { useIsPresent, useReducedMotion } from 'motion/react'
import { lazy, Suspense, useEffect, useRef } from 'react'
import { CodeBlock } from '@/components/agents/code-block'
import { Button } from '@/components/motion/button/base'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleIndicator,
  CollapsibleTrigger,
} from '@/components/motion/collapsible'
import {
  describeStep,
  isBehindTheScenes,
  stepResultMeta,
} from '@/lib/step-sentences'
import { cn } from '@/lib/utils'
import { type ToolDispatchRow, useRunSource } from '@/modules/api/audit.hooks'
import {
  type ChildScriptNotice,
  dispatchOutcome,
  formatStepDuration,
  isTopLevelRun,
  otherRunArgs,
  preciseOffset,
  runSourceErrorMessage,
} from './step-log.helpers'

const FormattedRunScript = lazy(() => import('./FormattedRunScript'))

interface StepLogRowProps {
  row: ToolDispatchRow
  formatScript: boolean
  startedAt: number
  open: boolean
  focusSeq: number | undefined
  childScriptNotice: ChildScriptNotice | null
  onOpenChange: (open: boolean) => void
  onJumpToParent: (parent: ToolDispatchRow) => void
}

export function StepLogRow({
  row,
  formatScript,
  startedAt,
  open,
  focusSeq,
  childScriptNotice,
  onOpenChange,
  onJumpToParent,
}: StepLogRowProps) {
  const reduce = useReducedMotion() ?? false
  const isPresent = useIsPresent()
  const triggerRef = useRef<HTMLButtonElement>(null)
  const hidden = isBehindTheScenes(row)
  const run = isTopLevelRun(row)
  const outcome = dispatchOutcome(row)
  const argsForDetails = run
    ? otherRunArgs(row.argsJson)
    : childScriptNotice
      ? undefined
      : row.argsJson
  const details = [argsForDetails, stepResultMeta(row)]
    .filter((json): json is string => Boolean(json))
    .map(prettyJson)
    .join('\n\n')

  useEffect(() => {
    if (focusSeq === undefined) return
    const trigger = triggerRef.current
    if (!trigger) return
    trigger.scrollIntoView?.({
      behavior: reduce ? 'auto' : 'smooth',
      block: 'nearest',
    })
    trigger.focus()
  }, [focusSeq, reduce])

  return (
    <Collapsible
      open={open}
      onOpenChange={onOpenChange}
      className={cn('rounded-md', open && 'bg-bg-canvas')}
    >
      <CollapsibleTrigger
        ref={triggerRef}
        className="grid w-full grid-cols-[64px_minmax(0,auto)_minmax(0,1fr)_auto_16px] items-center gap-3 rounded-md px-3 py-2.5 text-left outline-none hover:bg-bg-canvas focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className="font-mono text-[12.5px] text-ink-3 tabular-nums">
          {preciseOffset(row.createdAt, startedAt)}
        </span>
        <span className="truncate rounded-md bg-bg-sunken px-1.5 py-0.5 font-mono text-[12px] text-ink-2">
          {row.toolName}
        </span>
        <span
          className={cn(
            'min-w-0 text-[14px]',
            outcome === 'failed' ? 'text-pretty' : 'truncate',
            outcome === 'failed'
              ? 'text-red-ink'
              : hidden
                ? 'text-ink-3'
                : 'text-cyanotype-ink',
          )}
        >
          {describeStep(row)}
          {outcome === 'failed' ? (
            <span className="ml-2 rounded bg-red-tint px-1.5 py-0.5 font-medium text-[11.5px] text-red-ink">
              Failed
            </span>
          ) : outcome === 'cancelled' ? (
            <span className="ml-2 rounded bg-bg-sunken px-1.5 py-0.5 font-medium text-[11.5px] text-ink-3">
              Cancelled
            </span>
          ) : null}
          {hidden ? (
            <span className="ml-2 text-[12px] text-ink-3">
              behind the scenes
            </span>
          ) : null}
        </span>
        <span className="font-mono text-[12.5px] text-ink-3 tabular-nums">
          {formatStepDuration(row.durationMs)}
        </span>
        <CollapsibleIndicator />
      </CollapsibleTrigger>
      <CollapsibleContent contentClassName="flex flex-col gap-2.5 px-3 pb-3">
        {row.url ? (
          <p className="flex items-center gap-2 text-[13.5px] text-ink-2">
            <Globe aria-hidden className="size-[14px] shrink-0" />
            <span className="truncate">{row.title || row.url}</span>
          </p>
        ) : null}
        {run && open && isPresent ? (
          <RunSource row={row} formatScript={formatScript} />
        ) : null}
        {childScriptNotice ? (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border-2 bg-card px-3 py-2 text-[13.5px] text-ink-2">
            <span>{childScriptNotice.message}</span>
            {childScriptNotice.kind === 'linked' ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onJumpToParent(childScriptNotice.parent)}
                className="h-7 shrink-0 px-2.5 font-semibold text-[12.5px]"
              >
                <FileCode2 aria-hidden className="size-3.5" />
                View run script
              </Button>
            ) : null}
          </div>
        ) : null}
        {details ? (
          <CodeBlock
            code={details}
            language="json"
            maxHeight={280}
            copyable
            copyLabel="Copy details"
          />
        ) : run || childScriptNotice ? null : (
          <p className="text-[13.5px] text-ink-3">No details were recorded.</p>
        )}
      </CollapsibleContent>
    </Collapsible>
  )
}

/** The copy action belongs to the original text, separate from the JSON metadata. */
function RunSource({
  row,
  formatScript,
}: {
  row: ToolDispatchRow
  formatScript: boolean
}) {
  const { data, error, isPending, isFetching, isError, refetch } = useRunSource(
    {
      variables: { sessionId: row.sessionId, dispatchId: row.dispatchId },
    },
  )
  // Check pending and error before retained data so a denied revalidation
  // clears access to stale source and exposes Retry.
  if (isPending || (isError && isFetching)) {
    return <p className="text-[13.5px] text-ink-3">Loading script…</p>
  }
  if (isError) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border-2 bg-card px-3 py-2 text-[13.5px] text-ink-2">
        <span>{runSourceErrorMessage(error)}</span>
        <Button
          variant="ghost"
          size="sm"
          onClick={() => void refetch()}
          className="h-7 shrink-0 px-2.5 font-semibold text-[12.5px]"
        >
          Retry
        </Button>
      </div>
    )
  }
  if (data != null) {
    const original = (
      <CodeBlock
        filename="Browser script"
        code={data}
        language="text"
        copyable
        copyLabel="Copy script"
      />
    )
    if (!formatScript) return original
    return (
      <Suspense fallback={original}>
        <FormattedRunScript source={data} />
      </Suspense>
    )
  }
  return (
    <p className="text-[13.5px] text-ink-3">
      Script source was not saved for this run. Older tasks, withheld scripts,
      and oversized runs have no saved copy.
    </p>
  )
}

function prettyJson(json: string): string {
  try {
    return JSON.stringify(JSON.parse(json), null, 2)
  } catch {
    return json
  }
}
