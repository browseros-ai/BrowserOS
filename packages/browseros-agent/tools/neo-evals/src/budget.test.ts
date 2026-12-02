import { describe, expect, it, spyOn } from 'bun:test'
import type { AssistantMessage, Context } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  fauxAssistantMessage,
  fauxProvider,
} from '@earendil-works/pi-ai/providers/faux'
import { openaiProvider } from '@earendil-works/pi-ai/providers/openai'
import { isContextOverflow } from '@earendil-works/pi-ai/utils/overflow'
import { isRetryableAssistantError } from '@earendil-works/pi-ai/utils/retry'
import { budgetedModels } from './budget'
import { billedFaux } from './testing/billed-faux'
import { DEFAULTS } from './types'

const HELLO: Context = {
  messages: [{ role: 'user', content: 'hello', timestamp: 0 }],
}

/** Worst case of one call: 100k input at $2 (cache write, the dearest input price) + output at $10. */
const PRICED = {
  id: 'priced',
  cost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
  contextWindow: 100_000,
  maxTokens: 50_000,
}
const TEN_K_OUT = { maxTokens: 10_000 } // $0.20 + $0.10 = $0.30

/** A budget over one scripted provider whose every call costs `usdPerCall`. */
function budgetOver(capUsd: number, usdPerCall = 0.05, model = PRICED) {
  const { faux, models } = billedFaux(usdPerCall, { models: [model] })
  faux.setResponses(
    Array.from({ length: 10 }, () => fauxAssistantMessage('ok')),
  )
  return {
    faux,
    model: faux.getModel(),
    budget: budgetedModels(models, capUsd),
  }
}

/** The catalog's own record for `id`, served by a scripted provider: real prices, no network. */
function budgetOverCatalog(id: string, capUsd: number) {
  const record = openaiProvider()
    .getModels()
    .find((model) => model.id === id)
  if (!record) throw new Error(`the pinned catalog no longer lists ${id}`)
  const { cost, contextWindow, maxTokens } = record
  return budgetOver(capUsd, 0, { id, cost, contextWindow, maxTokens })
}

describe('before a call', () => {
  it('refuses a call whose worst case passes the cap, and the provider never sees it', async () => {
    const { faux, model, budget } = budgetOver(0.29)

    const reply = await budget.models.completeSimple(model, HELLO, TEN_K_OUT)

    expect(reply.stopReason).toBe('error')
    expect(reply.errorMessage).toContain('out of budget')
    expect(reply.errorMessage).toContain('$0.30')
    expect(faux.state.callCount).toBe(0)
    expect(budget.refused()).toBe(true)
    expect(budget.spent()).toBe(0)
  })

  it('sends a call whose worst case exactly fits', async () => {
    const { faux, model, budget } = budgetOver(0.3)

    const reply = await budget.models.completeSimple(model, HELLO, TEN_K_OUT)

    expect(reply.stopReason).toBe('stop')
    expect(faux.state.callCount).toBe(1)
    expect(budget.refused()).toBe(false)
  })

  it('reserves the model’s full output when the call sets no cap of its own', async () => {
    const { faux, model, budget } = budgetOver(0.69) // $0.20 + 50k × $10/M = $0.70

    await budget.models.completeSimple(model, HELLO)

    expect(faux.state.callCount).toBe(0)
  })

  it('meters every way to call a model', async () => {
    const { faux, model, budget } = budgetOver(0.29)
    const { models } = budget

    const replies = [
      await models.completeSimple(model, HELLO, TEN_K_OUT), // as pi-durable's compaction calls it
      await models.complete(model, HELLO, TEN_K_OUT),
      await models.streamSimple(model, HELLO, TEN_K_OUT).result(),
      await models.stream(model, HELLO, TEN_K_OUT).result(),
    ]

    expect(replies.map((reply) => reply.stopReason)).toEqual(
      Array(4).fill('error'),
    )
    expect(faux.state.callCount).toBe(0)
  })

  it('offers no member it cannot price', () => {
    const { budget } = budgetOver(1)
    const [provider] = budget.models.getProviders()

    expect(provider?.fetchDeferred).toBeUndefined()
    expect(provider?.cancelDeferred).toBeUndefined()
    expect(provider?.generateImages).toBeUndefined()
    expect(provider?.classify).toBeUndefined()
  })

  it('lets the provider make one request per call', async () => {
    const { faux, model, budget } = budgetOver(1)
    const seen: Array<number | undefined> = []
    faux.setResponses([
      (_context, options) => {
        seen.push(options?.maxRetries)
        return fauxAssistantMessage('ok')
      },
    ])

    await budget.models.completeSimple(model, HELLO, {
      ...TEN_K_OUT,
      maxRetries: 3,
    })

    expect(seen).toEqual([0])
  })

  it('lets a model think past Bun’s five silent minutes, until the caller’s signal ends it', async () => {
    const { faux, model, budget } = budgetOver(1)
    const { signal } = new AbortController()
    faux.setResponses([
      async (_context, options) => {
        // As a provider's SDK sends its request.
        await options?.fetch?.('https://model.example/', { signal })
        return fauxAssistantMessage('ok')
      },
    ])
    const sent = spyOn(globalThis, 'fetch').mockResolvedValue(new Response())

    try {
      await budget.models.completeSimple(model, HELLO, TEN_K_OUT)

      expect<unknown[]>(sent.mock.calls).toEqual([
        ['https://model.example/', { signal, timeout: 30 * 60_000 }],
      ])
    } finally {
      sent.mockRestore()
    }
  })

  it('keeps the fetch a caller brings', async () => {
    const { faux, model, budget } = budgetOver(1)
    const own = Object.assign(async () => new Response(), {
      preconnect: fetch.preconnect,
    })
    let used: unknown
    faux.setResponses([
      (_context, options) => {
        used = options?.fetch
        return fauxAssistantMessage('ok')
      },
    ])

    await budget.models.completeSimple(model, HELLO, { fetch: own })

    expect(used).toBe(own)
  })

  it('refuses everything when the cap is not a number', async () => {
    const { faux, model, budget } = budgetOver(Number.NaN)

    await budget.models.completeSimple(model, HELLO, TEN_K_OUT)

    expect(faux.state.callCount).toBe(0)
  })
})

describe('worst case at pi-ai’s catalog prices', () => {
  const { agent, judge } = DEFAULTS
  const calls = [
    { who: 'an agent call', choice: agent, usd: 0.84 },
    { who: 'a judge call', choice: judge.model, usd: 1.32 },
  ]
  for (const { who, choice, usd } of calls) {
    it(`is $${usd} for ${who} (${choice.modelId})`, async () => {
      const options = { maxTokens: choice.maxOutputTokens }
      const enough = budgetOverCatalog(choice.modelId, usd)
      const short = budgetOverCatalog(choice.modelId, usd - 0.0001)

      await enough.budget.models.completeSimple(enough.model, HELLO, options)
      await short.budget.models.completeSimple(short.model, HELLO, options)

      expect(enough.faux.state.callCount).toBe(1)
      expect(short.faux.state.callCount).toBe(0)
    })
  }

  it('counts a price tier that starts inside the window', async () => {
    // gpt-5.4-pro: a 1,050,000-token window, twice the input price above 272,000.
    const usd = (1_050_000 * 60 + 16_000 * 270) / 1_000_000
    const enough = budgetOverCatalog('gpt-5.4-pro', usd)
    const short = budgetOverCatalog('gpt-5.4-pro', usd - 0.0001)

    for (const { budget, model } of [enough, short])
      await budget.models.completeSimple(model, HELLO, { maxTokens: 16_000 })

    expect(enough.faux.state.callCount).toBe(1)
    expect(short.faux.state.callCount).toBe(0)
  })

  it('refuses a model the catalog does not list, whatever price the caller claims', async () => {
    const { faux, model, budget } = budgetOver(50)
    const free = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }

    const reply = await budget.models.completeSimple(
      { ...model, id: 'gpt-99-made-up', cost: free },
      HELLO,
    )

    expect(reply.errorMessage).toContain('gpt-99-made-up')
    expect(reply.errorMessage).toContain('catalog')
    expect(faux.state.callCount).toBe(0)
    expect(budget.refused()).toBe(true)
  })

  it('runs a model priced at 0, as the $0 rehearsal does', async () => {
    const faux = fauxProvider()
    faux.setResponses([fauxAssistantMessage('ok')])
    const models = createModels()
    models.setProvider(faux.provider)
    const budget = budgetedModels(models, 0)

    const reply = await budget.models.completeSimple(faux.getModel(), HELLO)

    expect(reply.stopReason).toBe('stop')
    expect(budget.spent()).toBe(0)
  })
})

describe('after a call', () => {
  it('settles to the final message’s usage.cost.total and frees the rest', async () => {
    const { faux, model, budget } = budgetOver(0.4, 0.05)

    await budget.models.completeSimple(model, HELLO, TEN_K_OUT)
    expect(budget.spent()).toBe(0.05)
    await budget.models.completeSimple(model, HELLO, TEN_K_OUT)
    await budget.models.completeSimple(model, HELLO, TEN_K_OUT) // 0.10 + 0.30 = the cap
    await budget.models.completeSimple(model, HELLO, TEN_K_OUT) // 0.15 + 0.30 passes it

    expect(faux.state.callCount).toBe(3)
    expect(budget.spent()).toBeCloseTo(0.15, 10)
  })

  it('charges the whole reserve when no usage comes back', async () => {
    const { faux, model, budget } = budgetOver(1)
    faux.setResponses([
      () => {
        throw new Error('connection lost')
      },
    ])

    const reply = await budget.models.completeSimple(model, HELLO, TEN_K_OUT)

    expect(reply.errorMessage).toBe('connection lost')
    expect(budget.spent()).toBeCloseTo(0.3, 10)
  })

  it('charges the whole reserve when the reply was cut off part-way', async () => {
    const { faux, models } = billedFaux(0.05, {
      models: [PRICED],
      tokensPerSecond: 20,
    })
    faux.setResponses([fauxAssistantMessage('a long reply '.repeat(50))])
    const budget = budgetedModels(models, 1)
    const stop = new AbortController()

    const stream = budget.models.streamSimple(faux.getModel(), HELLO, {
      ...TEN_K_OUT,
      signal: stop.signal,
    })
    for await (const event of stream)
      if (event.type === 'text_delta') stop.abort()

    expect((await stream.result()).stopReason).toBe('aborted')
    expect(budget.spent()).toBeCloseTo(0.3, 10)
  })

  it('holds the worst case of a call in flight against the next one', async () => {
    const { faux, model, budget } = budgetOver(0.5, 0.05)
    const first = Promise.withResolvers<AssistantMessage>()
    faux.setResponses([() => first.promise, fauxAssistantMessage('second')])
    const call = () => budget.models.completeSimple(model, HELLO, TEN_K_OUT)

    const pending = call()
    const beside = await call() // 0.30 held + 0.30 passes 0.50
    first.resolve(fauxAssistantMessage('first'))
    await pending
    const after = await call() // 0.05 spent + 0.30 fits

    expect(beside.errorMessage).toContain('out of budget')
    expect(after.stopReason).toBe('stop')
    expect(faux.state.callCount).toBe(2)
  })
})

describe('a refusal', () => {
  it('tells each listener before the caller hears of it, until it unsubscribes', async () => {
    const { model, budget } = budgetOver(0)
    const heard: string[] = []
    const stop = budget.onRefuse(() => heard.push('first'))
    budget.onRefuse(() => heard.push('second'))
    const call = () =>
      budget.models.completeSimple(model, HELLO).then(() => heard.push('reply'))

    await call()
    stop()
    await call()

    expect(heard).toEqual(['first', 'second', 'reply', 'second', 'reply'])
  })

  it('is final: pi-ai neither retries it nor takes it for a full context', async () => {
    // Dollar amounts that read as HTTP statuses, the pattern pi-ai's retry classifier looks for.
    const { model, budget } = budgetOver(500, 429)
    await budget.models.completeSimple(model, HELLO)
    const dear = { ...model, id: 'gpt-503' }

    const replies = [
      await budget.models.completeSimple(model, HELLO, { maxTokens: 5e7 }),
      await budget.models.completeSimple(dear, HELLO),
    ]

    for (const reply of replies) {
      expect(reply.errorMessage).toContain('out of budget')
      expect(isRetryableAssistantError(reply)).toBe(false)
      expect(isContextOverflow(reply, model.contextWindow)).toBe(false)
    }
  })
})
