/**
 * The budget against pi-ai's real OpenAI adapter: what goes out, what each request is held for, and what
 * its answer costs. A stub `fetch` stands in for OpenAI, so nothing leaves this machine and it costs $0.
 *
 * A 500 is charged the whole hold, so `spent()` after one is the hold.
 */

import { describe, expect, it } from 'bun:test'
import type { AssistantMessage, Context, Message } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import { openaiProvider } from '@earendil-works/pi-ai/providers/openai'
import { isContextOverflow } from '@earendil-works/pi-ai/utils/overflow'
import { isRetryableAssistantError } from '@earendil-works/pi-ai/utils/retry'
import { budgetedModels } from './budget'

/** gpt-6.2-sol, USD per token: its window, then the tier for an input above 272,000 tokens. */
const WINDOW = { tokens: 272_000, input: 2.5e-6, output: 10e-6 }
const LONG = { input: 5e-6, output: 15e-6 }
const MAX_TOKENS = 16_000
const FULL_WINDOW_USD =
  WINDOW.tokens * WINDOW.input + MAX_TOKENS * WINDOW.output

const user = (content: string): Message => ({
  role: 'user',
  content,
  timestamp: 0,
})
const HELLO: Context = { messages: [user('hello')] }

type Answer = () => Response

const refuses =
  (status: number): Answer =>
  () =>
    new Response('{"error":{"message":"no"}}', { status })

const streams =
  (...events: Array<{ type: string; [field: string]: unknown }>): Answer =>
  () =>
    new Response(
      events
        .map(
          (event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`,
        )
        .join(''),
      { headers: { 'content-type': 'text/event-stream' } },
    )

const CREATED = { type: 'response.created', response: { id: 'resp_1' } }

/** A whole reply that says ok, billed `inputTokens` of input. It names the service tier only when given one. */
function answers(inputTokens: number, serviceTier?: string): Answer {
  const item = { type: 'message', id: 'msg_1', role: 'assistant' }
  const content = [{ type: 'output_text', text: 'ok', annotations: [] }]
  const usage = {
    input_tokens: inputTokens,
    output_tokens: 5,
    total_tokens: inputTokens + 5,
  }
  return streams(
    CREATED,
    {
      type: 'response.output_item.added',
      output_index: 0,
      item: { ...item, status: 'in_progress', content: [] },
    },
    {
      type: 'response.output_item.done',
      output_index: 0,
      item: { ...item, status: 'completed', content },
    },
    {
      type: 'response.completed',
      response: {
        id: 'resp_1',
        status: 'completed',
        usage,
        service_tier: serviceTier,
      },
    },
  )
}

/** A budget over the real adapter. Request n gets answer n, and the last answer from then on. */
function openAi(script: Answer[], capUsd = 50) {
  const models = createModels()
  models.setProvider(openaiProvider())
  const budget = budgetedModels(models, capUsd)
  const model = budget.models.getModel('openai', 'gpt-6.2-sol')
  if (!model) throw new Error('the pinned catalog no longer lists gpt-6.2-sol')
  const sent: Array<Record<string, unknown>> = []
  const options = {
    apiKey: 'sk-test',
    maxTokens: MAX_TOKENS,
    fetch: Object.assign(
      async (_url: unknown, init?: { body?: unknown }) => {
        sent.push(JSON.parse(String(init?.body)))
        const answer = script[Math.min(sent.length, script.length) - 1]
        if (!answer) throw new Error('no answer scripted')
        return answer()
      },
      { preconnect: fetch.preconnect },
    ),
  }
  return {
    budget,
    model,
    options,
    sent,
    ask: (context: Context) =>
      budget.models.completeSimple(model, context, options),
  }
}

const PATHS = ['stream', 'streamSimple'] as const

describe('the request that goes out', () => {
  for (const path of PATHS)
    it(`asks for OpenAI’s standard service tier through ${path}, so the project’s default never applies`, async () => {
      const { budget, model, options, sent } = openAi([answers(100)])
      const dear = { ...options, serviceTier: 'priority' }

      await budget.models[path](model, HELLO, options).result()
      await budget.models[path](model, HELLO, dear).result()

      expect(sent.map((body) => body.service_tier)).toEqual([
        'default',
        'default',
      ])
    })

  it('still reaches the caller’s own hooks, which may look at it', async () => {
    const { budget, model, options, sent } = openAi([answers(100)])
    const looks: Array<(body: unknown) => unknown> = [
      () => undefined,
      (body) => body,
      (body) => ({ ...(body as object) }),
    ]
    const statuses: number[] = []
    for (const onPayload of looks)
      await budget.models.completeSimple(model, HELLO, {
        ...options,
        onPayload,
        onResponse: ({ status }) => void statuses.push(status),
      })

    expect(sent).toHaveLength(looks.length)
    expect(statuses).toEqual([200, 200, 200])
    expect(budget.refused()).toBe(false)
  })
})

/** The part of a request body these tests change. */
interface Body {
  max_output_tokens: number
  input: unknown[]
}

describe('a hook that changes the request', () => {
  const more = { role: 'user', content: 'x'.repeat(300_000) }
  const edits: Record<string, (body: Body) => unknown> = {
    'returns a higher output limit': (body) => ({
      ...body,
      max_output_tokens: 128_000,
    }),
    'returns more input': (body) => ({ ...body, input: [...body.input, more] }),
    'raises the output limit in place': (body) => {
      body.max_output_tokens = 128_000
    },
    'adds input in place, and returns the same body': (body) => {
      body.input.push(more)
      return body
    },
  }
  for (const path of PATHS)
    for (const [what, edit] of Object.entries(edits))
      it(`is refused through ${path} before anything is sent, at no cost: it ${what}`, async () => {
        const { budget, model, options, sent, ask } = openAi(
          [answers(100)],
          FULL_WINDOW_USD,
        )
        let told = 0
        budget.onRefuse(() => told++)

        const reply = await budget.models[path](model, HELLO, {
          ...options,
          onPayload: (body) => edit(body as Body),
        }).result()

        expect(sent).toEqual([])
        expect(budget.spent()).toBe(0)
        expect([budget.refused(), told]).toEqual([true, 1])
        expect(reply.stopReason).toBe('error')
        expect(reply.errorMessage).toContain('out of budget')
        expect(isRetryableAssistantError(reply)).toBe(false)
        expect(isContextOverflow(reply, model.contextWindow)).toBe(false)
        // Its hold is free again: the cap has room for exactly one such call.
        expect((await ask(HELLO)).stopReason).toBe('stop')
      })
})

describe('the price of a reply', () => {
  const STANDARD_USD = 100_000 * 2e-6 + 5 * WINDOW.output

  for (const serviceTier of ['flex', 'priority'])
    it(`is the standard one when the reply names no tier, though the caller asked for ${serviceTier}`, async () => {
      const { budget, model, options } = openAi([answers(100_000)])

      await budget.models
        .stream(model, HELLO, { ...options, serviceTier } as typeof options)
        .result()

      expect(budget.spent()).toBeCloseTo(STANDARD_USD, 10)
    })

  it('is that of the tier the reply names', async () => {
    const { ask, budget } = openAi([answers(100_000, 'priority')])

    await ask(HELLO)

    expect(budget.spent()).toBeCloseTo(2 * STANDARD_USD, 10)
  })
})

describe('the output limit', () => {
  const CATALOG_MAX = 128_000
  const limits: Array<[asked: number | undefined, held: number]> = [
    [undefined, CATALOG_MAX],
    [0, CATALOG_MAX],
    [-5, CATALOG_MAX],
    [Number.NaN, CATALOG_MAX],
    [Number.POSITIVE_INFINITY, CATALOG_MAX],
    [5, 16], // OpenAI takes no less, so pi-ai sends 16
    [16_000, 16_000],
  ]
  for (const path of PATHS)
    for (const [asked, held] of limits)
      it(`is held at ${held} tokens for a maxTokens of ${asked} through ${path}, and no more goes out`, async () => {
        const { budget, model, options, sent } = openAi([refuses(500)])

        await budget.models[path](model, HELLO, {
          ...options,
          maxTokens: asked,
        }).result()

        expect(budget.spent()).toBeCloseTo(
          WINDOW.tokens * WINDOW.input + held * WINDOW.output,
          10,
        )
        // Without a limit in the request, the model's own maximum is the limit.
        const limit = sent[0]?.max_output_tokens ?? CATALOG_MAX
        expect(limit).toBeLessThanOrEqual(held)
        expect(limit).toBeGreaterThan(0)
      })
})

/** The input tokens a hold at the long-input prices stands for. */
const longTokens = (usd: number) =>
  (usd - MAX_TOKENS * LONG.output) / LONG.input

describe('a request that may be longer than the window', () => {
  const BULK = 'x'.repeat(300_000)
  const code = { type: 'object', properties: { code: { type: 'string' } } }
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
    'a tool definition': {
      messages: [user('hello')],
      tools: [{ name: 'neo_run', description: BULK, parameters: code }],
    },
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

  it('is held for what that one was billed, plus the new part', async () => {
    const { ask, budget } = openAi([answers(250_000), refuses(500)])
    const reply = await ask({ messages: LONG_TALK })
    const before = budget.spent()

    await ask({ messages: [...LONG_TALK, reply, NEXT] })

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

describe('the answer’s status', () => {
  for (const status of [400, 401, 404, 429])
    it(`costs nothing at ${status}: OpenAI refused the request`, async () => {
      const { ask, budget, sent } = openAi([refuses(status)])

      expect((await ask(HELLO)).stopReason).toBe('error')

      expect(sent).toHaveLength(1)
      expect(budget.spent()).toBe(0)
    })

  const failures = {
    'it is a 500': refuses(500),
    'it is a 503': refuses(503),
    'the stream broke off': streams(CREATED),
    'the stream reported a rate limit': streams(CREATED, {
      type: 'response.failed',
      response: { status: 'failed', error: { code: 'rate_limit_exceeded' } },
    }),
  }
  for (const [what, answer] of Object.entries(failures))
    it(`costs the whole hold when ${what}: the model may have run`, async () => {
      const { ask, budget } = openAi([answer])

      expect((await ask(HELLO)).stopReason).toBe('error')

      expect(budget.spent()).toBeCloseTo(FULL_WINDOW_USD, 10)
    })

  it('costs the whole hold when a finished reply names no usage', async () => {
    const response = { id: 'resp_1', status: 'completed' }
    const { ask, budget } = openAi([
      streams(CREATED, { type: 'response.completed', response }),
    ])

    expect((await ask(HELLO)).stopReason).toBe('stop')

    expect(budget.spent()).toBeCloseTo(FULL_WINDOW_USD, 10)
  })

  it('leaves the cap whole after a burst of refusals', async () => {
    const burst = Array(30).fill(refuses(429))
    const { ask, budget } = openAi([...burst, answers(100)], FULL_WINDOW_USD)
    for (const _ of burst) await ask(HELLO)

    const reply = await ask(HELLO)

    expect(reply.stopReason).toBe('stop')
    expect(budget.refused()).toBe(false)
  })
})

/** UTF-8 size of every word in the request: what a tokenizer could get to see. */
function textBytes(value: unknown): number {
  if (typeof value === 'string') return Buffer.byteLength(value)
  if (typeof value !== 'object' || value === null) return 0
  const fields = Array.isArray(value) ? value : Object.entries(value).flat()
  return fields.reduce((sum: number, field) => sum + textBytes(field), 0)
}
