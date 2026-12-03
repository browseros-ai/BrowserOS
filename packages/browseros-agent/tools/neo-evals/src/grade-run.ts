/**
 * `grade <run-dir>`: a finished run, graded again from its files under a cap of its own. Nothing here
 * loads the attempt side, so neither Docker nor pi-durable is needed. Each task goes through the
 * run's own grading step (task-verdict.ts), so a re-grade writes the rows a run would.
 */

import { existsSync } from 'node:fs'
import { mkdtemp, readFile, rename, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { type Budget, budgetedModels } from './budget'
import { gradeAttempt } from './grader/grade'
import {
  printLine,
  processInterrupts,
  type RunSummary,
  usd,
} from './invocation'
import { BACKUP_TASKS, TEN_TASKS } from './odysseys'
import { writeScores } from './report'
// Types only: loading run-eval.ts would load the attempt side, and pi-durable with it.
import type { RunEvalDeps, RunManifest } from './run-eval'
import {
  type GradeDirs,
  type Grader,
  gradeTask,
  notRemovedNote,
  scoreText,
  ungraded,
  writeVerdict,
} from './task-verdict'
import type {
  AttemptRecord,
  JudgeSettings,
  PublicTask,
  RunSettings,
  Verdict,
} from './types'

/**
 * Reads `run.json`, the one file that makes a folder a run folder. `grade` joins each task id onto
 * the run folder and writes there, so only the approved tasks and backups pass: an id like
 * `../elsewhere` would reach outside the run.
 */
export async function readRunManifest(runDir: string): Promise<RunManifest> {
  const file = join(runDir, 'run.json')
  if (!existsSync(file))
    throw new Error(
      `${runDir} has no run.json, so it is not a run folder made by \`run\``,
    )
  const manifest = JSON.parse(await readFile(file, 'utf8')) as RunManifest
  if (!Array.isArray(manifest.tasks) || typeof manifest.settings !== 'object')
    throw new Error(`${file} is not a run manifest`)
  const approved = new Set<unknown>([...TEN_TASKS, ...BACKUP_TASKS])
  for (const task of manifest.tasks as readonly unknown[]) {
    const id = (task as { id?: unknown } | null)?.id
    if (!approved.has(id))
      throw new Error(
        `${file} lists task ${JSON.stringify(id)}, which is not an approved task or backup; grade reads only those`,
      )
  }
  return manifest
}

/** Null when the run never wrote the file; throws when it is there but cannot be read or parsed. */
async function readAttempt(dir: string): Promise<AttemptRecord | null> {
  const file = join(dir, 'attempt.json')
  if (!existsSync(file)) return null
  return JSON.parse(await readFile(file, 'utf8')) as AttemptRecord
}

export interface GradeRunOptions {
  readonly runDir: string
  /** The judge for this re-grade; the CLI defaults it to the one the run recorded. */
  readonly judge: JudgeSettings
  /** A re-grade is a new invocation with its own cap. */
  readonly maxUsd: number
}

/**
 * Re-grades every task of a finished run from its files and rewrites `scores.csv`. Needs neither
 * Docker nor pi-durable. Tasks the run never started stay `not_run`; a task killed mid-attempt (no
 * `attempt.json`) or whose Neo was not removed is reported, never graded. Every other task goes to
 * the grader, even once the cap has refused a call: `stoppedBy` then says `spend_cap`.
 *
 * The run's earlier results stay whole until the re-grade is: new verdicts and sealed folders go to
 * a staging folder inside the run, and replace the old ones by rename only once every task is graded.
 * Ctrl-C (after the task being graded) drops the staging folder and leaves the earlier results.
 */
export async function gradeRun(
  options: GradeRunOptions,
  deps: Pick<RunEvalDeps, 'models' | 'grade' | 'log' | 'interrupts'>,
): Promise<RunSummary> {
  const log = deps.log ?? printLine
  const { runDir } = options
  const manifest = await readRunManifest(runDir)
  const settings: RunSettings = {
    ...manifest.settings,
    judge: options.judge,
    maxUsd: options.maxUsd,
  }
  const budget = budgetedModels(deps.models, options.maxUsd)
  log(
    `grade ${runDir}: ${manifest.tasks.length} task(s); judge ${options.judge.model.modelId} (${options.judge.model.effort}, ${options.judge.passes} pass); cap ${usd(options.maxUsd)}`,
  )
  // The judge call in flight may already be paid for, so Ctrl-C lets the current task finish.
  let interrupted = false
  const stopListening = (deps.interrupts ?? processInterrupts)(() => {
    if (!interrupted)
      log('Ctrl-C: stopping after this task; the earlier results stay.')
    interrupted = true
  })
  // In the run folder, so publishing is a rename on one filesystem. mkdtemp makes it 0700.
  const staging = await mkdtemp(join(runDir, '.regrade-'))
  try {
    const verdicts: Verdict[] = []
    for (const task of manifest.tasks) {
      if (interrupted) break
      const verdict = await regradeTask(
        task,
        runDir,
        staging,
        budget,
        options.judge,
        deps.grade ?? gradeAttempt,
      )
      verdicts.push(verdict)
      log(`${task.id}: ${scoreText(verdict)}`)
    }
    if (interrupted) {
      const summary =
        'stopped by Ctrl-C: nothing was published; the earlier verdicts and scores.csv stand'
      log(summary)
      return {
        runDir,
        verdicts,
        summary,
        usd: budget.spent(),
        stoppedBy: 'interrupted',
      }
    }
    await publish(runDir, staging, verdicts)
    // Not the verdicts' agent costs: an earlier invocation paid those under its own cap.
    const summary = await writeScores(
      runDir,
      verdicts,
      settings,
      budget.spent(),
    )
    log(summary)
    return {
      runDir,
      verdicts,
      summary,
      usd: budget.spent(),
      stoppedBy: budget.refused() ? 'spend_cap' : null,
    }
  } finally {
    stopListening()
    // After a publish it holds only the old sealed folder; after Ctrl-C or a throw, the new results.
    await rm(staging, { recursive: true, force: true })
  }
}

/** One task of a re-grade: its new verdict and sealed folder go to `staging`, never to the run. */
async function regradeTask(
  task: PublicTask,
  runDir: string,
  staging: string,
  budget: Budget,
  judge: JudgeSettings,
  grader: Grader,
): Promise<Verdict> {
  const dirs: GradeDirs = {
    attemptDir: join(runDir, task.id),
    verdictDir: join(staging, task.id),
    sealedDir: join(staging, '.sealed', task.id),
  }
  // One damaged file costs only its own task: the others are still re-graded.
  let attempt: AttemptRecord | null
  try {
    attempt = await readAttempt(dirs.attemptDir)
  } catch (error) {
    return writeVerdict(
      dirs.verdictDir,
      ungraded(task, 'incomplete:records_missing', null, [
        `attempt.json could not be read (${describe(error)}), so the task was not graded; run it again with --tasks ${task.id}`,
      ]),
    )
  }
  if (attempt === null)
    return existsSync(dirs.attemptDir)
      ? writeVerdict(
          dirs.verdictDir,
          ungraded(task, 'incomplete:interrupted', null, [
            'no attempt.json: the run was killed mid-task; run `cleanup` if its Neo is still up',
          ]),
        )
      : ungraded(task, 'not_run', null, [])
  if (!attempt.neoRemoved)
    return writeVerdict(
      dirs.verdictDir,
      ungraded(task, 'incomplete:neo_down', attempt, [notRemovedNote(task.id)]),
    )
  // Even after a refusal: a leak or a failed attempt is settled for free, and the budget refuses
  // each judge call that does not fit, which the grader reports as incomplete:spend_cap.
  return gradeTask(grader, task, dirs, attempt, budget, judge)
}

function describe(error: unknown): string {
  return error instanceof Error
    ? `${error.name}: ${error.message}`
    : String(error)
}

/**
 * Moves a finished re-grade into the run. Each verdict.json replaces the old one by rename. The
 * sealed folder is swapped whole (the old one goes into staging, to be removed with it), so no task
 * keeps a sealed file from an earlier grading.
 */
async function publish(
  runDir: string,
  staging: string,
  verdicts: readonly Verdict[],
): Promise<void> {
  for (const { taskId } of verdicts) {
    const staged = join(staging, taskId, 'verdict.json')
    if (existsSync(staged))
      await rename(staged, join(runDir, taskId, 'verdict.json'))
  }
  const sealed = join(runDir, '.sealed')
  if (existsSync(sealed)) await rename(sealed, join(staging, 'old-sealed'))
  if (existsSync(join(staging, '.sealed')))
    await rename(join(staging, '.sealed'), sealed)
}
