/**
 * `runAttempt` with the real agent: a scripted model (pi-ai's faux provider, billed per call) behind
 * the real budget, over a fake Neo that logs its lifecycle. Every way an attempt can end must still
 * read the evidence while Neo is up (unless Neo is down), remove Neo, and write attempt.json.
 */

import { describe, expect, it } from 'bun:test'
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import {
  type FauxResponseStep,
  fauxAssistantMessage,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { type Clock, runAttempt, systemClock } from './attempt'
import { budgetedModels } from './budget'
import {
  attemptJson,
  type RecordingOptions,
  recordingStart,
  useTaskDirs,
} from './testing/attempt-bench'
import { billedFaux } from './testing/billed-faux'
import {
  type AgentLimits,
  DEFAULTS,
  type PublicTask,
  type RunSettings,
  type StartNeo,
} from './types'

const task: PublicTask = {
  id: 'cmub-042',
  title: 'A public task',
  startUrl: 'https://shop.example/',
  instruction: 'Find the cheapest kettle.',
}

const settings: RunSettings = {
  ...DEFAULTS,
  agent: {
    provider: 'faux',
    modelId: 'agent',
    effort: 'medium',
    maxOutputTokens: 16_000,
  },
  image: 'neo-sdk:fake',
}

/** Each call bills $1. Its hold, the worst case at these prices, is well under that. */
const USD_PER_CALL = 1
const MODEL = {
  id: 'agent',
  reasoning: true,
  cost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
  contextWindow: 100_000,
  maxTokens: 50_000,
}

const callsNeo = (code: string) =>
  fauxAssistantMessage([fauxToolCall('neo_run', { code })], {
    stopReason: 'toolUse',
  })
const says = (text: string) => fauxAssistantMessage(text)
const loops = (): FauxResponseStep[] =>
  Array.from({ length: 8 }, (_, index) => callsNeo(`return ${index}`))

interface BenchOptions {
  readonly capUsd?: number
  readonly limits?: Partial<AgentLimits>
  readonly neo?: RecordingOptions
  readonly clock?: Clock
  readonly interrupt?: AbortSignal
  /** Runs on the task folder once Neo is gone: the agent is done, and attempt.json not yet written. */
  readonly afterStop?: (dir: string) => Promise<void>
}

/** `start`, except that each Neo's `stop()` runs `then` once it has removed Neo. */
function stoppingThen(start: StartNeo, then: () => Promise<void>): StartNeo {
  return async (startOptions) => {
    const neo = await start(startOptions)
    return {
      ...neo,
      async stop() {
        await neo.stop()
        await then()
      },
    }
  }
}

/** A model that gives `replies` in order, one budget, and a fake Neo per attempt. */
function bench(replies: FauxResponseStep[], options: BenchOptions = {}) {
  const { faux, models } = billedFaux(USD_PER_CALL, {
    provider: 'faux',
    models: [MODEL],
  })
  faux.setResponses(replies)
  const budget = budgetedModels(models, options.capUsd ?? 50)
  const neo = recordingStart(options.neo)
  const { afterStop } = options
  const attempt = (dir: string) =>
    runAttempt(task, dir, {
      startNeo: afterStop
        ? stoppingThen(neo.start, () => afterStop(dir))
        : neo.start,
      budget,
      settings: {
        ...settings,
        limits: { ...settings.limits, ...options.limits },
      },
      runStamp: 'stamp-agent',
      clock: options.clock ?? systemClock,
      interrupt: options.interrupt,
    })
  return { faux, budget, events: neo.events, attempt }
}

const taskDir = useTaskDirs(task.id)

describe('runAttempt with the agent', () => {
  it('answers: reads the evidence, removes Neo, and bills the attempt its own calls only', async () => {
    const { budget, events, attempt } = bench([
      callsNeo('return document.title'),
      says('The cheapest kettle costs 42 euros.'),
      callsNeo('return document.title'),
      says('Again, 42 euros.'),
    ])
    const dir = await taskDir()
    const record = await attempt(dir)
    expect(events).toEqual([
      'start',
      'run:harness:0',
      'run:model:1',
      'evidence',
      'stop',
    ])
    expect(record).toMatchObject({
      reason: 'answered',
      detail: null,
      turns: 2,
      steps: 1,
      evidence: { runs: 2, missingRecords: 0, missingFiles: 0 },
      neoRemoved: true,
      toolsSeen: ['run'],
      repliesKept: true,
      // One line per reply: the call to Neo, then the answer.
      replyLines: 2,
    })
    expect(await replyRecords(dir)).toHaveLength(2)
    expect(record.agentUsd).toBeCloseTo(2 * USD_PER_CALL)
    expect(await attemptJson(dir)).toEqual(record)
    expect(await readFile(join(dir, 'answer.md'), 'utf8')).toContain(
      'The cheapest kettle costs 42 euros.',
    )

    // The second attempt on the same budget is billed for its own two calls, not the first four.
    const second = await attempt(await taskDir())
    expect(second.agentUsd).toBeCloseTo(2 * USD_PER_CALL)
    expect(budget.spent()).toBeCloseTo(4 * USD_PER_CALL)
  })

  it('ends turn_limit at the turn cap, reading the evidence before removing Neo', async () => {
    const { events, attempt } = bench(loops(), { limits: { maxTurns: 2 } })
    const record = await attempt(await taskDir())
    expect(record).toMatchObject({
      reason: 'turn_limit',
      turns: 2,
      neoRemoved: true,
    })
    expect(events.slice(-2)).toEqual(['evidence', 'stop'])
  })

  it('ends time_limit when the clock runs out mid-step, keeping the evidence for grading', async () => {
    const armed: number[] = []
    let timeUp = () => {}
    const clock: Clock = {
      now: () => Date.now(),
      timer(ms, fire) {
        armed.push(ms)
        timeUp = fire
        return () => {
          timeUp = () => {}
        }
      },
    }
    const { events, attempt } = bench(loops(), {
      clock,
      neo: {
        onRun: ({ step }) => {
          if (step === 2) timeUp()
        },
      },
    })
    const record = await attempt(await taskDir())
    expect(armed).toEqual([90 * 60_000])
    expect(record).toMatchObject({
      reason: 'time_limit',
      detail: null,
      neoRemoved: true,
    })
    expect(record.evidence).not.toBeNull()
    expect(events.slice(-2)).toEqual(['evidence', 'stop'])
  })

  it('ends interrupted on Ctrl-C mid-step, after reading the evidence and removing Neo', async () => {
    const interrupt = new AbortController()
    const { events, attempt } = bench(loops(), {
      interrupt: interrupt.signal,
      neo: {
        onRun: ({ step }) => {
          if (step === 1) interrupt.abort('interrupted')
        },
      },
    })
    const record = await attempt(await taskDir())
    expect(record).toMatchObject({
      reason: 'interrupted',
      detail: null,
      neoRemoved: true,
    })
    expect(events).toEqual([
      'start',
      'run:harness:0',
      'run:model:1',
      'evidence',
      'stop',
    ])
  })

  it('ends neo_down when Neo dies mid-run: nothing left to read, Neo still removed', async () => {
    const { events, attempt } = bench(loops(), { neo: { downFromStep: 2 } })
    const dir = await taskDir()
    const record = await attempt(dir)
    expect(record).toMatchObject({
      reason: 'neo_down',
      detail: 'NeoDownError: fake Neo is down from step 2',
      steps: 2,
      evidence: null,
      neoRemoved: true,
    })
    expect(events).toEqual([
      'start',
      'run:harness:0',
      'run:model:1',
      'run:model:2',
      'stop',
    ])
    expect(await attemptJson(dir)).toEqual(record)
  })

  it('ends spend_cap when the budget refuses the next call, which the provider never sees', async () => {
    // $1 a call against a $1.20 cap: the first call fits; the second's hold does not.
    const { faux, budget, events, attempt } = bench(loops(), { capUsd: 1.2 })
    const record = await attempt(await taskDir())
    expect(faux.state.callCount).toBe(1)
    expect(budget.refused()).toBe(true)
    expect(record).toMatchObject({
      reason: 'spend_cap',
      detail: null,
      steps: 1,
      neoRemoved: true,
    })
    expect(record.agentUsd).toBeCloseTo(USD_PER_CALL)
    expect(events.slice(-2)).toEqual(['evidence', 'stop'])
  })

  it('ends model_error with the provider’s words when a model call fails', async () => {
    const { events, attempt } = bench([
      fauxAssistantMessage('', {
        stopReason: 'error',
        errorMessage: 'invalid_request: no such parameter',
      }),
    ])
    const record = await attempt(await taskDir())
    expect(record).toMatchObject({
      reason: 'model_error',
      detail: 'invalid_request: no such parameter',
      turns: 0,
      steps: 0,
      neoRemoved: true,
      // A call that failed with nothing written leaves no line.
      replyLines: 0,
    })
    expect(events).toEqual(['start', 'run:harness:0', 'evidence', 'stop'])
  })

  it('counts a reply that broke off before any turn was counted, so the line has a number to match', async () => {
    const { attempt } = bench([
      fauxAssistantMessage('The answer key says 42 euros, so', {
        stopReason: 'error',
        errorMessage: 'stream ended early',
      }),
    ])
    const dir = await taskDir()
    const record = await attempt(dir)
    // No turn counts the broken reply, yet its words are in replies.jsonl, and the count holds it.
    expect(record).toMatchObject({
      reason: 'model_error',
      turns: 0,
      steps: 0,
      repliesKept: true,
      replyLines: 1,
    })
    expect(await replyRecords(dir)).toMatchObject([
      { turn: 1, text: 'The answer key says 42 euros, so' },
    ])
    expect(await attemptJson(dir)).toEqual(record)
  })

  it('counts a whole last reply that lost its newline, as the grader still reads it', async () => {
    const { attempt } = bench(
      [callsNeo('return document.title'), says('The kettle costs 42 euros.')],
      {
        afterStop: async (dir) => {
          const file = join(dir, 'replies.jsonl')
          const text = await readFile(file, 'utf8')
          await writeFile(file, text.replace(/\n$/, ''))
        },
      },
    )
    const dir = await taskDir()
    const record = await attempt(dir)
    const text = await readFile(join(dir, 'replies.jsonl'), 'utf8')
    expect(text.endsWith('\n')).toBe(false)
    // Two whole lines to the grader, so two in the count: one fewer would let the file be deleted
    // without the grader missing the answer.
    expect(await replyRecords(dir)).toHaveLength(2)
    expect(record).toMatchObject({
      reason: 'answered',
      turns: 2,
      replyLines: 2,
    })
    expect(await attemptJson(dir)).toEqual(record)
  })

  it('records the count as null when replies.jsonl cannot be read, and still writes attempt.json', async () => {
    const { events, attempt } = bench(
      [callsNeo('return document.title'), says('The kettle costs 42 euros.')],
      {
        // A folder where the file was: reading it fails with EISDIR, as root too.
        afterStop: async (dir) => {
          await rm(join(dir, 'replies.jsonl'))
          await mkdir(join(dir, 'replies.jsonl'))
        },
      },
    )
    const dir = await taskDir()
    const record = await attempt(dir)
    expect(events.slice(-2)).toEqual(['evidence', 'stop'])
    expect(record).toMatchObject({
      reason: 'answered',
      turns: 2,
      neoRemoved: true,
      repliesKept: true,
      replyLines: null,
    })
    expect(await attemptJson(dir)).toEqual(record)
  })
})

/** The lines of a task folder's replies.jsonl, each parsed. */
async function replyRecords(dir: string): Promise<unknown[]> {
  const text = await readFile(join(dir, 'replies.jsonl'), 'utf8')
  return text
    .split('\n')
    .filter((line) => line !== '')
    .map((line) => JSON.parse(line))
}

/** Answers with `text`, and keeps the text of the first user message the model was sent. */
function firstMessageSeen(text: string) {
  let seen = ''
  const reply: FauxResponseStep = (context) => {
    // pi-durable puts its own system message first.
    const first = context.messages.find((message) => message.role === 'user')
    const content = first?.content ?? ''
    seen =
      typeof content === 'string'
        ? content
        : content
            .map((block) => (block.type === 'text' ? block.text : ''))
            .join('')
    return says(text)
  }
  return { reply, seen: () => seen }
}

describe('step 0, the start page', () => {
  it('opens the start URL, and tells the model the page is open', async () => {
    const first = firstMessageSeen('Done.')
    const codes: string[] = []
    const { events, attempt } = bench([first.reply], {
      neo: { onRun: (request) => codes.push(request.code) },
    })
    const record = await attempt(await taskDir())
    expect(events).toEqual(['start', 'run:harness:0', 'evidence', 'stop'])
    expect(codes[0]).toContain('await page.goto("https://shop.example/"')
    expect(first.seen()).toBe(
      'Find the cheapest kettle.\n\nStart URL: https://shop.example/ (already open in your tab)',
    )
    expect(record.reason).toBe('answered')
  })

  it('tries once more after an error, and says the page is open when that worked', async () => {
    const first = firstMessageSeen('Done.')
    let tries = 0
    const { events, attempt } = bench([first.reply], {
      neo: {
        reply: (request) =>
          request.step === 0 && ++tries === 1
            ? {
                isError: true,
                status: 'error',
                text: 'net::ERR_CONNECTION_RESET',
              }
            : {},
      },
    })
    await attempt(await taskDir())
    expect(events).toEqual([
      'start',
      'run:harness:0',
      'run:harness:0',
      'evidence',
      'stop',
    ])
    expect(first.seen()).toEndWith(
      'Start URL: https://shop.example/ (already open in your tab)',
    )
  })

  it('tells the model the truth when both tries fail, quoting Neo, clipped', async () => {
    const first = firstMessageSeen('I could not open the shop.')
    const { events, attempt } = bench([first.reply], {
      neo: {
        reply: (request) =>
          request.step === 0
            ? {
                status: 'timeout',
                text: `the script ran past 120 s ${'x'.repeat(1_000)}`,
              }
            : {},
      },
    })
    const record = await attempt(await taskDir())
    expect(events).toEqual([
      'start',
      'run:harness:0',
      'run:harness:0',
      'evidence',
      'stop',
    ])
    const message = first.seen()
    expect(message).toStartWith(
      'Find the cheapest kettle.\n\nStart URL: https://shop.example/\nThe harness could not open it in your tab before your first turn, so the tab may show another page. Neo said: timeout: the script ran past 120 s xxx',
    )
    expect(message).not.toContain('already open')
    const quoted = message.slice(message.indexOf('Neo said: ') + 10)
    expect(quoted).toHaveLength('timeout: '.length + 500)
    expect(quoted).toEndWith('x…')
    // The model still gets its turns: it may open the page itself, or report what stopped it.
    expect(record.reason).toBe('answered')
  })
})
