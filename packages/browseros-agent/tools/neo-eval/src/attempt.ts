/**
 * One attempt: one task, one Jev arm, one fresh Neo, one model conversation.
 *
 *   seal answer key ─▶ count the run (paid only) ─▶ launch Neo (+ arm and block checks)
 *     ─▶ benchmark.prepare ─▶ loop.ts (model ⇄ run, through the ledger)
 *     ─▶ evidence.ts (run records, screenshots, downloads) ─▶ benchmark.collect ─▶ Neo stop + teardown
 *     ─▶ benchmark.grade (judge through the ledger) ─▶ leak check, metrics, result.json, secret scan
 *
 * The model's only tools are Neo's own `run` (description and schema exactly as Neo lists them for
 * this arm) and `finish`. Every run carries the attempt's Neo task id, so the model's scripts see the
 * attempt's own tabs only. Wall time is capped for the whole attempt: the loop stops early enough to
 * leave evidence, teardown and the judge their reserve.
 */

import type {
  AttemptBrowser,
  AttemptEnd,
  Benchmark,
  Evidence,
  GraderCall,
  GradeVerdict,
} from './benchmarks/benchmark'
import { type GatheredEvidence, gatherEvidence } from './evidence'
import { findLeaks } from './leak-check'
import type { Ledger } from './ledger'
import { firstLine, type LoopRecord, runLoop } from './loop'
import {
  type AttemptMetrics,
  addUsage,
  attemptMetrics,
  summarizeEgress,
} from './metrics'
import type { ModelClient, ToolSpec } from './models/model-client'
import { type OpenAIApi, OpenAIError, parseUsage } from './models/openai'
import type { NeoImageRecord } from './neo/build-image'
import { launchNeo, type NeoInstance } from './neo/docker-neo'
import { type Decoy, startDecoy } from './neo/egress-check'
import { costUsd, worstCaseUsd } from './pricing'
import type { Scrubber, SecretFinding } from './scrub'
import type { EvalSpec, JevArm } from './spec'
import type { Store } from './store'

export { clipReply } from './loop'

/** The model's way out: the only tool that ends an attempt as finished. */
export const FINISH_TOOL: ToolSpec = {
  name: 'finish',
  description:
    'Deliver your final response to the user and end the session. Call it once, when you are done or when time is nearly up. `answer` is the complete deliverable the task asks for (plain text or Markdown tables), not a summary of it.',
  parameters: {
    type: 'object',
    properties: {
      answer: {
        type: 'string',
        description: 'Your complete final response to the user.',
      },
    },
    required: ['answer'],
    additionalProperties: false,
  },
}

export interface AttemptInput {
  spec: EvalSpec
  benchmark: Benchmark
  model: ModelClient
  taskId: string
  arm: JevArm
  rep: number
  image: NeoImageRecord
  gatewayImage: string
  ledger: Ledger | null
  openai: OpenAIApi | null
  scrubber: Scrubber
  jevKeyFile?: string
  batch: Store
  /** The system prompt template, before `{{…}}` values are filled in. */
  systemTemplate: string
  log: (line: string) => void
  watch: boolean
}

export interface AttemptResult {
  execId: string
  task: string
  arm: JevArm
  rep: number
  dir: string
  end: AttemptEnd
  verdict: GradeVerdict | null
  gradeError: string | null
  metrics: AttemptMetrics | null
  leak: { probes: number; found: number }
  egress: {
    blockCheck: boolean
    decoyHits: number
    reached: number
    refused: number
  }
  secretFindings: SecretFinding[]
  leftovers: string[]
  /** Why Neo's logs and trace store could not be saved; its Docker objects were removed anyway. */
  neoSaveError?: string
  startedAt: string
  endedAt: string
}

export function fillTemplate(
  template: string,
  values: Record<string, string | number>,
): string {
  return template.replace(/\{\{(\w+)\}\}/g, (match, key: string) =>
    key in values ? String(values[key]) : match,
  )
}

export function userMessage(goal: {
  instruction: string
  startUrl: string
}): string {
  return `Task:\n${goal.instruction}\n\nStarting page: ${goal.startUrl} (already open in your tab).`
}

export async function runAttempt(input: AttemptInput): Promise<AttemptResult> {
  const attempt = new Attempt(input)
  return attempt.run()
}

const NO_EVIDENCE: GatheredEvidence = {
  records: [],
  screenshots: [],
  downloads: [],
  visitedUrls: [],
  missing: [],
}

class Attempt {
  private readonly execId: string
  private readonly startedAt = Date.now()
  private readonly hardDeadline: number
  private readonly loopDeadline: number
  private readonly record: LoopRecord
  private store!: Store
  private sealedDir = ''
  private neo: NeoInstance | null = null
  private decoy: Decoy | null = null
  private end: AttemptEnd = {
    kind: 'harness_error',
    stage: 'start',
    detail: 'did not start',
  }
  private loopEndedAt = this.startedAt
  private transcript = { system: '', user: '', items: [] as unknown[] }
  private evidence: GatheredEvidence = NO_EVIDENCE
  private leftovers: string[] = []
  private neoSaveError: string | undefined
  private egress: ReturnType<typeof summarizeEgress> = {
    reached: [],
    refused: [],
  }

  constructor(private readonly input: AttemptInput) {
    const { taskId, arm, rep, spec } = input
    this.execId = `${taskId}-jev-${arm}-r${rep}-${crypto.randomUUID().slice(0, 4)}`
    this.hardDeadline = this.startedAt + spec.budgets.attemptMinutes * 60_000
    this.loopDeadline =
      this.hardDeadline - spec.budgets.gradeReserveMinutes * 60_000
    this.record = {
      steps: [],
      stepLog: [],
      turnLog: [],
      latencies: [],
      usage: new Map(),
      startedAt: this.startedAt,
    }
  }

  private get goal() {
    return this.input.benchmark.goal(this.input.taskId)
  }

  async run(): Promise<AttemptResult> {
    const { input } = this
    this.store = await input.batch.child(
      `attempts/${input.taskId}-jev-${input.arm}-r${input.rep}`,
    )
    this.sealedDir = await this.store.sealedDir()
    await input.benchmark.seal(input.taskId, this.sealedDir)
    if (input.model.paid) {
      if (!input.ledger)
        throw new Error('neo-eval: a paid model needs the spend ledger')
      await input.ledger.startAttempt({
        execId: this.execId,
        task: input.taskId,
        arm: input.arm,
        model: input.model.model,
        runDir: this.store.dir,
      })
    }
    input.log(
      `attempt ${this.execId}: ${input.taskId}, Jev ${input.arm}, ${input.model.label}`,
    )
    try {
      await this.launch()
      await this.drive()
    } catch (error) {
      this.loopEndedAt = Date.now()
      this.end = {
        kind: 'harness_error',
        stage: this.neo ? 'attempt' : 'launch',
        detail: input.scrubber
          .scrub(String((error as Error).message))
          .slice(0, 2_000),
      }
      input.log(`attempt ${this.execId}: ${this.end.detail}`)
    } finally {
      await this.teardown()
    }
    return this.finish()
  }

  private async launch(): Promise<void> {
    const { input } = this
    this.decoy = startDecoy()
    this.neo = await launchNeo({
      image: input.image.tag,
      gatewayImage: input.gatewayImage,
      arm: input.arm,
      ...(input.arm === 'on' && input.jevKeyFile
        ? { jevKeyFile: input.jevKeyFile }
        : {}),
      scrubber: input.scrubber,
      decoy: this.decoy,
      log: input.log,
    })
    await this.store.json('run-tool.json', this.neo.runTool)
    await this.store.json('neo/egress-check.json', this.neo.egressCheck)
    await this.store.json('manifest.json', this.manifest(this.neo))
  }

  private manifest(neo: NeoInstance): Record<string, unknown> {
    const { input } = this
    return {
      execId: this.execId,
      task: input.taskId,
      arm: input.arm,
      rep: input.rep,
      spec: { ...input.spec, systemPromptPath: undefined },
      benchmark: input.benchmark.provenance,
      model: {
        label: input.model.label,
        id: input.model.model,
        reasoningEffort: input.model.reasoningEffort ?? null,
        maxOutputTokens: input.model.maxOutputTokens,
        price: input.model.price ?? null,
      },
      neo: {
        sourceRef: input.image.ref,
        commit: input.image.commit,
        image: input.image.tag,
        imageId: input.image.imageId,
        gatewayImage: input.gatewayImage,
        runToolSha256: neo.runToolSha256,
        runToolChars: neo.runTool.description.length,
        settings: neo.settings,
        jevLog: neo.jevLog,
        instance: neo.id,
      },
      secrets: input.scrubber.names(),
      startedAt: new Date(this.startedAt).toISOString(),
    }
  }

  /** Prepare the site, run the loop, then read the evidence while Neo still runs. */
  private async drive(): Promise<void> {
    const { input } = this
    const neo = this.neo
    if (!neo) return
    const browser: AttemptBrowser = {
      harnessRun: (phase, code, timeoutMs) =>
        neo.mcp.run(
          { code, ...(timeoutMs ? { timeout: timeoutMs } : {}) },
          {
            requestId: crypto.randomUUID(),
            taskId: this.execId,
            hostData: { by: 'harness', phase, execId: this.execId },
          },
        ),
    }
    const prepared = await input.benchmark.prepare(
      browser,
      this.goal,
      this.sealedDir,
    )
    await this.store.json('prepare.json', prepared)
    if (!prepared.ok) {
      this.end = {
        kind: 'harness_error',
        stage: 'prepare',
        detail: prepared.detail,
      }
      this.loopEndedAt = Date.now()
      return
    }
    this.transcript.system = fillTemplate(input.systemTemplate, {
      maxTurns: input.spec.budgets.maxTurns,
      minutes: Math.floor((this.loopDeadline - Date.now()) / 60_000),
    })
    this.transcript.user = userMessage(this.goal)
    const conversation = input.model.start(
      this.transcript.system,
      this.transcript.user,
      [
        {
          name: 'run',
          description: neo.runTool.description,
          parameters: neo.runTool.inputSchema,
        },
        FINISH_TOOL,
      ],
      this.execId,
    )
    this.record.startedAt = Date.now()
    this.end = await runLoop(
      {
        execId: this.execId,
        neoTask: this.execId,
        runDir: this.store.dir,
        budgets: input.spec.budgets,
        loopDeadline: this.loopDeadline,
        model: input.model,
        conversation,
        neo,
        ledger: input.ledger,
        scrubber: input.scrubber,
        watch: input.watch,
        log: input.log,
      },
      this.record,
    )
    this.loopEndedAt = Date.now()
    this.transcript.items = conversation.items()
    this.evidence = await gatherEvidence(neo, this.record.steps, this.store)
    const collected = await input.benchmark
      .collect(browser, this.goal)
      .catch((error) => ({ error: String(error) }))
    await this.store.json('collected.json', collected)
  }

  /** Saves Neo's logs, host log and trace store, then removes this instance's Docker objects. */
  private async teardown(): Promise<void> {
    const neo = this.neo
    if (neo) {
      this.egress = summarizeEgress(await neo.egressLog().catch(() => ''))
      const stopped = await neo.stop(this.store.path('neo'))
      this.leftovers = stopped.leftovers
      if (stopped.saveError) this.neoSaveError = stopped.saveError
      await this.store.json('neo/hosts.json', this.egress)
    }
    this.decoy?.stop()
  }

  private async finish(): Promise<AttemptResult> {
    const { input, store } = this
    const { steps } = this.record
    const finalAnswer = this.end.kind === 'finished' ? this.end.answer : null
    await store.json('transcript.json', {
      ...this.transcript,
      tools: ['run', 'finish'],
    })
    await store.jsonl('steps.jsonl', this.record.stepLog)
    await store.jsonl('turns.jsonl', this.record.turnLog)
    const evidence: Evidence = {
      goal: this.goal,
      steps,
      finalAnswer,
      end: this.end,
      screenshots: this.evidence.screenshots,
      downloads: this.evidence.downloads,
      visitedUrls: this.evidence.visitedUrls,
      dir: store.dir,
    }
    await store.json('evidence.json', {
      ...evidence,
      dir: undefined,
      missing: this.evidence.missing,
    })
    const { verdict, gradeError } = await this.grade(evidence)
    const leak = await this.leakCheck()
    if (verdict && leak.found > 0)
      verdict.flags.rubric_text_in_transcript = true
    const result: AttemptResult = {
      execId: this.execId,
      task: input.taskId,
      arm: input.arm,
      rep: input.rep,
      dir: store.dir,
      end:
        this.end.kind === 'finished'
          ? { kind: 'finished', answer: firstLine(this.end.answer, 300) }
          : this.end,
      verdict,
      gradeError,
      metrics: attemptMetrics({
        turns: this.record.turnLog.length,
        steps,
        records: this.evidence.records,
        modelLatenciesMs: this.record.latencies,
        modelStartedAt: this.record.startedAt,
        loopEndedAt: this.loopEndedAt,
        screenshots: this.evidence.screenshots.length,
        missing: this.evidence.missing,
        egress: this.egress,
        usage: [...this.record.usage.values()],
      }),
      leak,
      egress: {
        blockCheck: this.neo?.egressCheck.ok ?? false,
        decoyHits: this.decoy?.hits() ?? 0,
        reached: this.egress.reached.length,
        refused: this.egress.refused.length,
      },
      secretFindings: [],
      leftovers: this.leftovers,
      ...(this.neoSaveError ? { neoSaveError: this.neoSaveError } : {}),
      startedAt: new Date(this.startedAt).toISOString(),
      endedAt: new Date().toISOString(),
    }
    await store.json('result.json', result)
    result.secretFindings = await input.scrubber.scan(store.dir)
    await store.json('result.json', result)
    if (result.egress.decoyHits > 0) {
      input.log(
        `attempt ${this.execId}: WARNING the decoy on this Mac saw ${result.egress.decoyHits} request(s)`,
      )
    }
    return result
  }

  /** Grades an attempt that did something; a launch failure costs nothing more. */
  private async grade(
    evidence: Evidence,
  ): Promise<{ verdict: GradeVerdict | null; gradeError: string | null }> {
    if (evidence.steps.length === 0 && evidence.finalAnswer === null) {
      return { verdict: null, gradeError: null }
    }
    try {
      const verdict = await this.input.benchmark.grade(evidence, {
        sealedDir: this.sealedDir,
        callGrader: (call) => this.callGrader(call),
      })
      return { verdict, gradeError: null }
    } catch (error) {
      const gradeError = this.input.scrubber
        .scrub(String((error as Error).message))
        .slice(0, 600)
      this.input.log(`attempt ${this.execId}: not graded: ${gradeError}`)
      return { verdict: null, gradeError }
    }
  }

  /** One judge call through the ledger: reserved at its worst case, charged with the API's usage. */
  private async callGrader(call: GraderCall): Promise<Record<string, unknown>> {
    const { openai, ledger } = this.input
    if (!openai || !ledger) {
      throw new Error('grading needs the OpenAI key and the spend ledger')
    }
    const reservation = await ledger.reserve(
      worstCaseUsd(call.price, call.estimatedInputTokens, call.maxOutputTokens),
      { model: call.model, purpose: 'judge', runDir: this.store.dir },
    )
    try {
      const { response, latencyMs } = await openai.responses(
        call.body,
        // The judge shares the attempt's 30-minute cap: it gets what the loop left, never more.
        AbortSignal.timeout(Math.max(1_000, this.hardDeadline - Date.now())),
      )
      const usage = parseUsage(response.usage)
      await ledger.charge(reservation, {
        provider: 'openai',
        usage,
        usd: costUsd(call.price, usage),
        latencyMs,
        execId: this.execId,
        runDir: this.store.dir,
        ...(typeof response.id === 'string' ? { responseId: response.id } : {}),
      })
      addUsage(this.record.usage, call.model, usage, call.price)
      return response
    } catch (error) {
      if (error instanceof OpenAIError) {
        await ledger.release(reservation, `HTTP ${error.status}`)
      }
      throw error
    }
  }

  /** The answer key must not appear in anything the model saw or wrote (leak-check.ts). */
  private async leakCheck(): Promise<{ probes: number; found: number }> {
    const probes = await this.input.benchmark.leakProbes(this.sealedDir)
    return findLeaks(probes, [
      this.transcript.system,
      this.transcript.user,
      this.transcript.items,
    ])
  }
}
