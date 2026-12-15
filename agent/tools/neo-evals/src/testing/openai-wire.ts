/**
 * OpenAI as the budget meets it: pi-ai's real adapter over a stub `fetch`. A test sees the body of each
 * request and answers it. Nothing leaves this machine, and it costs $0.
 *
 * A 500 is charged the whole hold, so `spent()` after one is the hold.
 */

import type { Context, Message } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import { openaiProvider } from '@earendil-works/pi-ai/providers/openai'
import { budgetedModels } from '../budget'

/** gpt-6.2-sol, USD per token: its window, then the tier for an input above 272,000 tokens. */
export const WINDOW = { tokens: 272_000, input: 2.5e-6, output: 10e-6 }
export const LONG = { input: 5e-6, output: 15e-6 }
export const MAX_TOKENS = 16_000
export const FULL_WINDOW_USD =
  WINDOW.tokens * WINDOW.input + MAX_TOKENS * WINDOW.output

export const user = (content: string): Message => ({
  role: 'user',
  content,
  timestamp: 0,
})
export const HELLO: Context = { messages: [user('hello')] }

export type Answer = () => Response

export const refuses =
  (status: number): Answer =>
  () =>
    new Response('{"error":{"message":"no"}}', { status })

export const streams =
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

export const CREATED = { type: 'response.created', response: { id: 'resp_1' } }

/** A whole reply that says ok, billed `inputTokens` of input. It names the service tier only when given one. */
export function answers(inputTokens: number, serviceTier?: string): Answer {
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
export function openAi(script: Answer[], capUsd = 50) {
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
