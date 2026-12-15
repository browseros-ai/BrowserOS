import { describe, expect, it } from 'bun:test'
import { readdir, readFile } from 'node:fs/promises'
import { join } from 'node:path'
import type { Message } from '@earendil-works/pi-ai'
import {
  fauxAssistantMessage,
  fauxThinking,
} from '@earendil-works/pi-ai/providers/faux'
import { contentText } from '@earendil-works/pi-ai/utils/text'
import {
  getCurrentSystemPrompt,
  getCurrentTools,
} from '@earendil-works/pi-ai/utils/transcript'
import {
  calls,
  FIRST_MESSAGE,
  HOLD_USD,
  says,
  scriptedAgents,
  TASK,
  withoutSystem,
} from './testing/scripted-agent'

const agentOver = scriptedAgents()

const toolResults = (messages: Message[] = []) =>
  messages.flatMap((message) =>
    message.role === 'toolResult' ? [contentText(message.content)] : [],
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
      'replies.jsonl',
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

  it('sees both ends of a reply over the limit, all within the limit, and the trajectory records what it saw', async () => {
    const reply = `${'H'.repeat(60)}${'M'.repeat(500)}${'T'.repeat(40)}`
    const agent = agentOver([calls(['long']), says('done')], {
      limits: { replyChars: 100 },
      reply: () => ({ text: reply }),
    })

    await agent.run()

    const [shown] = toolResults(agent.requests[1]?.messages)
    expect(shown).toBe(
      `${'H'.repeat(30)}\n[… 550 characters of this reply were cut here …]\n${'T'.repeat(20)}`,
    )
    expect(shown).toHaveLength(100)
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
