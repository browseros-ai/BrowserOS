/**
 * How a graded attempt ends (design §5). Incomplete means our side failed and nothing else: it has
 * no score, is left out of the mean and is named. Everything the agent did, or ran out of time to
 * do, is judged on the evidence it left.
 */

import type {
  AttemptRecord,
  LeakCheck,
  NeoRunLine,
  Status,
  TrajectoryStep,
} from '../types'

/** What came of asking the judge. `refused` is the spend cap; `failed` is everything else. */
export type JudgeOutcome = 'judged' | 'refused' | 'failed'

export interface StatusFacts {
  readonly attempt: AttemptRecord
  readonly steps: readonly TrajectoryStep[]
  readonly runs: readonly NeoRunLine[]
  readonly leak: LeakCheck
  /** Null while the judge has not been asked. */
  readonly judge: JudgeOutcome | null
}

/** The attempt's status, or null when only the judge can settle it. */
export function decideStatus(
  facts: StatusFacts & { readonly judge: JudgeOutcome },
): Status
export function decideStatus(facts: StatusFacts): Status | null
export function decideStatus(facts: StatusFacts): Status | null {
  const { reason } = facts.attempt
  switch (reason) {
    case 'neo_down':
    case 'model_error':
    case 'spend_cap':
    case 'interrupted':
      return `incomplete:${reason}`
  }
  if (recordsMissing(facts)) return 'incomplete:records_missing'
  if (facts.leak.leaked) return 'invalid_leak'
  switch (facts.judge) {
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

/**
 * Whether some step's run record is absent. Leak rule 1 reads the addresses in those records, so an
 * attempt without all of them cannot be called clean. A step whose run has no line at all counts:
 * that is what an evidence pass that never ran leaves behind.
 */
function recordsMissing({ steps, runs }: StatusFacts): boolean {
  const recorded = new Set(
    runs.flatMap((run) => (run.kind === 'run' ? [run.runId] : [])),
  )
  return (
    runs.some((run) => run.kind === 'missing') ||
    steps.some((step) => step.runId !== null && !recorded.has(step.runId))
  )
}
