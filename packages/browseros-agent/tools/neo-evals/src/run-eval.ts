/**
 * One CLI invocation's run: the selected tasks, one at a time, each on its own fresh Neo.
 *
 *   budgetedModels (one cap for the whole invocation) → runs/<stamp>/, locked → run.json
 *     → for each task: runAttempt (returns with Neo removed) → gradeTask → verdict
 *     → scores.csv and the closing summary → lock released
 *
 * The order is the safety property: a task is graded only after runAttempt has returned with its Neo
 * removed. A spend-cap refusal or Ctrl-C lets the current task finish its teardown (and its grading,
 * which never needs Neo), then stops the run; every task not started gets a `not_run` row. A
 * finished run is graded again from its files alone by grade-run.ts, whose lock the run holds
 * throughout.
 */

import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import type { Models } from '@earendil-works/pi-ai/models'
import { type Clock, runAttempt } from './attempt'
import { budgetedModels } from './budget'
import { lockRunDir } from './grade-run'
import { gradeAttempt } from './grader/grade'
import {
  type InterruptSource,
  printLine,
  processInterrupts,
  type RunSummary,
  type StopCause,
  usd,
} from './invocation'
import { runsRoot } from './paths'
import { refuseJev } from './preflight'
import { writeScores } from './report'
import {
  type GradeDirs,
  type Grader,
  gradeTask,
  notRemovedNote,
  scoreText,
  ungraded,
  writeVerdict,
} from './task-verdict'
import type { PublicTask, RunSettings, StartNeo, Verdict } from './types'
import { writeJsonWhole } from './write-whole'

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
 * Runs the tasks in order and writes `scores.csv`. See the module comment for the stop rules. Throws
 * `JEV_REFUSED` for `jev: true`, before it makes the run folder, starts a Neo or calls a model.
 */
export async function runEval(
  options: RunEvalOptions,
  deps: RunEvalDeps,
): Promise<RunSummary> {
  const { settings, tasks } = options
  // Preflight already refuses Jev for the CLI, but this runner is callable on its own. Jev on would
  // mount the key in Neo, whose helpers would then spend on it outside the cap.
  refuseJev(settings.jev)
  const log = deps.log ?? printLine
  const budget = budgetedModels(deps.models, settings.maxUsd)
  const startedAt = deps.clock.now()
  const { stamp, runDir } = await claimRunDir(
    options.runsRoot ?? runsRoot(),
    startedAt,
  )
  // Held until the run has written scores.csv, so a `grade` pointed at a run still in progress
  // refuses instead of re-grading and publishing beside it.
  const lock = await lockRunDir(runDir, 'run', log)
  try {
    const manifest: RunManifest = {
      stamp,
      startedAt: new Date(startedAt).toISOString(),
      tasks,
      settings,
    }
    await writeJsonWhole(join(runDir, 'run.json'), manifest)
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
        const verdict = await gradeTask(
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
    const summary = await writeScores(
      runDir,
      verdicts,
      settings,
      budget.spent(),
    )
    log(summary)
    if (stoppedBy !== null) log(`stopped early (${stoppedBy})`)
    return { runDir, verdicts, summary, usd: budget.spent(), stoppedBy }
  } finally {
    await lock.release()
  }
}
