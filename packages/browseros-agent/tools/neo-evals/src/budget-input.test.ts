/**
 * How much input a request is held for: never less than a full window, and more when the request itself can
 * come to more.
 */

import { describe, expect, it } from 'bun:test'
import type { AssistantMessage, Context, Message } from '@earendil-works/pi-ai'
import {
  answers,
  FULL_WINDOW_USD,
  LONG,
  MAX_TOKENS,
  openAi,
  refuses,
  user,
  WINDOW,
} from './testing/openai-wire'

/** The input tokens a hold at the long-input prices stands for. */
const longTokens = (usd: number) =>
  (usd - MAX_TOKENS * LONG.output) / LONG.input

const code = { type: 'object', properties: { code: { type: 'string' } } }
const neoRun = (description: string) => ({
  name: 'neo_run',
  description,
  parameters: code,
})

describe('a request that may be longer than the window', () => {
  const BULK = 'x'.repeat(300_000)
  const reply = (...content: AssistantMessage['content']): Message => ({
    role: 'assistant',
    content,
    api: 'openai-responses',
    provider: 'openai',
    model: 'gpt-6.2-sol',
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: 'toolUse',
    timestamp: 0,
  })
  const step = (script: string, result: string): Message[] => [
    reply({
      type: 'toolCall',
      id: 'call_1|fc_1',
      name: 'neo_run',
      arguments: { code: script },
    }),
    {
      role: 'toolResult',
      toolCallId: 'call_1|fc_1',
      toolName: 'neo_run',
      content: [{ type: 'text', text: result }],
      isError: false,
      timestamp: 0,
    },
  ]
  const thought = JSON.stringify({
    type: 'reasoning',
    id: 'rs_1',
    summary: [],
    encrypted_content: BULK,
  })
  const bulky: Record<string, Context> = {
    'the system prompt': { systemPrompt: BULK, messages: [user('hello')] },
    'a tool definition': { messages: [user('hello')], tools: [neoRun(BULK)] },
    'the user’s words': { messages: [user(BULK)] },
    'words of three bytes a character': {
      messages: [user('値'.repeat(100_000))],
    },
    'a script the model wrote': {
      messages: [user('hello'), ...step(BULK, 'ok')],
    },
    'a tool result': { messages: [user('hello'), ...step('go()', BULK)] },
    'encrypted reasoning': {
      messages: [
        user('hello'),
        reply(
          { type: 'thinking', thinking: '', thinkingSignature: thought },
          { type: 'text', text: 'ok' },
        ),
        user('go on'),
      ],
    },
    'a thousand small steps': {
      messages: [
        user('hello'),
        ...Array(1_000)
          .fill(step('return "a"\n+ "b"', `"${'word '.repeat(60)}"\n`))
          .flat(),
      ],
    },
  }
  for (const [where, context] of Object.entries(bulky))
    it(`is held for a token per byte sent, at the long-input prices: ${where}`, async () => {
      const { ask, budget, sent } = openAi([refuses(500)])

      await ask(context)

      expect(textBytes(sent[0])).toBeGreaterThan(WINDOW.tokens)
      expect(longTokens(budget.spent())).toBeGreaterThanOrEqual(
        textBytes(sent[0]),
      )
    })

  const small: Record<string, Partial<Context>> = {
    'the system prompt': { systemPrompt: 'p'.repeat(3_000) },
    'the tool list': { tools: [neoRun('d'.repeat(3_000))] },
  }
  for (const [what, part] of Object.entries(small))
    it(`counts ${what} in full next to a talk just below the window`, async () => {
      // With the allowance for OpenAI's own wrapper, the talk alone ends about 500 tokens short of the window.
      const messages = [user('x'.repeat(WINDOW.tokens - 2_500))]
      const { ask, budget } = openAi([refuses(500)])
      await ask({ messages })
      const alone = budget.spent()

      await ask({ ...part, messages })

      expect(alone).toBeCloseTo(FULL_WINDOW_USD, 10)
      expect(longTokens(budget.spent() - alone)).toBeGreaterThan(
        WINDOW.tokens + 2_500,
      )
    })

  it('is refused when that passes the cap, though a full window would fit', async () => {
    const { ask, budget, sent } = openAi([answers(1)], FULL_WINDOW_USD + 0.1)

    const { errorMessage } = await ask({ messages: [user(BULK)] })

    expect(errorMessage).toContain('out of budget')
    expect(budget.refused()).toBe(true)
    expect(sent).toEqual([])
  })
})

describe('a request that repeats the last answered one', () => {
  const LONG_TALK = [user('x'.repeat(900_000))]
  const NEXT = user('y'.repeat(30_000))

  it('is held for what that one was billed, prompt and tools included, plus the new part', async () => {
    const { ask, budget } = openAi([answers(250_000), refuses(500)])
    const same = { systemPrompt: 'p'.repeat(20_000), tools: [neoRun('Runs.')] }
    const reply = await ask({ ...same, messages: LONG_TALK })
    const before = budget.spent()

    await ask({ ...same, messages: [...LONG_TALK, reply, NEXT] })

    const tokens = longTokens(budget.spent() - before)
    expect(tokens).toBeGreaterThan(250_000 + 30_000)
    expect(tokens).toBeLessThan(250_000 + 30_000 + 5_000)
  })

  it('is counted in bytes again once anything in it changed', async () => {
    const { ask, budget } = openAi([answers(250_000), refuses(500)])
    await ask({ systemPrompt: 'one', messages: LONG_TALK })
    const before = budget.spent()

    await ask({ systemPrompt: 'two', messages: [...LONG_TALK, NEXT] })

    expect(longTokens(budget.spent() - before)).toBeGreaterThan(930_000)
  })

  it('learns nothing from a call that failed', async () => {
    const { ask, budget } = openAi([refuses(500)])
    await ask({ messages: LONG_TALK })
    const first = budget.spent()

    await ask({ messages: LONG_TALK })

    expect(budget.spent()).toBeCloseTo(2 * first, 10)
  })
})

/** UTF-8 size of every word in the request: what a tokenizer could get to see. */
function textBytes(value: unknown): number {
  if (typeof value === 'string') return Buffer.byteLength(value)
  if (typeof value !== 'object' || value === null) return 0
  const fields = Array.isArray(value) ? value : Object.entries(value).flat()
  return fields.reduce((sum: number, field) => sum + textBytes(field), 0)
}
