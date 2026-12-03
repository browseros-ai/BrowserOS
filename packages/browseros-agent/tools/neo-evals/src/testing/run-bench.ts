/**
 * Test bench for `runEval` and `gradeRun`: two fixture tasks, one faux provider for the agent and the
 * judge, and a fake Neo per task. No network, no Docker, $0. The bench places the release the tasks
 * are graded against, but each test file loads it itself: outside grader/, only tests may load a
 * release (odysseys.test.ts).
 */

import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  type FauxModelDefinition,
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
  type RegisterFauxProviderOptions,
} from '@earendil-works/pi-ai/providers/faux'
import { ALL_MET, submits } from '../grader/fixtures/judge'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_RUBRIC,
  placeRelease,
  releaseFiles,
} from '../grader/fixtures/release'
import type { InterruptSource } from '../invocation'
import { type FakeNeoOptions, fakeNeo } from '../neo/fake-neo'
import {
  type NeoInstance,
  NeoLeftBehindError,
  type PublicTask,
  type RunSettings,
  type StartNeo,
  type Verdict,
} from '../types'
import { billedFaux } from './billed-faux'

/**
 * Two approved task ids (run.json may hold no others) with made-up public fields, graded over the
 * fixture rubric (R1–R4), so nothing here needs the real benchmark.
 */
export const TASKS: readonly PublicTask[] = ['cmub-042', 'cmub-020'].map(
  (id) => ({
    id,
    title: `Kettles ${id}`,
    startUrl: `https://shop.example/${id}`,
    instruction: FIXTURE_INSTRUCTION,
  }),
)

/**
 * Places the grader's fixture release, its one task's rubric (R1–R4) under both of the bench's task
 * ids, where `loadRelease(FIXTURE_PINS, root)` finds it.
 */
export async function placeBenchRelease(root: string): Promise<void> {
  await placeRelease(
    root,
    releaseFiles({
      'odysseys2-tasks.json': JSON.stringify({
        name: 'Fixture',
        version: 'test',
        tasks: TASKS.map((task) => ({
          id: task.id,
          title: task.title,
          category: 'shopping',
          start_url: task.startUrl,
          instruction: task.instruction,
          rubric: FIXTURE_RUBRIC,
        })),
      }),
    }),
  )
}

const FREE = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }

export const settings: RunSettings = {
  agent: {
    provider: 'faux',
    modelId: 'agent',
    effort: 'medium',
    maxOutputTokens: 1_000,
  },
  limits: { maxTurns: 8, minutes: 5, runTimeoutMs: 10_000, replyChars: 30_000 },
  judge: {
    model: {
      provider: 'faux',
      modelId: 'judge',
      effort: 'xhigh',
      maxOutputTokens: 64_000,
    },
    passes: 1,
    screenshots: 15,
    screenshotsByTask: {},
  },
  maxUsd: 5,
  jev: false,
  image: 'neo-sdk:fake',
}

/** `answer`: one neo_run, then the answer. `loop`: neo_run on every turn, until something stops it. */
export type AgentScript = 'answer' | 'loop'

export interface BenchNeo extends FakeNeoOptions {
  /** `stop()` throws: Docker could not remove the container. */
  readonly stopFails?: boolean
  /** The start fails and cannot remove what it made: `NeoLeftBehindError`. */
  readonly leftBehind?: boolean
}

/**
 * One faux provider for the agent and the judge. Each lifecycle step lands in `events` in order:
 * `start:`, `evidence:`, `stop:` from the fake Neo, `judge:` from the judge's model call, each with
 * the task it belongs to. That order is what the run loop promises.
 */
export function bench(
  options: {
    agentCost?: FauxModelDefinition['cost']
    judgeCost?: FauxModelDefinition['cost']
    /** Every model call, agent or judge, settles this much. Default: free. */
    usdPerCall?: number
    scripts?: Record<string, AgentScript>
    neo?: (taskId: string) => BenchNeo
  } = {},
) {
  const events: string[] = []
  let current = ''
  const definition: RegisterFauxProviderOptions = {
    provider: 'faux',
    models: [
      {
        id: 'agent',
        reasoning: true,
        contextWindow: 100_000,
        maxTokens: 10_000,
        cost: options.agentCost ?? FREE,
      },
      {
        id: 'judge',
        reasoning: true,
        input: ['text', 'image'],
        contextWindow: 272_000,
        maxTokens: 128_000,
        cost: options.judgeCost ?? FREE,
      },
    ],
  }
  const { faux, models } =
    options.usdPerCall === undefined
      ? unbilled(definition)
      : billedFaux(options.usdPerCall, definition)
  const turns = new Map<string, number>()
  faux.setResponses(
    Array.from({ length: 200 }, () => (_context, _options, _state, model) => {
      if (model.id === 'judge') {
        events.push(`judge:${current}`)
        return submits(ALL_MET)
      }
      const turn = (turns.get(current) ?? 0) + 1
      turns.set(current, turn)
      const script = options.scripts?.[current] ?? 'answer'
      return script === 'answer' && turn >= 2
        ? fauxAssistantMessage('The Rapid 3000 boils fastest, at 49,95 €.')
        : fauxAssistantMessage(
            [
              fauxToolCall('neo_run', {
                code: `return document.title // ${turn}`,
              }),
            ],
            { stopReason: 'toolUse' },
          )
    }),
  )

  const startNeo: StartNeo = async (startOptions) => {
    current = startOptions.taskId
    events.push(`start:${current}`)
    const taskId = current
    const config = options.neo?.(taskId) ?? {}
    if (config.leftBehind)
      throw new NeoLeftBehindError(
        `start-up of ${taskId} failed, and its container could not be removed`,
      )
    const inner = fakeNeo(config)
    const neo: NeoInstance = {
      image: inner.image,
      tool: inner.tool,
      toolsSeen: inner.toolsSeen,
      run: (request) => inner.run(request),
      async collectEvidence(dir) {
        events.push(`evidence:${taskId}`)
        return inner.collectEvidence(dir)
      },
      async stop() {
        events.push(`stop:${taskId}`)
        if (config.stopFails) throw new Error('docker rm failed')
        return inner.stop()
      },
    }
    return neo
  }
  return { faux, models, startNeo, events }
}

/** pi-ai's faux provider as it is: it reports a cost of 0 whatever its models' prices are. */
function unbilled(definition: RegisterFauxProviderOptions) {
  const faux = fauxProvider(definition)
  const models = createModels()
  models.setProvider(faux.provider)
  return { faux, models }
}

/** Ctrl-C never comes. */
export const quiet: InterruptSource = () => () => {}

export async function json<T>(...path: string[]): Promise<T> {
  return JSON.parse(await readFile(join(...path), 'utf8')) as T
}

export function statuses(verdicts: readonly Verdict[]) {
  return verdicts.map((verdict) => [verdict.taskId, verdict.status])
}
