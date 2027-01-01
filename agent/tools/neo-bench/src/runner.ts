/**
 * Runs the scenario catalogue against one MCP endpoint and summarizes latency by scenario and
 * by step (the client-side per-operation breakdown). Optional host API lookups add the server's
 * own per-operation durations from the trace record (`GET /v1/runs/{id}?wait=5`).
 */

import { now } from './clock'
import {
  collectMemoryWindow,
  type MemoryRollup,
  type MemorySummary,
  resetMemoryWindow,
  rollupMemorySummary,
} from './memory'
import {
  type HandshakeTiming,
  McpTransportError,
  NeoMcpClient,
  type Protocol,
  type RunReply,
} from './mcp'
import { type ParallelReport, runParallelSuite } from './parallel'
import {
  SCENARIOS,
  type Scenario,
  type ScenarioVars,
  type ScriptStep,
  interpolate,
  readPath,
  scenarioVars,
} from './scenarios'
import { fetchServerOps, type ServerRunBreakdown } from './server-ops'
import { type Summary, round, roundSummary, summarize } from './stats'

export type { ServerOpSummary, ServerRunBreakdown } from './server-ops'

export interface CallRecord {
  step: string
  ms: number
  headersMs: number
  bodyMs: number
  parseMs: number
  bytes: number
  status: number
  ok: boolean
  expectedError: boolean
  runId: string | null
  valueChars: number
  textChars: number
  error?: string
}

export interface IterationRecord {
  index: number
  ok: boolean
  ms: number
  stepsMs: number
  setupMs: number
  teardownMs: number
  calls: CallRecord[]
  error?: string
  preview?: { preview: string; valueChars: number }
}

export interface StepBreakdown {
  label: string
  calls: number
  summary: Summary
}

export interface BaselineComparison {
  baseline: string
  baselineCalls: number
  calls: number
  callsSaved: number
  callsSavedPct: number
  baselineMedianMs: number
  medianMs: number
  msSavedPct: number
}

export interface ScenarioResult {
  id: string
  group: string
  title: string
  description: string
  note?: string
  status: 'ok' | 'failed' | 'skipped'
  reason?: string
  iterations: number
  callsPerIteration: number
  setupMs?: number
  clientInitMs?: number
  latency: Summary
  stepsLatency: Summary
  callLatency: Summary
  steps: StepBreakdown[]
  phase: { headersMs: Summary; bodyMs: Summary; parseMs: Summary }
  tokens: { meanTextChars: number; meanValueChars: number; meanBytes: number }
  errors: number
  expectedErrors: number
  sample?: { preview: string; valueChars: number }
  baseline?: BaselineComparison
  serverOps?: ServerRunBreakdown
  concurrency?: { workers: number; wallMs: number; callsPerSec: number }
  iterationsDetail?: IterationRecord[]
  /** Memory stress scenario, excluded from the default latency catalogue. */
  memoryOnly?: boolean
  /** Server-side memory window sampled around this scenario's measured iterations. */
  memory?: MemorySummary
}

export interface RunReport {
  tool: 'neo-bench'
  version: string
  timestamp: string
  url: string
  protocol: Protocol
  mode: {
    runs: number
    warmup: number
    cold: boolean
    noBrowser: boolean
    concurrency: number
    /** Present when the parallel concurrency suite ran instead of the scenario catalogue. */
    parallel?: { levels: number[]; iterationsPerLevel: number }
  }
  handshake: HandshakeTiming
  scenarios: ScenarioResult[]
  /** Present when `--parallel` ran: fixed-iteration concurrency levels per parallel scenario. */
  parallel?: ParallelReport
  /** Rollup of the memory windows sampled across scenarios or parallel levels. */
  memory?: MemoryRollup
  totals: {
    scenarios: number
    ok: number
    failed: number
    skipped: number
    calls: number
  }
  environment: { bun: string; platform: string }
}

export interface RunOptions {
  url: string
  protocol?: Protocol
  runs?: number
  warmup?: number
  cold?: boolean
  timeoutMs?: number
  only?: string[]
  noBrowser?: boolean
  vars?: ScenarioVars
  hostApi?: { url: string; token: string }
  /** Loopback endpoint of neo-bench-server's memory observer (`memoryUrl` in its ready line). */
  memoryUrl?: string
  /** Run only memory stress scenarios (`--memory-only`). */
  memoryOnly?: boolean
  /** Include memory stress scenarios alongside the normal catalogue (`--include-memory-only`). */
  includeMemoryOnly?: boolean
  concurrency?: number
  /** Run the parallel concurrency suite instead of the single-scenario catalogue. */
  parallel?: boolean
  /** Concurrency levels for the parallel suite (default 1, 2, 4, 8, 16). */
  parallelLevels?: number[]
  /** Fixed scenario iterations per level in the parallel suite (default max(runs, 16)). */
  parallelIterations?: number
  keepSamples?: boolean
  log?: (line: string) => void
}

const VERSION = '0.1.0'

function emptySummary(): Summary {
  return summarize([])
}

function jsonPreview(value: unknown): { preview: string; valueChars: number } {
  let text = ''
  try {
    text = JSON.stringify(value ?? null) ?? 'null'
  } catch {
    text = String(value)
  }
  return {
    preview: text.length > 240 ? `${text.slice(0, 237)}...` : text,
    valueChars: text.length,
  }
}

function describeRunError(reply: RunReply): string {
  if (reply.rpcError !== undefined) {
    return `rpc: ${JSON.stringify(reply.rpcError).slice(0, 200)}`
  }
  const parts: string[] = []
  if (reply.meta?.error?.code) parts.push(String(reply.meta.error.code))
  if (reply.meta?.error?.message) parts.push(String(reply.meta.error.message))
  if (parts.length === 0) {
    try {
      parts.push(JSON.stringify(reply.error ?? reply.text).slice(0, 200))
    } catch {
      parts.push('error')
    }
  }
  return parts.join(': ').slice(0, 300)
}

function errorCode(reply: RunReply): string {
  if (reply.meta?.error?.code) return String(reply.meta.error.code)
  const error = reply.error as { code?: unknown } | undefined
  if (error && typeof error === 'object' && typeof error.code === 'string') return error.code
  return 'error'
}

interface StepRunResult {
  ok: boolean
  error?: string
  calls: CallRecord[]
  expectedErrors: number
  preview?: { preview: string; valueChars: number }
}

async function executeStep(
  client: NeoMcpClient,
  step: ScriptStep,
  vars: ScenarioVars,
  timeoutMs?: number,
): Promise<StepRunResult> {
  let code: string
  try {
    code = interpolate(step.code, vars)
  } catch (error) {
    return { ok: false, error: String(error), calls: [], expectedErrors: 0 }
  }
  let reply: RunReply
  try {
    reply = await client.run(code, { timeoutMs, runTimeoutMs: 60_000 })
  } catch (error) {
    if (error instanceof McpTransportError) {
      return {
        ok: false,
        error: `transport: ${error.message}`,
        calls: [
          {
            step: step.label,
            ms: error.timing.ms,
            headersMs: error.timing.headersMs,
            bodyMs: error.timing.bodyMs,
            parseMs: error.timing.parseMs,
            bytes: error.timing.bytes,
            status: error.timing.status,
            ok: false,
            expectedError: Boolean(step.expectError),
            runId: null,
            valueChars: 0,
            textChars: 0,
            error: error.message,
          },
        ],
        expectedErrors: 0,
      }
    }
    return { ok: false, error: String(error), calls: [], expectedErrors: 0 }
  }
  const runId =
    reply.meta && typeof reply.meta.id === 'string'
      ? reply.meta.id
      : reply.meta && typeof reply.meta.id === 'number'
        ? String(reply.meta.id)
        : null
  const call: CallRecord = {
    step: step.label,
    ms: reply.timing.ms,
    headersMs: reply.timing.headersMs,
    bodyMs: reply.timing.bodyMs,
    parseMs: reply.timing.parseMs,
    bytes: reply.timing.bytes,
    status: reply.timing.status,
    ok: reply.ok,
    expectedError: Boolean(step.expectError),
    runId,
    valueChars: reply.valueChars,
    textChars: reply.textChars,
  }
  if (step.save && reply.ok) {
    for (const [name, path] of Object.entries(step.save)) {
      const saved = readPath(reply.value, path)
      if (saved !== undefined) vars[name] = saved
    }
  }
  if (step.expectError) {
    if (reply.ok) {
      call.error = 'expected an error result, got ok'
      return { ok: false, error: `${step.label}: ${call.error}`, calls: [call], expectedErrors: 0 }
    }
    return { ok: true, calls: [call], expectedErrors: 1 }
  }
  if (!reply.ok) {
    call.error = describeRunError(reply)
    return {
      ok: false,
      error: `${step.label}: ${errorCode(reply)} ${call.error}`.slice(0, 400),
      calls: [call],
      expectedErrors: 0,
    }
  }
  return {
    ok: true,
    calls: [call],
    expectedErrors: 0,
    preview: jsonPreview(reply.value),
  }
}

async function executeSteps(
  client: NeoMcpClient,
  steps: ScriptStep[],
  vars: ScenarioVars,
  timeoutMs?: number,
): Promise<{
  ok: boolean
  error?: string
  calls: CallRecord[]
  expectedErrors: number
  ms: number
  preview?: { preview: string; valueChars: number }
}> {
  const calls: CallRecord[] = []
  let expectedErrors = 0
  let preview: { preview: string; valueChars: number } | undefined
  for (const step of steps) {
    const result = await executeStep(client, step, vars, timeoutMs)
    calls.push(...result.calls)
    expectedErrors += result.expectedErrors
    if (result.preview) preview = result.preview
    if (!result.ok) {
      return {
        ok: false,
        error: result.error,
        calls,
        expectedErrors,
        ms: calls.reduce((acc, call) => acc + call.ms, 0),
        preview,
      }
    }
  }
  return {
    ok: true,
    calls,
    expectedErrors,
    ms: calls.reduce((acc, call) => acc + call.ms, 0),
    preview,
  }
}

async function runToolsList(client: NeoMcpClient): Promise<StepRunResult & { ms: number }> {
  try {
    const tools = await client.listTools()
    return {
      ok: true,
      ms: tools.timing.ms,
      calls: [
        {
          step: 'tools_list',
          ms: tools.timing.ms,
          headersMs: tools.timing.headersMs,
          bodyMs: tools.timing.bodyMs,
          parseMs: tools.timing.parseMs,
          bytes: tools.timing.bytes,
          status: tools.timing.status,
          ok: true,
          expectedError: false,
          runId: null,
          valueChars: tools.descriptionChars,
          textChars: tools.descriptionChars,
        },
      ],
      expectedErrors: 0,
      preview: {
        preview: `${tools.name ?? 'none'}: ${tools.descriptionChars} description chars`,
        valueChars: tools.descriptionChars,
      },
    }
  } catch (error) {
    return { ok: false, error: String(error), calls: [], expectedErrors: 0, ms: 0 }
  }
}

export function scenarioMatches(
  scenario: Pick<Scenario, 'id' | 'group'>,
  only?: string[],
): boolean {
  if (!only || only.length === 0) return true
  return only.some(
    (pattern) =>
      scenario.id === pattern ||
      scenario.group === pattern ||
      scenario.id.startsWith(`${pattern}.`) ||
      scenario.id.includes(pattern),
  )
}

function scenarioSummary(result: ScenarioResult): ScenarioResult {
  const clone = { ...result }
  clone.latency = roundSummary(result.latency)
  clone.stepsLatency = roundSummary(result.stepsLatency)
  clone.callLatency = roundSummary(result.callLatency)
  clone.phase = {
    headersMs: roundSummary(result.phase.headersMs),
    bodyMs: roundSummary(result.phase.bodyMs),
    parseMs: roundSummary(result.phase.parseMs),
  }
  clone.steps = result.steps.map((step) => ({
    ...step,
    summary: roundSummary(step.summary),
  }))
  return clone
}

interface RawScenarioRun {
  result: ScenarioResult
  iterations: IterationRecord[]
}

async function runScenarioOnce(
  scenario: Scenario,
  options: Required<Pick<RunOptions, 'runs' | 'warmup' | 'url'>> & RunOptions,
  log: (line: string) => void,
): Promise<RawScenarioRun> {
  const protocol = options.protocol ?? 'legacy'
  const client = new NeoMcpClient({
    url: options.url,
    name: `neo-bench-${scenario.id}`,
    protocol,
    timeoutMs: options.timeoutMs,
  })
  const initStart = now()
  await client.initialize()
  const clientInitMs = round(now() - initStart)

  const baseVars = scenarioVars(options.vars)
  const vars: ScenarioVars = { ...baseVars }
  const setupStart = now()
  let setupMs = 0

  const skip = (reason: string): RawScenarioRun => ({
    result: {
      id: scenario.id,
      group: scenario.group,
      title: scenario.title,
      description: scenario.description,
      note: scenario.note,
      status: 'skipped',
      reason,
      iterations: 0,
      callsPerIteration: scenario.steps.length,
      latency: emptySummary(),
      stepsLatency: emptySummary(),
      callLatency: emptySummary(),
      steps: [],
      phase: { headersMs: emptySummary(), bodyMs: emptySummary(), parseMs: emptySummary() },
      tokens: { meanTextChars: 0, meanValueChars: 0, meanBytes: 0 },
      errors: 0,
      expectedErrors: 0,
      ...(scenario.memoryOnly ? { memoryOnly: true } : {}),
      clientInitMs,
    },
    iterations: [],
  })

  const fail = (reason: string): RawScenarioRun => {
    const result = skip(reason).result
    result.status = 'failed'
    return { result, iterations: [] }
  }

  const runSetup = async (targetVars: ScenarioVars): Promise<{ ok: boolean; error?: string; ms: number }> => {
    if (!scenario.setup || scenario.setup.length === 0) return { ok: true, ms: 0 }
    const started = now()
    const outcome = await executeSteps(client, scenario.setup, targetVars, options.timeoutMs)
    return { ok: outcome.ok, error: outcome.error, ms: round(now() - started) }
  }

  const runTeardown = async (targetVars: ScenarioVars): Promise<number> => {
    if (!scenario.teardown || scenario.teardown.length === 0) return 0
    const started = now()
    await executeSteps(client, scenario.teardown, targetVars, options.timeoutMs)
    return round(now() - started)
  }

  const cold = options.cold === true

  if (cold) {
    // Each iteration pays its own setup and teardown; measured inside the iteration total.
  } else {
    const setup = await runSetup(vars)
    setupMs = round(now() - setupStart)
    if (!setup.ok) return fail(`setup failed: ${setup.error ?? 'unknown'}`)
  }

  const measureMemory = Boolean(options.memoryUrl) && (options.concurrency ?? 1) <= 1
  if (measureMemory && options.memoryUrl) await resetMemoryWindow(options.memoryUrl)

  const runIteration = async (index: number, record: boolean): Promise<IterationRecord> => {
    const iterationVars: ScenarioVars = { ...vars }
    let iterSetupMs = 0
    let iterTeardownMs = 0
    if (cold) {
      const setup = await runSetup(iterationVars)
      iterSetupMs = setup.ms
      if (!setup.ok) {
        return {
          index,
          ok: false,
          ms: iterSetupMs,
          stepsMs: 0,
          setupMs: iterSetupMs,
          teardownMs: 0,
          calls: [],
          error: `setup failed: ${setup.error ?? 'unknown'}`,
        }
      }
    }
    const outcome =
      scenario.kind === 'tools_list'
        ? await runToolsList(client)
        : await executeSteps(client, scenario.steps, iterationVars, options.timeoutMs)
    const stepsMs = round(outcome.ms)
    const teardownMs = cold ? await runTeardown(iterationVars) : 0
    iterTeardownMs = teardownMs
    const totalMs = round(iterSetupMs + stepsMs + iterTeardownMs)
    return {
      index,
      ok: outcome.ok,
      ms: totalMs,
      stepsMs,
      setupMs: iterSetupMs,
      teardownMs: iterTeardownMs,
      calls: outcome.calls,
      error: outcome.ok ? undefined : (outcome.error ?? 'error'),
      ...(outcome.preview ? { preview: outcome.preview } : {}),
    }
  }

  const measured: IterationRecord[] = []
  for (let i = 0; i < options.warmup; i++) {
    await runIteration(-1 - i, false)
  }
  for (let i = 0; i < options.runs; i++) {
    measured.push(await runIteration(i, true))
  }
  const memory =
    measureMemory && options.memoryUrl
      ? await collectMemoryWindow(options.memoryUrl)
      : undefined
  if (!cold) await runTeardown(vars)

  const calls = measured.flatMap((iteration) => iteration.calls)
  const iterationMs = measured.map((iteration) => iteration.ms)
  const callMs = calls.map((call) => call.ms)
  const stepLabels = new Map<string, number[]>()
  for (const call of calls) {
    const list = stepLabels.get(call.step) ?? []
    list.push(call.ms)
    stepLabels.set(call.step, list)
  }
  const errors = measured.filter((iteration) => !iteration.ok).length
  const expectedErrors = calls.filter((call) => call.expectedError).length
  const ok = errors === 0

  let sample: { preview: string; valueChars: number } | undefined
  const lastOk = measured.find((iteration) => iteration.ok && iteration.preview)
  if (lastOk?.preview) sample = lastOk.preview

  const firstError = measured.find((iteration) => !iteration.ok)?.error
  const result: ScenarioResult = {
    id: scenario.id,
    group: scenario.group,
    title: scenario.title,
    description: scenario.description,
    note: scenario.note,
    status: ok ? 'ok' : 'failed',
    ...(firstError ? { reason: firstError } : {}),
    iterations: measured.length,
    callsPerIteration: scenario.steps.length,
    setupMs: cold ? undefined : setupMs,
    clientInitMs,
    latency: summarize(iterationMs),
    stepsLatency: summarize(measured.map((iteration) => iteration.stepsMs)),
    callLatency: summarize(callMs),
    steps: [...stepLabels.entries()].map(([label, samples]) => ({
      label,
      calls: samples.length,
      summary: summarize(samples),
    })),
    phase: {
      headersMs: summarize(calls.map((call) => call.headersMs)),
      bodyMs: summarize(calls.map((call) => call.bodyMs)),
      parseMs: summarize(calls.map((call) => call.parseMs)),
    },
    tokens: {
      meanTextChars: round(
        calls.reduce((acc, call) => acc + call.textChars, 0) / Math.max(1, measured.length),
      ),
      meanValueChars: round(
        calls.reduce((acc, call) => acc + call.valueChars, 0) / Math.max(1, measured.length),
      ),
      meanBytes: round(
        calls.reduce((acc, call) => acc + call.bytes, 0) / Math.max(1, measured.length),
      ),
    },
    errors,
    expectedErrors,
    ...(sample ? { sample } : {}),
    ...(scenario.memoryOnly ? { memoryOnly: true } : {}),
    ...(memory ? { memory } : {}),
    ...(options.keepSamples ? { iterationsDetail: measured } : {}),
  }

  // Host API: fetch per-operation durations for the last measured iteration's runs.
  if (options.hostApi && ok && measured.length > 0) {
    const lastIteration = measured[measured.length - 1]
    const runIds = lastIteration?.calls
      .map((call) => call.runId)
      .filter((id): id is string => typeof id === 'string' && id.length > 0) ?? []
    if (runIds.length > 0) {
      const breakdown = await fetchServerOps(options.hostApi, runIds)
      if (breakdown) {
        const clientCallMs = lastIteration.calls.reduce((acc, call) => acc + call.ms, 0)
        const serverRunMs = breakdown.durationMs
        const overheadMs = Math.max(0, clientCallMs - serverRunMs)
        breakdown.serverVsClient = {
          serverRunMs: round(serverRunMs),
          clientCallMs: round(clientCallMs),
          overheadMs: round(overheadMs),
          overheadPct: round(clientCallMs > 0 ? (overheadMs / clientCallMs) * 100 : 0, 1),
        }
        result.serverOps = breakdown
      }
    }
  }
  if (!ok) log(`  ${scenario.id}: FAILED (${errors}/${measured.length}) ${firstError ?? ''}`)
  return { result: scenarioSummary(result), iterations: measured }
}

/** Runs one scenario with N concurrent clients, each doing its own runs; for throughput numbers. */
async function runScenarioConcurrent(
  scenario: Scenario,
  options: RunOptions,
  log: (line: string) => void,
): Promise<RawScenarioRun> {
  const workers = options.concurrency ?? 1
  if (options.memoryUrl) await resetMemoryWindow(options.memoryUrl)
  const wallStart = now()
  const perWorker = await Promise.all(
    Array.from({ length: workers }, () =>
      runScenarioOnce(scenario, options, () => {}),
    ),
  )
  const wallMs = round(now() - wallStart)
  const memory = options.memoryUrl
    ? await collectMemoryWindow(options.memoryUrl)
    : undefined
  const results = perWorker.map((entry) => entry.result)
  const iterations = perWorker.flatMap((entry) => entry.iterations)
  const calls = iterations.flatMap((iteration) => iteration.calls)
  const base = results[0] as ScenarioResult
  const ok = results.every((result) => result.status === 'ok')
  const merged: ScenarioResult = {
    ...base,
    status: ok ? 'ok' : 'failed',
    iterations: iterations.length,
    latency: roundSummary(summarize(iterations.map((iteration) => iteration.ms))),
    stepsLatency: roundSummary(summarize(iterations.map((iteration) => iteration.stepsMs))),
    callLatency: roundSummary(summarize(calls.map((call) => call.ms))),
    errors: iterations.filter((iteration) => !iteration.ok).length,
    ...(base.reason && !ok ? { reason: base.reason } : {}),
    ...(scenario.memoryOnly ? { memoryOnly: true } : {}),
    ...(memory ? { memory } : {}),
    concurrency: {
      workers,
      wallMs,
      callsPerSec: round(calls.length / Math.max(0.001, wallMs / 1000), 1),
    },
  }
  if (!ok) log(`  ${scenario.id}: FAILED under concurrency ${workers}`)
  return { result: merged, iterations }
}

function applyBaseline(results: ScenarioResult[]): void {
  const byId = new Map(results.map((result) => [result.id, result]))
  for (const result of results) {
    const scenario = SCENARIOS.find((candidate) => candidate.id === result.id)
    if (!scenario?.baseline || result.status !== 'ok') continue
    const base = byId.get(scenario.baseline)
    if (!base || base.status !== 'ok') continue
    const calls = result.callsPerIteration * result.iterations
    const baseCalls = base.callsPerIteration * base.iterations
    const callsSaved = baseCalls - calls
    const baselineMedianMs = base.latency.p50
    const medianMs = result.latency.p50
    result.baseline = {
      baseline: base.id,
      baselineCalls: baseCalls,
      calls,
      callsSaved,
      callsSavedPct: round(baseCalls > 0 ? (callsSaved / baseCalls) * 100 : 0, 1),
      baselineMedianMs: round(baselineMedianMs),
      medianMs: round(medianMs),
      msSavedPct: round(
        baselineMedianMs > 0 ? ((baselineMedianMs - medianMs) / baselineMedianMs) * 100 : 0,
        1,
      ),
    }
  }
}

export async function runBench(options: RunOptions): Promise<RunReport> {
  const log = options.log ?? (() => {})
  const runs = options.runs ?? 10
  const warmup = options.warmup ?? 3
  const concurrency = options.concurrency ?? 1
  const protocol = options.protocol ?? 'legacy'
  const noBrowser = options.noBrowser ?? false

  const handshakeClient = new NeoMcpClient({
    url: options.url,
    name: 'neo-bench-handshake',
    protocol,
    timeoutMs: options.timeoutMs,
  })
  const handshake = await handshakeClient.handshake()

  if (options.parallel) {
    const parallelIterations = options.parallelIterations ?? Math.max(runs, 16)
    const parallel = await runParallelSuite({
      url: options.url,
      protocol,
      levels: options.parallelLevels,
      iterations: parallelIterations,
      warmup,
      timeoutMs: options.timeoutMs,
      only: options.only,
      noBrowser,
      vars: options.vars,
      hostApi: options.hostApi,
      memoryUrl: options.memoryUrl,
      log,
    })
    const memory = rollupMemorySummary(
      parallel.scenarios.flatMap((scenario) => scenario.levels.map((level) => level.memory)),
    )
    return {
      tool: 'neo-bench',
      version: VERSION,
      timestamp: new Date().toISOString(),
      url: options.url,
      protocol,
      mode: {
        runs,
        warmup,
        cold: options.cold === true,
        noBrowser,
        concurrency: 1,
        parallel: { levels: parallel.levels, iterationsPerLevel: parallel.iterationsPerLevel },
      },
      handshake,
      scenarios: [],
      parallel,
      ...(memory ? { memory } : {}),
      totals: {
        scenarios: parallel.totals.scenarios,
        ok: parallel.totals.ok,
        failed: parallel.totals.failed,
        skipped: parallel.totals.skipped,
        calls: parallel.totals.calls,
      },
      environment: { bun: Bun.version, platform: process.platform },
    }
  }

  const selected = SCENARIOS.filter((scenario) => {
    if (options.memoryOnly) {
      if (!scenario.memoryOnly) return false
    } else if (scenario.memoryOnly && !options.includeMemoryOnly) {
      const explicit = options.only?.some(
        (pattern) =>
          scenario.id === pattern ||
          scenario.group === pattern ||
          scenario.id.startsWith(`${pattern}.`) ||
          scenario.id.includes(pattern),
      )
      if (!explicit) return false
    }
    return scenarioMatches(scenario, options.only)
  })
  const results: ScenarioResult[] = []
  for (const scenario of selected) {
    if (noBrowser && scenario.needsBrowser) {
      results.push({
        id: scenario.id,
        group: scenario.group,
        title: scenario.title,
        description: scenario.description,
        note: scenario.note,
        status: 'skipped',
        reason: 'needs a real browser; skipped with --no-browser',
        iterations: 0,
        callsPerIteration: scenario.steps.length,
        latency: emptySummary(),
        stepsLatency: emptySummary(),
        callLatency: emptySummary(),
        steps: [],
        phase: { headersMs: emptySummary(), bodyMs: emptySummary(), parseMs: emptySummary() },
        tokens: { meanTextChars: 0, meanValueChars: 0, meanBytes: 0 },
        errors: 0,
        expectedErrors: 0,
        ...(scenario.memoryOnly ? { memoryOnly: true } : {}),
      })
      continue
    }
    const runOptions: RunOptions = { ...options, runs, warmup, protocol, url: options.url }
    const raw =
      concurrency > 1
        ? await runScenarioConcurrent(scenario, runOptions, log)
        : await runScenarioOnce(scenario, runOptions, log)
    results.push(raw.result)
    if (raw.result.status === 'ok') {
      log(
        `  ${raw.result.id.padEnd(28)} p50 ${String(raw.result.latency.p50).padStart(8)} ms  p95 ${String(raw.result.latency.p95).padStart(8)} ms  ${raw.result.callsPerIteration} call(s)`,
      )
    }
  }
  applyBaseline(results)
  const memory = rollupMemorySummary(results.map((result) => result.memory))
  const totals = {
    scenarios: results.length,
    ok: results.filter((result) => result.status === 'ok').length,
    failed: results.filter((result) => result.status === 'failed').length,
    skipped: results.filter((result) => result.status === 'skipped').length,
    calls: results.reduce(
      (acc, result) => acc + result.callsPerIteration * result.iterations,
      0,
    ),
  }
  return {
    tool: 'neo-bench',
    version: VERSION,
    timestamp: new Date().toISOString(),
    url: options.url,
    protocol,
    mode: { runs, warmup, cold: options.cold === true, noBrowser, concurrency },
    handshake,
    scenarios: results,
    ...(memory ? { memory } : {}),
    totals,
    environment: { bun: Bun.version, platform: process.platform },
  }
}
