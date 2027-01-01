/**
 * Parallel-agent concurrency sweep.
 *
 * For each parallel scenario and each concurrency level, a FIXED number of scenario iterations
 * is executed across that many independent MCP clients (each with its own handshake and its own
 * task/page work). Because the total number of iterations is identical at every level, wall
 * time, throughput (calls/sec) and per-level latency quantiles compare directly across levels:
 * a server that serializes runs shows flat wall time and no throughput speedup as concurrency
 * rises, while per-call latency inflates. Each level is also compared against the concurrency-1
 * reference (latency overhead, throughput speedup, parallel efficiency).
 *
 * Workers share a single next-iteration counter on the Bun event loop; each iteration gets its
 * own template-variable copy so per-iteration `save` values never bleed between workers.
 */

import { now } from './clock'
import {
  collectMemoryWindow,
  type MemorySummary,
  resetMemoryWindow,
} from './memory'
import { McpTransportError, NeoMcpClient, type Protocol, type RunReply } from './mcp'
import {
  type ScriptStep,
  type ScenarioVars,
  interpolate,
  readPath,
  scenarioVars,
} from './scenarios'
import { fetchServerOps, type ServerRunBreakdown } from './server-ops'
import { type Summary, round, roundSummary, summarize } from './stats'

export interface ParallelScenario {
  id: string
  group: 'parallel'
  title: string
  description: string
  /** Needs a real browser page (skipped with --no-browser). */
  needsBrowser?: boolean
  /** One scenario iteration: steps run in order inside one worker/client. */
  steps: ScriptStep[]
  note?: string
}

/**
 * Parallel scenarios exercise two shapes of concurrency: independent tool calls/iterations
 * running at once (one worker per client), and `Promise.all` workflows inside a single script.
 * Browser scenarios skip with `--no-browser` like the main catalogue.
 */
export const PARALLEL_SCENARIOS: ParallelScenario[] = [
  {
    id: 'parallel.noop',
    group: 'parallel',
    title: 'Concurrent empty scripts',
    description:
      '`return 1` per iteration in independent concurrent `run` calls: the concurrency floor of the per-run server cost (no SDK op).',
    steps: [{ label: 'noop', code: 'return 1' }],
  },
  {
    id: 'parallel.task_create_close',
    group: 'parallel',
    title: 'Concurrent distinct task create+close',
    description:
      'Each iteration creates and closes its own named task in parallel: distinct ownership across concurrent runs, no shared page.',
    steps: [
      {
        label: 'create_close',
        code: `const t = await neo.createTask('bench-par'); await t.close(); return t.id.length`,
      },
    ],
  },
  {
    id: 'parallel.task_create_lookup_close',
    group: 'parallel',
    title: 'Concurrent task create, lookup, close chain',
    description:
      'Each iteration creates a task, resolves it again with neo.task(id), then closes it: multi-step task workflow under concurrency.',
    steps: [
      {
        label: 'create_lookup_close',
        code: `const t = await neo.createTask('bench-par-chain'); const again = await neo.task(t.id); await again.close(); return t.id.length`,
      },
    ],
  },
  {
    id: 'parallel.promise_all_tasks',
    group: 'parallel',
    title: 'Promise.all task create/close inside one script',
    description:
      'One script launches four neo.createTask calls with Promise.all, then closes all four concurrently: concurrent SDK operations inside a single run.',
    steps: [
      {
        label: 'promise_all_tasks',
        code: `const tags = ['bench-par-a', 'bench-par-b', 'bench-par-c', 'bench-par-d']; const tasks = await Promise.all(tags.map((tag) => neo.createTask(tag))); await Promise.all(tasks.map((t) => t.close())); return tasks.length`,
      },
    ],
  },
  {
    id: 'parallel.newpage',
    group: 'parallel',
    title: 'Concurrent tab opens (context.newPage)',
    description:
      'Each concurrent iteration opens and closes its own tab: parallel tab opens across calls under distinct tasks.',
    needsBrowser: true,
    steps: [
      {
        label: 'open_close',
        code: `const p = await context.newPage(); await p.close(); return p.isClosed()`,
      },
    ],
  },
  {
    id: 'parallel.promise_all_newpage',
    group: 'parallel',
    title: 'Promise.all parallel tab opens inside one script',
    description:
      'One script opens four tabs with Promise.all, reads each URL, then closes all four concurrently: parallel tab opens inside a run.',
    needsBrowser: true,
    steps: [
      {
        label: 'promise_all_newpage',
        code: `const pages = await Promise.all([context.newPage(), context.newPage(), context.newPage(), context.newPage()]); const urls = pages.map((p) => String(p.url()).length); await Promise.all(pages.map((p) => p.close())); return { tabs: pages.length, urls }`,
      },
    ],
  },
  {
    id: 'parallel.multipage_read_chain',
    group: 'parallel',
    title: 'Parallel multi-page navigate/snapshot/extract chain',
    description:
      'Each iteration runs a two-call chain: create a task, then open a tab to the table fixture, take an ariaSnapshot and extract the table, then close the task. Concurrent iterations use distinct tasks/pages.',
    needsBrowser: true,
    steps: [
      {
        label: 'create_task',
        code: `const t = await neo.createTask('bench-par-read'); return { taskId: t.id }`,
        save: { taskId: 'taskId' },
      },
      {
        label: 'read_extract',
        code: `const t = await neo.task({{taskId}}); const p = await t.newPage(); await p.goto({{fixture.table}}); const snap = await p.ariaSnapshot(); const table = await neo.extractTable(p.locator('#results')); await t.close(); return { snapshotChars: snap.length, rows: table.rows.length }`,
      },
    ],
  },
]

interface ParallelCallRecord {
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

interface ParallelIterationRecord {
  index: number
  worker: number
  ok: boolean
  ms: number
  stepsMs: number
  calls: ParallelCallRecord[]
  error?: string
}

export interface ParallelLevelComparison {
  /** Concurrency-1 reference level this level is compared against. */
  referenceConcurrency: number
  /** Per-call p50 at this level divided by the sequential p50. */
  latencyFactor: number
  /** (latencyFactor - 1) * 100: per-call latency inflation over sequential. */
  latencyOverheadPct: number
  /** Throughput at this level divided by sequential throughput. */
  throughputSpeedup: number
  /** throughputSpeedup / concurrency * 100: 100% is ideal linear scaling. */
  parallelEfficiencyPct: number
  /** Wall-time reduction vs sequential for the same fixed iteration count. */
  wallSavingsPct: number
}

export interface ParallelLevelResult {
  concurrency: number
  iterations: number
  calls: number
  wallMs: number
  /** Completed scenario iterations per second. */
  iterationsPerSec: number
  /** Completed tool calls per second (ops/sec). */
  throughput: number
  /** Client-side latency of every tool call at this level. */
  latency: Summary
  /** Client-side wall time of every scenario iteration at this level. */
  iterationLatency: Summary
  workerWallMs: number[]
  phase: { headersMs: Summary; bodyMs: Summary; parseMs: Summary }
  tokens: { meanTextChars: number; meanValueChars: number; meanBytes: number }
  errors: number
  failedCalls: number
  expectedErrors: number
  errorSamples?: string[]
  vsSequential?: ParallelLevelComparison
  serverOps?: ServerRunBreakdown
  /** Server-side memory window sampled around this level's measured iterations. */
  memory?: MemorySummary
}

export interface ParallelScenarioResult {
  id: string
  group: 'parallel'
  title: string
  description: string
  note?: string
  status: 'ok' | 'failed' | 'skipped'
  reason?: string
  callsPerIteration: number
  steps: string[]
  iterationsPerLevel: number
  /** Sequential reference used for vsSequential if concurrency 1 was not a requested level. */
  sequentialBaseline?: { iterations: number; wallMs: number; throughput: number; latency: Summary }
  levels: ParallelLevelResult[]
}

export interface ParallelReport {
  /** Concurrency levels in the order measured. */
  levels: number[]
  /** Fixed number of scenario iterations executed per level. */
  iterationsPerLevel: number
  scenarios: ParallelScenarioResult[]
  totals: { scenarios: number; ok: number; failed: number; skipped: number; calls: number }
}

export interface ParallelOptions {
  url: string
  protocol?: Protocol
  levels?: number[]
  iterations?: number
  warmup?: number
  timeoutMs?: number
  only?: string[]
  noBrowser?: boolean
  vars?: ScenarioVars
  hostApi?: { url: string; token: string }
  /** Loopback endpoint of neo-bench-server's memory observer. */
  memoryUrl?: string
  log?: (line: string) => void
}

function describeReplyError(reply: RunReply): string {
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

async function executeParallelStep(
  client: NeoMcpClient,
  step: ScriptStep,
  vars: ScenarioVars,
  timeoutMs?: number,
): Promise<{
  ok: boolean
  error?: string
  calls: ParallelCallRecord[]
  expectedErrors: number
}> {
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
  const call: ParallelCallRecord = {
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
    call.error = describeReplyError(reply)
    return {
      ok: false,
      error: `${step.label}: ${errorCode(reply)} ${call.error}`.slice(0, 400),
      calls: [call],
      expectedErrors: 0,
    }
  }
  return { ok: true, calls: [call], expectedErrors: 0 }
}

async function runParallelIteration(
  client: NeoMcpClient,
  scenario: ParallelScenario,
  index: number,
  worker: number,
  baseVars: ScenarioVars,
  timeoutMs?: number,
): Promise<ParallelIterationRecord> {
  const vars: ScenarioVars = { ...baseVars }
  const started = now()
  const calls: ParallelCallRecord[] = []
  let expectedErrors = 0
  let error: string | undefined
  for (const step of scenario.steps) {
    const outcome = await executeParallelStep(client, step, vars, timeoutMs)
    calls.push(...outcome.calls)
    expectedErrors += outcome.expectedErrors
    if (!outcome.ok) {
      error = outcome.error
      break
    }
  }
  const stepsMs = round(calls.reduce((acc, call) => acc + call.ms, 0))
  const wall = now() - started
  return {
    index,
    worker,
    ok: error === undefined,
    ms: round(wall > 0 ? wall : stepsMs),
    stepsMs,
    calls,
    ...(error ? { error } : {}),
  }
}

interface RawLevelRun {
  level: ParallelLevelResult
  iterations: ParallelIterationRecord[]
  firstError?: string
}

async function initializeClients(
  url: string,
  protocol: Protocol,
  scenarioId: string,
  workers: number,
  timeoutMs?: number,
): Promise<NeoMcpClient[]> {
  const clients = Array.from(
    { length: workers },
    (_, index) =>
      new NeoMcpClient({
        url,
        name: `neo-bench-par-${scenarioId}-w${index}`,
        protocol,
        timeoutMs,
      }),
  )
  await Promise.all(clients.map((client) => client.initialize()))
  return clients
}

async function measureLevel(
  scenario: ParallelScenario,
  options: ParallelOptions & { protocol: Protocol; iterations: number },
  concurrency: number,
  baseVars: ScenarioVars,
): Promise<RawLevelRun> {
  const iterations = options.iterations
  const clients = await initializeClients(
    options.url,
    options.protocol,
    scenario.id,
    concurrency,
    options.timeoutMs,
  )
  if (options.memoryUrl) await resetMemoryWindow(options.memoryUrl)
  let nextIndex = 0
  const wallStart = now()
  const perWorker = await Promise.all(
    clients.map(async (client, worker) => {
      const workerStart = now()
      const runs: ParallelIterationRecord[] = []
      while (true) {
        const index = nextIndex++
        if (index >= iterations) break
        runs.push(
          await runParallelIteration(
            client,
            scenario,
            index,
            worker,
            baseVars,
            options.timeoutMs,
          ),
        )
      }
      const workerWall = now() - workerStart
      return { worker, wallMs: round(workerWall > 0 ? workerWall : 0), runs }
    }),
  )
  const wall = now() - wallStart
  const wallMs = round(wall > 0 ? wall : 0)
  const memory = options.memoryUrl
    ? await collectMemoryWindow(options.memoryUrl)
    : undefined
  const iterationsDetail = perWorker.flatMap((entry) => entry.runs)
  // Restore deterministic index order for reports/samples.
  iterationsDetail.sort((a, b) => a.index - b.index)
  const calls = iterationsDetail.flatMap((iteration) => iteration.calls)
  const errors = iterationsDetail.filter((iteration) => !iteration.ok).length
  const failedCalls = calls.filter((call) => !call.ok && !call.expectedError).length
  const expectedErrors = calls.filter((call) => call.expectedError).length
  const errorSamples = [
    ...new Set(
      iterationsDetail
        .map((iteration) => iteration.error)
        .filter((message): message is string => typeof message === 'string' && message.length > 0),
    ),
  ].slice(0, 5)
  const firstError = errorSamples[0]
  const level: ParallelLevelResult = {
    concurrency,
    iterations: iterationsDetail.length,
    calls: calls.length,
    wallMs,
    iterationsPerSec: round(iterationsDetail.length / Math.max(0.001, wallMs / 1000), 1),
    throughput: round(calls.length / Math.max(0.001, wallMs / 1000), 1),
    latency: roundSummary(summarize(calls.map((call) => call.ms))),
    iterationLatency: roundSummary(summarize(iterationsDetail.map((iteration) => iteration.ms))),
    workerWallMs: perWorker.map((entry) => entry.wallMs),
    phase: {
      headersMs: roundSummary(summarize(calls.map((call) => call.headersMs))),
      bodyMs: roundSummary(summarize(calls.map((call) => call.bodyMs))),
      parseMs: roundSummary(summarize(calls.map((call) => call.parseMs))),
    },
    tokens: {
      meanTextChars: round(
        calls.reduce((acc, call) => acc + call.textChars, 0) / Math.max(1, iterationsDetail.length),
      ),
      meanValueChars: round(
        calls.reduce((acc, call) => acc + call.valueChars, 0) /
          Math.max(1, iterationsDetail.length),
      ),
      meanBytes: round(
        calls.reduce((acc, call) => acc + call.bytes, 0) / Math.max(1, iterationsDetail.length),
      ),
    },
    errors,
    failedCalls,
    expectedErrors,
    ...(errorSamples.length > 0 ? { errorSamples } : {}),
    ...(memory ? { memory } : {}),
  }

  if (options.hostApi) {
    // Sample up to 8 run ids at this level; the host API lookup happens after the wall clock
    // stops, so it never affects throughput or latency.
    const sample = calls.filter((call) => typeof call.runId === 'string').slice(-8)
    const runIds = sample.map((call) => call.runId as string)
    if (runIds.length > 0) {
      const breakdown = await fetchServerOps(options.hostApi, runIds)
      if (breakdown) {
        const clientCallMs = sample.reduce((acc, call) => acc + call.ms, 0)
        const serverRunMs = breakdown.durationMs
        const overheadMs = Math.max(0, clientCallMs - serverRunMs)
        breakdown.serverVsClient = {
          serverRunMs: round(serverRunMs),
          clientCallMs: round(clientCallMs),
          overheadMs: round(overheadMs),
          overheadPct: round(clientCallMs > 0 ? (overheadMs / clientCallMs) * 100 : 0, 1),
        }
        level.serverOps = breakdown
      }
    }
  }
  return { level, iterations: iterationsDetail, ...(firstError ? { firstError } : {}) }
}

function attachComparison(level: ParallelLevelResult, reference: ParallelLevelResult): void {
  const latencyFactor =
    reference.latency.p50 > 0 ? level.latency.p50 / reference.latency.p50 : 0
  const throughputSpeedup =
    reference.throughput > 0 ? level.throughput / reference.throughput : 0
  level.vsSequential = {
    referenceConcurrency: reference.concurrency,
    latencyFactor: round(latencyFactor, 2),
    latencyOverheadPct: round((latencyFactor - 1) * 100, 1),
    throughputSpeedup: round(throughputSpeedup, 2),
    parallelEfficiencyPct: round(
      (throughputSpeedup / Math.max(1, level.concurrency)) * 100,
      1,
    ),
    wallSavingsPct: round(
      reference.wallMs > 0 ? (1 - level.wallMs / reference.wallMs) * 100 : 0,
      1,
    ),
  }
}

function skippedResult(scenario: ParallelScenario, reason: string, iterations: number): ParallelScenarioResult {
  return {
    id: scenario.id,
    group: 'parallel',
    title: scenario.title,
    description: scenario.description,
    note: scenario.note,
    status: 'skipped',
    reason,
    callsPerIteration: scenario.steps.length,
    steps: scenario.steps.map((step) => step.label),
    iterationsPerLevel: iterations,
    levels: [],
  }
}

export function parallelScenarioMatches(scenario: ParallelScenario, only?: string[]): boolean {
  if (!only || only.length === 0) return true
  return only.some(
    (pattern) =>
      scenario.id === pattern ||
      scenario.group === pattern ||
      scenario.id.startsWith(`${pattern}.`) ||
      scenario.id.includes(pattern),
  )
}

export async function runParallelScenario(
  scenario: ParallelScenario,
  options: ParallelOptions & { protocol: Protocol; levels: number[]; iterations: number },
  log: (line: string) => void = () => {},
): Promise<ParallelScenarioResult> {
  if (options.noBrowser && scenario.needsBrowser) {
    return skippedResult(
      scenario,
      'needs a real browser; skipped with --no-browser',
      options.iterations,
    )
  }
  const baseVars = scenarioVars(options.vars)
  const warmup = options.warmup ?? 0
  let firstError: string | undefined

  // Warm the server, JS realm pool and HTTP connections once before the first measured level.
  if (warmup > 0) {
    try {
      const clients = await initializeClients(
        options.url,
        options.protocol,
        scenario.id,
        Math.min(options.levels[0] ?? 1, 4),
        options.timeoutMs,
      )
      let next = 0
      await Promise.all(
        clients.map(async (client, worker) => {
          while (true) {
            const index = next++
            if (index >= warmup) break
            await runParallelIteration(
              client,
              scenario,
              -1 - index,
              worker,
              baseVars,
              options.timeoutMs,
            )
          }
        }),
      )
    } catch (error) {
      firstError = `warmup failed: ${String(error)}`
    }
  }

  const measured: ParallelLevelResult[] = []
  const levelList = options.levels.filter((value, index, list) => list.indexOf(value) === index)
  let sequentialReference: ParallelLevelResult | undefined
  let sequentialWasReported = false

  const runAt = async (concurrency: number): Promise<ParallelLevelResult | undefined> => {
    try {
      const raw = await measureLevel(scenario, options, concurrency, baseVars)
      if (raw.firstError && !firstError) firstError = raw.firstError
      return raw.level
    } catch (error) {
      if (!firstError) firstError = `level ${concurrency} failed: ${String(error)}`
      return undefined
    }
  }

  if (!levelList.includes(1)) {
    sequentialReference = await runAt(1)
    sequentialWasReported = false
  }
  for (const concurrency of levelList) {
    const level = await runAt(concurrency)
    if (!level) continue
    measured.push(level)
    if (concurrency === 1) {
      sequentialReference = level
      sequentialWasReported = true
      log(
        `  ${scenario.id.padEnd(34)} c=${String(level.concurrency).padStart(2)}  wall ${String(level.wallMs).padStart(8)} ms  ${String(level.throughput).padStart(7)} ops/s  p50 ${String(level.latency.p50).padStart(8)} ms  errors ${level.errors}`,
      )
      continue
    }
    log(
      `  ${scenario.id.padEnd(34)} c=${String(level.concurrency).padStart(2)}  wall ${String(level.wallMs).padStart(8)} ms  ${String(level.throughput).padStart(7)} ops/s  p50 ${String(level.latency.p50).padStart(8)} ms  errors ${level.errors}`,
    )
  }
  if (sequentialReference) {
    for (const level of measured) attachComparison(level, sequentialReference)
  }

  const errors = measured.reduce((acc, level) => acc + level.errors, 0)
  const failed = Boolean(firstError) || errors > 0 || measured.length === 0
  const result: ParallelScenarioResult = {
    id: scenario.id,
    group: 'parallel',
    title: scenario.title,
    description: scenario.description,
    note: scenario.note,
    status: failed ? 'failed' : 'ok',
    ...(firstError ? { reason: firstError } : {}),
    callsPerIteration: scenario.steps.length,
    steps: scenario.steps.map((step) => step.label),
    iterationsPerLevel: options.iterations,
    ...(sequentialReference && !sequentialWasReported
      ? {
          sequentialBaseline: {
            iterations: sequentialReference.iterations,
            wallMs: sequentialReference.wallMs,
            throughput: sequentialReference.throughput,
            latency: sequentialReference.latency,
          },
        }
      : {}),
    levels: measured,
  }
  if (failed) log(`  ${scenario.id}: FAILED ${firstError ?? ''}`)
  return result
}

export async function runParallelSuite(
  options: ParallelOptions,
  scenarios: ParallelScenario[] = PARALLEL_SCENARIOS,
): Promise<ParallelReport> {
  const log = options.log ?? (() => {})
  const protocol = options.protocol ?? 'legacy'
  const levels = (options.levels && options.levels.length > 0 ? options.levels : [1, 2, 4, 8, 16])
    .filter((value) => Number.isFinite(value) && value >= 1)
    .map((value) => Math.floor(value))
    .filter((value, index, list) => list.indexOf(value) === index)
  const iterations = Math.max(1, Math.floor(options.iterations ?? 16))
  const selected = scenarios.filter((scenario) => parallelScenarioMatches(scenario, options.only))
  const results: ParallelScenarioResult[] = []
  for (const scenario of selected) {
    results.push(
      await runParallelScenario(
        scenario,
        { ...options, protocol, levels, iterations },
        log,
      ),
    )
  }
  const totals = {
    scenarios: results.length,
    ok: results.filter((result) => result.status === 'ok').length,
    failed: results.filter((result) => result.status === 'failed').length,
    skipped: results.filter((result) => result.status === 'skipped').length,
    calls: results.reduce(
      (acc, result) => acc + result.levels.reduce((sum, level) => sum + level.calls, 0),
      0,
    ),
  }
  return { levels, iterationsPerLevel: iterations, scenarios: results, totals }
}
