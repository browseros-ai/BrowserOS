/**
 * Test bench for `runEval` and `gradeRun`: two made-up tasks graded against C's fixture release, one
 * faux provider for the agent and the judge, and a fake Neo per task. No network, no Docker, $0.
 */

import { mkdtemp, readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  type FauxModelDefinition,
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { ALL_MET, submits } from '../grader/fixtures/judge'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_PINS,
  FIXTURE_RUBRIC,
  placeRelease,
  releaseFiles,
} from '../grader/fixtures/release'
import { gradeAgainst } from '../grader/grade'
import { type FakeNeoOptions, fakeNeo } from '../neo/fake-neo'
import { loadRelease, type Release } from '../odysseys'
import type { Grader, InterruptSource } from '../run-eval'
import type {
  NeoInstance,
  PublicTask,
  RunSettings,
  StartNeo,
  Verdict,
} from '../types'

/** Two made-up tasks over the fixture rubric (R1–R4), so nothing here needs the real benchmark. */
export const TASKS: readonly PublicTask[] = ['fix-001', 'fix-002'].map(
  (id) => ({
    id,
    title: `Kettles ${id}`,
    startUrl: `https://shop.example/${id}`,
    instruction: FIXTURE_INSTRUCTION,
  }),
)

async function twoTaskRelease(root: string): Promise<Release> {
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
  return loadRelease(FIXTURE_PINS, root)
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

type AgentScript = 'answer' | 'loop'

/**
 * One faux provider for the agent and the judge. Each lifecycle step lands in `events` in order:
 * `start:`, `evidence:`, `stop:` from the fake Neo, `judge:` from the judge's model call, each with
 * the task it belongs to. That order is what the run loop promises.
 */
export function bench(
  options: {
    agentCost?: FauxModelDefinition['cost']
    scripts?: Record<string, AgentScript>
    neo?: (taskId: string) => FakeNeoOptions & { stopFails?: boolean }
  } = {},
) {
  const events: string[] = []
  let current = ''
  const faux = fauxProvider({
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
        cost: FREE,
      },
    ],
  })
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
  const models = createModels()
  models.setProvider(faux.provider)

  const startNeo: StartNeo = async (startOptions) => {
    current = startOptions.taskId
    events.push(`start:${current}`)
    const taskId = current
    const config = options.neo?.(taskId) ?? {}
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

/** Ctrl-C never comes. */
export const quiet: InterruptSource = () => () => {}

/** A new temporary folder holding the fixture release, and a grader that grades against it. */
export async function freshRun(): Promise<{ root: string; grade: Grader }> {
  const root = await mkdtemp(join(tmpdir(), 'neo-evals-run-'))
  const release = await twoTaskRelease(join(root, 'benchmarks'))
  return { root, grade: (input) => gradeAgainst(release, input) }
}

export async function json<T>(...path: string[]): Promise<T> {
  return JSON.parse(await readFile(join(...path), 'utf8')) as T
}

export function statuses(verdicts: readonly Verdict[]) {
  return verdicts.map((verdict) => [verdict.taskId, verdict.status])
}
