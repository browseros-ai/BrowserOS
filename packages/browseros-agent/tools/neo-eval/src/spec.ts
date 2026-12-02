/**
 * The eval spec: which benchmark, which tasks (a list, even when it holds one), which Jev arms,
 * which model with which prices, the budgets, and the Neo source ref. A YAML file under `evals/`,
 * overridable from the command line. Everything a run depends on is in here or derived from it, so
 * the manifest can record the resolved spec whole.
 *
 * The model is a setting: `model` names one entry of `models` (or is an inline model, as the probe
 * spec's scripted one is), and `--model <name>` picks another entry without editing the file.
 */

import { readFile } from 'node:fs/promises'
import { dirname, resolve } from 'node:path'
import type { Price } from './pricing'

export type JevArm = 'on' | 'off'
export type BenchmarkId = 'odysseys2' | 'probe'

export interface ModelSpec {
  /** `openai` calls the OpenAI Responses API; `scripted` replays a fixed script ($0, the probe). */
  provider: 'openai' | 'scripted'
  model: string
  reasoningEffort?: string
  maxOutputTokens: number
  /**
   * What one paid attempt with this model is expected to cost at most. An attempt is not started
   * when the ledger's spend plus this would cross the cap, so a run is never begun only to be cut
   * off by the cap. Per model, since a cheap model and a frontier one differ by an order of magnitude.
   */
  attemptUsdEstimate: number
  price?: Price
}

export interface Budgets {
  /** Model turns per attempt. */
  maxTurns: number
  /** Wall-clock minutes per attempt, Neo start to grade: the hard cap. */
  attemptMinutes: number
  /** Minutes of that cap kept back for evidence, teardown and the judge: the loop stops before them. */
  gradeReserveMinutes: number
  /** The longest one `run` may take; a longer `timeout` from the model is lowered to this. */
  runTimeoutMs: number
  /** A cost guard, not a context policy: one `run` reply longer than this is cut in the middle. */
  replyChars: number
  /** Hard dollar cap over the whole shared ledger, judge included. */
  usd: number
  /** Most paid full task runs the shared ledger may ever start. */
  maxRuns: number
}

export interface JudgeSpec {
  model: string
  reasoningEffort?: string
  maxOutputTokens: number
  /** Screenshots sent to the judge, chosen across the run's steps (the last ones always). */
  maxScreenshots: number
  /** Each tool result in the judge's trajectory is clipped in the middle to this many characters. */
  toolResultChars: number
  price: Price
}

export interface Odysseys2Spec {
  repo: string
  /** The benchmark is fetched at exactly this commit; its checksums are verified at load. */
  commit: string
  /** SHA-256 of `judge-prompt.txt`, as EVALUATION.md publishes it. */
  judgePromptSha256: string
  judge: JudgeSpec
}

export interface EvalSpec {
  name: string
  benchmark: BenchmarkId
  tasks: string[]
  jev: JevArm[]
  reps: number
  /** Absolute path of the system prompt file. */
  systemPromptPath: string
  model: ModelSpec
  budgets: Budgets
  /** The Neo source ref the image is built from (a branch, tag or commit of this repository). */
  neo: { source: string }
  /** The gateway container's image, pinned by digest (egress/gateway.ts runs in it). */
  egress: { gatewayImage: string }
  odysseys2?: Odysseys2Spec
}

export interface Overrides {
  /** A name from the spec's `models`. */
  model?: string
  tasks?: string[]
  jev?: JevArm[]
  reps?: number
  budgetUsd?: number
  maxRuns?: number
}

export class SpecError extends Error {
  override readonly name = 'SpecError'
}

export async function loadSpec(
  path: string,
  overrides: Overrides = {},
): Promise<EvalSpec> {
  const absolute = resolve(path)
  let text: string
  try {
    text = await readFile(absolute, 'utf8')
  } catch {
    throw new SpecError(`cannot read spec ${absolute}`)
  }
  return parseSpec(text, absolute, overrides)
}

/** Parses and validates a spec; `specPath` anchors relative paths inside it. */
export function parseSpec(
  text: string,
  specPath: string,
  overrides: Overrides = {},
): EvalSpec {
  let raw: unknown
  try {
    raw = Bun.YAML.parse(text)
  } catch (error) {
    throw new SpecError(`spec is not valid YAML: ${String(error)}`)
  }
  const root = new Fields(raw, 'spec')
  const benchmark = root.oneOf('benchmark', ['odysseys2', 'probe'] as const)
  const spec: EvalSpec = {
    name: root.name('name'),
    benchmark,
    tasks: overrides.tasks ?? root.stringList('tasks'),
    jev:
      overrides.jev ??
      root.list('jev').map((item, i) => toArm(item, `spec.jev[${i}]`)),
    reps: overrides.reps ?? root.int('reps', 1),
    systemPromptPath: resolve(dirname(specPath), root.string('systemPrompt')),
    model: chooseModel(root, overrides.model),
    budgets: budgets(root.object('budgets'), overrides),
    neo: { source: root.object('neo').string('source') },
    egress: { gatewayImage: root.object('egress').string('gatewayImage') },
  }
  if (benchmark === 'odysseys2')
    spec.odysseys2 = odysseys2(root.object('odysseys2'))
  if (spec.tasks.length === 0)
    throw new SpecError('spec.tasks must list at least one task')
  if (new Set(spec.tasks).size !== spec.tasks.length)
    throw new SpecError('spec.tasks lists a task twice')
  if (spec.jev.length === 0)
    throw new SpecError('spec.jev must list at least one arm')
  if (new Set(spec.jev).size !== spec.jev.length)
    throw new SpecError('spec.jev lists an arm twice')
  if (spec.reps < 1) throw new SpecError('spec.reps must be at least 1')
  if (!/@sha256:[0-9a-f]{64}$/.test(spec.egress.gatewayImage)) {
    throw new SpecError(
      'spec.egress.gatewayImage must be pinned by digest (name@sha256:…)',
    )
  }
  if (spec.model.provider === 'openai' && !spec.model.price) {
    throw new SpecError('spec.model.price is required for a paid provider')
  }
  return spec
}

/** `on`, `off` or `on,off` from the command line. */
export function parseJevList(value: string): JevArm[] {
  const arms = value
    .split(',')
    .map((item, i) => toArm(item.trim(), `--jev[${i}]`))
  if (arms.length === 0 || new Set(arms).size !== arms.length) {
    throw new SpecError(`--jev must be on, off or on,off; got ${value}`)
  }
  return arms
}

/**
 * YAML 1.1 readers turn a bare `on` / `off` into true / false, so both spellings mean the arm. A
 * quoted `'on'` is the clear form and what the shipped specs use.
 */
function toArm(value: unknown, where: string): JevArm {
  if (value === 'on' || value === true) return 'on'
  if (value === 'off' || value === false) return 'off'
  throw new SpecError(`${where} must be 'on' or 'off'`)
}

/**
 * The model that drives Neo: `--model <name>`, else the spec's `model`. A name is looked up in
 * `models`; an object under `model` is used as it stands.
 */
function chooseModel(root: Fields, override: string | undefined): ModelSpec {
  const models = root.has('models') ? root.object('models') : null
  const names = models ? models.keys() : []
  const pick = (name: string, where: string): ModelSpec => {
    if (!models || !names.includes(name)) {
      throw new SpecError(
        `${where} names model '${name}', which spec.models does not list (${names.join(', ') || 'none'})`,
      )
    }
    return modelSpec(models.object(name))
  }
  if (override !== undefined) return pick(override, '--model')
  return root.isString('model')
    ? pick(root.string('model'), 'spec.model')
    : modelSpec(root.object('model'))
}

function modelSpec(fields: Fields): ModelSpec {
  const provider = fields.oneOf('provider', ['openai', 'scripted'] as const)
  const out: ModelSpec = {
    provider,
    model: fields.string('model'),
    ...(fields.has('reasoningEffort')
      ? { reasoningEffort: fields.string('reasoningEffort') }
      : {}),
    maxOutputTokens: fields.int('maxOutputTokens', 16_000),
    attemptUsdEstimate: fields.number('attemptUsdEstimate', 0),
    ...(fields.has('price') ? { price: price(fields.object('price')) } : {}),
  }
  if (out.attemptUsdEstimate < 0) {
    throw new SpecError(`${fields.where}.attemptUsdEstimate must be >= 0`)
  }
  return out
}

function budgets(fields: Fields, overrides: Overrides): Budgets {
  const out: Budgets = {
    maxTurns: fields.int('maxTurns'),
    attemptMinutes: fields.number('attemptMinutes'),
    gradeReserveMinutes: fields.number('gradeReserveMinutes', 8),
    runTimeoutMs: fields.int('runTimeoutMs'),
    replyChars: fields.int('replyChars'),
    usd: overrides.budgetUsd ?? fields.number('usd'),
    maxRuns: overrides.maxRuns ?? fields.int('maxRuns'),
  }
  if (out.maxTurns < 1)
    throw new SpecError('spec.budgets.maxTurns must be at least 1')
  if (out.attemptMinutes <= 0)
    throw new SpecError('spec.budgets.attemptMinutes must be positive')
  if (
    out.gradeReserveMinutes < 0 ||
    out.gradeReserveMinutes >= out.attemptMinutes
  ) {
    throw new SpecError(
      'spec.budgets.gradeReserveMinutes must be at least 0 and below attemptMinutes',
    )
  }
  if (out.runTimeoutMs < 1_000 || out.runTimeoutMs > 900_000) {
    throw new SpecError(
      'spec.budgets.runTimeoutMs must be 1000..900000 (Neo run limits)',
    )
  }
  if (out.replyChars < 2_000)
    throw new SpecError('spec.budgets.replyChars must be at least 2000')
  if (!(out.usd >= 0)) throw new SpecError('budget usd must be >= 0')
  if (!(out.maxRuns >= 0)) throw new SpecError('budget maxRuns must be >= 0')
  return out
}

function odysseys2(fields: Fields): Odysseys2Spec {
  const commit = fields.string('commit')
  if (!/^[0-9a-f]{40}$/.test(commit)) {
    throw new SpecError(
      'spec.odysseys2.commit must be a full 40-hex commit id (the benchmark is pinned)',
    )
  }
  const judge = fields.object('judge')
  return {
    repo: fields.string('repo'),
    commit,
    judgePromptSha256: fields.string('judgePromptSha256'),
    judge: {
      model: judge.string('model'),
      ...(judge.has('reasoningEffort')
        ? { reasoningEffort: judge.string('reasoningEffort') }
        : {}),
      maxOutputTokens: judge.int('maxOutputTokens', 32_000),
      maxScreenshots: judge.int('maxScreenshots', 15),
      toolResultChars: judge.int('toolResultChars', 6_000),
      price: price(judge.object('price')),
    },
  }
}

function price(fields: Fields): Price {
  return {
    inputPerM: fields.number('inputPerM'),
    cachedInputPerM: fields.number('cachedInputPerM'),
    ...(fields.has('cacheWritePerM')
      ? { cacheWritePerM: fields.number('cacheWritePerM') }
      : {}),
    outputPerM: fields.number('outputPerM'),
    ...(fields.has('longContextAbove')
      ? {
          longContextAbove: fields.int('longContextAbove'),
          longContextInputFactor: fields.number('longContextInputFactor', 1),
          longContextOutputFactor: fields.number('longContextOutputFactor', 1),
        }
      : {}),
    asOf: fields.string('asOf'),
    source: fields.string('source'),
  }
}

/** Typed reads from a parsed YAML object, each failure naming its full path. */
class Fields {
  private readonly record: Record<string, unknown>

  constructor(
    value: unknown,
    private readonly path: string,
  ) {
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new SpecError(`${path} must be a mapping`)
    }
    this.record = value as Record<string, unknown>
  }

  /** Where this mapping sits in the spec, for error messages. */
  get where(): string {
    return this.path
  }

  has(key: string): boolean {
    return this.record[key] !== undefined && this.record[key] !== null
  }

  keys(): string[] {
    return Object.keys(this.record)
  }

  isString(key: string): boolean {
    return typeof this.record[key] === 'string'
  }

  private value(key: string): unknown {
    if (!this.has(key)) throw new SpecError(`${this.path}.${key} is required`)
    return this.record[key]
  }

  string(key: string): string {
    const value = this.value(key)
    if (typeof value !== 'string' || value.trim() === '') {
      throw new SpecError(
        `${this.path}.${key} must be a non-empty string (quote dates and arms)`,
      )
    }
    return value
  }

  /** A name used in folder names: letters, digits, dot, dash, underscore. */
  name(key: string): string {
    const value = this.string(key)
    if (!/^[A-Za-z0-9._-]{1,64}$/.test(value)) {
      throw new SpecError(
        `${this.path}.${key} may hold only letters, digits, '.', '-' and '_'`,
      )
    }
    return value
  }

  number(key: string, fallback?: number): number {
    if (!this.has(key) && fallback !== undefined) return fallback
    const value = this.value(key)
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new SpecError(`${this.path}.${key} must be a number`)
    }
    return value
  }

  int(key: string, fallback?: number): number {
    const value = this.number(key, fallback)
    if (!Number.isInteger(value))
      throw new SpecError(`${this.path}.${key} must be an integer`)
    return value
  }

  oneOf<const T extends string>(key: string, allowed: readonly T[]): T {
    const value = this.string(key)
    if (!(allowed as readonly string[]).includes(value)) {
      throw new SpecError(
        `${this.path}.${key} must be one of ${allowed.join(', ')}`,
      )
    }
    return value as T
  }

  object(key: string): Fields {
    return new Fields(this.value(key), `${this.path}.${key}`)
  }

  list(key: string): unknown[] {
    const value = this.value(key)
    if (!Array.isArray(value))
      throw new SpecError(`${this.path}.${key} must be a list`)
    return value
  }

  stringList(key: string): string[] {
    return this.list(key).map((item, i) => {
      if (typeof item !== 'string' || item.trim() === '') {
        throw new SpecError(
          `${this.path}.${key}[${i}] must be a non-empty string`,
        )
      }
      return item
    })
  }
}
