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
 * the rest with `await import()` after the check, the flag parser in `cli-args.ts` included. A test
 * holds it to that.
 */

import type { CliDefaults, Command } from './cli-args'
import type { RunLock } from './grade-run'
import type { RunSummary } from './invocation'
import type { RunManifest } from './run-eval'
import type { Verdict } from './types'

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

const out = (line: string) => process.stdout.write(`${line}\n`)
const err = (line: string) => process.stderr.write(`${line}\n`)

/**
 * 0: every task scored (or leaked); 1: some task incomplete or not run, a Neo left behind included,
 * and so a re-grade that stopped at a task it could not grade; 130: Ctrl-C stopped the run or re-grade.
 * (2, a usage error, a preflight refusal or a run folder in use, comes before there is a summary.)
 */
export function exitCode(
  summary: Pick<RunSummary, 'stoppedBy'> & {
    readonly verdicts: ReadonlyArray<Pick<Verdict, 'status'>>
  },
): number {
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
      jev: command.settings.jev,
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
  const { applyJudgeFlags } = await import('./cli-args')
  const { gradeRun, lockRunDir, readRunManifest } = await import('./grade-run')
  const { preflightGrade } = await import('./preflight')
  // First, before run.json is read: from here to the end, this process alone writes the run folder.
  // A `run` or `grade` already using it is refused here, long before any paid call.
  let lock: RunLock
  try {
    lock = await lockRunDir(command.runDir, 'grade', out)
  } catch (error) {
    err(`neo-evals: ${messageOf(error)}`)
    return 2
  }
  try {
    let manifest: RunManifest
    try {
      manifest = await readRunManifest(command.runDir)
    } catch (error) {
      err(`neo-evals: ${messageOf(error)}`)
      return 2
    }
    const judge = applyJudgeFlags(manifest.settings.judge, command.judge)
    const models = await openaiModels()
    const problems = preflightGrade(judge.model, { env: process.env, models })
    if (problems.length > 0) return refuse(problems)
    const summary = await gradeRun(
      { runDir: command.runDir, judge, maxUsd: command.maxUsd, lock },
      { models },
    )
    return exitCode(summary)
  } finally {
    await lock.release()
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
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
  const { parseCommand, usage, UsageError } = await import('./cli-args')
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
