/**
 * What the budget puts on the wire, and what the answer to it costs.
 */

import { describe, expect, it } from 'bun:test'
import { isContextOverflow } from '@earendil-works/pi-ai/utils/overflow'
import { isRetryableAssistantError } from '@earendil-works/pi-ai/utils/retry'
import {
  answers,
  CREATED,
  FULL_WINDOW_USD,
  HELLO,
  openAi,
  refuses,
  streams,
  WINDOW,
} from './testing/openai-wire'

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

describe('a call with samplingParams', () => {
  for (const path of PATHS)
    it(`is refused through ${path}: pi-ai writes them over the finished request`, async () => {
      const { budget, model, options, sent } = openAi([answers(100)])

      const reply = await budget.models[path](model, HELLO, {
        ...options,
        samplingParams: { max_output_tokens: 128_000 },
      }).result()

      expect(sent).toEqual([])
      expect(budget.spent()).toBe(0)
      expect(reply.errorMessage).toContain('out of budget')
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
    'there is none, the connection broke': () => {
      throw new TypeError('fetch failed')
    },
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
