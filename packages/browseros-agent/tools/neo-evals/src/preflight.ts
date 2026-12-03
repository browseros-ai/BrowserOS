/**
 * Checks that `run` or `grade` can start, before any Neo starts and before any paid call. Every check
 * here is free. Cheap local checks run first (the API key, the models' catalog records); Docker, the
 * image and the benchmark checkout are touched only once those pass.
 *
 * A model pi-ai's catalog does not price cannot be budgeted, so it cannot run: the preflight names
 * the model and the reason and stops. It never swaps in another model or guesses a price.
 */

import {
  getSupportedThinkingLevels,
  type Models,
} from '@earendil-works/pi-ai/models'
import type { ModelChoice, PublicTask, TaskId } from './types'

export type ModelRole = 'agent' | 'judge'

const FLAGS: Record<ModelRole, { model: string; effort: string }> = {
  agent: { model: '--model', effort: '--effort' },
  judge: { model: '--judge-model', effort: '--judge-effort' },
}

/**
 * The environment variable each provider's API key comes from, and how its API keys start. pi-ai sends
 * an OpenAI credential without `sk-` as a ChatGPT sign-in token, with no output limit in the request.
 * The budget refuses such a call, so the key is refused here, before the run's first Neo.
 */
const KEYS: Readonly<
  Record<string, { readonly variable: string; readonly prefix: string }>
> = {
  openai: { variable: 'OPENAI_API_KEY', prefix: 'sk-' },
}

/**
 * Null when pi-ai's catalog lists `choice` with a price and supports its effort and output cap;
 * otherwise why not. pi-ai would quietly clamp an unsupported effort to another one, so that is
 * refused here too.
 */
export function modelProblem(
  models: Models,
  choice: ModelChoice,
  role: ModelRole,
): string | null {
  const name = `${role} model ${choice.provider}/${choice.modelId}`
  const flag = FLAGS[role]
  const model = models.getModel(choice.provider, choice.modelId)
  if (model === undefined)
    return `${name} is not in pi-ai's catalog, so the spend cap cannot price it. Pick a catalogued model with ${flag.model} <id>.`
  if (!(model.cost.input > 0 && model.cost.output > 0))
    return `${name} has no price in pi-ai's catalog, so the spend cap cannot bound it. Pick a priced model with ${flag.model} <id>.`
  const efforts = getSupportedThinkingLevels(model)
  if (!(efforts as readonly string[]).includes(choice.effort))
    return `${name} does not support effort ${choice.effort} (it supports ${efforts.join(', ')}). Pick another with ${flag.effort}.`
  // The budget holds each call's output at this cap. A cap that is not a whole number of tokens, or
  // that is past what the model can return, holds the wrong amount, so the spend cap would not bind.
  const cap = choice.maxOutputTokens
  if (!(Number.isInteger(cap) && cap > 0 && cap <= model.maxTokens))
    return `${name} has an output cap of ${cap} tokens, but it must be a whole number from 1 to the ${model.maxTokens} the catalog allows, or the spend cap cannot hold each call. Pick another model with ${flag.model} <id>, or fix maxOutputTokens (DEFAULTS in src/types.ts; run.json for a re-grade).`
  return null
}

/** One problem per provider whose API key is missing from `env`, or is not an API key. */
function keyProblems(
  choices: readonly ModelChoice[],
  env: Readonly<Record<string, string | undefined>>,
): string[] {
  const keys = new Set(choices.flatMap(({ provider }) => KEYS[provider] ?? []))
  return [...keys].flatMap(({ variable, prefix }) => {
    const key = env[variable]
    if (!key?.trim()) return [`${variable} is not set.`]
    // Tested as pi-ai tests it: the value as it is, untrimmed.
    if (!key.startsWith(prefix))
      return [
        `${variable} does not start with ${prefix}, so pi-ai would send it as a ChatGPT sign-in token, without the output limit the spend cap holds for. Set an OpenAI API key.`,
      ]
    return []
  })
}

export interface GradePreflightDeps {
  readonly env: Readonly<Record<string, string | undefined>>
  /** Unbudgeted, real catalog: the same collection the run will wrap in its budget. */
  readonly models: Models
}

/** `grade` calls the judge, so it pays: the judge must be priced and its key set. */
export function preflightGrade(
  judge: ModelChoice,
  deps: GradePreflightDeps,
): string[] {
  const problem = modelProblem(deps.models, judge, 'judge')
  return [...keyProblems([judge], deps.env), ...(problem ? [problem] : [])]
}

export interface RunPreflightInput {
  readonly taskIds: readonly TaskId[]
  readonly agent: ModelChoice
  readonly judge: ModelChoice
  /** The CLI's `--jev`. Refused while on: see `JEV_REFUSED`. */
  readonly jev: boolean
  /** The CLI's `--image`, if given. */
  readonly image?: string
}

/**
 * With Jev, Neo's helpers call their own model on the mounted key. Those calls never pass through the
 * budget, so the spend cap can neither see nor stop them. Preflight refuses Jev for the CLI, and
 * `refuseJev` refuses it with this same message in `runEval` and `runAttempt`, which a caller can
 * reach without preflight. The plumbing (`RunSettings.jev`, the key mount) stays for when that spend
 * can be capped.
 */
export const JEV_REFUSED =
  "--jev on is refused for now: with Jev, Neo's helpers call their own model on the mounted key, and the spend cap cannot hold that spend. Run with --jev off."

/** Throws `JEV_REFUSED` when Jev is on. Each runner calls it before it writes anything or starts Neo. */
export function refuseJev(jev: boolean): void {
  if (jev) throw new Error(JEV_REFUSED)
}

export interface RunPreflightDeps extends GradePreflightDeps {
  /** Null when the Docker daemon answers; otherwise why not. */
  readonly dockerProblem: () => Promise<string | null>
  /** `neo/image.ts`: the tag to run; throws with the build command when the image is missing. */
  readonly resolveImage: (override?: string) => Promise<string>
  /** `odysseys.ts`: loads (and on first use fetches and verifies) the pinned benchmark. */
  readonly publicTask: (id: TaskId) => Promise<PublicTask>
}

export type RunPreflight =
  | {
      readonly ok: true
      readonly image: string
      readonly tasks: readonly PublicTask[]
    }
  | { readonly ok: false; readonly problems: readonly string[] }

/**
 * Everything `run` needs before its first Neo: Jev off, the key, both models priced, Docker up, the
 * image, and every selected task loaded from the benchmark.
 */
export async function preflightRun(
  input: RunPreflightInput,
  deps: RunPreflightDeps,
): Promise<RunPreflight> {
  const local = [
    ...(input.jev ? [JEV_REFUSED] : []),
    ...keyProblems([input.agent, input.judge], deps.env),
    ...[
      modelProblem(deps.models, input.agent, 'agent'),
      modelProblem(deps.models, input.judge, 'judge'),
    ].filter((problem): problem is string => problem !== null),
  ]
  if (local.length > 0) return { ok: false, problems: local }

  const problems: string[] = []
  let image = ''
  const docker = await deps.dockerProblem()
  if (docker !== null) problems.push(docker)
  else {
    try {
      image = await deps.resolveImage(input.image)
    } catch (error) {
      problems.push(`Neo image: ${message(error)}`)
    }
  }
  const tasks: PublicTask[] = []
  for (const id of input.taskIds) {
    try {
      tasks.push(await deps.publicTask(id))
    } catch (error) {
      problems.push(`task ${id}: ${message(error)}`)
    }
  }
  return problems.length > 0
    ? { ok: false, problems }
    : { ok: true, image, tasks }
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** Asks the Docker daemon for its version: read-only, and quick to fail when the daemon is down. */
export async function dockerProblem(): Promise<string | null> {
  try {
    const child = Bun.spawn(
      ['docker', 'version', '--format', '{{.Server.Version}}'],
      { stdout: 'pipe', stderr: 'pipe', timeout: 15_000 },
    )
    const [code, stderr] = await Promise.all([
      child.exited,
      new Response(child.stderr).text(),
    ])
    if (code === 0) return null
    return `Docker is not reachable (docker version exited ${code}): ${stderr.trim().split('\n')[0] ?? ''}`
  } catch (error) {
    return `Docker is not reachable: ${message(error)}`
  }
}
