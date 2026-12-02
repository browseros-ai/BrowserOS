/**
 * neo-eval's command line. From `packages/browseros-agent`:
 *
 *   bun run eval:claw:watch:new   run the pilot spec, printing each step live (Jev on, then off;
 *                                 the spec's model, or another of its `models` with --model)
 *   bun run eval:claw:new         the same, one pass, report only
 *   bun run eval:claw:probe       the $0 probe: launch, block check, one run, trace, teardown
 *   bun run eval:neo:build        build the Neo image from the spec's source ref
 *
 * Direct use: `bun tools/neo-eval/src/cli.ts <run|probe|smoke|build-neo|report|scan|ledger> [flags]`.
 * `--new` matches `dev:claw:watch:new` (fresh profile, state and random ports) and is always in
 * effect here: every attempt gets its own Neo container, data volume and 127.0.0.1 ports.
 * The OpenAI key comes from a file (`--openai-key-file` or NEO_EVAL_OPENAI_KEY_FILE) and goes only to
 * the OpenAI client; the Jev key file (`--jev-key-file`, NEO_EVAL_JEV_KEY_FILE, default the dev kit's
 * ~/.config/neo-jev/jev-api-key) is mounted read-only into Jev-on containers only.
 */

import { existsSync } from 'node:fs'
import { readdir, readFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import type { AttemptResult } from './attempt'
import { FINISH_TOOL, fillTemplate, userMessage } from './attempt'
import {
  type ContentPart,
  clipMiddle,
  Odysseys2,
  parseJudgment,
  scoreJudgment,
} from './benchmarks/odysseys2'
import { BudgetExceeded, Ledger } from './ledger'
import {
  OpenAIApi,
  OpenAIModelClient,
  parseUsage,
  servedBy,
} from './models/openai'
import { buildNeoImage, resolveNeoImage } from './neo/build-image'
import { launchNeo } from './neo/docker-neo'
import { startDecoy } from './neo/egress-check'
import { instances } from './neo/lifecycle'
import { packageRoot } from './paths'
import { costUsd, worstCaseUsd } from './pricing'
import { renderReport, usageFromLedger } from './report'
import { defaultLedgerPath, ensureGatewayImage, runEval } from './run-eval'
import { readKeyFile, Scrubber } from './scrub'
import { loadSpec, type Overrides, parseJevList } from './spec'
import { requestTokenBound } from './tokens'

const PILOT_SPEC = join(packageRoot(), 'evals', 'odysseys2-pilot.yaml')
const PROBE_SPEC = join(packageRoot(), 'evals', 'probe.yaml')
const DEV_JEV_KEY = join(homedir(), '.config', 'neo-jev', 'jev-api-key')

const log = (line: string) => process.stdout.write(`${line}\n`)

function flags(argv: string[]) {
  return parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      spec: { type: 'string' },
      model: { type: 'string' },
      watch: { type: 'boolean', default: false },
      once: { type: 'boolean', default: false },
      // Accepted for parity with dev:claw:watch:new; every attempt is already fresh.
      new: { type: 'boolean', default: false },
      tasks: { type: 'string' },
      jev: { type: 'string' },
      reps: { type: 'string' },
      'budget-usd': { type: 'string' },
      'max-runs': { type: 'string' },
      'openai-key-file': { type: 'string' },
      'jev-key-file': { type: 'string' },
      ledger: { type: 'string' },
      ref: { type: 'string' },
    },
  })
}

type Flags = ReturnType<typeof flags>['values']

function overrides(values: Flags): Overrides {
  return {
    ...(values.model ? { model: values.model } : {}),
    ...(values.tasks
      ? {
          tasks: values.tasks
            .split(',')
            .map((task) => task.trim())
            .filter(Boolean),
        }
      : {}),
    ...(values.jev ? { jev: parseJevList(values.jev) } : {}),
    ...(values.reps ? { reps: Number(values.reps) } : {}),
    ...(values['budget-usd']
      ? { budgetUsd: Number(values['budget-usd']) }
      : {}),
    ...(values['max-runs'] ? { maxRuns: Number(values['max-runs']) } : {}),
  }
}

function openaiKeyFile(values: Flags): string | undefined {
  return values['openai-key-file'] ?? process.env.NEO_EVAL_OPENAI_KEY_FILE
}

function jevKeyFile(values: Flags): string | undefined {
  const file = values['jev-key-file'] ?? process.env.NEO_EVAL_JEV_KEY_FILE
  if (file) return resolve(file)
  return existsSync(DEV_JEV_KEY) ? DEV_JEV_KEY : undefined
}

async function run(
  values: Flags,
  specPath: string,
  watch: boolean,
): Promise<number> {
  const openaiFile = openaiKeyFile(values)
  const jevFile = jevKeyFile(values)
  const outcome = await runEval({
    specPath,
    overrides: overrides(values),
    ...(openaiFile ? { openaiKeyFile: openaiFile } : {}),
    ...(jevFile ? { jevKeyFile: jevFile } : {}),
    ...(values.ledger ? { ledgerPath: values.ledger } : {}),
    watch,
    log,
  })
  log('')
  log(outcome.report)
  if (outcome.secretFindings.length > 0) {
    log(
      `SECRET FOUND in saved files: ${outcome.secretFindings.map((f) => `${f.file} (${f.secret})`).join(', ')}`,
    )
    return 3
  }
  return outcome.results.every((result) => result.end.kind !== 'harness_error')
    ? 0
    : 1
}

/** The $0 probe: every arm must pass, hold the block, leave nothing behind and save no secret. */
async function probe(values: Flags): Promise<number> {
  const jevFile = jevKeyFile(values)
  const outcome = await runEval({
    specPath: values.spec ?? PROBE_SPEC,
    overrides: overrides(values),
    ...(jevFile ? { jevKeyFile: jevFile } : {}),
    watch: true,
    log,
  })
  const problems: string[] = []
  for (const result of outcome.results) {
    const where = `Jev ${result.arm}`
    if (result.verdict?.overall !== 'PASS')
      problems.push(
        `${where}: ${result.end.kind}${result.end.kind === 'harness_error' ? ` (${result.end.detail.slice(0, 200)})` : ''}`,
      )
    if (!result.egress.blockCheck)
      problems.push(`${where}: block check did not hold`)
    if (result.egress.decoyHits > 0)
      problems.push(`${where}: the decoy was reached`)
    if ((result.metrics?.operations ?? 0) === 0)
      problems.push(`${where}: no trace operations fetched`)
    if ((result.metrics?.screenshots ?? 0) === 0)
      problems.push(`${where}: no screenshots fetched`)
    if (result.leftovers.length > 0)
      problems.push(`${where}: left ${result.leftovers.join(', ')}`)
  }
  if (outcome.secretFindings.length > 0)
    problems.push('a registered secret was found in saved files')
  log('')
  log(outcome.report)
  log(
    problems.length === 0
      ? `probe: PASS (${outcome.results.length} arm(s); files in ${outcome.dir})`
      : `probe: FAIL\n- ${problems.join('\n- ')}`,
  )
  return problems.length === 0 ? 0 : 1
}

/**
 * One agent turn and one judge call through the ledger (well under $1), to learn what the API
 * reports before a paid run: the served model and effort, the usage fields, and that Neo's run
 * tool and the judge's schema are accepted. The agent's tool call is not executed.
 */
async function smoke(values: Flags): Promise<number> {
  const spec = await loadSpec(values.spec ?? PILOT_SPEC, overrides(values))
  if (!spec.odysseys2) throw new Error('smoke needs an odysseys2 spec')
  const keyFile = openaiKeyFile(values)
  const jevFile = jevKeyFile(values)
  if (!keyFile || !jevFile)
    throw new Error('smoke needs the OpenAI and Jev key files')
  const scrubber = new Scrubber()
  scrubber.register('jev-key', await readKeyFile(jevFile, 'Jev'))
  const openai = await OpenAIApi.fromKeyFile(keyFile, scrubber)
  const ledger = await Ledger.open(values.ledger ?? defaultLedgerPath(), {
    capUsd: spec.budgets.usd,
    maxRuns: spec.budgets.maxRuns,
  })
  const image = await resolveNeoImage(spec.neo.source, log)
  await ensureGatewayImage(spec.egress.gatewayImage, log)
  const benchmark = await Odysseys2.load(spec.odysseys2, log)
  const systemTemplate = await readFile(spec.systemPromptPath, 'utf8')

  const decoy = startDecoy()
  let neo: Awaited<ReturnType<typeof launchNeo>> | undefined
  try {
    neo = await launchNeo({
      image: image.tag,
      gatewayImage: spec.egress.gatewayImage,
      arm: 'on',
      jevKeyFile: jevFile,
      scrubber,
      decoy,
      log,
    })
    const model = new OpenAIModelClient(openai, {
      ...spec.model,
      maxOutputTokens: 4_000,
    })
    const conversation = model.start(
      fillTemplate(systemTemplate, {
        maxTurns: spec.budgets.maxTurns,
        minutes: 20,
      }),
      userMessage({
        instruction: 'Report the title of the page that is open in your tab.',
        startUrl: 'about:blank',
      }),
      [
        {
          name: 'run',
          description: neo.runTool.description,
          parameters: neo.runTool.inputSchema,
        },
        FINISH_TOOL,
      ],
      `smoke-${neo.id}`,
    )
    const price = spec.model.price
    if (!price) throw new Error('smoke: the model has no price')
    const reservation = await ledger.reserve(
      worstCaseUsd(price, conversation.estimateInputTokens(), 4_000),
      { model: spec.model.model, purpose: 'smoke agent turn' },
    )
    const turn = await conversation.next(AbortSignal.timeout(180_000))
    await ledger.charge(reservation, {
      provider: 'openai',
      usage: turn.usage,
      usd: costUsd(price, turn.usage),
      latencyMs: turn.latencyMs,
      ...(turn.responseId ? { responseId: turn.responseId } : {}),
    })
    log(
      `agent: served ${JSON.stringify(turn.served)}; tool calls ${turn.toolCalls.map((call) => `${call.name}(${call.arguments.length} chars)`).join(', ') || 'none'}; ${turn.latencyMs} ms`,
    )
    log(`agent usage fields: ${JSON.stringify(turn.rawUsage)}`)
    log(
      `agent cost: $${costUsd(price, turn.usage).toFixed(4)} (run tool description ${neo.runTool.description.length} chars)`,
    )
  } finally {
    await neo?.stop()
    decoy.stop()
  }

  // A synthetic packet with a made-up two-item rubric: never a real task's answer key.
  const content: ContentPart[] = [
    {
      type: 'input_text',
      text: '<task>\nOpen https://example.com and report the page heading.\n</task>',
    },
    { type: 'input_text', text: '<website>\nhttps://example.com\n</website>' },
    {
      type: 'input_text',
      text: '<rubric>\n[R1] Heading (weight 1)\nThe final result reports the heading "Example Domain".\n\n[R2] Source (weight 1)\nThe trajectory shows the heading was read from https://example.com.\n</rubric>',
    },
    {
      type: 'input_text',
      text: `<agent_trajectory>\n[step 1] run (status ok)\ncode:\nawait page.goto('https://example.com'); return await page.locator('h1').textContent()\ntool result:\n${clipMiddle('"Example Domain"', 6_000)}\n</agent_trajectory>`,
    },
    {
      type: 'input_text',
      text: '<final_result>\nThe heading is "Example Domain".\n</final_result>',
    },
    { type: 'input_text', text: '<output_files>\nNone\n</output_files>' },
    { type: 'input_text', text: '<screenshots>\n</screenshots>' },
  ]
  const judge = spec.odysseys2.judge
  const body = benchmark.judgeBody(content, 16_000)
  const reservation = await ledger.reserve(
    worstCaseUsd(judge.price, requestTokenBound(body), 16_000),
    { model: judge.model, purpose: 'smoke judge' },
  )
  const { response, latencyMs } = await openai.responses(
    body,
    AbortSignal.timeout(300_000),
  )
  const usage = parseUsage(response.usage)
  await ledger.charge(reservation, {
    provider: 'openai',
    usage,
    usd: costUsd(judge.price, usage),
    latencyMs,
    ...(typeof response.id === 'string' ? { responseId: response.id } : {}),
  })
  const judgment = parseJudgment(response)
  const score = scoreJudgment(
    [
      { id: 'R1', name: 'Heading', requirement: '', weight: 1 },
      { id: 'R2', name: 'Source', requirement: '', weight: 1 },
    ],
    judgment,
  )
  log(
    `judge: served ${JSON.stringify(servedBy(response))}; findings ${judgment.findings.map((f) => `${f.item_id}=${f.status}`).join(', ')}; score ${score.finalScore}; ${latencyMs} ms`,
  )
  log(`judge usage fields: ${JSON.stringify(response.usage)}`)
  log(`judge cost: $${costUsd(judge.price, usage).toFixed(4)}`)
  log(
    `ledger: $${ledger.spentUsd().toFixed(4)} spent of $${ledger.capUsd}; ${ledger.attemptsStarted()} of ${ledger.maxRuns} full runs used`,
  )
  return 0
}

async function report(dir: string, values: Flags): Promise<number> {
  const manifest = JSON.parse(
    await readFile(join(dir, 'manifest.json'), 'utf8'),
  ) as {
    spec: {
      name: string
      benchmark: string
      budgets: { usd: number; maxRuns: number }
      odysseys2?: {
        commit: string
        judge: { model: string; reasoningEffort?: string; price: never }
      }
    }
    neo: { ref: string; commit: string; tag: string; imageId: string }
    model: { id: string; reasoningEffort: string | null; price: never }
  }
  const results: AttemptResult[] = []
  const attempts = join(dir, 'attempts')
  for (const name of existsSync(attempts)
    ? (await readdir(attempts)).sort()
    : []) {
    const file = join(attempts, name, 'result.json')
    if (existsSync(file))
      results.push(JSON.parse(await readFile(file, 'utf8')) as AttemptResult)
  }
  const ledger = await Ledger.open(values.ledger ?? defaultLedgerPath(), {
    capUsd: manifest.spec.budgets.usd,
    maxRuns: manifest.spec.budgets.maxRuns,
  })
  const judge = manifest.spec.odysseys2?.judge
  log(
    renderReport(
      {
        spec: manifest.spec.name,
        dir,
        benchmark: manifest.spec.odysseys2
          ? `Odysseys v2 @ ${manifest.spec.odysseys2.commit.slice(0, 12)}`
          : manifest.spec.benchmark,
        neo: {
          ref: manifest.neo.ref,
          commit: manifest.neo.commit,
          image: manifest.neo.tag,
          imageId: manifest.neo.imageId,
        },
        model: manifest.model,
        judge: judge
          ? {
              id: judge.model,
              reasoningEffort: judge.reasoningEffort ?? null,
              price: judge.price,
            }
          : null,
        capUsd: manifest.spec.budgets.usd,
        maxRuns: manifest.spec.budgets.maxRuns,
      },
      results,
      {
        entries: ledger.all(),
        spentUsd: ledger.spentUsd(),
        attempts: ledger.attemptsStarted(),
      },
    ),
  )
  return 0
}

/** Byte-scans a folder for the real key files' values; prints only file and secret names. */
async function scan(dir: string, values: Flags): Promise<number> {
  const scrubber = new Scrubber()
  const keyFile = openaiKeyFile(values)
  const jevFile = jevKeyFile(values)
  if (keyFile)
    scrubber.register('openai-key', await readKeyFile(keyFile, 'OpenAI'))
  if (jevFile) scrubber.register('jev-key', await readKeyFile(jevFile, 'Jev'))
  const findings = await scrubber.scan(resolve(dir))
  log(
    findings.length === 0
      ? `scan: clean (${scrubber.names().join(', ') || 'no secrets registered'})`
      : `scan: FOUND ${findings.map((f) => `${f.file} (${f.secret})`).join(', ')}`,
  )
  return findings.length === 0 ? 0 : 3
}

async function ledgerSummary(values: Flags): Promise<number> {
  const spec = await loadSpec(values.spec ?? PILOT_SPEC)
  const ledger = await Ledger.open(values.ledger ?? defaultLedgerPath(), {
    capUsd: spec.budgets.usd,
    maxRuns: spec.budgets.maxRuns,
  })
  log(
    `ledger ${ledger.path}: $${ledger.spentUsd().toFixed(4)} spent of $${ledger.capUsd}; ${ledger.attemptsStarted()} of ${ledger.maxRuns} full task runs`,
  )
  for (const total of usageFromLedger(ledger.all())) {
    log(
      `- ${total.model}: ${total.calls} calls, input ${total.inputTokens}, cached ${total.cachedInputTokens}, output ${total.outputTokens} (reasoning ${total.reasoningTokens}), $${total.usd.toFixed(4)}`,
    )
  }
  return 0
}

async function main(argv: string[]): Promise<number> {
  const { values, positionals } = flags(argv)
  const command = positionals[0] ?? 'run'
  switch (command) {
    case 'run':
      return run(
        values,
        values.spec ?? PILOT_SPEC,
        values.watch && !values.once,
      )
    case 'probe':
      return probe(values)
    case 'smoke':
      return smoke(values)
    case 'build-neo': {
      const ref =
        values.ref ?? (await loadSpec(values.spec ?? PILOT_SPEC)).neo.source
      const record = await buildNeoImage(ref, log)
      log(
        `neo image: ${record.tag} ${record.imageId} (${record.ref} @ ${record.commit})`,
      )
      return 0
    }
    case 'report':
      if (!positionals[1]) throw new Error('report needs a batch folder')
      return report(resolve(positionals[1]), values)
    case 'scan':
      if (!positionals[1]) throw new Error('scan needs a folder')
      return scan(positionals[1], values)
    case 'ledger':
      return ledgerSummary(values)
    default:
      throw new Error(
        `unknown command ${command}; use run, probe, smoke, build-neo, report, scan or ledger`,
      )
  }
}

if (import.meta.main) {
  let stopping = false
  process.on('SIGINT', () => {
    if (stopping) process.exit(130)
    stopping = true
    log("interrupted: removing this run's containers, networks and volumes…")
    // Launching, running and stopping instances alike: each was tracked before its first object.
    instances.removeAll().finally(() => process.exit(130))
  })
  main(process.argv.slice(2))
    .then((code) => {
      if (!stopping) process.exit(code)
    })
    .catch(async (error: unknown) => {
      await instances.removeAll()
      if (stopping) return
      const message = error instanceof Error ? error.message : String(error)
      log(
        error instanceof BudgetExceeded
          ? `budget: ${message}`
          : `neo-eval: ${message}`,
      )
      process.exit(error instanceof BudgetExceeded ? 4 : 2)
    })
}
