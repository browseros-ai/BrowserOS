/**
 * The budget against pi-ai's real OpenAI adapter: what goes out, what each request is held for, and what
 * its answer costs. A stub `fetch` stands in for OpenAI, so nothing leaves this machine and it costs $0.
 *
 * A 500 is charged the whole hold, so `spent()` after one is the hold.
 */

import { describe, expect, it } from 'bun:test'
import type { Context, Message } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import { openaiProvider } from '@earendil-works/pi-ai/providers/openai'
import { budgetedModels } from './budget'

/** gpt-6.2-sol's window, and its prices in USD per token. */
const WINDOW = { tokens: 272_000, input: 2.5e-6, output: 10e-6 }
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

/** A whole reply that says ok, billed `inputTokens` of input. */
function answers(inputTokens: number): Answer {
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
      response: { id: 'resp_1', status: 'completed', usage },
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

  it('keeps what the caller’s own hooks do', async () => {
    const { budget, model, options, sent } = openAi([answers(100)])
    const statuses: number[] = []

    await budget.models.completeSimple(model, HELLO, {
      ...options,
      onPayload: (body) => ({ ...(body as object), metadata: { mine: 'yes' } }),
      onResponse: ({ status }) => void statuses.push(status),
    })

    expect(sent[0]).toMatchObject({
      metadata: { mine: 'yes' },
      service_tier: 'default',
    })
    expect(statuses).toEqual([200])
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
