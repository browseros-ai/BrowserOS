/** STUB (phase 0): worker C replaces this file. The signature is the contract. */

import type { RunSettings, Verdict } from './types'

/**
 * Writes `scores.csv` (one row per selected task, `not_run` included) and returns the closing
 * summary to print: the mean over scored and leaked rows, and every task that is not plainly `scored`.
 */
export async function writeScores(
  _runDir: string,
  _verdicts: readonly Verdict[],
  _settings: RunSettings,
): Promise<string> {
  throw new Error('not implemented: writeScores')
}
