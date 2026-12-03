/**
 * The budget against pi-ai's real OpenAI adapter: what goes out, and what each request is held for. A stub
 * `fetch` stands in for OpenAI, so nothing leaves this machine and it costs $0.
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
