/**
 * What the budget puts on the wire, and what the answer to it costs.
 */

import { describe, expect, it } from 'bun:test'
import type { AssistantMessageEventStream } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import { groqProvider } from '@earendil-works/pi-ai/providers/groq'
import { isContextOverflow } from '@earendil-works/pi-ai/utils/overflow'
import { isRetryableAssistantError } from '@earendil-works/pi-ai/utils/retry'
import { budgetedModels } from './budget'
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

type Wire = ReturnType<typeof openAi>

/**
 * Makes `call` under a cap with room for exactly one. Expects the budget to stop it before it is sent: at no
 * cost, for good, and with its hold free again. Returns what the caller reads in the reply.
 */
async function stoppedUnsent(
  call: (wire: Wire) => AssistantMessageEventStream,
): Promise<string | undefined> {
  const wire = openAi([answers(100)], FULL_WINDOW_USD)
  const { ask, budget, model, sent } = wire
  let told = 0
  budget.onRefuse(() => told++)

  const reply = await call(wire).result()

  expect(sent).toEqual([])
  expect(budget.spent()).toBe(0)
  expect([budget.refused(), told]).toEqual([true, 1])
  expect(reply.stopReason).toBe('error')
  expect(reply.errorMessage).toContain('out of budget')
  // Either one would make pi-durable try again.
  expect(isRetryableAssistantError(reply)).toBe(false)
  expect(isContextOverflow(reply, model.contextWindow)).toBe(false)
  expect((await ask(HELLO)).stopReason).toBe('stop')
  return reply.errorMessage
}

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

  it('is left as pi-ai built it for another provider, whose fields are not OpenAI’s', async () => {
    const models = createModels()
    models.setProvider(groqProvider())
    const { models: budgeted } = budgetedModels(models, 50)
    const [model] = budgeted.getModels('groq')
    if (!model) throw new Error('the pinned catalog lists no Groq model')
    const { options, sent } = openAi([refuses(500)])

    await budgeted.completeSimple(model, HELLO, options)

    expect(sent).toHaveLength(1)
    expect(sent[0]).not.toHaveProperty('service_tier')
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
        const why = await stoppedUnsent(({ budget, model, options }) =>
          budget.models[path](model, HELLO, {
            ...options,
            onPayload: (body) => edit(body as Body),
          }),
        )

        expect(why).toContain('changed by a hook')
      })
})

describe('a hook that throws', () => {
  for (const path of PATHS)
    it(`costs nothing through ${path}, because nothing went out, and is no refusal`, async () => {
      const { ask, budget, model, options, sent } = openAi(
        [answers(100)],
        FULL_WINDOW_USD,
      )

      const reply = await budget.models[path](model, HELLO, {
        ...options,
        onPayload() {
          throw new Error('a broken observer')
        },
      }).result()

      expect(reply.errorMessage).toContain('a broken observer')
      expect(sent).toEqual([])
      expect(budget.spent()).toBe(0)
      expect(budget.refused()).toBe(false)
      // The cap has room for exactly one call, and it is still there.
      expect((await ask(HELLO)).stopReason).toBe('stop')
    })
})

/** Runs `change` after that many microtasks. */
function afterTicks(ticks: number, change: () => void): void {
  if (ticks === 0) change()
  else queueMicrotask(() => afterTicks(ticks - 1, change))
}

describe('an edit after the check', () => {
  const LATE = 'words added after the check'
  const edits: Record<string, (body: Body, schema: object) => void> = {
    'a hook kept the body': ({ input }) => {
      input.push({ role: 'user', content: LATE })
    },
    'the caller kept the schema of its tool': (_body, schema) => {
      Object.assign(schema, { description: LATE })
    },
  }
  for (const path of PATHS)
    for (const [what, edit] of Object.entries(edits))
      it(`does not reach the wire through ${path}: ${what}`, async () => {
        const { budget, model, options, sent } = openAi([answers(100)])

        // The SDK writes the body out a few microtasks after the check. An edit the check still sees is refused.
        for (let ticks = 1; ticks <= 20; ticks++) {
          const schema = { type: 'object', properties: {} }
          const tool = { name: 'neo_run', description: '', parameters: schema }
          await budget.models[path](
            model,
            { ...HELLO, tools: [tool] },
            {
              ...options,
              onPayload: (body) =>
                afterTicks(ticks, () => edit(body as Body, schema)),
            },
          ).result()
        }

        expect(sent.length).toBeGreaterThan(10)
        expect(JSON.stringify(sent)).not.toContain(LATE)
      })
})

describe('a request without the output limit that was held for', () => {
  const ways: Record<string, { model?: object; options?: object }> = {
    // pi-ai takes it for a ChatGPT sign-in token, and leaves the limit out.
    'the key does not start with sk-': {
      options: { apiKey: 'a-sign-in-token' },
    },
    'the model’s compat drops it': {
      model: { compat: { supportsMaxOutputTokens: false } },
    },
    'the caller’s model record raises it': {
      model: { samplingParams: { max_output_tokens: 128_000 } },
    },
    'the caller’s model record clears it': {
      model: { samplingParams: { max_output_tokens: null } },
    },
  }
  for (const path of PATHS)
    for (const [what, { model, options }] of Object.entries(ways))
      it(`is refused through ${path} before anything is sent, at no cost: ${what}`, async () => {
        const why = await stoppedUnsent((wire) =>
          wire.budget.models[path]({ ...wire.model, ...model }, HELLO, {
            ...wire.options,
            ...options,
          }),
        )

        expect(why).toContain('max_output_tokens')
        expect(why).not.toContain('hook')
      })
})

describe('a call with samplingParams', () => {
  for (const path of PATHS)
    it(`is refused through ${path}: pi-ai writes them over the finished request, even over the model`, async () => {
      const why = await stoppedUnsent(({ budget, model, options }) =>
        budget.models[path](model, HELLO, {
          ...options,
          samplingParams: { model: 'gpt-5.5-pro' },
        }),
      )

      expect(why).toContain('samplingParams')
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
        expect(sent[0]?.max_output_tokens).toBeLessThanOrEqual(held)
        expect(sent[0]?.max_output_tokens).toBeGreaterThan(0)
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
