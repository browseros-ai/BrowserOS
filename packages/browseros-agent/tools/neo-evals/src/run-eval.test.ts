import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  type FauxModelDefinition,
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { type Clock, systemClock } from './attempt'
import { ALL_MET, submits } from './grader/fixtures/judge'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_PINS,
  FIXTURE_RUBRIC,
  placeRelease,
  releaseFiles,
} from './grader/fixtures/release'
import { gradeAgainst } from './grader/grade'
import { type FakeNeoOptions, fakeNeo } from './neo/fake-neo'
import { loadRelease, type Release } from './odysseys'
import {
  type Grader,
  gradeRun,
  type InterruptSource,
  readRunManifest,
  runEval,
} from './run-eval'
import type {
  AttemptRecord,
  NeoInstance,
  PublicTask,
  RunSettings,
  StartNeo,
  Verdict,
} from './types'

const PACKAGE = join(import.meta.dir, '..')

/** Two made-up tasks over the fixture rubric (R1–R4), so nothing here needs the real benchmark. */
const TASKS: readonly PublicTask[] = ['fix-001', 'fix-002'].map((id) => ({
  id,
  title: `Kettles ${id}`,
  startUrl: `https://shop.example/${id}`,
  instruction: FIXTURE_INSTRUCTION,
}))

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

const settings: RunSettings = {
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
function bench(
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

const quiet: InterruptSource = () => () => {}

let root = ''
let grade: Grader
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-run-'))
  const release = await twoTaskRelease(join(root, 'benchmarks'))
  grade = (input) => gradeAgainst(release, input)
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

async function json<T>(...path: string[]): Promise<T> {
  return JSON.parse(await readFile(join(...path), 'utf8')) as T
}

function statuses(verdicts: readonly Verdict[]) {
  return verdicts.map((verdict) => [verdict.taskId, verdict.status])
}

describe('runEval', () => {
  it('grades each task only after its Neo is removed, then writes scores.csv', async () => {
    const { models, startNeo, events } = bench()
    const lines: string[] = []
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: (line) => lines.push(line),
      },
    )
    expect(events).toEqual([
      'start:fix-001',
      'evidence:fix-001',
      'stop:fix-001',
      'judge:fix-001',
      'start:fix-002',
      'evidence:fix-002',
      'stop:fix-002',
      'judge:fix-002',
    ])
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'scored'],
      ['fix-002', 'scored'],
    ])
    expect(summary.stoppedBy).toBeNull()
    for (const task of TASKS) {
      const attempt = await json<AttemptRecord>(
        summary.runDir,
        task.id,
        'attempt.json',
      )
      expect(attempt).toMatchObject({ reason: 'answered', neoRemoved: true })
      expect(
        (await json<Verdict>(summary.runDir, task.id, 'verdict.json')).status,
      ).toBe('scored')
    }
    const csv = await readFile(join(summary.runDir, 'scores.csv'), 'utf8')
    expect(csv).toContain('fix-001')
    expect(csv).toContain('fix-002')
    const manifest = await readRunManifest(summary.runDir)
    expect(manifest.tasks).toEqual(TASKS)
    expect(manifest.settings).toEqual(settings)
    expect(lines).toContain(summary.summary)
  })

  it('scores a seeded leak 0 without asking the judge', async () => {
    const { models, startNeo, events } = bench({
      neo: (taskId) =>
        taskId === 'fix-001'
          ? {
              reply: (request) => ({
                pages:
                  request.step === 1
                    ? [
                        {
                          url: 'https://odysseysbench.example/answers',
                          title: 'Answers',
                        },
                      ]
                    : [],
              }),
            }
          : {},
    })
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'invalid_leak'],
      ['fix-002', 'scored'],
    ])
    expect(summary.verdicts[0]?.finalScore).toBe(0)
    expect(events).not.toContain('judge:fix-001')
  })

  it('stops at a spend-cap refusal: the refused call is never sent, the rest are not run', async () => {
    // An agent call's worst case is its whole 100,000-token window at $1/M plus 1,000 output
    // tokens at $10/M: $0.11, past the $0.05 cap. So the first call is refused before it is sent.
    const { faux, models, startNeo, events } = bench({
      agentCost: { input: 1, output: 10, cacheRead: 0, cacheWrite: 0 },
    })
    const summary = await runEval(
      {
        tasks: TASKS,
        settings: { ...settings, maxUsd: 0.05 },
        runsRoot: join(root, 'runs'),
      },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(faux.state.callCount).toBe(0)
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'incomplete:spend_cap'],
      ['fix-002', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('spend_cap')
    expect(events).toEqual([
      'start:fix-001',
      'evidence:fix-001',
      'stop:fix-001',
    ])
    const csv = await readFile(join(summary.runDir, 'scores.csv'), 'utf8')
    expect(csv).toContain('not_run')
  })

  it('stops on Ctrl-C after removing the current Neo; a second Ctrl-C still waits', async () => {
    let press = () => {}
    const interrupts: InterruptSource = (onInterrupt) => {
      press = onInterrupt
      return () => {
        press = () => {}
      }
    }
    const { models, startNeo, events } = bench({
      scripts: { 'fix-001': 'loop' },
      neo: () => ({
        reply: (request) => {
          if (request.step === 2) {
            press()
            press()
          }
          return {}
        },
      }),
    })
    const lines: string[] = []
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts,
        grade,
        log: (line) => lines.push(line),
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'incomplete:interrupted'],
      ['fix-002', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('interrupted')
    expect(events).toEqual([
      'start:fix-001',
      'evidence:fix-001',
      'stop:fix-001',
    ])
    expect(
      lines.some((line) => line.startsWith('Ctrl-C: stopping the run')),
    ).toBe(true)
    expect(lines.some((line) => line.startsWith('Still removing Neo'))).toBe(
      true,
    )
  })

  it('grades a task the time limit ended, on the evidence it left', async () => {
    let fire = () => {}
    const clock: Clock = {
      now: () => Date.now(),
      timer(_ms, callback) {
        fire = callback
        return () => {
          fire = () => {}
        }
      },
    }
    const { models, startNeo, events } = bench({
      scripts: { 'fix-001': 'loop' },
      neo: (taskId) => ({
        reply: (request) => {
          if (taskId === 'fix-001' && request.step === 3) fire()
          return {}
        },
      }),
    })
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      { models, startNeo, clock, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'scored:time_limit'],
      ['fix-002', 'scored'],
    ])
    expect(events).toContain('judge:fix-001')
  })

  it('stops ungraded when a Neo cannot be removed', async () => {
    const { models, startNeo, events } = bench({
      neo: () => ({ downFromStep: 0, stopFails: true }),
    })
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['fix-001', 'incomplete:neo_down'],
      ['fix-002', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('neo_not_removed')
    expect(summary.verdicts[0]?.notes[0]).toBe(
      'Neo was not removed, so the task was not graded: run `cleanup`, then run it again with --tasks fix-001',
    )
    expect(events.filter((event) => event.startsWith('judge:'))).toEqual([])

    // A re-grade cannot grade it either: attempt.json still says Neo was not removed.
    const regraded = await gradeRun(
      { runDir: summary.runDir, judge: settings.judge, maxUsd: 1 },
      { models, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual(statuses(summary.verdicts))
    expect(events.filter((event) => event.startsWith('judge:'))).toEqual([])
  })
})

describe('gradeRun', () => {
  it('re-grades a finished run from its files, keeping tasks that never ran as not_run', async () => {
    const first = bench({
      neo: (taskId) => (taskId === 'fix-001' ? { downFromStep: 1 } : {}),
    })
    const run = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models: first.models,
        startNeo: first.startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(statuses(run.verdicts)).toEqual([
      ['fix-001', 'incomplete:neo_down'],
      ['fix-002', 'scored'],
    ])

    const again = bench()
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      { models: again.models, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual(statuses(run.verdicts))
    expect(again.events).toEqual(['judge:'])
    expect(existsSync(join(run.runDir, 'scores.csv'))).toBe(true)
  })

  it('needs run.json to know a folder is a run', async () => {
    await expect(
      gradeRun(
        { runDir: root, judge: settings.judge, maxUsd: 1 },
        { models: bench().models, grade, log: () => {} },
      ),
    ).rejects.toThrow('has no run.json')
  })

  it('loads neither the attempt side nor pi-durable', () => {
    const child = spawnSync(
      process.execPath,
      [
        '-e',
        "await import('./src/run-eval'); console.log(JSON.stringify(Object.keys(require.cache)))",
      ],
      { cwd: PACKAGE, encoding: 'utf8' },
    )
    expect(child.status).toBe(0)
    const loaded = JSON.parse(child.stdout) as string[]
    expect(loaded.some((path) => path.includes('src/run-eval.ts'))).toBe(true)
    for (const path of loaded) {
      expect(path).not.toContain('pi-durable')
      expect(path).not.toContain('src/attempt.ts')
      expect(path).not.toContain('src/agent.ts')
    }
  })
})
