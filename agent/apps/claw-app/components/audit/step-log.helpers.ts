/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Pure formatting and parent-run correlation helpers for the local step log.
 * Keeps child-to-parent linking strict by (sessionId, dispatchKey) so UI code
 * never guesses a parent script from row order or timestamps.
 */

import { describeStep, isSdkRun, stepResultMeta } from '@/lib/step-sentences'
import type { ToolDispatchRow } from '@/modules/api/audit.hooks'
import { ApiResponseError } from '@/modules/api/client'

type DispatchOutcome = 'ok' | 'failed' | 'cancelled'

type ParentRunEntry = ToolDispatchRow | 'ambiguous'

type ParentRunIndex = ReadonlyMap<string, ParentRunEntry>

export type ChildScriptNotice =
  | {
      readonly kind: 'linked'
      readonly parent: ToolDispatchRow
      readonly message: string
    }
  | {
      readonly kind: 'unavailable'
      readonly reason: 'missing' | 'ambiguous'
      readonly message: string
    }

const SDK_CHILD_LINKED_MESSAGE =
  'Step inputs are not recorded separately for browser scripts. Inspect the parent script to see what ran.'

const SDK_CHILD_MISSING_MESSAGE =
  'Step inputs are not recorded separately for browser scripts, and the parent script is not in this log.'

const SDK_CHILD_AMBIGUOUS_MESSAGE =
  'Step inputs are not recorded separately for browser scripts, and more than one parent run matches this step.'

/** "1:05.42" from the start of the task, precise enough to tell close steps apart. */
export function preciseOffset(at: number, startedAt: number): string {
  const centis = Math.max(0, Math.floor((at - startedAt) / 10))
  const minutes = Math.floor(centis / 6000)
  const seconds = Math.floor((centis % 6000) / 100)
  const rest = centis % 100
  return `${minutes}:${String(seconds).padStart(2, '0')}.${String(rest).padStart(2, '0')}`
}

/** "260 ms" under a second, "1.2 s" above it, nothing when it was not measured. */
export function formatStepDuration(ms: number | undefined | null): string {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return ''
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`
}

/** One log entry as plain text for copying: time, tool, sentence, then its details. */
export function logEntryText(row: ToolDispatchRow, startedAt: number): string {
  const head = [
    preciseOffset(row.createdAt, startedAt),
    row.toolName,
    describeStep(row),
    formatStepDuration(row.durationMs),
  ]
    .filter(Boolean)
    .join('  ')
  return [head, row.url, row.argsJson, stepResultMeta(row)]
    .filter(Boolean)
    .join('\n')
}

/** Top-level `run` dispatches are the only rows eligible for local run-source lookup. */
export function isTopLevelRun(row: ToolDispatchRow): boolean {
  return row.toolName === 'run' && row.parentDispatchId == null
}

/** Exact single-element placeholder written for every projected SDK child operation. */
export function isRedactedArgsPlaceholder(
  argsJson: string | undefined,
): boolean {
  if (!argsJson) return false
  try {
    const parsed: unknown = JSON.parse(argsJson)
    return (
      Array.isArray(parsed) && parsed.length === 1 && parsed[0] === '[redacted]'
    )
  } catch {
    return false
  }
}

function parentRunKey(sessionId: string, dispatchKey: string): string {
  return `${sessionId}\0${dispatchKey}`
}

/**
 * Index top-level `run` rows by `(sessionId, dispatchKey)` across the full session list.
 * Duplicate keys mark the entry ambiguous so callers refuse to guess which run owns a child.
 */
export function indexParentRuns(
  dispatches: readonly ToolDispatchRow[],
): ParentRunIndex {
  const index = new Map<string, ParentRunEntry>()
  for (const row of dispatches) {
    if (!isTopLevelRun(row) || !row.dispatchKey) continue
    const key = parentRunKey(row.sessionId, row.dispatchKey)
    index.set(key, index.has(key) ? 'ambiguous' : row)
  }
  return index
}

/**
 * Resolves the child-step notice for projected SDK actions whose arguments are the exact
 * `["[redacted]"]` placeholder. Real argument arrays, partial redactions, and catalog
 * children under a non-SDK run return `null` so their recorded arguments remain verbatim.
 */
export function describeChildScriptLink(
  row: ToolDispatchRow,
  parents: ParentRunIndex,
): ChildScriptNotice | null {
  if (!row.parentDispatchId || !isRedactedArgsPlaceholder(row.argsJson)) {
    return null
  }
  const match = parents.get(parentRunKey(row.sessionId, row.parentDispatchId))
  if (match === 'ambiguous') {
    return {
      kind: 'unavailable',
      reason: 'ambiguous',
      message: SDK_CHILD_AMBIGUOUS_MESSAGE,
    }
  }
  if (!match) {
    return {
      kind: 'unavailable',
      reason: 'missing',
      message: SDK_CHILD_MISSING_MESSAGE,
    }
  }
  if (!isSdkRun(match)) return null
  return {
    kind: 'linked',
    parent: match,
    message: SDK_CHILD_LINKED_MESSAGE,
  }
}

/**
 * Strips the audit redaction marker `code: "[redacted]"` for display on top-level runs
 * while keeping sibling options visible and leaving the underlying row intact for Copy all.
 */
export function otherRunArgs(json: string | undefined): string | undefined {
  if (!json) return
  try {
    const parsed: unknown = JSON.parse(json)
    if (
      typeof parsed !== 'object' ||
      parsed === null ||
      Array.isArray(parsed) ||
      !('code' in parsed) ||
      parsed.code !== '[redacted]'
    ) {
      return json
    }
    const rest = Object.fromEntries(
      Object.entries(parsed).filter(([key]) => key !== 'code'),
    )
    return Object.keys(rest).length ? JSON.stringify(rest) : undefined
  } catch {
    return json
  }
}

/** Outcome of a single recorded dispatch from its result metadata. */
export function dispatchOutcome(row: ToolDispatchRow): DispatchOutcome {
  if (!row.resultMeta) return 'ok'
  try {
    const meta: unknown = JSON.parse(row.resultMeta)
    if (typeof meta !== 'object' || meta === null || Array.isArray(meta)) {
      return 'ok'
    }
    if (
      ('cancelled' in meta && meta.cancelled === true) ||
      ('cancellationKind' in meta &&
        meta.cancellationKind === 'cockpit.operator-cancelled')
    ) {
      return 'cancelled'
    }
    if ('isError' in meta && meta.isError === true) return 'failed'
    return 'ok'
  } catch {
    return 'ok'
  }
}

/** User-facing load failure copy for the local run-source endpoint. */
export function runSourceErrorMessage(error: unknown): string {
  if (error instanceof ApiResponseError) {
    if (error.response.status === 404) {
      return 'This server does not support script viewing yet. Update or restart Neo and try again.'
    }
    if (error.response.status === 403) {
      return 'Script source is only available in the local BrowserOS Neo extension.'
    }
  }
  return 'Could not load the script.'
}
