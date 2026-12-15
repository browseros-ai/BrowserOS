/**
 * How a graded attempt ends. A leak decides it first. Then incomplete, which means our side failed and
 * nothing else: it has no score, is left out of the mean and is named. Everything else the agent did,
 * or ran out of time to do, is judged on the evidence it left.
 */

import type { Status, StopReason } from '../types'

/** What came of asking the judge. `refused` is the spend cap; `failed` is everything else. */
export type JudgeOutcome = 'judged' | 'refused' | 'failed'

export interface StatusFacts {
  readonly reason: StopReason
  readonly leaked: boolean
  /** Whether `missingRecords` found no gap. */
  readonly recordsWhole: boolean
  /** Null while the judge has not been asked. */
  readonly judge: JudgeOutcome | null
}

/** The attempt's status, or null when only the judge can settle it. */
export function decideStatus(
  facts: StatusFacts & { readonly judge: JudgeOutcome },
): Status
export function decideStatus(facts: StatusFacts): Status | null
export function decideStatus({
  reason,
  leaked,
  recordsWhole,
  judge,
}: StatusFacts): Status | null {
  // A leak is a known zero, and it counts in the mean. A failure after it must not take it out again.
  if (leaked) return 'invalid_leak'
  switch (reason) {
    case 'neo_down':
    case 'model_error':
    case 'spend_cap':
    case 'interrupted':
      return `incomplete:${reason}`
  }
  if (!recordsWhole) return 'incomplete:records_missing'
  switch (judge) {
    case null:
      return null
    case 'refused':
      return 'incomplete:spend_cap'
    case 'failed':
      return 'incomplete:judge_error'
    case 'judged':
      return reason === 'answered' ? 'scored' : `scored:${reason}`
  }
}
