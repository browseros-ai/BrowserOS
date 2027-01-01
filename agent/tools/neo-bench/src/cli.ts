#!/usr/bin/env bun
/**
 * neo-bench CLI: `bun src/cli.ts [flags]`.
 *
 * Target a live Neo (`NEO_MCP_URL`, or --url), the offline fake-browser server
 * (`cargo run --release` in tools/neo-bench-server prints its mcpUrl), or `--mock`.
 */

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname } from 'node:path'
import { parseArgs } from 'node:util'

import { startMockServer } from './mock-server'
import { renderMarkdown } from './report'
import { type RunReport, runBench } from './runner'

const HELP = `neo-bench: MCP latency benchmark for Neo's run tool

Usage: bun src/cli.ts [options]

Options:
  --url <url>                MCP endpoint (default: $NEO_MCP_URL, else http://127.0.0.1:9200/mcp)
  --protocol <legacy|modern> MCP revision: legacy initialize (default) or stateless 2026-07-28
  --runs <n>                 Measured iterations per scenario (default 10)
  --warmup <n>               Warmup iterations per scenario (default 3)
  --cold                     Run scenario setup and teardown every iteration (fresh task/tab)
  --only <a,b>               Scenario ids, groups, or id prefixes to run (default all)
  --no-browser               Skip scenarios that need a real browser page
  --concurrency <n>          Run each scenario in n concurrent client workers (default 1)
  --parallel                 Run the parallel concurrency sweep instead of the scenario catalogue
  --levels <a,b>             Parallel concurrency levels (default 1,2,4,8,16; also --concurrency a,b)
  --par-runs <n>             Fixed scenario iterations per parallel level (default max(runs,16))
  --timeout <ms>             Per-request timeout (default 120000)
  --host-api <url>           Neo host API base for per-operation trace breakdown
  --host-token-file <path>   Bearer token file for --host-api
  --memory-url <url>         neo-bench-server memory endpoint (default: $NEO_BENCH_MEMORY_URL)
  --memory-only              Run only the memory stress scenarios (excluded by default)
  --include-memory-only      Add the memory stress scenarios to the normal catalogue
  --json <path>              Write the JSON report
  --md <path>                Write the Markdown report
  --label <text>             Report title suffix (e.g. "upstream main d14b96e48")
  --keep-samples             Keep per-iteration records in the JSON report
  --mock                     Benchmark the local synthetic mock server (harness self-test)
  --mock-base-ms <ms>        Mock fixed overhead per call (default 1.2)
  --no-notes                 Omit hand-written notes from the Markdown report
  --quiet                    Print only the summary table and file paths
  -h, --help                 Show this help

Examples:
  bun src/cli.ts --mock --runs 5 --md /tmp/opencode/mock-bench.md
  bun src/cli.ts --url http://127.0.0.1:9200/mcp --no-browser --host-api http://127.0.0.1:9300 --host-token-file /tmp/token
  bun src/cli.ts --url http://127.0.0.1:9200/mcp --runs 15 --json out/bench.json --md out/bench.md
  bun src/cli.ts --url http://127.0.0.1:9200/mcp --parallel --no-browser --levels 1,2,4,8,16 --par-runs 32 --json out/par.json --md out/par.md
`

const { values: args } = parseArgs({
  options: {
    url: { type: 'string' },
    protocol: { type: 'string' },
    runs: { type: 'string' },
    warmup: { type: 'string' },
    cold: { type: 'boolean', default: false },
    only: { type: 'string' },
    'no-browser': { type: 'boolean', default: false },
    concurrency: { type: 'string' },
    parallel: { type: 'boolean', default: false },
    levels: { type: 'string' },
    'par-runs': { type: 'string' },
    timeout: { type: 'string' },
    'host-api': { type: 'string' },
    'host-token-file': { type: 'string' },
    'memory-url': { type: 'string' },
    'memory-only': { type: 'boolean', default: false },
    'include-memory-only': { type: 'boolean', default: false },
    json: { type: 'string' },
    md: { type: 'string' },
    label: { type: 'string' },
    'keep-samples': { type: 'boolean', default: false },
    mock: { type: 'boolean', default: false },
    'mock-base-ms': { type: 'string' },
    'no-notes': { type: 'boolean', default: false },
    quiet: { type: 'boolean', default: false },
    help: { type: 'boolean', short: 'h', default: false },
  },
  allowPositionals: false,
})

if (args.help) {
  console.log(HELP)
  process.exit(0)
}

function numberArg(name: string, fallback: number): number {
  const raw = args[name as keyof typeof args] as string | undefined
  if (raw === undefined) return fallback
  const value = Number(raw)
  if (!Number.isFinite(value) || value < 0) {
    console.error(`neo-bench: --${name} must be a non-negative number, got ${raw}`)
    process.exit(2)
  }
  return value
}

function positiveIntList(raw: string, flag: string): number[] {
  const values = raw.split(',').map((item) => Number(item.trim()))
  if (
    values.length === 0 ||
    values.some((value) => !Number.isInteger(value) || value < 1)
  ) {
    console.error(`neo-bench: --${flag} must be a comma list of positive integers, got ${raw}`)
    process.exit(2)
  }
  return values
}

function positiveIntArg(name: string, fallback: number): number {
  const raw = args[name as keyof typeof args] as string | undefined
  if (raw === undefined) return fallback
  const value = Number(raw)
  if (!Number.isInteger(value) || value < 1) {
    console.error(`neo-bench: --${name} must be a positive integer, got ${raw}`)
    process.exit(2)
  }
  return value
}

const parallelMode = args.parallel
const levelsRaw = args.levels
const concurrencyRaw = args.concurrency
if (levelsRaw !== undefined && !parallelMode) {
  console.error('neo-bench: --levels needs --parallel')
  process.exit(2)
}
let parallelLevels: number[] | undefined
if (parallelMode) {
  if (levelsRaw !== undefined) {
    parallelLevels = positiveIntList(levelsRaw, 'levels')
  } else if (concurrencyRaw !== undefined) {
    parallelLevels = positiveIntList(concurrencyRaw, 'concurrency')
  }
} else if (concurrencyRaw !== undefined && concurrencyRaw.includes(',')) {
  console.error('neo-bench: a comma list for --concurrency needs --parallel')
  process.exit(2)
}

const protocol = args.protocol ?? 'legacy'
if (protocol !== 'legacy' && protocol !== 'modern') {
  console.error(`neo-bench: --protocol must be legacy or modern, got ${protocol}`)
  process.exit(2)
}

let hostApi: { url: string; token: string } | undefined
if (args['host-api']) {
  if (!args['host-token-file']) {
    console.error('neo-bench: --host-api needs --host-token-file')
    process.exit(2)
  }
  const token = readFileSync(args['host-token-file'], 'utf8').trim()
  if (token.length < 32) {
    console.error('neo-bench: --host-token-file must hold 32+ visible ASCII bytes')
    process.exit(2)
  }
  hostApi = { url: args['host-api'], token }
} else if (args['host-token-file']) {
  console.error('neo-bench: --host-token-file needs --host-api')
  process.exit(2)
}

const memoryUrl = args['memory-url'] ?? process.env.NEO_BENCH_MEMORY_URL
if (args['memory-only'] && args['include-memory-only']) {
  console.error('neo-bench: --memory-only and --include-memory-only are exclusive')
  process.exit(2)
}
if (args['memory-only'] && parallelMode) {
  console.error('neo-bench: --memory-only runs the scenario catalogue, not --parallel')
  process.exit(2)
}
if (memoryUrl && !/^https?:\/\//.test(memoryUrl)) {
  console.error(`neo-bench: --memory-url must be an http(s) URL, got ${memoryUrl}`)
  process.exit(2)
}

const mock = args.mock
const mockServer = mock
  ? startMockServer({
      latency: args['mock-base-ms']
        ? { baseMs: numberArg('mock-base-ms', 1.2) }
        : undefined,
    })
  : null

const url =
  mock && mockServer
    ? mockServer.url
    : (args.url ?? process.env.NEO_MCP_URL ?? 'http://127.0.0.1:9200/mcp')

const log = args.quiet ? () => {} : (line: string) => console.log(line)
const runs = numberArg('runs', 10)
const parallelIterations = parallelMode
  ? positiveIntArg('par-runs', Math.max(runs, 16))
  : undefined
const levels = parallelLevels ?? [1, 2, 4, 8, 16]
log(
  parallelMode
    ? `neo-bench: ${url} (${protocol}, parallel levels ${levels.join('/')}, ${parallelIterations} iterations per level)`
    : `neo-bench: ${url} (${protocol}, ${args.runs ?? 10} runs, ${args.warmup ?? 3} warmup)`,
)

let report: RunReport
try {
  report = await runBench({
    url,
    protocol,
    runs,
    warmup: numberArg('warmup', 3),
    cold: args.cold,
    timeoutMs: numberArg('timeout', 120_000),
    only: args.only ? args.only.split(',').filter(Boolean) : undefined,
    noBrowser: args['no-browser'] || mock,
    vars: {},
    hostApi,
    memoryUrl,
    memoryOnly: args['memory-only'],
    includeMemoryOnly: args['include-memory-only'],
    concurrency: parallelMode ? 1 : numberArg('concurrency', 1),
    parallel: parallelMode,
    parallelLevels: parallelMode ? levels : undefined,
    parallelIterations,
    keepSamples: args['keep-samples'],
    log,
  })
} catch (error) {
  console.error(`neo-bench: failed: ${error instanceof Error ? error.message : String(error)}`)
  await mockServer?.stop()
  process.exit(1)
}

const notes = args['no-notes']
  ? undefined
  : mock
    ? 'Synthetic numbers from the local mock server; use a real Neo endpoint or tools/neo-bench-server for measurements.'
    : parallelMode
      ? 'Parallel sweep runs a fixed number of scenario iterations at every concurrency level across independent MCP clients; wall time and throughput compare directly across levels. Browser parallel scenarios use embedded data-URL fixtures (no network).'
      : 'Browser scenarios use embedded data-URL fixtures (no network). Chain scenarios are the pre-macro agent shape; macro scenarios require the neo.go / neo.open / neo.fillForm / neo.batch / neo.extractTable / neo.extractLinks / neo.findPage helpers in neo_prelude.js.'
const markdown = renderMarkdown(report, {
  label: args.label,
  mock: Boolean(mock),
  notes,
})

function writeFile(path: string, content: string): void {
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, content)
}

if (args.json) {
  writeFile(args.json, `${JSON.stringify(report, null, 2)}\n`)
  console.log(`report json: ${args.json}`)
}
if (args.md) {
  writeFile(args.md, markdown)
  console.log(`report md: ${args.md}`)
}
if (!args.json && !args.md) console.log(markdown)
else if (!args.quiet) {
  for (const result of report.scenarios) {
    const base = result.baseline
      ? `  baseline ${result.baseline.baseline}: ${result.baseline.baselineCalls}->${result.baseline.calls} calls, ${result.baseline.msSavedPct}% ms saved`
      : ''
    console.log(
      `${result.status.padEnd(7)} ${result.id.padEnd(28)} calls ${result.callsPerIteration}  p50 ${result.latency.p50}  p95 ${result.latency.p95}  ${base}`,
    )
  }
  for (const scenario of report.parallel?.scenarios ?? []) {
    console.log(`${scenario.status.padEnd(7)} ${scenario.id.padEnd(28)} ${scenario.reason ?? ''}`)
    for (const level of scenario.levels) {
      console.log(
        `        N=${String(level.concurrency).padStart(2)}  wall ${level.wallMs} ms  ${level.throughput} ops/s  p50 ${level.latency.p50} ms  p95 ${level.latency.p95} ms  errors ${level.errors}${level.vsSequential ? `  speedup ${level.vsSequential.throughputSpeedup}x  eff ${level.vsSequential.parallelEfficiencyPct}%` : ''}`,
      )
    }
  }
}

await mockServer?.stop()
if (report.totals.failed > 0) {
  console.error(`neo-bench: ${report.totals.failed} scenario(s) failed`)
  process.exit(1)
}
