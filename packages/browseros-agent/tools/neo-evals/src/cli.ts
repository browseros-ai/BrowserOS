/**
 * neo-evals' command line. From `tools/neo-evals`:
 *
 *   bun src/cli.ts run [flags]        run the tasks, grade each once its Neo is removed, write scores.csv
 *   bun src/cli.ts grade <run-dir>    re-grade a run from its files (no Docker, no agent)
 *   bun src/cli.ts cleanup            remove Docker objects a crashed run left, by this tool's label
 *
 * The Bun version is checked before anything else. pi-durable's storage needs `node:sqlite`, which
 * Bun before 1.4.2 lacks, and a static import of our modules would fail on such a Bun before any
 * check could run. So this file imports none of them statically (type imports are erased) and loads
 * the rest with `await import()` after the check. A test holds it to that.
 */

import { resolve } from 'node:path'
import { parseArgs } from 'node:util'
import type { RunSummary } from './run-eval'
import type {
  Effort,
  JudgeSettings,
  ModelChoice,
  RunSettings,
  TaskId,
} from './types'

const MIN_BUN = [1, 4, 2] as const

/** Null when `version` is new enough; otherwise what to tell the user. */
export function bunVersionProblem(version: string | undefined): string | null {
  const found = version?.match(/^(\d+)\.(\d+)\.(\d+)/)
  if (found) {
    const parts = found.slice(1, 4).map(Number)
    for (const [index, minimum] of MIN_BUN.entries()) {
      const part = parts[index] ?? 0
      if (part > minimum) return null
      if (part < minimum) break
      if (index === MIN_BUN.length - 1) return null
    }
  }
  const wanted = MIN_BUN.join('.')
  return [
    `neo-evals needs Bun ${wanted} or newer; this is ${version ? `Bun ${version}` : 'not Bun'}.`,
    `pi-durable's storage uses node:sqlite, which older Bun lacks.`,
    `Run it with the repo's pinned Bun ${wanted}: bunx bun@${wanted} src/cli.ts <command>`,
  ].join('\n')
}

export class UsageError extends Error {
  override readonly name = 'UsageError'
}

const EFFORTS: readonly Effort[] = ['minimal', 'low', 'medium', 'high', 'xhigh']

/** What the parser needs from modules it may not import statically. */
export interface CliDefaults {
  readonly settings: Omit<RunSettings, 'image'>
  readonly tasks: readonly TaskId[]
  /** Not run by default: what to name in `--tasks` in place of a task that cannot run. */
  readonly backups: readonly TaskId[]
}

/** The judge flags `run` and `grade` share; each replaces one field of the base judge. */
export interface JudgeFlags {
  readonly modelId?: string
  readonly effort?: Effort
  readonly passes?: number
}

export type Command =
  | { readonly kind: 'help' }
  | { readonly kind: 'cleanup' }
  | {
      readonly kind: 'run'
      readonly tasks: readonly TaskId[]
      readonly settings: Omit<RunSettings, 'image'>
      readonly image?: string
    }
  | {
      readonly kind: 'grade'
      readonly runDir: string
      readonly judge: JudgeFlags
      readonly maxUsd: number
    }

export function applyJudgeFlags(
  judge: JudgeSettings,
  flags: JudgeFlags,
): JudgeSettings {
  return {
    ...judge,
    model: {
      ...judge.model,
      ...(flags.modelId === undefined ? {} : { modelId: flags.modelId }),
      ...(flags.effort === undefined ? {} : { effort: flags.effort }),
    },
    ...(flags.passes === undefined ? {} : { passes: flags.passes }),
  }
}

const OPTIONS = {
  help: { type: 'boolean', short: 'h' },
  tasks: { type: 'string' },
  'max-usd': { type: 'string' },
  model: { type: 'string' },
  effort: { type: 'string' },
  'judge-model': { type: 'string' },
  'judge-effort': { type: 'string' },
  'judge-passes': { type: 'string' },
  'max-turns': { type: 'string' },
  'max-minutes': { type: 'string' },
  jev: { type: 'string' },
  image: { type: 'string' },
} as const

function parse(argv: readonly string[]) {
  return parseArgs({
    args: [...argv],
    options: OPTIONS,
    allowPositionals: true,
    strict: true,
  })
}

type Values = ReturnType<typeof parse>['values']

function positiveNumber(flag: string, raw: string): number {
  const value = Number(raw)
  if (!(raw.trim() !== '' && Number.isFinite(value) && value > 0))
    throw new UsageError(`--${flag} needs a number above 0, not "${raw}"`)
  return value
}

function positiveInteger(flag: string, raw: string): number {
  const value = positiveNumber(flag, raw)
  if (!Number.isInteger(value))
    throw new UsageError(`--${flag} needs a whole number, not "${raw}"`)
  return value
}

/** A day: past it a timer overflows, and Neo's tab idle timeout (at most 86,400 s) cannot cover it. */
const MAX_MINUTES = 24 * 60

function minutes(raw: string): number {
  const value = positiveNumber('max-minutes', raw)
  if (value > MAX_MINUTES)
    throw new UsageError(`--max-minutes can be at most ${MAX_MINUTES}`)
  return value
}

function effort(flag: string, raw: string): Effort {
  const found = EFFORTS.find((candidate) => candidate === raw)
  if (found === undefined)
    throw new UsageError(`--${flag} must be one of ${EFFORTS.join(', ')}`)
  return found
}

function modelId(flag: string, raw: string): string {
  if (!raw.trim()) throw new UsageError(`--${flag} needs a model id`)
  return raw.trim()
}

function judgeFlags(values: Values): JudgeFlags {
  return {
    ...(values['judge-model'] === undefined
      ? {}
      : { modelId: modelId('judge-model', values['judge-model']) }),
    ...(values['judge-effort'] === undefined
      ? {}
      : { effort: effort('judge-effort', values['judge-effort']) }),
    ...(values['judge-passes'] === undefined
      ? {}
      : { passes: positiveInteger('judge-passes', values['judge-passes']) }),
  }
}

function taskList(raw: string): TaskId[] {
  const tasks = raw
    .split(',')
    .map((task) => task.trim())
    .filter(Boolean)
  if (tasks.length === 0) throw new UsageError('--tasks needs at least one id')
  const repeated = tasks.find((task, index) => tasks.indexOf(task) !== index)
  if (repeated !== undefined)
    throw new UsageError(`--tasks names ${repeated} twice`)
  return tasks
}

function runCommand(values: Values, defaults: CliDefaults): Command {
  const base = defaults.settings
  const agent: ModelChoice = {
    ...base.agent,
    ...(values.model === undefined
      ? {}
      : { modelId: modelId('model', values.model) }),
    ...(values.effort === undefined
      ? {}
      : { effort: effort('effort', values.effort) }),
  }
  if (values.jev !== undefined && values.jev !== 'on' && values.jev !== 'off')
    throw new UsageError('--jev must be on or off')
  if (values.image !== undefined && !values.image.trim())
    throw new UsageError('--image needs a tag')
  return {
    kind: 'run',
    tasks: values.tasks === undefined ? defaults.tasks : taskList(values.tasks),
    settings: {
      ...base,
      agent,
      limits: {
        ...base.limits,
        ...(values['max-turns'] === undefined
          ? {}
          : { maxTurns: positiveInteger('max-turns', values['max-turns']) }),
        ...(values['max-minutes'] === undefined
          ? {}
          : { minutes: minutes(values['max-minutes']) }),
      },
      judge: applyJudgeFlags(base.judge, judgeFlags(values)),
      maxUsd:
        values['max-usd'] === undefined
          ? base.maxUsd
          : positiveNumber('max-usd', values['max-usd']),
      jev: values.jev === undefined ? base.jev : values.jev === 'on',
    },
    ...(values.image === undefined ? {} : { image: values.image.trim() }),
  }
}

/** Parses argv (without `bun src/cli.ts`). Throws `UsageError` with a plain sentence. */
export function parseCommand(
  argv: readonly string[],
  defaults: CliDefaults,
): Command {
  let parsed: ReturnType<typeof parse>
  try {
    parsed = parse(argv)
  } catch (error) {
    throw new UsageError(error instanceof Error ? error.message : String(error))
  }
  const { values, positionals } = parsed
  const [name, ...rest] = positionals
  if (values.help || name === undefined || name === 'help')
    return { kind: 'help' }
  const misplaced = (allowed: readonly string[]) =>
    Object.keys(values).find((flag) => !allowed.includes(flag))
  switch (name) {
    case 'run': {
      if (rest.length > 0)
        throw new UsageError(`run takes no arguments, got "${rest.join(' ')}"`)
      return runCommand(values, defaults)
    }
    case 'grade': {
      const [runDir, ...extra] = rest
      if (runDir === undefined) throw new UsageError('grade needs a run folder')
      if (extra.length > 0)
        throw new UsageError(
          `grade takes one run folder, got "${rest.join(' ')}"`,
        )
      const wrong = misplaced([
        'judge-model',
        'judge-effort',
        'judge-passes',
        'max-usd',
      ])
      if (wrong !== undefined)
        throw new UsageError(`--${wrong} is a run flag; grade does not take it`)
      return {
        kind: 'grade',
        runDir: resolve(runDir),
        judge: judgeFlags(values),
        maxUsd:
          values['max-usd'] === undefined
            ? defaults.settings.maxUsd
            : positiveNumber('max-usd', values['max-usd']),
      }
    }
    case 'cleanup': {
      const wrong = misplaced([])
      if (rest.length > 0 || wrong !== undefined)
        throw new UsageError('cleanup takes no arguments or flags')
      return { kind: 'cleanup' }
    }
    default:
      throw new UsageError(
        `unknown command "${name}"; use run, grade or cleanup`,
      )
  }
}

export function usage(defaults: CliDefaults): string {
  const s = defaults.settings
  return `usage: bun src/cli.ts <command> [flags]

commands:
  run               run the tasks, grade each one after its Neo is removed, write scores.csv
  grade <run-dir>   re-grade a run from its files and rewrite scores.csv (no Docker, no agent)
  cleanup           remove Docker objects a crashed run left behind, found by this tool's label

run flags, with defaults:
  --tasks a,b          task ids in run order (${defaults.tasks.length} approved tasks)
  --max-usd N          hard spend cap for this invocation, agent and judge ($${s.maxUsd})
  --model ID           agent model, as pi-ai's catalog names it (${s.agent.modelId})
  --effort E           agent effort: ${EFFORTS.join('|')} (${s.agent.effort})
  --judge-model ID     judge model (${s.judge.model.modelId})
  --judge-effort E     judge effort (${s.judge.model.effort})
  --judge-passes N     judge passes; each item takes the majority status (${s.judge.passes})
  --max-turns N        model turns per task (${s.limits.maxTurns})
  --max-minutes N      minutes per task (${s.limits.minutes})
  --jev on|off         mount the Jev key and check the Jev helpers are offered (${s.jev ? 'on' : 'off'})
  --image TAG          Neo image (default: the tag built from this checkout)

grade flags: --judge-model, --judge-effort, --judge-passes (default: the judge the run recorded),
  --max-usd N (a new invocation gets a new cap, $${s.maxUsd})

tasks, in run order: ${defaults.tasks.join(' ')}
backups, to name in --tasks for a task that cannot run: ${defaults.backups.join(' ')}

Every model must be in pi-ai's catalog with a price; run and grade refuse any other before a paid call.`
}

const out = (line: string) => process.stdout.write(`${line}\n`)
const err = (line: string) => process.stderr.write(`${line}\n`)

/** 0: every task scored (or leaked); 1: some task incomplete or not run; 130: stopped by Ctrl-C. */
function exitCode(summary: RunSummary): number {
  if (summary.stoppedBy === 'interrupted') return 130
  return summary.verdicts.every(
    (verdict) =>
      verdict.status.startsWith('scored') || verdict.status === 'invalid_leak',
  )
    ? 0
    : 1
}

/** The real model collection: pi-ai's OpenAI provider, which reads OPENAI_API_KEY. */
async function openaiModels() {
  const { createModels } = await import('@earendil-works/pi-ai/models')
  const { openaiProvider } = await import(
    '@earendil-works/pi-ai/providers/openai'
  )
  const models = createModels()
  models.setProvider(openaiProvider())
  return models
}

function refuse(problems: readonly string[]): number {
  err('preflight refused, before any Neo started or any paid call:')
  for (const problem of problems) err(`- ${problem}`)
  return 2
}

async function run(command: Extract<Command, { kind: 'run' }>) {
  const models = await openaiModels()
  const { dockerProblem, preflightRun } = await import('./preflight')
  const { resolveImage } = await import('./neo/image')
  const { publicTask } = await import('./odysseys')
  const checked = await preflightRun(
    {
      taskIds: command.tasks,
      agent: command.settings.agent,
      judge: command.settings.judge.model,
      ...(command.image === undefined ? {} : { image: command.image }),
    },
    { env: process.env, models, dockerProblem, resolveImage, publicTask },
  )
  if (!checked.ok) return refuse(checked.problems)
  const { runEval } = await import('./run-eval')
  const { startNeo } = await import('./neo/docker-neo')
  const { systemClock } = await import('./attempt')
  const summary = await runEval(
    {
      tasks: checked.tasks,
      settings: { ...command.settings, image: checked.image },
    },
    { models, startNeo, clock: systemClock },
  )
  return exitCode(summary)
}

async function grade(command: Extract<Command, { kind: 'grade' }>) {
  const { gradeRun, readRunManifest } = await import('./run-eval')
  const { preflightGrade } = await import('./preflight')
  let manifest: Awaited<ReturnType<typeof readRunManifest>>
  try {
    manifest = await readRunManifest(command.runDir)
  } catch (error) {
    err(`neo-evals: ${error instanceof Error ? error.message : String(error)}`)
    return 2
  }
  const judge = applyJudgeFlags(manifest.settings.judge, command.judge)
  const models = await openaiModels()
  const problems = preflightGrade(judge.model, { env: process.env, models })
  if (problems.length > 0) return refuse(problems)
  const summary = await gradeRun(
    { runDir: command.runDir, judge, maxUsd: command.maxUsd },
    { models },
  )
  return exitCode(summary)
}

async function cleanup() {
  const { cleanupStale } = await import('./neo/docker-neo')
  const { removed } = await cleanupStale()
  out(
    removed.length === 0
      ? 'cleanup: nothing of this tool was left behind'
      : `cleanup: removed ${removed.join(', ')}`,
  )
  return 0
}

export async function main(argv: readonly string[]): Promise<number> {
  const tooOld = bunVersionProblem(
    typeof Bun === 'undefined' ? undefined : Bun.version,
  )
  if (tooOld !== null) {
    err(tooOld)
    return 2
  }
  const { DEFAULTS } = await import('./types')
  const { TEN_TASKS, BACKUP_TASKS } = await import('./odysseys')
  const defaults: CliDefaults = {
    settings: DEFAULTS,
    tasks: TEN_TASKS,
    backups: BACKUP_TASKS,
  }
  let command: Command
  try {
    command = parseCommand(argv, defaults)
  } catch (error) {
    if (!(error instanceof UsageError)) throw error
    err(`neo-evals: ${error.message}`)
    err('see: bun src/cli.ts --help')
    return 2
  }
  switch (command.kind) {
    case 'help':
      out(usage(defaults))
      return 0
    case 'cleanup':
      return cleanup()
    case 'run':
      return run(command)
    case 'grade':
      return grade(command)
  }
}

if (import.meta.main) {
  main(process.argv.slice(2)).then(
    (code) => process.exit(code),
    (error: unknown) => {
      err(
        `neo-evals: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`,
      )
      process.exit(1)
    },
  )
}
