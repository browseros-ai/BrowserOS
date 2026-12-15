/**
 * `grade <run-dir>`: a finished run, graded again from its files under a cap of its own. Nothing here
 * loads the attempt side, so neither Docker nor pi-durable is needed. Each task goes through the
 * run's own grading step (task-verdict.ts), so a re-grade writes the rows a run would.
 *
 * A re-grade replaces the run's result (every verdict.json, `.sealed/` and scores.csv) whole, or
 * leaves it exactly as it was:
 *
 *   take the run folder's lock: one `run` or `grade` writes a run folder at a time
 *     → each task, graded into staging ──▶ a task fails to re-grade, or Ctrl-C: stop, publish nothing
 *     → scores.csv, staged too
 *     → publish: per output, old → staging/backup/, new → into place
 *                  └─▶ a step throws: undo the steps done, newest first, and rethrow
 *     → release the lock
 */

import { existsSync } from 'node:fs'
import {
  type FileHandle,
  mkdir,
  mkdtemp,
  open,
  readFile,
  rename,
  rm,
} from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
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

/** run.json's path. Throws when it is missing: only `run` makes a run folder, and it writes one. */
function runJson(runDir: string): string {
  const file = join(runDir, 'run.json')
  if (!existsSync(file))
    throw new Error(
      `${runDir} has no run.json, so it is not a run folder made by \`run\``,
    )
  return file
}

/**
 * Reads `run.json`, the one file that makes a folder a run folder. `grade` joins each task id onto
 * the run folder and writes there, so only the approved tasks and backups pass: an id like
 * `../elsewhere` would reach outside the run.
 */
export async function readRunManifest(runDir: string): Promise<RunManifest> {
  const file = runJson(runDir)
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

/** In a run folder while a `run` or `grade` uses it, naming that process. */
const LOCK_FILE = '.lock'
/** A lock is empty from the moment it is made until its owner writes its PID into it. */
const OWNER_READS = 10
const OWNER_WAIT_MS = 20

/** The run folder's lock is there, held or left behind. The CLI prints the message and exits 2. */
class RunLocked extends Error {
  override readonly name = 'RunLocked'
}

/** A run folder's lock, held until `release`. */
export interface RunLock {
  /**
   * Removes the lock if it is still this one. Never throws: a lock it cannot remove is left behind,
   * and the next `run` or `grade` refuses it with a message that names it.
   */
  release(): Promise<void>
}

/** What a lock file holds. */
interface LockOwner {
  readonly pid: number
  readonly command: string
  readonly since: string
}

/**
 * Makes one process at a time own a run folder: `run` for its whole run, `grade` for its whole
 * re-grade. Two re-grades of one run would publish and undo their renames over each other's, and
 * lose a verdict. The lock is a file made with `open(…, 'wx')`, which fails when it exists, holding
 * the owner's PID. Throws `RunLocked` when a lock is there, whoever made it.
 *
 * A lock whose PID is no longer alive was left by a process that died, and it is refused all the
 * same, never taken over. Plain file operations cannot remove a lock only while it is still the
 * stale one: a takeover could remove the fresh lock of a process that got there first, and admit two
 * owners. So a lock appears only through `open(…, 'wx')`, and goes only by its owner's release or by
 * the user's hand, as the message says.
 *
 * `grade` refuses a folder without run.json before it makes any file there. `run` locks the folder it
 * has just made, before it writes run.json.
 */
export async function lockRunDir(
  runDir: string,
  command: 'run' | 'grade',
): Promise<RunLock> {
  if (command === 'grade') runJson(runDir)
  const file = join(runDir, LOCK_FILE)
  const owner: LockOwner = {
    pid: process.pid,
    command,
    since: new Date().toISOString(),
  }
  const text = `${JSON.stringify(owner)}\n`
  if (await createLock(file, text))
    return { release: () => releaseLock(file, text) }
  throw new RunLocked(await refusal(runDir, file))
}

/** Why the lock at `file` keeps this process out: who holds it, or who left it. */
async function refusal(runDir: string, file: string): Promise<string> {
  const owner = await readOwner(file)
  const removeIt = `If no \`run\` or \`grade\` is using ${runDir}, remove ${file} and try again.`
  if (owner === 'gone')
    return `${runDir} was locked a moment ago by a \`run\` or \`grade\` that has just ended; try again.`
  if (owner === null)
    return `${file} holds no PID: another \`run\` or \`grade\` may be taking it right now, or it is damaged. ${removeIt}`
  const { pid, command, since } = owner
  if (!alive(pid))
    return `${file} was left by a \`${command}\` (PID ${pid}, since ${since}) that is no longer running. ${removeIt}`
  return `${runDir} is in use by a \`${command}\` (PID ${pid}, since ${since}), and one process at a time may write a run folder. Wait for it to end, then try again. If PID ${pid} is not neo-evals, remove ${file}.`
}

/** Makes the lock, holding `text`. False when a lock is there already. */
async function createLock(file: string, text: string): Promise<boolean> {
  let handle: FileHandle
  try {
    handle = await open(file, 'wx')
  } catch (error) {
    if (errorCode(error) === 'EEXIST') return false
    throw error
  }
  try {
    await handle.writeFile(text)
  } catch (error) {
    // An empty lock of our own would name no process and keep every later run or grade out.
    await rm(file, { force: true })
    throw error
  } finally {
    await handle.close()
  }
  return true
}

/** The owner the lock names: null when it names none, `gone` when it was removed meanwhile. */
async function readOwner(file: string): Promise<LockOwner | null | 'gone'> {
  for (let reads = 1; ; reads++) {
    let text: string
    try {
      text = await readFile(file, 'utf8')
    } catch (error) {
      if (errorCode(error) === 'ENOENT') return 'gone'
      throw error
    }
    const owner = lockOwner(text)
    if (owner !== null || reads >= OWNER_READS) return owner
    await sleep(OWNER_WAIT_MS)
  }
}

function lockOwner(text: string): LockOwner | null {
  try {
    const owner = JSON.parse(text) as Partial<LockOwner> | null
    const named =
      typeof owner?.pid === 'number' &&
      Number.isSafeInteger(owner.pid) &&
      owner.pid > 0 &&
      typeof owner.command === 'string' &&
      typeof owner.since === 'string'
    return named ? (owner as LockOwner) : null
  } catch {
    return null
  }
}

/** Whether a process with this PID is alive. EPERM: it is, as another user's. */
function alive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return errorCode(error) === 'EPERM'
  }
}

async function releaseLock(file: string, text: string): Promise<void> {
  try {
    // Only our own: a lock the user removed and another process has made since is that one's.
    if ((await readFile(file, 'utf8')) === text) await rm(file, { force: true })
  } catch {
    // Gone or unreadable: nothing here can do more, and a lock left behind is refused, named.
  }
}

function errorCode(error: unknown): string | undefined {
  return (error as NodeJS.ErrnoException | null)?.code
}

/**
 * attempt.json is there but cannot be read or parsed. The run graded the task from that record, so
 * the re-grade cannot redo the grading: a failure to re-grade, never a new result.
 */
class AttemptUnreadable extends Error {
  override readonly name = 'AttemptUnreadable'
}

/** Null when the run never wrote attempt.json; `AttemptUnreadable` when it is there but unusable. */
async function readAttempt(dir: string): Promise<AttemptRecord | null> {
  let text: string
  try {
    text = await readFile(join(dir, 'attempt.json'), 'utf8')
  } catch (error) {
    if (errorCode(error) === 'ENOENT') return null
    throw new AttemptUnreadable(
      `its attempt.json could not be read: ${describe(error)}`,
      { cause: error },
    )
  }
  try {
    return JSON.parse(text) as AttemptRecord
  } catch (error) {
    throw new AttemptUnreadable(
      `its attempt.json could not be parsed: ${describe(error)}`,
      { cause: error },
    )
  }
}

export interface GradeRunOptions {
  readonly runDir: string
  /** The judge for this re-grade; the CLI defaults it to the one the run recorded. */
  readonly judge: JudgeSettings
  /** A re-grade is a new invocation with its own cap. */
  readonly maxUsd: number
  /**
   * The run folder's lock, when the caller holds it already: the CLI takes it before it reads
   * run.json, and releases it. Without one, gradeRun takes the lock itself and releases it.
   */
  readonly lock?: RunLock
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
 * The run folder's lock comes first, before anything is read: another `run` or `grade` holding it
 * makes this throw `RunLocked`. Everything new goes to a staging folder inside the run. A task fails
 * to re-grade when its attempt.json cannot be read, its judge call was refused by the cap or failed,
 * or its grading threw. The re-grade then stops there, since grading on would spend on results that
 * are never published, and nothing is published: the earlier results stay exactly as they were.
 * Ctrl-C (after the task being graded) drops the re-grade the same way. A status the attempt
 * decided, such as a leak, is a result like any other. Throws when publishing fails, once the steps
 * done are undone.
 */
export async function gradeRun(
  options: GradeRunOptions,
  deps: GradeRunDeps,
): Promise<RunSummary> {
  const log = deps.log ?? printLine
  const lock = options.lock ?? (await lockRunDir(options.runDir, 'grade'))
  try {
    return await regrade(options, deps, log)
  } finally {
    if (options.lock === undefined) await lock.release()
  }
}

/** gradeRun, with the run folder's lock held. */
async function regrade(
  options: GradeRunOptions,
  deps: GradeRunDeps,
  log: (line: string) => void,
): Promise<RunSummary> {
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
  // In the run folder, so publishing is a rename on one filesystem. mkdtemp makes it 0700.
  const staging = await mkdtemp(join(runDir, '.regrade-'))
  // Removed at the end, unless it holds what is nowhere else: a grading's sealed error, a failed
  // judge call's sealed reply, or what a publish that could not be undone left out of place. The
  // log then names it.
  let keepStaging = false
  const threw = new Map<string, string>()
  const run: Regrade = {
    runDir,
    staging,
    budget,
    judge: options.judge,
    threw,
    log,
    // gradeTask turns a throw into an `incomplete:judge_error` row and seals the error, so only a
    // watch on the grader itself can tell that row from a judge call that failed.
    grader: watched(deps.grade ?? gradeAttempt, (taskId, kind) => {
      threw.set(taskId, kind)
      // gradeTask seals the error next, so staging stays from here on, even if writing the row fails.
      keepStaging = true
    }),
  }
  // The judge call in flight may already be paid for, so Ctrl-C lets the current task finish.
  let interrupted = false
  const stopListening = (deps.interrupts ?? processInterrupts)(() => {
    if (!interrupted)
      log('Ctrl-C: stopping after this task; the earlier results stay.')
    interrupted = true
  })
  try {
    const verdicts: Verdict[] = []
    let failed: string | null = null
    let kept = ''
    for (const task of manifest.tasks) {
      if (interrupted) break
      const { verdict, problem } = await regradeOne(task, run)
      verdicts.push(verdict)
      log(`${task.id}: ${scoreText(verdict)}`)
      if (problem === null) continue
      failed = `${task.id} failed to re-grade (${problem.why}), so the re-grade stopped there`
      if (problem.sealed !== undefined) {
        keepStaging = true
        kept = `. ${problem.sealed}; remove ${staging} once read`
      }
      break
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
      if (error instanceof PublishStuck) keepStaging = true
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

/** What every task of one re-grade shares. */
interface Regrade {
  readonly runDir: string
  readonly staging: string
  readonly budget: Budget
  readonly judge: JudgeSettings
  /** Watched: each task whose grading threw goes into `threw`, with the error's class. */
  readonly grader: Grader
  readonly threw: ReadonlyMap<string, string>
  readonly log: (line: string) => void
}

/** `grader`, telling `onThrow` of each throw (the task and the error's class) before passing it on. */
function watched(
  grader: Grader,
  onThrow: (taskId: string, kind: string) => void,
): Grader {
  return async (input) => {
    try {
      return await grader(input)
    } catch (error) {
      onThrow(input.taskId, error instanceof Error ? error.name : typeof error)
      throw error
    }
  }
}

/** Why a task failed to re-grade. */
interface Failure {
  readonly why: string
  /** Where its record is sealed, when only staging holds it; staging then stays. */
  readonly sealed?: string
}

/**
 * One task's new verdict, and why it failed to re-grade (null when it did not). An attempt.json
 * that cannot be used gets a row for this summary only: none of it is staged, so none of it can be
 * published. Anything else thrown is rethrown, once the log names what staging keeps of a grading
 * that threw.
 */
async function regradeOne(
  task: PublicTask,
  run: Regrade,
): Promise<{ readonly verdict: Verdict; readonly problem: Failure | null }> {
  const sealedDir = join(run.staging, '.sealed', task.id)
  // The judge is a re-grade's only paid caller, so what this task adds to the budget is its judge's.
  const spentBefore = run.budget.spent()
  try {
    const verdict = await regradeTask(task, run)
    const grading: TaskGrading = {
      refused: run.budget.refused(),
      paid: run.budget.spent() > spentBefore,
      threw: run.threw.get(task.id),
    }
    return { verdict, problem: failure(verdict, grading, sealedDir) }
  } catch (error) {
    if (error instanceof AttemptUnreadable)
      return {
        verdict: ungraded(task, 'incomplete:records_missing', null, [
          error.message,
        ]),
        problem: { why: error.message },
      }
    const kind = run.threw.get(task.id)
    if (kind !== undefined)
      run.log(
        `${task.id}: its grading threw ${kind}, and recording that failed too (${describe(error)}). Nothing was published; the earlier verdicts and scores.csv stand. What was sealed of it is in ${sealedDir}; remove ${run.staging} once read`,
      )
    throw error
  }
}

/** What one task's grading went through, besides its verdict. */
interface TaskGrading {
  /** The cap refused a judge call. The re-grade stops at the first failure, so it was this task's. */
  readonly refused: boolean
  /** Some judge call of this task settled above $0: it was sent, and paid for. */
  readonly paid: boolean
  /** The class of the error the grader threw, when it threw. */
  readonly threw: string | undefined
}

/**
 * Why a graded task failed to re-grade, or null when it did not: a judge call that the cap refused
 * or that failed, or a grader that threw. A status the attempt decided, such as a leak, missing or
 * torn logs or its own spend cap, is a result.
 */
function failure(
  verdict: Verdict,
  grading: TaskGrading,
  sealedDir: string,
): Failure | null {
  // First, whatever else went wrong: the sealed error is the one copy of what the throw was.
  if (grading.threw !== undefined)
    return {
      why: `the grader threw ${grading.threw}`,
      sealed: `Its full error is sealed in ${join(sealedDir, 'grade-error.txt')}`,
    }
  if (grading.refused) {
    const why = 'the spend cap refused its judge call'
    // The refused call was never sent. With more than one pass, the passes before it came back and
    // were paid for, and staging holds their only copy. Each settled above $0, as preflight takes
    // only a priced judge; a judge refused at its first call settled nothing, and leaves nothing.
    return grading.paid
      ? {
          why,
          sealed: `What its judge was asked, and the replies it paid for before that refusal, are sealed in ${sealedDir}`,
        }
      : { why }
  }
  if (verdict.status === 'incomplete:judge_error')
    return {
      why: ['its judge call failed', ...verdict.notes].join('; '),
      sealed: `What its judge was asked and sent back is sealed in ${sealedDir}`,
    }
  return null
}

/**
 * One task of a re-grade: its new verdict and sealed folder go to `staging`, never to the run.
 * Throws `AttemptUnreadable` when its attempt.json is there but cannot be used.
 */
async function regradeTask(task: PublicTask, run: Regrade): Promise<Verdict> {
  const dirs: GradeDirs = {
    attemptDir: join(run.runDir, task.id),
    verdictDir: join(run.staging, task.id),
    sealedDir: join(run.staging, '.sealed', task.id),
  }
  const attempt = await readAttempt(dirs.attemptDir)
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
  return gradeTask(run.grader, task, dirs, attempt, run.budget, run.judge)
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
