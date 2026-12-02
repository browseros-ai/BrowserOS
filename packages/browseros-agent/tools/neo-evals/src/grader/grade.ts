/** STUB (phase 0): worker C replaces this file. The signature is the contract. */

import type { Budget } from '../budget'
import type { JudgeSettings, TaskId, Verdict } from '../types'

export interface GradeInput {
  readonly taskId: TaskId
  /** `runs/<stamp>/<task>/`: reads attempt.json, trajectory.jsonl, neo-runs.jsonl, answer.md, screenshots/. */
  readonly attemptDir: string
  /** `runs/<stamp>/.sealed/<task>/`, created here (0700) only after Neo is gone. */
  readonly sealedDir: string
  readonly budget: Budget
  readonly judge: JudgeSettings
}

/**
 * Grades one attempt after teardown: leak check, then the judge, then the score. Writes
 * verdict.json into the task folder and the rubric, judge request and judge verdict into the
 * sealed folder. Refuses to run while attempt.json says Neo is still up.
 */
export async function gradeAttempt(_input: GradeInput): Promise<Verdict> {
  throw new Error('not implemented: gradeAttempt')
}
