/**
 * `replies.jsonl`: the model's words and scripts, reply by reply, for the leak check. Those of a cut-off
 * reply that no step followed are in no other file it reads.
 */

import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import {
  fauxAssistantMessage,
  fauxThinking,
} from '@earendil-works/pi-ai/providers/faux'
import {
  type Answer,
  CREATED,
  HELLO,
  openAi,
  streams,
} from './testing/openai-wire'
import {
  calls,
  cutOff,
  HOLD_USD,
  says,
  scriptedAgents,
} from './testing/scripted-agent'
import type { AbortReason, AgentOutcome } from './types'

const agentOver = scriptedAgents()

const modelError = fauxAssistantMessage('', {
  stopReason: 'error',
  errorMessage: 'invalid_request: no such parameter',
})

describe('replies.jsonl', () => {
  it('holds a cut-off reply that no step followed, and the answer after it', async () => {
    const agent = agentOver([cutOff('First half'), says('complete')])

    expect(await agent.run()).toMatchObject({ answer: 'complete', steps: 0 })
    expect(await agent.replies()).toEqual([
      { turn: 1, text: 'First half', calls: [], cutOff: true },
      { turn: 2, text: 'complete', calls: [], cutOff: false },
    ])
  })

  it('holds one line per reply: its text as a note would hold it, and each script', async () => {
    const agent = agentOver([
      calls(['look', 'return "again"'], 'Two scripts.'),
      calls(['last']),
      says(' \n'),
      fauxAssistantMessage([
        fauxThinking('secret thoughts'),
        { type: 'text', text: 'Summary.' },
        { type: 'text', text: '| a | b |' },
      ]),
    ])

    await agent.run()

    expect(await agent.replies()).toEqual([
      {
        turn: 1,
        text: 'Two scripts.',
        calls: ['{"code":"look"}', '{"code":"return \\"again\\""}'],
        cutOff: false,
      },
      { turn: 2, text: '', calls: ['{"code":"last"}'], cutOff: false },
      { turn: 3, text: '', calls: [], cutOff: false },
      { turn: 4, text: 'Summary.\n\n| a | b |', calls: [], cutOff: false },
    ])
  })

  it('has a reply as soon as it arrived, before its script runs', async () => {
    let onDisk = ''
    const agent = agentOver([calls(['look'], 'Looking.'), says('done')], {
      reply: () => {
        onDisk = readFileSync(join(agent.dir, 'replies.jsonl'), 'utf8')
        return {}
      },
    })

    await agent.run()

    expect(onDisk).toEndWith('}\n')
    expect(JSON.parse(onDisk)).toMatchObject({ turn: 1, text: 'Looking.' })
  })

  it('holds a reply that broke off, then the one asked again, which alone counts as the turn', async () => {
    // pi-ai's real message for a stream that ends after some words.
    const broken = await openAi([
      streams(
        CREATED,
        {
          type: 'response.output_item.added',
          output_index: 0,
          item: {
            type: 'message',
            id: 'msg_1',
            role: 'assistant',
            content: [],
          },
        },
        {
          type: 'response.output_text.delta',
          output_index: 0,
          item_id: 'msg_1',
          delta: 'Words before the break',
        },
      ),
    ]).ask(HELLO)
    const agent = agentOver([
      calls(['look'], 'Looking.'),
      broken,
      calls(['again'], 'Once more.'),
      says('complete'),
    ])

    expect(await agent.run()).toMatchObject({ ended: 'answered', turns: 3 })
    expect(await agent.replies()).toEqual([
      { turn: 1, text: 'Looking.', calls: ['{"code":"look"}'], cutOff: false },
      { turn: 2, text: 'Words before the break', calls: [], cutOff: false },
      {
        turn: 2,
        text: 'Once more.',
        calls: ['{"code":"again"}'],
        cutOff: false,
      },
      { turn: 3, text: 'complete', calls: [], cutOff: false },
    ])
    expect((await agent.steps()).map(({ note }) => note)).toEqual([
      'Looking.',
      'Once more.',
    ])
  }, 15_000) // pi-durable waits two seconds before it asks again

  it('is empty, not missing, when no reply arrived', async () => {
    const aborted = agentOver([says('done')])
    aborted.abort('interrupted')
    const failed = agentOver([modelError])

    for (const agent of [aborted, failed]) {
      expect(await agent.run()).toMatchObject({ turns: 0 })
      expect(await agent.replies()).toEqual([])
    }
  })
})

describe('a script that never ran is in its reply’s line', () => {
  const half = '{"code":"// the \\"cheapest\\" kettle'
  const usage = { input_tokens: 100, output_tokens: 5, total_tokens: 105 }
  const item = {
    type: 'function_call',
    id: 'fc_1',
    call_id: 'call_1',
    name: 'neo_run',
  }
  const opened = [
    CREATED,
    {
      type: 'response.output_item.added',
      output_index: 0,
      item: { ...item, arguments: '' },
    },
    {
      type: 'response.function_call_arguments.delta',
      output_index: 0,
      item_id: 'fc_1',
      delta: half,
    },
  ]
  const closed = {
    type: 'response.output_item.done',
    output_index: 0,
    item: { ...item, arguments: half },
  }
  const atTheOutputCap = {
    type: 'response.incomplete',
    response: {
      id: 'resp_1',
      status: 'incomplete',
      incomplete_details: { reason: 'max_output_tokens' },
      usage,
    },
  }
  const completed = {
    type: 'response.completed',
    response: { id: 'resp_1', status: 'completed', usage },
  }
  const cases: Array<[string, Answer, boolean]> = [
    [
      'cut off, with the call left open',
      streams(...opened, atTheOutputCap),
      true,
    ],
    [
      'cut off, with the call closed',
      streams(...opened, closed, atTheOutputCap),
      true,
    ],
    ['sent as broken JSON', streams(...opened, closed, completed), false],
  ]

  for (const [how, answer, cutOff] of cases)
    it(how, async () => {
      // pi-ai's real message for it: which of its fields then holds the half script is pi-ai's choice.
      const reply = await openAi([answer]).ask(HELLO)
      const agent = agentOver([reply, says('complete')])

      expect(await agent.run()).toMatchObject({ ended: 'answered', steps: 0 })
      expect(agent.neo.requests).toEqual([])
      expect((await agent.replies())[0]).toEqual({
        turn: 1,
        text: '',
        calls: [expect.stringContaining(half)],
        cutOff,
      })
    })
})

describe('a cut-off reply stays in replies.jsonl when the run ends', () => {
  const half = cutOff('First half')
  const abortedMidCall = (reason: AbortReason) => {
    const agent = agentOver(
      [
        half,
        () => {
          setTimeout(() => agent.abort(reason), 20)
          return says('word '.repeat(5_000)) // minutes of streaming
        },
      ],
      { tokensPerSecond: 50 },
    )
    return agent
  }
  const atTheSpendCap = () => {
    const agent = agentOver([half, says('too late')], { capUsd: HOLD_USD })
    agent.budget.onRefuse(() => agent.abort('spend_cap'))
    return agent
  }
  const endings: Array<
    [string, AgentOutcome['ended'], () => ReturnType<typeof agentOver>]
  > = [
    [
      'at the turn limit',
      'turn_limit',
      () => agentOver([half, says('too late')], { limits: { maxTurns: 1 } }),
    ],
    ['at the time limit', 'aborted', () => abortedMidCall('time_limit')],
    ['on Ctrl-C', 'aborted', () => abortedMidCall('interrupted')],
    ['on a model error', 'model_error', () => agentOver([half, modelError])],
    ['at the spend cap', 'aborted', atTheSpendCap],
  ]

  for (const [how, ended, start] of endings)
    it(how, async () => {
      const agent = start()

      expect(await agent.run()).toMatchObject({ ended, turns: 1 })
      expect(await agent.replies()).toEqual([
        { turn: 1, text: 'First half', calls: [], cutOff: true },
      ])
    })
})
