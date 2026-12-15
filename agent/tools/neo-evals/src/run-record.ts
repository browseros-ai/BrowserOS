/**
 * The one rule for whether Neo kept a run's record whole. The evidence pass writes a line's `complete` by
 * it. It lives here, importing only types, so that the grader can hold saved lines to the same rule without
 * loading the Neo adapter: a re-grade must trust an old record no more than a new one.
 */

import type { RawRecord } from './neo/host-api'

/**
 * Whether Neo's record holds the whole run. Neo's own `complete` says the run ended and its
 * screenshot work finished, but a Neo that restarts marks the runs it cut off complete too. So a
 * record is also partial when Neo dropped operation events under disk pressure (`traceGaps`),
 * stopped or lost its store before the run's end was kept (status `interrupted`, or the restart
 * marker `codeWithheld`; the end is what records downloads and last screenshots), or lists fewer
 * operations than it counted. Values cut to Neo's storage bound (`resultTruncated`) leave a record
 * whole.
 */
export function recordWhole(raw: unknown): boolean {
  const record = (raw ?? {}) as RawRecord
  const gaps = typeof record.traceGaps === 'number' ? record.traceGaps : 0
  const counted =
    typeof record.operationCount === 'number' ? record.operationCount : 0
  return (
    record.complete === true &&
    gaps === 0 &&
    record.status !== 'interrupted' &&
    record.codeWithheld !== 'unavailable' &&
    operations(record).length >= counted
  )
}

/** The operations a record lists. */
export function operations(record: RawRecord): RawRecord[] {
  return Array.isArray(record.operations)
    ? record.operations.filter(
        (op): op is RawRecord => typeof op === 'object' && op !== null,
      )
    : []
}
