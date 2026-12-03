/**
 * Whether an attempt's records add up: what lies in the task folder against what `attempt.json` counts.
 *
 * The leak check and the judge know an attempt only from these files. One with a gap in them can be
 * neither called clean nor scored fairly, so it is our failure, and no judge call is spent on it.
 */

import type { Attempt } from './evidence'

/** One note per kind of gap, naming the steps, the turns or the file. None means the records are whole. */
export function missingRecords(attempt: Attempt): string[] {
  const { record, steps, answer, tornLines } = attempt
  return [
    ...tornLines.map((line) => `cut off in the middle: ${line}`),
    ...inSteps(
      'no line in trajectory.jsonl',
      unlogged(
        record.steps,
        steps.map(({ step }) => step),
      ),
    ),
    ...missingReplies(attempt),
    ...missingRuns(attempt),
    ...(record.reason === 'answered' && !answer?.trim()
      ? ['answer.md is missing or empty']
      : []),
  ]
}

/** The numbers from 1 to `count` that no line carries. */
function unlogged(count: number, logged: readonly number[]): number[] {
  const numbers = new Set(logged)
  return Array.from({ length: count }, (_, index) => index + 1).filter(
    (number) => !numbers.has(number),
  )
}

/**
 * The agent counts a turn as it writes down its reply, an empty one too, so each turn has a line. A reply that
 * broke off has a line and counts as no turn: it shares the number of the reply asked again, or has the one
 * after the last. Only the number of lines can tell that such a line is gone. A model call that failed before
 * any word has neither.
 */
function missingReplies({ record, replies }: Attempt): string[] {
  const lines = replies?.length ?? 0
  // An older runner did not count the lines, and one before that kept no replies. Neither is a gap.
  const { replyLines = lines } = record
  const turns = replies
    ? unlogged(
        record.turns,
        replies.map(({ turn }) => turn),
      )
    : []
  return [
    ...miscounted(lines, replyLines),
    ...numbered('no line in replies.jsonl', 'turn', turns),
  ]
}

/** Null is a count that failed. Without a number, nothing can tell whether a line is gone. */
function miscounted(lines: number, counted: number | null): string[] {
  if (counted === null) {
    return ['the runner could not read replies.jsonl to count its lines']
  }
  if (lines === counted) return []
  return [
    `whole lines in replies.jsonl: ${lines}, but attempt.json counts ${counted}`,
  ]
}

function missingRuns({ record, steps, runs }: Attempt): string[] {
  const { evidence } = record
  if (evidence === null) return ["Neo's run records were never collected"]
  const recorded = new Set(runs.map(({ runId }) => runId))
  const unrecorded = steps
    .filter(({ runId }) => runId !== null && !recorded.has(runId))
    .map(({ step }) => step)
  const lost = evidence.runs - runs.length
  // No trajectory line carries the run id of step 0, the harness's own. Only the count can tell a line
  // that is gone from a run that Neo never started, which has no record to miss.
  if (lost > 0 && !runs.some(({ step }) => step === 0)) unrecorded.unshift(0)
  return [
    ...(lost > 0
      ? [`neo-runs.jsonl has ${runs.length} of its ${evidence.runs} lines`]
      : []),
    ...inSteps('no line in neo-runs.jsonl', unrecorded),
    ...inSteps(
      'Neo could not hand over its run record',
      runs.flatMap((run) => (run.kind === 'missing' ? [run.step] : [])),
    ),
    ...inSteps(
      "Neo's run record is not whole",
      runs.flatMap((run) =>
        run.kind === 'run' && !run.complete ? [run.step] : [],
      ),
    ),
  ]
}

/** The note with its steps, or no note when there are none. */
export function inSteps(note: string, steps: readonly number[]): string[] {
  // Step 0 can have two runs: the harness opens the start page again when the first try fails.
  return numbered(note, 'step', [...new Set(steps)])
}

function numbered(
  note: string,
  unit: 'step' | 'turn',
  numbers: readonly number[],
): string[] {
  if (numbers.length === 0) return []
  return [
    `${note}: ${unit}${numbers.length === 1 ? '' : 's'} ${numbers.join(', ')}`,
  ]
}
