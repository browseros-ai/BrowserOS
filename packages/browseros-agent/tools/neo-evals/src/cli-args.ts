/**
 * neo-evals' flags: argv to a `Command`, and the `--help` text. Pure, so tests call it directly.
 * `cli.ts` loads it with `await import()` after the Bun version check, like every module of ours.
 */

import { resolve } from 'node:path'
import { parseArgs } from 'node:util'
import type {
  Effort,
  JudgeSettings,
  ModelChoice,
  RunSettings,
  TaskId,
} from './types'

export class UsageError extends Error {
  override readonly name = 'UsageError'
}

const EFFORTS: readonly Effort[] = ['minimal', 'low', 'medium', 'high', 'xhigh']

/** What the parser needs from modules `cli.ts` loads only after the Bun check: passed in as data. */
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

/**
 * Only the approved tasks and their backups: the release holds more, and a task outside the list
 * would pass every later check while measuring something the run was not meant to.
 */
function taskList(raw: string, defaults: CliDefaults): TaskId[] {
  const tasks = raw
    .split(',')
    .map((task) => task.trim())
    .filter(Boolean)
  if (tasks.length === 0) throw new UsageError('--tasks needs at least one id')
  const repeated = tasks.find((task, index) => tasks.indexOf(task) !== index)
  if (repeated !== undefined)
    throw new UsageError(`--tasks names ${repeated} twice`)
  const approved = new Set([...defaults.tasks, ...defaults.backups])
  const unknown = tasks.filter((task) => !approved.has(task))
  if (unknown.length > 0)
    throw new UsageError(
      `--tasks takes only the approved tasks (${defaults.tasks.join(' ')}) and their backups (${defaults.backups.join(' ')}); not ${unknown.join(', ')}`,
    )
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
    tasks:
      values.tasks === undefined
        ? defaults.tasks
        : taskList(values.tasks, defaults),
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
  --jev on|off         mount the Jev key (${s.jev ? 'on' : 'off'}); on is refused until Jev's spend can be capped
  --image TAG          Neo image (default: the tag built from this checkout)

grade flags: --judge-model, --judge-effort, --judge-passes (default: the judge the run recorded),
  --max-usd N (a new invocation gets a new cap, $${s.maxUsd})

tasks, in run order: ${defaults.tasks.join(' ')}
backups, to name in --tasks for a task that cannot run: ${defaults.backups.join(' ')}

Every model must be in pi-ai's catalog with a price; run and grade refuse any other before a paid call.`
}
