/**
 * One task's verdict, settled the same way by a run (run-eval.ts) and a re-grade (grade-run.ts): the
 * grader's, once the attempt's Neo is gone, or a row of their own when the task never reaches the
 * grader or the grader throws. verdict.json is always written whole.
 */

import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import type { Budget } from './budget'
import type { GradeInput } from './grader/grade'
import { sealGradeError } from './grader/sealed'
import type {
  AttemptRecord,
  JudgeSettings,
  PublicTask,
  Status,
  Verdict,
} from './types'
import { writeJsonWhole } from './write-whole'

/** Grades one attempt whose Neo is gone: `gradeAttempt` (the pinned benchmark) unless a test passes a fixture. */
export type Grader = (input: GradeInput) => Promise<Verdict>

/** Where one task's grading reads and writes. A run writes in place; a re-grade writes to staging. */
export interface GradeDirs {
  /** `runs/<stamp>/<task>/`: the attempt's evidence, read only. */
  readonly attemptDir: string
  /** Where verdict.json goes. */
  readonly verdictDir: string
  /** Where everything that quotes the rubric goes (0700). */
  readonly sealedDir: string
}

/** A row for a task that never reached the grader. */
export function ungraded(
  task: Pick<PublicTask, 'id' | 'title'>,
  status: Status,
  attempt: AttemptRecord | null,
  notes: readonly string[],
): Verdict {
  return {
    taskId: task.id,
    title: task.title,
    status,
    finalScore: null,
    itemCredit: null,
    zeroed: false,
    items: [],
    leak: null,
    judge: null,
    usd: { agent: attempt?.agentUsd ?? 0, judge: 0 },
    minutes: attempt?.minutes ?? null,
    attempt,
    notes,
  }
}

export async function writeVerdict(
  dir: string,
  verdict: Verdict,
): Promise<Verdict> {
  // A re-grade's staging folder has no task folders until something is written there.
  await mkdir(dir, { recursive: true })
  await writeJsonWhole(join(dir, 'verdict.json'), verdict)
  return verdict
}

/**
 * The grader takes only an attempt whose Neo is gone, and its attempt.json stays `neoRemoved: false`
 * even after `cleanup` removes the container. So `grade <run-dir>` cannot help; the task runs again.
 */
export function notRemovedNote(taskId: string): string {
  return `Neo was not removed, so the task was not graded: run \`cleanup\`, then run it again with --tasks ${taskId}`
}

/**
 * Grades one attempt whose Neo is gone. A grader that throws is our side failing, so the task
 * becomes `incomplete:judge_error` and the next task goes on. The error itself may quote the rubric
 * or the judge's reply, so verdict.json names only its class; the whole error goes to the sealed
 * folder.
 */
export async function gradeTask(
  grader: Grader,
  task: PublicTask,
  dirs: GradeDirs,
  attempt: AttemptRecord,
  budget: Budget,
  judge: JudgeSettings,
): Promise<Verdict> {
  try {
    // Spelled out, not spread: a grader that did not take `verdictDir` would write into the run.
    return await grader({
      taskId: task.id,
      attemptDir: dirs.attemptDir,
      verdictDir: dirs.verdictDir,
      sealedDir: dirs.sealedDir,
      budget,
      judge,
    })
  } catch (error) {
    const kind = error instanceof Error ? error.name : typeof error
    await sealGradeError(dirs.sealedDir, error)
    return writeVerdict(
      dirs.verdictDir,
      ungraded(task, 'incomplete:judge_error', attempt, [
        `the grader failed (${kind}); the full error is in .sealed/${task.id}/grade-error.txt`,
      ]),
    )
  }
}

export function scoreText(verdict: Verdict): string {
  return verdict.finalScore === null
    ? verdict.status
    : `${verdict.status}, score ${verdict.finalScore}`
}
