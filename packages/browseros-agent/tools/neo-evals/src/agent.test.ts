import { afterAll, describe, expect, it } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { readdir, readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { AssistantMessage, Message } from '@earendil-works/pi-ai'
import {
  type FauxContentBlock,
  fauxAssistantMessage,
  fauxThinking,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { contentText } from '@earendil-works/pi-ai/utils/text'
import {
  getCurrentSystemPrompt,
  getCurrentTools,
} from '@earendil-works/pi-ai/utils/transcript'
import { runAgent } from './agent'
import { budgetedModels } from './budget'
import { type FakeNeoOptions, fakeNeo } from './neo/fake-neo'
import { billedFaux } from './testing/billed-faux'
import {
  type AbortReason,
  type AgentLimits,
  NeoDownError,
  type PublicTask,
  type TrajectoryStep,
} from './types'

const TASK: PublicTask = {
  id: 'cmub-999',
  title: 'Kettle prices',
  startUrl: 'https://shop.example/',
  instruction: 'Find the cheapest kettle and name two rivals.',
}
const FIRST_MESSAGE = `${TASK.instruction}\n\nStart URL: ${TASK.startUrl} (already open in your tab)`

const LIMITS: AgentLimits = {
  maxTurns: 10,
  minutes: 45,
  runTimeoutMs: 90_000,
  replyChars: 30_000,
}

const USD_PER_CALL = 0.25
/** Worst case of one turn at these prices: 100k input at $2 + 16k output at $10 = $0.36. */
const MODEL = {
  id: 'scripted',
  reasoning: true,
  cost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
  contextWindow: 100_000,
  maxTokens: 50_000,
}
const HOLD_USD = 0.36

const scratch = mkdtempSync(join(tmpdir(), 'neo-evals-agent-'))
afterAll(() => rmSync(scratch, { recursive: true, force: true }))

type Reply = AssistantMessage | ((messages: Message[]) => AssistantMessage)

/** A reply that calls `neo_run` once per script, after `text` when there is one. */
function calls(codes: string[], text = ''): AssistantMessage {
  const note: FauxContentBlock[] = text ? [{ type: 'text', text }] : []
  const scripts = codes.map((code) => fauxToolCall('neo_run', { code }))
  return fauxAssistantMessage([...note, ...scripts], { stopReason: 'toolUse' })
}

const says = (text: string) => fauxAssistantMessage(text)
const cutOff = (content: string | FauxContentBlock) =>
  fauxAssistantMessage(content, { stopReason: 'length' })

interface Setup extends FakeNeoOptions {
  readonly limits?: Partial<AgentLimits>
  readonly capUsd?: number
  readonly tokensPerSecond?: number
  readonly contextWindow?: number
}

/** An agent over a model that gives `replies` in order, and a fake Neo, in a task folder of its own. */
function agentOver(replies: Reply[], setup: Setup = {}) {
  const { limits, capUsd = 1_000, tokensPerSecond, contextWindow } = setup
  const dir = mkdtempSync(join(scratch, 'task-'))
  const { faux, models } = billedFaux(USD_PER_CALL, {
    tokensPerSecond,
    models: [{ ...MODEL, contextWindow: contextWindow ?? MODEL.contextWindow }],
  })
  /** What the model was sent, one entry per call that reached it. */
  const requests: Array<{
    messages: Message[]
    maxTokens?: number
    reasoning?: string
  }> = []
  faux.setResponses(
    replies.map((reply) => ({ messages }, options) => {
      const { maxTokens, reasoning } = options ?? {}
      requests.push({ messages, maxTokens, reasoning })
      return typeof reply === 'function' ? reply(messages) : reply
    }),
  )
  const budget = budgetedModels(models, capUsd)
  const neo = fakeNeo(setup)
  const controller = new AbortController()
  return {
    dir,
    neo,
    budget,
    requests,
    modelCalls: () => faux.state.callCount,
    abort: (reason: AbortReason) => controller.abort(reason),
    run: (runNeo: Parameters<typeof runAgent>[0]['neo'] = neo) =>
      runAgent({
        task: TASK,
        dir,
        model: {
          provider: faux.getModel().provider,
          modelId: MODEL.id,
          effort: 'medium',
          maxOutputTokens: 16_000,
        },
        models: budget.models,
        neo: runNeo,
        limits: { ...LIMITS, ...limits },
        signal: controller.signal,
      }),
    async steps(): Promise<TrajectoryStep[]> {
      const text = await readFile(join(dir, 'trajectory.jsonl'), 'utf8')
      return text
        .split('\n')
        .filter(Boolean)
        .map((line) => JSON.parse(line))
    },
  }
}

const withoutSystem = (messages: Message[] = []) =>
  messages.filter(({ role }) => role !== 'system')

const toolResults = (messages: Message[] = []) =>
  messages.flatMap((message) =>
    message.role === 'toolResult' ? [contentText(message.content)] : [],
  )

const never = () => new Promise<never>(() => {})

/** Not `expect(…).rejects`: on a promise that never settles, Bun's hangs past every test timeout. */
const rejection = (promise: Promise<unknown>) =>
  promise.then(
    (value) => ({ resolved: value }),
    (error: unknown) => error,
  )

describe('an answered task', () => {
  it('leaves one line per step, the answer, and the journal as one file', async () => {
    const agent = agentOver([
      calls(['return 1'], 'Opening the shop.'),
      calls(['return 2']),
      says('| kettle | price |'),
    ])

    const outcome = await agent.run()

    expect(outcome).toEqual({
      ended: 'answered',
      answer: '| kettle | price |',
      turns: 3,
      steps: 2,
      detail: null,
    })
    expect(await readFile(join(agent.dir, 'answer.md'), 'utf8')).toBe(
      '| kettle | price |',
    )
    expect(await agent.steps()).toEqual([
      {
        kind: 'step',
        step: 1,
        turn: 1,
        at: expect.stringMatching(/^\d{4}-\d\d-\d\dT.*Z$/),
        note: 'Opening the shop.',
        code: 'return 1',
        reply: 'ran: return 1',
        clipped: false,
        runId: 'fake-run-1',
        runStatus: 'ok',
        durationMs: expect.any(Number),
      },
      expect.objectContaining({
        step: 2,
        turn: 2,
        note: null,
        code: 'return 2',
        runId: 'fake-run-2',
      }),
    ])
    expect((await readdir(agent.dir)).sort()).toEqual([
      'answer.md',
      'trajectory.jsonl',
      'trajectory.sqlite',
    ])
  })

  it('sends Neo each script with its step, its time limit and who wrote it', async () => {
    const agent = agentOver([calls(['return 1']), says('done')])

    await agent.run()

    expect(agent.neo.requests).toEqual([
      {
        code: 'return 1',
        step: 1,
        by: 'model',
        timeoutMs: 90_000,
        signal: expect.any(AbortSignal),
      },
    ])
  })

  it('runs the calls of one turn one after another: own steps, one turn, the note on the first', async () => {
    let running = 0
    let most = 0
    const agent = agentOver([calls(['a', 'b', 'c'], 'Three.'), says('done')], {
      reply: async () => {
        most = Math.max(most, ++running)
        await Bun.sleep(5)
        running--
        return {}
      },
    })

    const outcome = await agent.run()

    expect(outcome).toMatchObject({ turns: 2, steps: 3 })
    const steps = await agent.steps()
    expect(steps.map(({ step, turn, code, note }) => [step, turn, code, note]))
      // biome-ignore format: one call per line
      .toEqual([
      [1, 1, 'a', 'Three.'],
      [2, 1, 'b', null],
      [3, 1, 'c', null],
    ])
    expect(most).toBe(1)
  })

  it('leaves an empty trajectory when the model needs no tool', async () => {
    const agent = agentOver([says('42')])

    expect(await agent.run()).toMatchObject({ ended: 'answered', steps: 0 })
    expect(await agent.steps()).toEqual([])
  })

  it('keeps the reply’s text blocks apart and leaves its reasoning out', async () => {
    const agent = agentOver([
      fauxAssistantMessage([
        fauxThinking('secret thoughts'),
        { type: 'text', text: 'Summary.' },
        { type: 'text', text: '| a | b |' },
      ]),
    ])

    expect((await agent.run()).answer).toBe('Summary.\n\n| a | b |')
  })
})

describe('what the model sees', () => {
  it('gets the instruction and the start URL as its first message, and nothing else of the task', async () => {
    const agent = agentOver([says('done')])

    await agent.run()

    const sent = agent.requests[0]?.messages
    expect(withoutSystem(sent)).toEqual([
      { role: 'user', content: FIRST_MESSAGE, timestamp: expect.any(Number) },
    ])
    expect(JSON.stringify(sent)).not.toContain(TASK.id)
    expect(JSON.stringify(sent)).not.toContain(TASK.title)
  })

  it('gets one tool, neo_run, under Neo’s own description', async () => {
    const agent = agentOver([says('done')])

    await agent.run()

    expect(getCurrentTools(agent.requests[0]?.messages ?? [])).toEqual([
      {
        name: 'neo_run',
        description: agent.neo.tool.description,
        parameters: expect.objectContaining({
          type: 'object',
          properties: { code: { type: 'string' } },
          required: ['code'],
        }),
      },
    ])
  })

  it('is told its turns, minutes, script time, reply size and output size', async () => {
    const agent = agentOver([says('done')])

    await agent.run()

    const prompt = getCurrentSystemPrompt(agent.requests[0]?.messages ?? [])
    for (const limit of [
      '10 turns',
      '45 minutes',
      '90 seconds',
      '30000 characters',
      '16000 tokens',
    ])
      expect(prompt).toContain(limit)
  })

  it('is called with the run’s effort and output cap, so the budget holds that and no more', async () => {
    const agent = agentOver([says('done')], { capUsd: HOLD_USD })

    expect(await agent.run()).toMatchObject({ ended: 'answered' })
    expect(agent.requests[0]).toMatchObject({
      maxTokens: 16_000,
      reasoning: 'medium',
    })
  })

  it('sees a failed script as a normal result and goes on', async () => {
    const agent = agentOver([calls(['boom()']), says('done')], {
      reply: () => ({
        text: 'script / script_error: boom is not defined',
        isError: true,
        status: 'error',
      }),
    })

    expect(await agent.run()).toMatchObject({ ended: 'answered' })
    expect(withoutSystem(agent.requests[1]?.messages).at(-1)).toMatchObject({
      role: 'toolResult',
      content: [
        { type: 'text', text: 'script / script_error: boom is not defined' },
      ],
      isError: true,
    })
    expect((await agent.steps())[0]).toMatchObject({ runStatus: 'error' })
  })

  it('sees both ends of a reply over the limit, and the trajectory records what it saw', async () => {
    const reply = `${'H'.repeat(60)}${'M'.repeat(500)}${'T'.repeat(40)}`
    const agent = agentOver([calls(['long']), says('done')], {
      limits: { replyChars: 100 },
      reply: () => ({ text: reply }),
    })

    await agent.run()

    const [shown] = toolResults(agent.requests[1]?.messages)
    expect(shown).toBe(
      `${'H'.repeat(60)}\n[… 500 characters of this reply were cut here …]\n${'T'.repeat(40)}`,
    )
    expect((await agent.steps())[0]).toMatchObject({
      reply: shown,
      clipped: true,
    })
  })

  it('sees a reply at the limit whole, however many lines or bytes it has', async () => {
    const reply = '漢字\n'.repeat(10_000) // 30,000 characters, 70 kB, 10,000 lines
    const agent = agentOver([calls(['wide']), says('done')], {
      reply: () => ({ text: reply }),
    })

    await agent.run()

    expect(toolResults(agent.requests[1]?.messages)).toEqual([reply])
    expect((await agent.steps())[0]).toMatchObject({ reply, clipped: false })
  })

  it('keeps the task’s exact words after a compaction', async () => {
    const work = (messages: Message[]) =>
      getCurrentSystemPrompt(messages).includes('summarization assistant')
        ? says('SUMMARY OF THE WORK')
        : calls(['more'])
    const agent = agentOver(Array(12).fill(work), {
      contextWindow: 60_000,
      reply: () => ({ text: 'x'.repeat(30_000) }),
    })

    await agent.run()

    const compacted = agent.requests
      .map(({ messages }) =>
        withoutSystem(messages).map((message) => contentText(message.content)),
      )
      .filter(([, second]) => second?.includes('SUMMARY OF THE WORK'))
    expect(compacted.length).toBeGreaterThan(0)
    for (const [first] of compacted) expect(first).toBe(FIRST_MESSAGE)
  })
})

describe('the turn cap', () => {
  it('ends the run after its last turn’s scripts, with no further model call', async () => {
    const agent = agentOver(Array(5).fill(calls(['again'])), {
      limits: { maxTurns: 2 },
    })

    expect(await agent.run()).toEqual({
      ended: 'turn_limit',
      answer: null,
      turns: 2,
      steps: 2,
      detail: null,
    })
    expect(agent.modelCalls()).toBe(2)
    expect(await readdir(agent.dir)).not.toContain('answer.md')
  })

  it('counts an answer on the last turn', async () => {
    const agent = agentOver([calls(['look']), says('done')], {
      limits: { maxTurns: 2 },
    })

    expect(await agent.run()).toMatchObject({ ended: 'answered', turns: 2 })
  })
})

describe('a reply that is no answer', () => {
  it('asks again when the output cap cut the reply off, and delivers only the complete one', async () => {
    const agent = agentOver([cutOff('| kettle | pri'), says('complete')])

    expect(await agent.run()).toMatchObject({
      ended: 'answered',
      answer: 'complete',
      turns: 2,
    })
    const asked = withoutSystem(agent.requests[1]?.messages).at(-1)
    expect(asked?.role).toBe('user')
    expect(contentText(asked?.content ?? '')).toContain('cut off')
  })

  it('asks again when the reply is empty', async () => {
    const agent = agentOver([says(' \n'), says('complete')])

    expect(await agent.run()).toMatchObject({ answer: 'complete', turns: 2 })
  })

  it('never runs a script from a cut-off reply, and the model is told so', async () => {
    const agent = agentOver([
      cutOff(fauxToolCall('neo_run', { code: 'half a scri' })),
      says('complete'),
    ])

    expect(await agent.run()).toMatchObject({ ended: 'answered', steps: 0 })
    expect(agent.neo.requests).toEqual([])
    // The provider rejects a call without a result, so the cut-off call must have one.
    expect(
      withoutSystem(agent.requests[1]?.messages).map(({ role }) => role),
    ).toEqual(['user', 'assistant', 'toolResult', 'user'])
  })

  it('spends the same turns: asking again starts no new count', async () => {
    const agent = agentOver([cutOff('half'), ...Array(5).fill(calls(['go']))], {
      limits: { maxTurns: 3 },
    })

    expect(await agent.run()).toMatchObject({ ended: 'turn_limit', turns: 3 })
    expect(agent.modelCalls()).toBe(3)
  })

  it('ends at the cap when the last turn was cut off', async () => {
    const agent = agentOver([cutOff('half'), says('too late')], {
      limits: { maxTurns: 1 },
    })

    expect(await agent.run()).toMatchObject({
      ended: 'turn_limit',
      answer: null,
    })
    expect(agent.modelCalls()).toBe(1)
  })
})

describe('an abort', () => {
  it('ends a script at once, even if Neo never answers, and keeps the script on record', async () => {
    const agent = agentOver([calls(['slow()', 'next()']), says('too late')], {
      reply: () => {
        agent.abort('time_limit')
        return never()
      },
    })

    expect(await agent.run()).toEqual({
      ended: 'aborted',
      answer: null,
      turns: 1,
      steps: 1,
      detail: null,
    })
    expect(agent.modelCalls()).toBe(1)
    expect(await agent.steps()).toEqual([
      expect.objectContaining({
        code: 'slow()',
        reply: '',
        runId: null,
        runStatus: 'no_reply',
      }),
    ])
    expect(await readdir(agent.dir)).not.toContain('trajectory.sqlite-wal')
  })

  it('ends a model call at once, with its worst case already charged', async () => {
    const agent = agentOver(
      [
        () => {
          setTimeout(() => agent.abort('interrupted'), 20)
          return says('word '.repeat(5_000)) // minutes of streaming
        },
      ],
      { tokensPerSecond: 50 },
    )

    expect(await agent.run()).toMatchObject({ ended: 'aborted', turns: 0 })
    expect(agent.budget.spent()).toBeCloseTo(HOLD_USD)
  })

  it('that came before the start makes no model call', async () => {
    const agent = agentOver([says('done')])
    agent.abort('interrupted')

    expect(await agent.run()).toMatchObject({ ended: 'aborted', turns: 0 })
    expect(agent.modelCalls()).toBe(0)
  })

  it('outranks the error it causes: a cut-off Neo request is not a dead Neo', async () => {
    const agent = agentOver([calls(['slow()']), says('too late')])
    const { tool } = agent.neo

    const outcome = await agent.run({
      tool,
      run: async () => {
        agent.abort('time_limit')
        throw new NeoDownError('request cut off')
      },
    })

    expect(outcome.ended).toBe('aborted')
  })
})

describe('a failure no tool result may hide', () => {
  it('rejects with Neo’s own NeoDownError, and calls the model no more', async () => {
    const agent = agentOver([calls(['look']), calls(['again']), says('no')])
    const down = new NeoDownError('connection refused')
    const { tool } = agent.neo

    const run = agent.run({
      tool,
      run: async () => {
        throw down
      },
    })

    expect(await rejection(run)).toBe(down)
    expect(agent.modelCalls()).toBe(1)
    expect(await agent.steps()).toEqual([
      expect.objectContaining({ code: 'look', runStatus: 'no_reply' }),
    ])
    expect(await readdir(agent.dir)).not.toContain('trajectory.sqlite-wal')
  })

  it('rejects when a step cannot be written down, and calls the model no more', async () => {
    const agent = agentOver([calls(['look']), says('done')], {
      reply: () => {
        const file = join(agent.dir, 'trajectory.jsonl')
        rmSync(file)
        mkdirSync(file)
        return {}
      },
    })

    expect(String(await rejection(agent.run()))).toContain('EISDIR')
    expect(agent.modelCalls()).toBe(1)
  })
})

describe('a model call that fails', () => {
  it('ends the run as model_error when the budget refuses it, and the provider sees nothing more', async () => {
    const agent = agentOver(Array(5).fill(calls(['go'])), {
      capUsd: 2 * USD_PER_CALL + HOLD_USD - 0.01, // room for two calls, a cent short for a third
    })

    expect(await agent.run()).toEqual({
      ended: 'model_error',
      answer: null,
      turns: 2,
      steps: 2,
      detail: expect.stringContaining('out of budget'),
    })
    expect(agent.modelCalls()).toBe(2)
    expect(agent.budget.spent()).toBeCloseTo(2 * USD_PER_CALL)
  })

  it('reports aborted when the refusal made the caller abort', async () => {
    const agent = agentOver([calls(['go'])], { capUsd: HOLD_USD })
    agent.budget.onRefuse(() => agent.abort('spend_cap'))

    expect(await agent.run()).toMatchObject({ ended: 'aborted', turns: 1 })
  })

  it('passes the provider’s error text on', async () => {
    const agent = agentOver([
      fauxAssistantMessage('', {
        stopReason: 'error',
        errorMessage: 'invalid_request: no such parameter',
      }),
    ])

    expect(await agent.run()).toMatchObject({
      ended: 'model_error',
      turns: 0,
      detail: 'invalid_request: no such parameter',
    })
  })
})
