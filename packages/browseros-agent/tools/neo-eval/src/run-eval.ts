/**
 * A batch: every task × rep × Jev arm of a spec, one attempt at a time, each on its own fresh Neo.
 * Before the first paid attempt it refuses a batch that could pass either cap (full runs or
 * dollars), and it re-checks before each attempt; the ledger enforces the dollar cap again on every
 * call. It ends with the report and a byte scan of everything saved against the registered secrets.
 */

import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { type AttemptResult, runAttempt } from './attempt'
import type { Benchmark } from './benchmarks/benchmark'
import { Odysseys2 } from './benchmarks/odysseys2'
import { PROBE_SCRIPT, ProbeBenchmark } from './benchmarks/probe'
import { BudgetExceeded, Ledger } from './ledger'
import type { ModelClient } from './models/model-client'
import { OpenAIApi, OpenAIModelClient } from './models/openai'
import { ScriptedClient } from './models/scripted'
import { resolveNeoImage } from './neo/build-image'
import { docker } from './neo/docker-neo'
import { cacheRoot } from './paths'
import { renderReport } from './report'
import { readKeyFile, Scrubber, type SecretFinding } from './scrub'
import { type EvalSpec, loadSpec, type Overrides } from './spec'
import { Store } from './store'

export interface RunOptions {
  specPath: string
  overrides: Overrides
  openaiKeyFile?: string
  jevKeyFile?: string
  ledgerPath?: string
  watch: boolean
  log: (line: string) => void
}

export interface BatchOutcome {
  dir: string
  results: AttemptResult[]
  report: string
  secretFindings: SecretFinding[]
}

export function defaultLedgerPath(): string {
  return join(cacheRoot(), 'ledger.jsonl')
}

/** The gateway image must be present by its pinned digest; it is pulled once if not. */
export async function ensureGatewayImage(
  image: string,
  log: (line: string) => void,
): Promise<void> {
  if ((await docker(['image', 'inspect', image])).code === 0) return
  log(`egress: pulling ${image}`)
  const pull = await docker(['pull', image])
  if (pull.code !== 0)
    throw new Error(
      `could not pull the gateway image ${image}: ${pull.stderr.trim()}`,
    )
}

/** The model client a spec names; the scripted provider has one script, the probe's. */
async function modelFor(
  spec: EvalSpec,
  scrubber: Scrubber,
  keyFile?: string,
): Promise<{ model: ModelClient; openai: OpenAIApi | null }> {
  if (spec.model.provider === 'scripted') {
    return {
      model: new ScriptedClient(spec.model.model, PROBE_SCRIPT),
      openai: null,
    }
  }
  if (!keyFile) {
    throw new Error(
      'neo-eval: this spec calls OpenAI; give --openai-key-file <path> or NEO_EVAL_OPENAI_KEY_FILE',
    )
  }
  const openai = await OpenAIApi.fromKeyFile(keyFile, scrubber)
  return { model: new OpenAIModelClient(openai, spec.model), openai }
}

async function benchmarkFor(
  spec: EvalSpec,
  log: (line: string) => void,
): Promise<Benchmark> {
  if (spec.benchmark === 'probe') return new ProbeBenchmark()
  if (!spec.odysseys2)
    throw new Error('neo-eval: an odysseys2 spec needs its odysseys2 section')
  return Odysseys2.load(spec.odysseys2, log)
}

export async function runEval(options: RunOptions): Promise<BatchOutcome> {
  const { log } = options
  const spec = await loadSpec(options.specPath, options.overrides)
  const scrubber = new Scrubber()
  let jevKeyFile: string | undefined
  if (spec.jev.includes('on')) {
    if (!options.jevKeyFile)
      throw new Error('neo-eval: the Jev-on arm needs --jev-key-file <path>')
    scrubber.register('jev-key', await readKeyFile(options.jevKeyFile, 'Jev'))
    jevKeyFile = options.jevKeyFile
  }
  const { model, openai } = await modelFor(
    spec,
    scrubber,
    options.openaiKeyFile,
  )
  const benchmark = await benchmarkFor(spec, log)
  const image = await resolveNeoImage(spec.neo.source, log)
  await ensureGatewayImage(spec.egress.gatewayImage, log)
  const systemTemplate = await readFile(spec.systemPromptPath, 'utf8')
  // A batch that can spend anything goes through the shared ledger; the probe gets none, so any
  // paid call it made would fail rather than spend.
  const paid = model.paid || spec.benchmark === 'odysseys2'
  const ledger = paid
    ? await Ledger.open(options.ledgerPath ?? defaultLedgerPath(), {
        capUsd: spec.budgets.usd,
        maxRuns: spec.budgets.maxRuns,
      })
    : null

  const plan = spec.tasks.flatMap((task) =>
    Array.from({ length: spec.reps }, (_, i) => i + 1).flatMap((rep) =>
      spec.jev.map((arm) => ({ task, rep, arm })),
    ),
  )
  if (ledger && model.paid) {
    const runsLeft = ledger.maxRuns - ledger.attemptsStarted()
    if (plan.length > runsLeft) {
      throw new BudgetExceeded(
        `this batch plans ${plan.length} full task runs but only ${runsLeft} of ${ledger.maxRuns} are left; stopping before any run`,
      )
    }
    const projected =
      ledger.spentUsd() + plan.length * spec.model.attemptUsdEstimate
    if (projected > ledger.capUsd) {
      throw new BudgetExceeded(
        `this batch could cost up to $${(plan.length * spec.model.attemptUsdEstimate).toFixed(2)} on top of $${ledger.spentUsd().toFixed(2)} spent, past the $${ledger.capUsd.toFixed(2)} cap; stopping before any run`,
      )
    }
  }

  const store = await Store.create(spec.name, scrubber)
  log(
    `batch ${store.dir}: ${plan.length} attempt(s), ${model.label}, Neo ${image.tag} @ ${image.commit.slice(0, 12)}`,
  )
  await store.json('manifest.json', {
    spec: { ...spec, systemPromptPath: undefined },
    systemPrompt: systemTemplate,
    plan,
    neo: image,
    gatewayImage: spec.egress.gatewayImage,
    benchmark: benchmark.provenance,
    model: {
      label: model.label,
      id: model.model,
      reasoningEffort: model.reasoningEffort ?? null,
      price: model.price ?? null,
    },
    secrets: scrubber.names(),
    startedAt: new Date().toISOString(),
  })

  const results: AttemptResult[] = []
  for (const entry of plan) {
    if (
      ledger &&
      model.paid &&
      ledger.spentUsd() + spec.model.attemptUsdEstimate > ledger.capUsd
    ) {
      log(
        `stopping: another attempt could pass the $${ledger.capUsd.toFixed(2)} cap (spent $${ledger.spentUsd().toFixed(2)})`,
      )
      break
    }
    results.push(
      await runAttempt({
        spec,
        benchmark,
        model,
        taskId: entry.task,
        arm: entry.arm,
        rep: entry.rep,
        image,
        gatewayImage: spec.egress.gatewayImage,
        ledger,
        openai,
        scrubber,
        ...(jevKeyFile ? { jevKeyFile } : {}),
        batch: store,
        systemTemplate,
        log,
        watch: options.watch,
      }),
    )
  }

  const judge = spec.odysseys2?.judge
  const report = renderReport(
    {
      spec: spec.name,
      dir: store.dir,
      benchmark:
        spec.benchmark === 'odysseys2'
          ? `Odysseys v2 @ ${spec.odysseys2?.commit.slice(0, 12)}`
          : 'built-in probe',
      neo: {
        ref: image.ref,
        commit: image.commit,
        image: image.tag,
        imageId: image.imageId,
      },
      model: {
        id: model.model,
        reasoningEffort: model.reasoningEffort ?? null,
        price: model.price ?? null,
      },
      judge: judge
        ? {
            id: judge.model,
            reasoningEffort: judge.reasoningEffort ?? null,
            price: judge.price,
          }
        : null,
      capUsd: spec.budgets.usd,
      maxRuns: spec.budgets.maxRuns,
    },
    results,
    ledger
      ? {
          entries: ledger.all(),
          spentUsd: ledger.spentUsd(),
          attempts: ledger.attemptsStarted(),
        }
      : { entries: [], spentUsd: 0, attempts: 0 },
  )
  await store.text('report.md', report)
  await store.json('summary.json', results)
  const secretFindings = await scrubber.scan(store.dir)
  return { dir: store.dir, results, report, secretFindings }
}
