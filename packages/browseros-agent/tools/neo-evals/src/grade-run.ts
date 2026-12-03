/**
 * `grade <run-dir>`: a finished run, graded again from its files under a cap of its own. Nothing here
 * loads the attempt side, so neither Docker nor pi-durable is needed. Each task goes through the
 * run's own grading step (task-verdict.ts), so a re-grade writes the rows a run would.
 *
 * A re-grade replaces the run's result (every verdict.json, `.sealed/` and scores.csv) whole, or
 * leaves it exactly as it was:
 *
 *   each task, graded into staging ──▶ a task fails to re-grade, or Ctrl-C: stop, publish nothing
 *     → scores.csv, staged too
 *     → publish: per output, old → staging/backup/, new → into place
 *                  └─▶ a step throws: undo the steps done, newest first, and rethrow
 */

import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rename, rm } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { type Budget, budgetedModels } from './budget'
import { gradeAttempt } from './grader/grade'
import {
  printLine,
  processInterrupts,
  type RunSummary,
  usd,
} from './invocation'
import { BACKUP_TASKS, TEN_TASKS } from './odysseys'
import { closingSummary, scoresCsv } from './report'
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
import { writeWhole } from './write-whole'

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

export interface GradeRunDeps
  extends Pick<RunEvalDeps, 'models' | 'grade' | 'log' | 'interrupts'> {
  /** Default: node's `rename`. Publishing is renames only, so a test fails one here. */
  readonly rename?: (from: string, to: string) => Promise<void>
}

/**
 * Re-grades every task of a finished run from its files, then publishes the new verdicts, sealed
 * folder and scores.csv together. Tasks the run never started stay `not_run`; a task killed
 * mid-attempt (no `attempt.json`) or whose Neo was not removed is reported, never graded.
 *
 * Everything new goes to a staging folder inside the run first. A task fails to re-grade when its
 * judge call was refused by the cap or failed, or its grading threw. The re-grade then stops there,
 * since grading on would spend on results that are never published, and nothing is published:
 * the earlier results stay exactly as they were. Ctrl-C (after the task being graded) drops the
 * re-grade the same way. A status the attempt decided, such as a leak, is a result like any other.
 * Throws when publishing fails, once the steps done are undone.
 */
export async function gradeRun(
  options: GradeRunOptions,
  deps: GradeRunDeps,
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
  // gradeTask turns a throw into an `incomplete:judge_error` row and seals the error, so only a
  // watch on the grader itself can tell that row from a judge call that failed.
  const threw = new Map<string, string>()
  const grader = deps.grade ?? gradeAttempt
  const watched: Grader = async (input) => {
    try {
      return await grader(input)
    } catch (error) {
      threw.set(
        input.taskId,
        error instanceof Error ? error.name : typeof error,
      )
      throw error
    }
  }
  // In the run folder, so publishing is a rename on one filesystem. mkdtemp makes it 0700.
  const staging = await mkdtemp(join(runDir, '.regrade-'))
  // Removed at the end, unless it holds what is nowhere else: a grading's sealed error, or what a
  // publish that could not be undone left out of place.
  let keepStaging = false
  try {
    const verdicts: Verdict[] = []
    let failed: string | null = null
    let kept = ''
    for (const task of manifest.tasks) {
      if (interrupted) break
      const verdict = await regradeTask(
        task,
        runDir,
        staging,
        budget,
        options.judge,
        watched,
      )
      verdicts.push(verdict)
      log(`${task.id}: ${scoreText(verdict)}`)
      const why = failure(verdict, budget, threw.get(task.id))
      if (why !== null) {
        failed = `${task.id} failed to re-grade (${why}), so the re-grade stopped there`
        if (threw.has(task.id)) {
          // Its sealed error is the one record of what went wrong, so the folder holding it stays.
          keepStaging = true
          kept = `. Its full error is sealed in ${join(staging, '.sealed', task.id, 'grade-error.txt')}; remove ${staging} once read`
        }
        break
      }
    }
    if (interrupted || failed !== null) {
      if (interrupted && failed !== null) log(failed)
      const summary = `${interrupted ? 'stopped by Ctrl-C' : failed}: nothing was published; the earlier verdicts and scores.csv stand${kept}`
      log(summary)
      return {
        runDir,
        verdicts,
        summary,
        usd: budget.spent(),
        stoppedBy: interrupted
          ? 'interrupted'
          : budget.refused()
            ? 'spend_cap'
            : null,
      }
    }

    // scores.csv belongs to the result as much as the verdicts do, so it waits in staging too.
    await writeWhole(join(staging, 'scores.csv'), scoresCsv(verdicts, settings))
    try {
      await publish(runDir, staging, verdicts, deps.rename ?? rename)
    } catch (error) {
      keepStaging = error instanceof PublishStuck
      log(
        error instanceof PublishStuck
          ? `${error.message}: the run folder now mixes earlier and new results. Nothing is lost: what is not in place is in ${staging}, the earlier results under backup/`
          : `publishing failed (${describe(error)}); every step was undone, so the earlier verdicts and scores.csv stand`,
      )
      throw error
    }
    // Not the verdicts' agent costs: an earlier invocation paid those under its own cap.
    const summary = closingSummary(
      verdicts,
      settings,
      join(runDir, 'scores.csv'),
      budget.spent(),
    )
    log(summary)
    return { runDir, verdicts, summary, usd: budget.spent(), stoppedBy: null }
  } finally {
    stopListening()
    if (!keepStaging) await rm(staging, { recursive: true, force: true })
  }
}

/**
 * Why a task failed to re-grade, or null when it did not. Only the grading can fail one: a judge
 * call that the cap refused or that failed, or a grader that threw (`threw`: the error's class). A
 * status the attempt decided, such as a leak, missing records or its own spend cap, is a result.
 */
function failure(
  verdict: Verdict,
  budget: Budget,
  threw: string | undefined,
): string | null {
  // The judge is a re-grade's only paid caller, and the re-grade stops at the first failure, so a
  // refusal is this task's judge call.
  if (budget.refused()) return 'the spend cap refused its judge call'
  if (threw !== undefined) return `the grader threw ${threw}`
  if (verdict.status === 'incomplete:judge_error')
    return ['its judge call failed', ...verdict.notes].join('; ')
  return null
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
  // A leak or a failed attempt is settled for free. A judge call that does not fit the cap is
  // refused, and the grader reports it as incomplete:spend_cap.
  return gradeTask(grader, task, dirs, attempt, budget, judge)
}

function describe(error: unknown): string {
  return error instanceof Error
    ? `${error.name}: ${error.message}`
    : String(error)
}

/** A publish that failed and could not be undone: some outputs are new, and staging holds the rest. */
class PublishStuck extends Error {
  override readonly name = 'PublishStuck'
}

/**
 * Moves a staged re-grade into the run as one unit. Each output (every verdict.json, the sealed
 * folder whole, scores.csv) takes up to two renames on one filesystem: the old one to `backup/` in
 * staging, then the new one into place. A sealed folder is swapped, never merged, so no task keeps
 * a file of an earlier grading. When a step throws, the steps done are undone newest first and the
 * error is rethrown, so the run holds its earlier result again.
 */
async function publish(
  runDir: string,
  staging: string,
  verdicts: readonly Verdict[],
  rename: (from: string, to: string) => Promise<void>,
): Promise<void> {
  const outputs = new Set([
    ...verdicts.map(({ taskId }) => join(taskId, 'verdict.json')),
    '.sealed',
    'scores.csv',
  ])
  const done: Array<{ readonly from: string; readonly to: string }> = []
  const move = async (from: string, to: string) => {
    await rename(from, to)
    done.push({ from, to })
  }
  try {
    for (const output of outputs) {
      const live = join(runDir, output)
      const backup = join(staging, 'backup', output)
      const staged = join(staging, output)
      if (existsSync(live)) {
        await mkdir(dirname(backup), { recursive: true })
        await move(live, backup)
      }
      if (existsSync(staged)) await move(staged, live)
    }
  } catch (error) {
    // Newest first, so each new file leaves before its backup returns. Stop at an undo that fails:
    // going on could rename a backup over a new file that never left, and lose it.
    for (const { from, to } of done.reverse()) {
      try {
        await rename(to, from)
      } catch (undoError) {
        throw new PublishStuck(
          `publishing failed (${describe(error)}), and so did undoing it (${describe(undoError)})`,
          { cause: error },
        )
      }
    }
    throw error
  }
}
