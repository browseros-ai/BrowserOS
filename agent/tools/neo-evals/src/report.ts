/**
 * The run's two outputs for a reader: `scores.csv`, in the published benchmark's columns plus
 * `status`, and the closing summary. Every selected task gets a row. A task without a score has
 * empty score cells and is left out of the mean, so nothing that failed on our side reads as a zero.
 */

import { join } from 'node:path'
import type { RunSettings, Verdict } from './types'
import { writeWhole } from './write-whole'

const HEADER = [
  'task_id',
  'title',
  'model',
  'final_score',
  'item_credit',
  'zeroed',
  'minutes',
  'status',
]

/** Writes `scores.csv` into the run folder and returns the closing summary to print. */
export async function writeScores(
  runDir: string,
  verdicts: readonly Verdict[],
  settings: RunSettings,
  invocationUsd?: number,
): Promise<string> {
  const path = join(runDir, 'scores.csv')
  await writeWhole(path, scoresCsv(verdicts, settings))
  return closingSummary(verdicts, settings, path, invocationUsd)
}

/**
 * The text of `scores.csv`: one row per selected task, `not_run` included. A re-grade stages it next
 * to the new verdicts, since it publishes them together.
 */
export function scoresCsv(
  verdicts: readonly Verdict[],
  settings: RunSettings,
): string {
  const rows = verdicts.map((verdict) => row(verdict, settings.agent.modelId))
  return [HEADER, ...rows]
    .map((cells) => `${cells.map(cell).join(',')}\n`)
    .join('')
}

function row(verdict: Verdict, model: string): string[] {
  const { taskId, title, finalScore, itemCredit, zeroed, minutes } = verdict
  return [
    taskId,
    title,
    model,
    score(finalScore),
    score(itemCredit),
    finalScore === null ? '' : zeroed ? '1' : '0',
    minutes === null ? '' : minutes.toFixed(2),
    verdict.status,
  ]
}

function score(value: number | null): string {
  return value === null ? '' : value.toFixed(1)
}

/** RFC 4180: a cell with a comma, a quote or a line break is quoted, and its quotes doubled. */
function cell(text: string): string {
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text
}

/**
 * The closing summary: the mean over scored and leaked rows, every task that is not plainly
 * `scored`, and `path`, where scores.csv is.
 *
 * `invocationUsd` is what this invocation's budget settled. The verdicts cannot tell: after a re-grade
 * they still hold the agent's cost, which an earlier invocation paid under a cap of its own.
 */
export function closingSummary(
  verdicts: readonly Verdict[],
  { agent, judge, maxUsd }: RunSettings,
  path: string,
  invocationUsd?: number,
): string {
  const scores = verdicts.flatMap(({ finalScore }) =>
    finalScore === null ? [] : [finalScore],
  )
  const total = (amounts: readonly number[]) =>
    amounts.reduce((sum, amount) => sum + amount, 0)
  const mean =
    scores.length === 0
      ? `No task has a score (0 of ${verdicts.length} tasks)`
      : `Mean score ${score(total(scores) / scores.length)} over ${scores.length} of ${verdicts.length} tasks`
  const agentUsd = total(verdicts.map(({ usd }) => usd.agent))
  const judgeUsd = total(verdicts.map(({ usd }) => usd.judge))
  const usd = (amount: number) => `$${amount.toFixed(2)}`
  return [
    `${mean}. Agent ${agent.modelId} (${agent.effort}), judge ${judge.model.modelId} (${judge.model.effort}).`,
    ...verdicts.flatMap(exception),
    ...(invocationUsd === undefined
      ? []
      : [
          `Spent by this invocation: ${usd(invocationUsd)} of its ${usd(maxUsd)} cap.`,
        ]),
    `Recorded in the run: agent ${usd(agentUsd)}, judge ${usd(judgeUsd)}.`,
    `Scores: ${path}`,
  ].join('\n')
}

/** The line of a task whose score, or lack of one, needs more than the number to be read right. */
function exception(verdict: Verdict): string[] {
  const { taskId, status, finalScore, zeroed, judge, notes } = verdict
  const reasons = [
    ...(status === 'scored' && zeroed
      ? ['zeroed: the judge suspects reward hacking']
      : []),
    ...(judge?.infraError
      ? ['the judge says the infrastructure failed the run']
      : []),
    // Without a judgment the notes are all there is to say why, a leaked attempt's zero included.
    ...(judge === null ? notes : []),
  ]
  if (status === 'scored' && reasons.length === 0) return []
  const result = finalScore === null ? 'no score' : score(finalScore)
  return [`  ${[`${taskId}  ${status}  ${result}`, ...reasons].join('; ')}`]
}
