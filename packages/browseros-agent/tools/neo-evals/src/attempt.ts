/**
 * One attempt: one task on one fresh Neo, from start to `attempt.json`.
 *
 *   instruction.md → startNeo → step 0 (the harness opens the start URL) → runAgent (model ⇄ neo_run)
 *     → collectEvidence (only while Neo is up) → stop() → attempt.json
 *
 * Step 0 is tried twice. If both tries fail, the agent still runs, and its first message says the
 * page could not be opened and why, instead of claiming it is open.
 *
 * Teardown is the invariant this module exists for. `stop()` runs in `finally` on every path
 * (answer, turn limit, time limit, Ctrl-C, Neo down, spend cap, a thrown error), and `attempt.json`
 * is written after it, with `neoRemoved: true` only once `stop()` resolved (a start that failed and
 * could not remove what it made counts as not removed). The grader refuses an attempt whose Neo may
 * still be up, so grading never overlaps a live browser, and the run stops there.
 *
 * pi-durable cannot say why a run stopped: a time-limit stop and Ctrl-C both end as `aborted`, a
 * spend-cap refusal as `model_error`. So every stop this module causes goes through one
 * AbortController, and its reason (an `AbortReason`; the first abort wins) becomes the record's.
 */

import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { runAgent } from './agent'
import type { Budget } from './budget'
import { refuseJev } from './preflight'
import {
  type AbortReason,
  type AgentOutcome,
  type AttemptRecord,
  type EvidenceSummary,
  NeoDownError,
  type NeoInstance,
  NeoLeftBehindError,
  type PublicTask,
  REPLIES_FILE,
  type RunReply,
  type RunRequest,
  type RunSettings,
  SpendCapError,
  type StartNeo,
  type StopReason,
} from './types'
import { writeJsonWhole } from './write-whole'

/** Wall time, injectable so a test can end the time limit without waiting 90 minutes. */
export interface Clock {
  now(): number
  /** Calls `fire` once after `ms`. Returns a function that cancels it. */
  timer(ms: number, fire: () => void): () => void
}

export const systemClock: Clock = {
  now: () => Date.now(),
  timer(ms, fire) {
    const handle = setTimeout(fire, ms)
    return () => clearTimeout(handle)
  },
}

export interface AttemptDeps {
  readonly startNeo: StartNeo
  /** The run's one budget. Agent calls go through its `models`; its spend delta is this task's cost. */
  readonly budget: Budget
  readonly settings: RunSettings
  /** The run's stamp. Neo labels every Docker object with it, so cleanup can find them by label. */
  readonly runStamp: string
  readonly clock: Clock
  /** Aborted on Ctrl-C. The attempt then ends `interrupted`, after its full teardown. */
  readonly interrupt?: AbortSignal
  readonly log?: (line: string) => void
}

/** Neo accepts `tabs.idleCloseSeconds` up to this. */
const IDLE_CLOSE_MAX_SECONDS = 86_400
/** Margin past the time limit, so the agent's tab outlives the task even when left idle. */
const IDLE_CLOSE_MARGIN_SECONDS = 600

/** Neo closes a tab idle this long. It must exceed the task's time limit, or the tab can vanish mid-task. */
export function idleCloseSeconds(minutes: number): number {
  return Math.min(
    IDLE_CLOSE_MAX_SECONDS,
    Math.ceil(minutes * 60) + IDLE_CLOSE_MARGIN_SECONDS,
  )
}

/** The same two fields the model's first message holds, kept for a human reader. */
function instructionText(task: PublicTask): string {
  return `${task.instruction.trim()}\n\nStart URL: ${task.startUrl}\n`
}

/** Step 0: the harness, not the model, opens the start page, so the model's first turn starts there. */
function startPageScript(startUrl: string): string {
  return `await page.goto(${JSON.stringify(startUrl)}, { waitUntil: 'domcontentloaded' }); return { url: page.url(), title: await page.title() }`
}

/** Step 0 gets one more try after an error or a timeout: a first load that stalls often works next time. */
const START_PAGE_TRIES = 2
/** The most of Neo's reply that the model's first message quotes when the start page did not open. */
const START_NOTE_CHARS = 500

/**
 * Opens the start page as harness step 0. Null when it opened; otherwise why not, clipped, for the
 * model's first message: a model told the page is open when it is not may report a page it never
 * saw. A NeoDownError still throws, as at any step: then Neo itself is gone.
 */
async function openStartPage(
  neo: NeoInstance,
  task: PublicTask,
  settings: RunSettings,
  signal: AbortSignal,
  log: (line: string) => void,
): Promise<string | null> {
  let note: string | null = null
  for (let tryNumber = 1; tryNumber <= START_PAGE_TRIES; tryNumber++) {
    const reply = await neo.run({
      code: startPageScript(task.startUrl),
      step: 0,
      by: 'harness',
      timeoutMs: settings.limits.runTimeoutMs,
      signal,
    })
    const failed =
      reply.isError || reply.status === 'error' || reply.status === 'timeout'
    if (!failed) return null
    note = `${reply.status}: ${clip(reply.text, START_NOTE_CHARS)}`
    log(
      `${task.id}: opening the start page failed (try ${tryNumber} of ${START_PAGE_TRIES}): ${note}`,
    )
  }
  return note
}

function clip(text: string, chars: number): string {
  const trimmed = text.trim()
  return trimmed.length <= chars ? trimmed : `${trimmed.slice(0, chars - 1)}…`
}

interface Ending {
  readonly reason: StopReason
  readonly detail: string | null
}

/** Ends whose task is still judged on the evidence it left. */
const JUDGED: ReadonlySet<StopReason> = new Set([
  'answered',
  'turn_limit',
  'time_limit',
])

function describe(error: unknown): string {
  return error instanceof Error
    ? `${error.name}: ${error.message}`
    : String(error)
}

/**
 * Runs one task start to finish and returns what `attempt.json` holds. A failure inside the attempt
 * never throws: it ends as the record's `reason`. It throws only when the task folder cannot be
 * written at all, or for `jev: true`.
 */
export async function runAttempt(
  task: PublicTask,
  dir: string,
  deps: AttemptDeps,
): Promise<AttemptRecord> {
  const { budget, clock, settings } = deps
  // `runEval` refuses Jev first. This is the step that hands the flag to Neo, so a caller that skips
  // `runEval` is refused here too, before Neo can mount the key that Jev spends outside the cap.
  refuseJev(settings.jev)
  const log = deps.log ?? (() => {})
  const startedAt = clock.now()
  const spentBefore = budget.spent()
  await mkdir(dir, { recursive: true })
  await writeFile(join(dir, 'instruction.md'), instructionText(task))

  const stopping = new AbortController()
  const abort = (reason: AbortReason) => {
    if (!stopping.signal.aborted) stopping.abort(reason)
  }
  // A Neo that stopped answering ends the attempt at once, from whichever call noticed. A
  // NeoDownError after an abort we sent is only the echo of a cut request, not a dead Neo.
  let neoDownDetail: string | null = null
  const neoDown = (error: unknown) => {
    if (stopping.signal.aborted) return
    neoDownDetail = describe(error)
    abort('neo_down')
  }
  const onInterrupt = () => abort('interrupted')
  if (deps.interrupt?.aborted) onInterrupt()
  deps.interrupt?.addEventListener('abort', onInterrupt)
  // The budget refuses a call before it is sent; ending the attempt here keeps the agent from
  // retrying into the same refusal.
  const stopListeningToBudget = budget.onRefuse(() => abort('spend_cap'))
  let cancelTimeLimit = () => {}

  let neo: NeoInstance | null = null
  let stage: 'start' | 'step 0' | 'agent' = 'start'
  let outcome: AgentOutcome | null = null
  let thrown: Ending | null = null
  let evidence: EvidenceSummary | null = null
  let evidenceFailure: Ending | null = null
  let removeError: string | null = null
  // A start that failed and then failed to remove what it had made hands back no instance to stop,
  // yet part of that Neo may still be up. It must count as not removed, whatever ended the attempt.
  let leftBehind: string | null = null

  try {
    try {
      stopping.signal.throwIfAborted()
      neo = await deps.startNeo({
        taskId: task.id,
        runStamp: deps.runStamp,
        image: settings.image,
        jev: settings.jev,
        idleCloseSeconds: idleCloseSeconds(settings.limits.minutes),
        signal: stopping.signal,
      })
      const live = neo
      stage = 'step 0'
      const startNote = await openStartPage(
        live,
        task,
        settings,
        stopping.signal,
        log,
      )
      stage = 'agent'
      // The model's clock starts on the start page: Neo's start-up is not its time.
      cancelTimeLimit = clock.timer(settings.limits.minutes * 60_000, () =>
        abort('time_limit'),
      )
      outcome = await runAgent({
        task,
        startNote,
        dir,
        model: settings.agent,
        models: budget.models,
        neo: {
          tool: live.tool,
          async run(request: RunRequest): Promise<RunReply> {
            try {
              return await live.run(request)
            } catch (error) {
              if (error instanceof NeoDownError) neoDown(error)
              throw error
            }
          },
        },
        limits: settings.limits,
        signal: stopping.signal,
      })
    } catch (error) {
      if (error instanceof NeoLeftBehindError) leftBehind = describe(error)
      // A start that failed is Neo down whatever it threw; so is a NeoDownError at any later stage.
      if (stage === 'start' || error instanceof NeoDownError) neoDown(error)
      // An abort names the reason itself (see `decide`); what it made a library throw is its echo.
      if (!stopping.signal.aborted)
        thrown =
          error instanceof SpendCapError
            ? { reason: 'spend_cap', detail: null }
            : { reason: 'model_error', detail: `${stage}: ${describe(error)}` }
    } finally {
      cancelTimeLimit()
    }

    // The evidence dies with the container: read it now, unless Neo is already gone.
    if (neo !== null && stopping.signal.reason !== 'neo_down') {
      try {
        evidence = await neo.collectEvidence(dir)
      } catch (error) {
        evidenceFailure = {
          reason: error instanceof NeoDownError ? 'neo_down' : 'model_error',
          detail: `evidence: ${describe(error)}`,
        }
      }
    }
  } finally {
    stopListeningToBudget()
    deps.interrupt?.removeEventListener('abort', onInterrupt)
    // No instance means nothing to remove: a start that fails or is aborted removes its own objects.
    if (neo !== null) removeError = await removeNeo(neo, log)
  }

  const stopped = decide(outcome, thrown, stopping.signal, neoDownDetail)
  // A judged end needs its evidence; without it the task cannot be graded, and our side failed.
  const ended =
    evidenceFailure && JUDGED.has(stopped.reason) ? evidenceFailure : stopped
  const counted = outcome
    ? { steps: outcome.steps, turns: outcome.turns }
    : await countSteps(dir)
  const endedAt = clock.now()
  const unremoved =
    leftBehind ??
    (removeError === null ? null : `Neo was not removed: ${removeError}`)
  // A left-behind start that also ended the attempt as neo_down is already its detail.
  const details = [ended.detail, unremoved].filter(
    (text, index, all): text is string =>
      text !== null && all.indexOf(text) === index,
  )
  const record: AttemptRecord = {
    taskId: task.id,
    title: task.title,
    reason: ended.reason,
    detail: details.join('; ') || null,
    startedAt: new Date(startedAt).toISOString(),
    endedAt: new Date(endedAt).toISOString(),
    minutes: Math.round(((endedAt - startedAt) / 60_000) * 100) / 100,
    turns: counted.turns,
    steps: counted.steps,
    agentUsd: budget.spent() - spentBefore,
    evidence,
    neoRemoved: unremoved === null,
    toolsSeen: neo?.toolsSeen ?? [],
    settings,
    // In every record, a Neo that never started included: this runner keeps replies.jsonl, so the
    // grader reads a missing file as one with no lines, and deleting it cannot hide a turn.
    repliesKept: true,
    // Counted last, when no reply can still come: the agent and Neo are both done by now. The
    // grader holds the file to this number, so cutting or deleting it later cannot hide a reply,
    // not even one that broke off before any turn was counted.
    replyLines: await countLines(join(dir, REPLIES_FILE)),
  }
  // `grade` rebuilds the task's row from this file alone: a torn one would cost the attempt.
  await writeJsonWhole(join(dir, 'attempt.json'), record)
  return record
}

/**
 * The lines of `file` as the grader reads them: each line that is not blank, the last one too when
 * its newline is missing. Counting newlines instead would miss a whole last line that lost its
 * newline, which the grader still reads; deleting the file would then hide that reply. 0 when the
 * file is missing, as when Neo never started and the agent never ran. Null when it is there but
 * cannot be read: never a throw, so the attempt is still recorded and the run goes on, and the
 * grader calls records with no count incomplete.
 */
async function countLines(file: string): Promise<number | null> {
  let text: string
  try {
    text = await readFile(file, 'utf8')
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'ENOENT' ? 0 : null
  }
  return text.split('\n').filter((line) => line.trim() !== '').length
}

/**
 * Why the agent's part ended. A natural end the agent reached comes first: an answer or the turn
 * cap really happened, even if an abort raced it. Then the abort this attempt sent, which names the
 * real cause. Then whatever was thrown, then the agent's own report.
 */
function decide(
  outcome: AgentOutcome | null,
  thrown: Ending | null,
  signal: AbortSignal,
  neoDownDetail: string | null,
): Ending {
  if (outcome?.ended === 'answered') return { reason: 'answered', detail: null }
  if (outcome?.ended === 'turn_limit')
    return { reason: 'turn_limit', detail: null }
  if (signal.aborted) {
    const reason = signal.reason as AbortReason
    return { reason, detail: reason === 'neo_down' ? neoDownDetail : null }
  }
  if (thrown) return thrown
  if (outcome?.ended === 'model_error')
    return { reason: 'model_error', detail: outcome.detail }
  return {
    reason: 'model_error',
    detail: 'the agent ended aborted, but the attempt sent no abort',
  }
}

/** Steps and turns from `trajectory.jsonl`, for when the agent threw instead of returning. */
async function countSteps(
  dir: string,
): Promise<{ steps: number; turns: number }> {
  const text = await readFile(join(dir, 'trajectory.jsonl'), 'utf8').catch(
    () => '',
  )
  let steps = 0
  let turns = 0
  for (const line of text.split('\n')) {
    if (!line.trim()) continue
    try {
      const step = JSON.parse(line) as { kind?: string; turn?: number }
      if (step.kind !== 'step') continue
      steps++
      turns = Math.max(turns, step.turn ?? 0)
    } catch {
      // A last line cut short by a crash mid-write: the steps before it still count.
    }
  }
  return { steps, turns }
}

/**
 * Removes the container and its volume. `stop()` is idempotent, so one retry is safe; it covers a
 * second Ctrl-C that also reached a docker child process mid-stop. Returns the error, or null.
 */
async function removeNeo(
  neo: NeoInstance,
  log: (line: string) => void,
): Promise<string | null> {
  let last: unknown = null
  for (let attempt = 1; attempt <= 2; attempt++) {
    try {
      await neo.stop()
      return null
    } catch (error) {
      last = error
      log(`removing Neo failed (try ${attempt} of 2): ${describe(error)}`)
    }
  }
  return describe(last)
}
