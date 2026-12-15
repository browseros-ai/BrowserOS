/**
 * What one CLI invocation over a run folder shares, whether it runs the tasks (`runEval`) or grades
 * them again (`gradeRun`): the summary it returns, and the Ctrl-C and the log it defaults to.
 */

import type { Verdict } from './types'

/** Subscribes to Ctrl-C; returns the unsubscribe. */
export type InterruptSource = (onInterrupt: () => void) => () => void

/** SIGINT (Ctrl-C) and SIGTERM. While subscribed, neither kills the process: the invocation stops itself. */
export const processInterrupts: InterruptSource = (onInterrupt) => {
  process.on('SIGINT', onInterrupt)
  process.on('SIGTERM', onInterrupt)
  return () => {
    process.off('SIGINT', onInterrupt)
    process.off('SIGTERM', onInterrupt)
  }
}

export type StopCause = 'spend_cap' | 'interrupted' | 'neo_not_removed'

export interface RunSummary {
  readonly runDir: string
  readonly verdicts: readonly Verdict[]
  /** writeScores' closing summary; already logged. */
  readonly summary: string
  /** Settled spend of this invocation, agent and judge. */
  readonly usd: number
  /**
   * What cut it short. A run: the spend cap or a Neo left behind before the last task, or Ctrl-C at
   * any point, the last task included. A re-grade: Ctrl-C, or a judge call the cap refused. Null
   * when nothing did.
   */
  readonly stoppedBy: StopCause | null
}

export const printLine = (line: string) => process.stdout.write(`${line}\n`)

export const usd = (value: number) => `$${value.toFixed(2)}`
