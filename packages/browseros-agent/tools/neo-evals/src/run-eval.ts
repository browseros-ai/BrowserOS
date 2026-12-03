/**
 * One CLI invocation's run: the selected tasks, one at a time, each on its own fresh Neo.
 *
 *   budgetedModels (one cap for the whole invocation) → runs/<stamp>/run.json
 *     → for each task: runAttempt (returns with Neo removed) → gradeAttempt → verdict
 *     → scores.csv and the closing summary
 *
 * The order is the safety property: a task is graded only after runAttempt has returned with its Neo
 * removed. A spend-cap refusal or Ctrl-C lets the current task finish its teardown (and its grading,
 * which never needs Neo), then stops the run; every task not started gets a `not_run` row.
 * `gradeRun` re-grades a finished run from its files alone, with a fresh budget: no Docker, and no
 * pi-durable (this module loads the attempt side only inside `runEval`).
 */

import { existsSync } from 'node:fs'
import { chmod, mkdir, mkdtemp, readFile, rename, rm } from 'node:fs/promises'
import { join } from 'node:path'
import type { Models } from '@earendil-works/pi-ai/models'
import { writeFileAtomic, writeJsonAtomic } from './atomic-write'
import type { Clock } from './attempt'
import { type Budget, budgetedModels } from './budget'
import { type GradeInput, gradeAttempt } from './grader/grade'
import { BACKUP_TASKS, TEN_TASKS } from './odysseys'
import { runsRoot } from './paths'
import { writeScores } from './report'
import type {
  AttemptRecord,
  JudgeSettings,
  PublicTask,
  RunSettings,
  StartNeo,
  Status,
  Verdict,
} from './types'

/** `runs/<stamp>/run.json`: what was selected and how, so `grade` can rebuild every row later. */
export interface RunManifest {
  readonly stamp: string
  readonly startedAt: string
  /** Every selected task in run order, started or not. Public fields only. */
  readonly tasks: readonly PublicTask[]
  readonly settings: RunSettings
}

export interface RunEvalOptions {
  /** In run order. The CLI builds them with `publicTask`; the rehearsal passes local pages. */
  readonly tasks: readonly PublicTask[]
  readonly settings: RunSettings
  /** Parent of `<stamp>/`. Default: `runsRoot()`, outside the repo. */
  readonly runsRoot?: string
}

/** Subscribes to Ctrl-C; returns the unsubscribe. */
export type InterruptSource = (onInterrupt: () => void) => () => void

/** SIGINT (Ctrl-C) and SIGTERM. While subscribed, neither kills the process: the run stops itself. */
const processInterrupts: InterruptSource = (onInterrupt) => {
  process.on('SIGINT', onInterrupt)
  process.on('SIGTERM', onInterrupt)
  return () => {
    process.off('SIGINT', onInterrupt)
    process.off('SIGTERM', onInterrupt)
  }
}

/** Grades one attempt whose Neo is gone: `gradeAttempt` (the pinned benchmark) unless a test passes a fixture. */
export type Grader = (input: GradeInput) => Promise<Verdict>

export interface RunEvalDeps {
  /** Unbudgeted; runEval wraps it once in the invocation's spend cap. */
  readonly models: Models
  readonly startNeo: StartNeo
  readonly clock: Clock
  /** Default: `processInterrupts`. */
  readonly interrupts?: InterruptSource
  /** Default: `gradeAttempt`. */
  readonly grade?: Grader
  readonly log?: (line: string) => void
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
   * What stopped it early: the spend cap or a Neo left behind before the last task, or Ctrl-C at any
   * point, the last task included. Null when nothing did.
   */
  readonly stoppedBy: StopCause | null
}

const printLine = (line: string) => process.stdout.write(`${line}\n`)

/** A sortable UTC stamp plus a short random tail, so two runs started in one second differ. */
function newStamp(now: number): string {
  const iso = new Date(now).toISOString()
  const day = iso.slice(0, 10).replaceAll('-', '')
  const time = iso.slice(11, 19).replaceAll(':', '')
  return `${day}-${time}-${crypto.randomUUID().slice(0, 4)}`
}

/** A clash this many times in a row is not chance: something else is making these folders. */
const CLAIM_TRIES = 10

/**
 * Makes a new, empty run folder and returns its stamp. The random tail makes a clash unlikely, not
 * impossible, and two runs in one folder would overwrite each other's files. A non-recursive mkdir
 * fails on a folder that exists, so exactly one run claims each stamp; the other takes a new one.
 */
async function claimRunDir(
  root: string,
  now: number,
): Promise<{ stamp: string; runDir: string }> {
  await mkdir(root, { recursive: true })
  for (let tries = 1; ; tries++) {
    const stamp = newStamp(now)
    const runDir = join(root, stamp)
    try {
      await mkdir(runDir)
      return { stamp, runDir }
    } catch (error) {
      const clash = (error as NodeJS.ErrnoException).code === 'EEXIST'
      if (!clash || tries >= CLAIM_TRIES) throw error
    }
  }
}

function describe(error: unknown): string {
  return error instanceof Error
    ? `${error.name}: ${error.message}`
    : String(error)
}

const usd = (value: number) => `$${value.toFixed(2)}`

/** A row for a task that never reached the grader. */
function ungraded(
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

async function writeVerdict(dir: string, verdict: Verdict): Promise<Verdict> {
  // A re-grade's staging folder has no task folders until something is written there.
  await mkdir(dir, { recursive: true })
  await writeJsonAtomic(join(dir, 'verdict.json'), verdict)
  return verdict
}

/**
 * The grader takes only an attempt whose Neo is gone, and its attempt.json stays `neoRemoved: false`
 * even after `cleanup` removes the container. So `grade <run-dir>` cannot help; the task runs again.
 */
function notRemovedNote(taskId: string): string {
  return `Neo was not removed, so the task was not graded: run \`cleanup\`, then run it again with --tasks ${taskId}`
}

/** Where one task's grading reads and writes. A run writes in place; a re-grade writes to staging. */
interface GradeDirs {
  /** `runs/<stamp>/<task>/`: the attempt's evidence, read only. */
  readonly attemptDir: string
  /** Where verdict.json goes. */
  readonly verdictDir: string
  /** Where everything that quotes the rubric goes (0700). */
  readonly sealedDir: string
}

/** A first run grades in place: nothing earlier is there to protect. */
function inPlace(runDir: string, taskId: string): GradeDirs {
  const attemptDir = join(runDir, taskId)
  return {
    attemptDir,
    verdictDir: attemptDir,
    sealedDir: join(runDir, '.sealed', taskId),
  }
}

/**
 * Grades one attempt whose Neo is gone. A grader that throws is our side failing, so the task
 * becomes `incomplete:judge_error` and the run goes on. The error itself may quote the rubric or the
 * judge's reply, so verdict.json names only its class; the whole error goes to the sealed folder.
 */
async function grade(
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
    await sealError(dirs.sealedDir, error)
    return writeVerdict(
      dirs.verdictDir,
      ungraded(task, 'incomplete:judge_error', attempt, [
        `the grader failed (${kind}); the full error is in .sealed/${task.id}/grade-error.txt`,
      ]),
    )
  }
}

/** The same modes the grader gives its sealed folder: only this user may read what quotes the rubric. */
async function sealError(sealedDir: string, error: unknown): Promise<void> {
  await mkdir(sealedDir, { recursive: true, mode: 0o700 })
  // `mkdir` leaves the mode of a folder that was already there.
  await chmod(sealedDir, 0o700)
  const text =
    error instanceof Error ? (error.stack ?? describe(error)) : String(error)
  await writeFileAtomic(join(sealedDir, 'grade-error.txt'), `${text}\n`, {
    mode: 0o600,
  })
}

function scoreText(verdict: Verdict): string {
  return verdict.finalScore === null
    ? verdict.status
    : `${verdict.status}, score ${verdict.finalScore}`
}

/** Runs the tasks in order and writes `scores.csv`. See the module comment for the stop rules. */
export async function runEval(
  options: RunEvalOptions,
  deps: RunEvalDeps,
): Promise<RunSummary> {
  const { settings, tasks } = options
  const log = deps.log ?? printLine
  // Loaded here, not at the top: `gradeRun` must work without pi-durable, which the agent imports.
  const { runAttempt } = await import('./attempt')
  const budget = budgetedModels(deps.models, settings.maxUsd)
  const startedAt = deps.clock.now()
  const { stamp, runDir } = await claimRunDir(
    options.runsRoot ?? runsRoot(),
    startedAt,
  )
  const manifest: RunManifest = {
    stamp,
    startedAt: new Date(startedAt).toISOString(),
    tasks,
    settings,
  }
  await writeJsonAtomic(join(runDir, 'run.json'), manifest)
  log(
    `run ${runDir}: ${tasks.length} task(s); agent ${settings.agent.modelId} (${settings.agent.effort}), judge ${settings.judge.model.modelId} (${settings.judge.model.effort}, ${settings.judge.passes} pass); cap ${usd(settings.maxUsd)}; ${settings.limits.maxTurns} turns and ${settings.limits.minutes} min per task; Jev ${settings.jev ? 'on' : 'off'}; image ${settings.image}`,
  )

  // The first cause wins. Ctrl-C is recorded the moment it comes, not at the next task: in the
  // last task there is no next task, and the exit code must still say the user stopped the run.
  let stoppedBy: StopCause | null = null
  // Ctrl-C aborts `interrupt`; the current attempt sees it and tears down. Further presses only
  // say what is still running: nothing here ever leaves a Neo behind to exit sooner.
  const interrupt = new AbortController()
  let inAttempt = false
  const stopListening = (deps.interrupts ?? processInterrupts)(() => {
    if (!interrupt.signal.aborted) {
      stoppedBy ??= 'interrupted'
      log(
        inAttempt
          ? 'Ctrl-C: stopping the run; removing this task’s Neo first.'
          : 'Ctrl-C: stopping the run once the current grading is done.',
      )
      interrupt.abort('interrupted')
    } else if (inAttempt) {
      log('Still removing Neo; the run stops as soon as it is gone.')
    } else {
      log('Still stopping: finishing the current grading, then scores.csv.')
    }
  })

  const verdicts: Verdict[] = []
  try {
    for (const [index, task] of tasks.entries()) {
      stoppedBy ??= budget.refused() ? 'spend_cap' : null
      if (stoppedBy !== null) {
        verdicts.push(ungraded(task, 'not_run', null, []))
        continue
      }
      log(`${index + 1}/${tasks.length} ${task.id}: ${task.title}`)
      inAttempt = true
      const attempt = await runAttempt(task, join(runDir, task.id), {
        startNeo: deps.startNeo,
        budget,
        settings,
        runStamp: stamp,
        clock: deps.clock,
        interrupt: interrupt.signal,
        log,
      }).finally(() => {
        inAttempt = false
      })
      log(
        `${task.id}: ${attempt.reason}${attempt.detail ? ` (${attempt.detail})` : ''}; ${attempt.steps} step(s), ${attempt.minutes} min, agent ${usd(attempt.agentUsd)}`,
      )
      if (!attempt.neoRemoved) {
        // Grading needs Neo gone, and the next task must not start beside a stray container.
        verdicts.push(
          await writeVerdict(
            join(runDir, task.id),
            ungraded(task, 'incomplete:neo_down', attempt, [
              notRemovedNote(task.id),
            ]),
          ),
        )
        stoppedBy ??= 'neo_not_removed'
        log(`${task.id}: ${notRemovedNote(task.id)}`)
        continue
      }
      const verdict = await grade(
        deps.grade ?? gradeAttempt,
        task,
        inPlace(runDir, task.id),
        attempt,
        budget,
        settings.judge,
      )
      verdicts.push(verdict)
      log(`${task.id}: ${scoreText(verdict)}`)
    }
  } finally {
    stopListening()
  }

  // The verdicts hold what each attempt cost; only the budget knows what this invocation spent.
  const summary = await writeScores(runDir, verdicts, settings, budget.spent())
  log(summary)
  if (stoppedBy !== null) log(`stopped early (${stoppedBy})`)
  return { runDir, verdicts, summary, usd: budget.spent(), stoppedBy }
}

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
  return grade(grader, task, dirs, attempt, budget, judge)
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
