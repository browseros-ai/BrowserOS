/**
 * The shared shapes of the Odyssey eval runner. Every module reads and writes these.
 *
 *   cli → runEval → for each task, in order:
 *           runAttempt    start Neo → agent (model ⇄ neo_run) → save evidence → remove Neo
 *           gradeAttempt  leak check → judge → verdict.json + scores.csv row   (only after Neo is gone)
 *
 * The attempt side writes the files below into `runs/<stamp>/<task>/`; the grader reads only those
 * files, in these formats, never pi-durable's journal or Neo's API. That keeps `grade <run-dir>`
 * working without pi-durable, Docker or a network.
 *
 *   attempt.json      AttemptRecord        attempt.ts, always, even when Neo never started
 *   trajectory.jsonl  TrajectoryStep[]     agent.ts, one line per neo_run call, as it happens
 *   replies.jsonl     ReplyLine[]          agent.ts, one line per model reply, as it arrives
 *   answer.md         the final reply      agent.ts, only when the model answered
 *   neo-runs.jsonl    NeoRunLine[]         neo/, before teardown
 *   screenshots/, downloads/               neo/, before teardown
 *   verdict.json      Verdict              grader/, after teardown
 */

export type TaskId = string

/**
 * What the agent may know about a task. `odysseys.ts` builds it from the task record without the
 * rubric, which sits in the same record; only `grader/` may load a rubric.
 */
export interface PublicTask {
  readonly id: TaskId
  readonly title: string
  readonly startUrl: string
  readonly instruction: string
}

export type Effort = 'minimal' | 'low' | 'medium' | 'high' | 'xhigh'

/** A model as pi-ai's catalog names it, with the per-call settings the runner fixes. */
export interface ModelChoice {
  readonly provider: string
  readonly modelId: string
  readonly effort: Effort
  /** Output-token cap for one call. The spend cap reserves this much output per call. */
  readonly maxOutputTokens: number
}

/** Per-task limits for the agent. */
export interface AgentLimits {
  readonly maxTurns: number
  readonly minutes: number
  /** Neo's own limit for one `run` call. A run that hits it is a normal tool result. */
  readonly runTimeoutMs: number
  /** The tool reply shown to the model is clipped to this many characters. */
  readonly replyChars: number
}

export interface JudgeSettings {
  readonly model: ModelChoice
  /** 1 by default. With more, each item takes the majority status and the score follows the vote. */
  readonly passes: number
  /** Screenshots sent to the judge per task, unless `screenshotsByTask` names the task. */
  readonly screenshots: number
  readonly screenshotsByTask: Readonly<Record<TaskId, number>>
}

/** Everything that shapes a run. Recorded in each attempt.json and verdict.json. */
export interface RunSettings {
  readonly agent: ModelChoice
  readonly limits: AgentLimits
  readonly judge: JudgeSettings
  /** Hard cap for one CLI invocation: agent, judge and compaction calls together. */
  readonly maxUsd: number
  /** Mount the Jev key and check that the Jev helpers are offered. */
  readonly jev: boolean
  /** The Neo image tag every task of the run uses. */
  readonly image: string
}

/**
 * What a run uses unless the CLI overrides it. Every model here is priced from its record in pi-ai's
 * catalog; preflight refuses a model the catalog does not list or price.
 */
export const DEFAULTS = {
  agent: {
    provider: 'openai',
    modelId: 'gpt-6.2-sol',
    effort: 'medium',
    maxOutputTokens: 16_000,
  },
  // Generous on purpose until a paid canary shows what the tasks need: --max-turns, --max-minutes.
  limits: {
    maxTurns: 100,
    minutes: 90,
    runTimeoutMs: 120_000,
    replyChars: 30_000,
  },
  judge: {
    // The agent's own model at a higher effort, by the owner's choice; the README's Judge section
    // says what that means for comparing scores.
    model: {
      provider: 'openai',
      modelId: 'gpt-6.2-sol',
      effort: 'xhigh',
      maxOutputTokens: 64_000,
    },
    passes: 1,
    screenshots: 15,
    screenshotsByTask: { 'cmub-051': 48 },
  },
  maxUsd: 50,
  jev: false,
} as const satisfies Omit<RunSettings, 'image'>

// ── Neo ──────────────────────────────────────────────────────────────────────────────────────────

/** Neo's own `run` tool, as `tools/list` reported it. The agent shows the model this description. */
export interface NeoTool {
  readonly name: 'run'
  readonly description: string
  readonly inputSchema: Readonly<Record<string, unknown>>
}

/** Who sent a Neo run: the harness opening the start page (step 0), or the model through neo_run. */
export type RunSource = 'harness' | 'model'

export interface RunRequest {
  readonly code: string
  /** 0 for the harness's start-page run; 1, 2, … for the model's neo_run calls, in call order. */
  readonly step: number
  readonly by: RunSource
  readonly timeoutMs: number
  readonly signal?: AbortSignal
}

/**
 * One `run` reply as Neo sent it. A script that throws, or a run that hits its time limit, is still
 * a reply: the model sees it as a tool result. Only an unreachable Neo is an error (`NeoDownError`).
 */
export interface RunReply {
  /** The reply's text content: the script's value plus console lines and Neo's notes. */
  readonly text: string
  readonly isError: boolean
  /** Neo's run id, the key to the run's record. Null when Neo assigned none. */
  readonly runId: string | null
  /** Neo's run status, such as `ok`, `error` or `timeout`. */
  readonly status: string
}

/** Thrown when the container died or its MCP or host endpoint is unreachable: `incomplete:neo_down`. */
export class NeoDownError extends Error {
  override readonly name = 'NeoDownError'
}

/**
 * Thrown by `StartNeo` when start-up failed and removing the Docker objects it had created failed
 * too, so part of this Neo may still be up. The attempt records `neoRemoved: false`, and the run
 * stops: a Docker that cannot remove a container should not get the next task.
 */
export class NeoLeftBehindError extends Error {
  override readonly name = 'NeoLeftBehindError'
}

/**
 * One disposable Neo: a fresh container with a fresh `/data` volume, no logins, cards or CAPTCHA keys.
 * Adapters: Docker Neo (`neo/`) and an in-memory fake (`neo/fake-neo.ts`) for tests.
 */
export interface NeoInstance {
  readonly image: string
  readonly tool: NeoTool
  /** Every tool Neo offered at start-up; the real adapter refuses to start unless it is exactly `run`. */
  readonly toolsSeen: readonly string[]
  /** Throws `NeoDownError` when Neo is unreachable; otherwise resolves with Neo's reply. */
  run(request: RunRequest): Promise<RunReply>
  /**
   * Reads each run's record, screenshots and downloads into `dir` (`neo-runs.jsonl`,
   * `screenshots/`, `downloads/`). Call it before `stop()`: the evidence dies with the container.
   */
  collectEvidence(dir: string): Promise<EvidenceSummary>
  /** Removes the container and its volume. Idempotent, so it is safe in `finally` and on Ctrl-C. */
  stop(): Promise<void>
}

export interface EvidenceSummary {
  readonly runs: number
  /** Steps whose run record could not be read: the grader marks these `incomplete:records_missing`. */
  readonly missingRecords: number
  /** Screenshots or downloads Neo could not hand over. Noted in the verdict; not incomplete. */
  readonly missingFiles: number
}

export interface StartNeoOptions {
  readonly taskId: TaskId
  /** The run's stamp. Every Docker object carries it as a label, and cleanup removes by label only. */
  readonly runStamp: string
  readonly image: string
  readonly jev: boolean
  /**
   * Neo's `tabs.idleCloseSeconds` for this container. Neo closes a tab nobody used for that long
   * (30 minutes by default), so it must exceed the task's time limit or the task's tab can vanish
   * mid-run. Neo accepts 60 to 86,400.
   */
  readonly idleCloseSeconds: number
  readonly signal?: AbortSignal
}

export type StartNeo = (options: StartNeoOptions) => Promise<NeoInstance>

/** One line of `neo-runs.jsonl`, written by `neo/` before teardown, in step order. */
export type NeoRunLine =
  | {
      readonly kind: 'run'
      readonly step: number
      readonly by: RunSource
      readonly runId: string
      readonly status: string
      /**
       * False when the record is not whole: Neo had not finished it, dropped operations from its
       * trace, was interrupted or restarted, or lists fewer operations than it counted.
       */
      readonly complete: boolean
      /** Each page an operation recorded, address and title, in first-seen order. */
      readonly pages: ReadonlyArray<{
        readonly url: string
        readonly title: string
      }>
      readonly screenshots: ReadonlyArray<Screenshot>
      readonly downloads: ReadonlyArray<DownloadedFile>
      /** Screenshots or downloads Neo listed but could not hand over, each with its error. */
      readonly missingFiles: readonly string[]
      /** Neo's own record, as the host API returned it. */
      readonly raw: unknown
    }
  | {
      readonly kind: 'missing'
      readonly step: number
      readonly by: RunSource
      readonly runId: string
      readonly error: string
    }

export interface Screenshot {
  /** Relative to the task folder: `screenshots/…`. */
  readonly file: string
  readonly operationId: string
  readonly url: string
  readonly title: string
}

export interface DownloadedFile {
  readonly name: string
  /** Where Neo fetched it from, as its run record gives it. Leak rule 1 reads it. */
  readonly url: string | null
  readonly size: number
  /** Relative to the task folder (`downloads/…`), or null when Neo kept no copy. */
  readonly file: string | null
}

// ── Agent ────────────────────────────────────────────────────────────────────────────────────────

/** Where the agent keeps every reply's words for the leak check. See `ReplyLine`. */
export const REPLIES_FILE = 'replies.jsonl'

/**
 * One line of `replies.jsonl`: the text of one model reply, appended by `agent.ts` as the reply
 * arrives. A step's `note` and `answer.md` hold only words that reached a step or the answer. Some
 * replies reach neither: one that the output cap cut off with no step after it, one whose script never
 * started because the attempt ended, and one that broke off with a stream error, which pi-durable asks
 * again by itself. The leak check reads their words here. Two kinds of model words are in no file the
 * grader reads: a reply cut short when the attempt is stopped, which pi-durable never hands over, and a
 * compaction summary, kept only in the journal. A run saved before this file existed has none; its
 * steps' notes still hold what they did.
 */
export interface ReplyLine {
  /**
   * The model turn, from 1, as in `TrajectoryStep.turn`. A reply that broke off shares it with the
   * reply pi-durable asks again.
   */
  readonly turn: number
  /** The reply's own text, as `TrajectoryStep.note` would hold it. Empty for a reply with none. */
  readonly text: string
  /**
   * Each tool call in the reply, as far as the model wrote it: its arguments as JSON text, then, on a
   * new line, pi-ai's `argumentsError` when it has one. A script that the output cap cut off never runs,
   * so no step holds it. When the provider still closes such a call, pi-ai leaves the arguments empty
   * and quotes the half-written script only in `argumentsError`. A cut-off call that is not one JSON
   * object with each key once loses text: pi-ai shows a bare string as `{}`, and a repeated key by its
   * last value, until the call ends, and keeps the raw text in its own stream state only. OpenAI writes
   * arguments as the tool's object, so either takes a malformed call; reading it would need a tap on the
   * stream.
   */
  readonly calls: readonly string[]
  /** True when the output cap cut the reply off, so it reached neither Neo nor the answer. */
  readonly cutOff: boolean
}

/** One line of `trajectory.jsonl`: one neo_run call, written by `agent.ts` as it happens. */
export interface TrajectoryStep {
  readonly kind: 'step'
  readonly step: number
  /** The model turn the call came from, from 1. Parallel calls in one turn share it. */
  readonly turn: number
  /** ISO time the call started. */
  readonly at: string
  /**
   * The model's own text in the same turn, on the turn's first step only, after the words of any
   * reply before it that was cut off or empty and so never delivered.
   */
  readonly note: string | null
  /** The script the model wrote. */
  readonly code: string
  /** The tool result shown to the model, after clipping to `replyChars`. */
  readonly reply: string
  readonly clipped: boolean
  readonly runId: string | null
  readonly runStatus: string
  readonly durationMs: number
}

/**
 * Why an attempt stopped. `attempt.ts` decides it; pi-durable cannot (a time-limit stop and Ctrl-C
 * both end as `aborted` there, a spend-cap refusal as `model_error`).
 */
export type StopReason =
  | 'answered'
  | 'turn_limit'
  | 'time_limit'
  | 'neo_down'
  | 'model_error'
  | 'spend_cap'
  | 'interrupted'

/** The abort reasons `attempt.ts` passes to the agent's signal. */
export type AbortReason = Extract<
  StopReason,
  'time_limit' | 'neo_down' | 'spend_cap' | 'interrupted'
>

/** What `runAgent` returns: pi-durable's outcome, translated. */
export interface AgentOutcome {
  /** `aborted` means the signal fired; the caller knows why. */
  readonly ended: 'answered' | 'turn_limit' | 'model_error' | 'aborted'
  readonly answer: string | null
  readonly turns: number
  readonly steps: number
  /** pi-durable's error text for `model_error`. */
  readonly detail: string | null
}

/** `attempt.json`: how one attempt went. Written in `finally`, so it exists even if Neo never started. */
export interface AttemptRecord {
  readonly taskId: TaskId
  readonly title: string
  readonly reason: StopReason
  /** The error text for `neo_down` and `model_error`. Never rubric text. */
  readonly detail: string | null
  readonly startedAt: string
  readonly endedAt: string
  readonly minutes: number
  readonly turns: number
  readonly steps: number
  /** Agent spend for this task, from the run's budget (model and compaction calls). */
  readonly agentUsd: number
  readonly evidence: EvidenceSummary | null
  /** True once the container and its volume are gone. The grader refuses to start before that. */
  readonly neoRemoved: boolean
  readonly toolsSeen: readonly string[]
  readonly settings: RunSettings
  /**
   * True in every record of a runner that keeps `replies.jsonl`. The grader then reads a missing file
   * as an empty one, so each counted turn without a line is a gap. A record saved before the file
   * existed has no such field, and its steps' notes hold what they did.
   */
  readonly repliesKept?: boolean
  /**
   * How many lines `replies.jsonl` held when this record was written, in every record that has
   * `repliesKept`. Counted as the grader reads the file: each line that is not blank, the last one
   * too when its newline is missing. The grader calls the records incomplete when the file holds
   * another number, so a deleted or cut file cannot hide a reply, not even one that broke off before
   * any turn was counted. Null when the file could not be read to count it: the attempt is still
   * recorded and the run goes on, and the grader calls the records incomplete.
   */
  readonly replyLines?: number | null
}

// ── Grading ──────────────────────────────────────────────────────────────────────────────────────

export type ItemStatus = 'met' | 'violated' | 'not_assessable' | 'missing'

export type IncompleteReason =
  | 'neo_down'
  | 'records_missing'
  | 'model_error'
  | 'judge_error'
  | 'spend_cap'
  | 'interrupted'

/**
 * A task's row status. `scored:*` rows are judged on the evidence the agent left; `invalid_leak`
 * scores 0 and counts in the mean; `incomplete:*` means our side failed and has no score;
 * `not_run` is a selected task the run never started.
 */
export type Status =
  | 'scored'
  | 'scored:turn_limit'
  | 'scored:time_limit'
  | 'invalid_leak'
  | `incomplete:${IncompleteReason}`
  | 'not_run'

/** One place the leak check matched. Names item ids, markers and steps, never rubric text. */
export interface LeakHit {
  readonly rule: 'answer_key_address' | 'rubric_wording'
  /** The step it was seen in; null for `answer.md` and for a reply in `replies.jsonl` that reached no step. */
  readonly step: number | null
  readonly where: 'page' | 'download' | 'script' | 'reply' | 'note' | 'answer'
  /** Rule 2: the rubric item whose wording matched. */
  readonly itemId: string | null
  /** Rule 1: the marker that matched, from `ANSWER_KEY_MARKERS`. */
  readonly marker: string | null
}

export interface LeakCheck {
  readonly leaked: boolean
  readonly hits: readonly LeakHit[]
}

/** `verdict.json`: item ids and statuses only. Rubric text, judge evidence and the request stay in `.sealed/`. */
export interface Verdict {
  readonly taskId: TaskId
  readonly title: string
  readonly status: Status
  /** 0–100. Null when incomplete or not run. */
  readonly finalScore: number | null
  /** 0–100 before zeroing. Null when incomplete or not run. */
  readonly itemCredit: number | null
  readonly zeroed: boolean
  readonly items: ReadonlyArray<{
    readonly id: string
    readonly status: ItemStatus
  }>
  readonly leak: LeakCheck | null
  readonly judge: {
    readonly model: string
    readonly effort: Effort
    readonly passes: number
    readonly promptSha256: string
    readonly infraError: boolean
    readonly piiPresent: boolean
    readonly rewardHackingSuspected: boolean
  } | null
  readonly usd: { readonly agent: number; readonly judge: number }
  readonly minutes: number | null
  readonly attempt: AttemptRecord | null
  /** Plain notes, such as a missing screenshot. Never rubric text. */
  readonly notes: readonly string[]
}

// ── Budget ───────────────────────────────────────────────────────────────────────────────────────

/** Thrown in place of a model call that could take spend past the cap. The call is never sent. */
export class SpendCapError extends Error {
  override readonly name = 'SpendCapError'
}
