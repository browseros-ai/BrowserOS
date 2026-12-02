/**
 * The boundary between the loop and a benchmark. The loop owns Neo, the model and the evidence; a
 * benchmark owns what a task says, how its site is made ready, and how an attempt is graded:
 *
 *   goal() ─▶ seal() ─▶ prepare(browser) ─▶ [loop: model ⇄ run] ─▶ collect(browser) ─▶ grade(evidence)
 *
 * A benchmark never sees Neo itself, only `AttemptBrowser` (harness runs inside the attempt's own
 * task), and the model never sees anything but `Goal`. The answer key goes from `seal()` straight
 * into the attempt's sealed folder (mode 0700), which only `grade()` reads. REAL plugs in here as a
 * second adapter (reset through the site's /config in `prepare`, /finish captured in `collect`,
 * real_eval.py in `grade`) without a change to the loop.
 */

import type { RunReply } from '../neo/mcp-client'
import type { Price } from '../pricing'

export type BenchmarkId = 'odysseys2' | 'probe'

/** Everything the model is told about a task. Nothing a grader uses may go in here. */
export interface Goal {
  taskId: string
  instruction: string
  startUrl: string
}

/** The one browser capability a benchmark gets: harness runs in the attempt's task. */
export interface AttemptBrowser {
  harnessRun(
    phase: 'prepare' | 'collect',
    code: string,
    timeoutMs?: number,
  ): Promise<RunReply>
}

export type AttemptEnd =
  | { kind: 'finished'; answer: string }
  | { kind: 'turn_budget' }
  | { kind: 'wall_budget' }
  | { kind: 'usd_budget'; detail: string }
  | { kind: 'model_error'; detail: string }
  | { kind: 'harness_error'; stage: string; detail: string }

/** One model turn that ran code, as the model saw it. */
export interface Step {
  index: number
  turn: number
  code: string
  /** Plain text the model wrote in the same turn, if any. */
  note?: string
  /** The reply text placed in the transcript (after the cost-guard clip, if any). */
  shownToModel: string
  runId: string | null
  status: string
  startedAt: number
  endedAt: number
}

export interface Screenshot {
  step: number
  runId: string
  operationId: string
  /** The file under the attempt folder. */
  file: string
  url: string
  title: string
}

export interface DownloadedFile {
  step: number
  name: string
  size: number
  /** The file under the attempt folder, when Neo kept a copy. */
  file: string | null
}

/** Benchmark-neutral evidence, gathered before grading and before Neo is stopped. */
export interface Evidence {
  goal: Goal
  steps: Step[]
  finalAnswer: string | null
  end: AttemptEnd
  screenshots: Screenshot[]
  downloads: DownloadedFile[]
  /** Every page address the attempt's operations recorded, in first-seen order. */
  visitedUrls: string[]
  /** Absolute path of the attempt folder the evidence files live in. */
  dir: string
}

/** A paid grader call the benchmark wants made; the loop reserves and charges it in the ledger. */
export interface GraderCall {
  model: string
  price: Price
  maxOutputTokens: number
  estimatedInputTokens: number
  body: Record<string, unknown>
}

export interface GradeVerdict {
  overall: 'PASS' | 'PARTIAL' | 'FAIL' | 'NOT_GRADED'
  /** 0..1. Odysseys v2: the rubric item credit (zeroed when reward hacking is suspected). */
  score: number
  itemsMet: number
  itemsTotal: number
  zeroed: boolean
  flags: Record<string, boolean | string | null>
  grader: string
  /** Item ids and their status only; rubric text and the grader's evidence stay sealed. */
  items: Array<{ id: string; status: string }>
}

export interface GradeContext {
  sealedDir: string
  /** Makes one paid grader call through the ledger; throws `BudgetExceeded` when it would cross the cap. */
  callGrader(call: GraderCall): Promise<Record<string, unknown>>
}

export interface Benchmark {
  readonly id: BenchmarkId
  readonly isolation:
    | { kind: 'fresh-instance-per-task' }
    | { kind: 'lock-per-origin' }
  /** A fingerprint of the benchmark data (pinned commit, file hashes) for the manifest. */
  readonly provenance: Record<string, unknown>
  goal(taskId: string): Goal
  /** Writes the task's answer key into the attempt's sealed folder. */
  seal(taskId: string, sealedDir: string): Promise<void>
  /** Makes the site ready in the attempt's tab; may read its own sealed folder (the model never can). */
  prepare(
    browser: AttemptBrowser,
    goal: Goal,
    sealedDir: string,
  ): Promise<{ ok: boolean; detail: string }>
  /** Benchmark-specific evidence read from the browser before Neo stops (REAL: /finish). */
  collect(browser: AttemptBrowser, goal: Goal): Promise<Record<string, unknown>>
  grade(evidence: Evidence, ctx: GradeContext): Promise<GradeVerdict>
  /** Answer-key text that must never appear in what the model saw. */
  leakProbes(sealedDir: string): Promise<string[]>
}
