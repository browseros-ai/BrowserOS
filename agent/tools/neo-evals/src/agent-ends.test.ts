import { describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { readdir } from 'node:fs/promises'
import { join } from 'node:path'
import {
  fauxAssistantMessage,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { contentText } from '@earendil-works/pi-ai/utils/text'
import {
  calls,
  cutOff,
  HOLD_USD,
  says,
  scriptedAgents,
  USD_PER_CALL,
  withoutSystem,
} from './testing/scripted-agent'
import { NeoDownError } from './types'

const agentOver = scriptedAgents()

const never = () => new Promise<never>(() => {})

/** Not `expect(…).rejects`: on a promise that never settles, Bun's hangs past every test timeout. */
const rejection = (promise: Promise<unknown>) =>
  promise.then(
    (value) => ({ resolved: value }),
    (error: unknown) => error,
  )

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

  it('leaves its words to the next step’s note, before that reply’s own', async () => {
    const agent = agentOver([
      cutOff('First half'),
      says(' \n'),
      calls(['look', 'again'], 'Once more.'),
      calls(['last'], 'Now this.'),
      says('complete'),
    ])

    await agent.run()

    expect((await agent.steps()).map(({ note }) => note)).toEqual([
      'First half\n\nOnce more.',
      null,
      'Now this.',
    ])
  })

  it('leaves its words to the next step’s note when that reply has none', async () => {
    const agent = agentOver([
      cutOff('First half'),
      calls(['look']),
      says('complete'),
    ])

    await agent.run()

    expect(await agent.steps()).toMatchObject([{ note: 'First half' }])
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

  it('rejects when a reply cannot be written down, and never runs its script', async () => {
    const agent = agentOver([
      () => {
        const file = join(agent.dir, 'replies.jsonl')
        rmSync(file)
        mkdirSync(file)
        return calls(['look'])
      },
      says('done'),
    ])

    expect(String(await rejection(agent.run()))).toContain('EISDIR')
    expect(agent.neo.requests).toEqual([])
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
