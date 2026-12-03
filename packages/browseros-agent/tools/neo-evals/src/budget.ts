/**
 * The hard spend cap of one CLI invocation, enforced at the one seam every model call crosses: the
 * pi-ai provider. The agent, the judge and pi-durable's own compaction calls all use `budget.models`.
 *
 *   caller ─▶ metered provider ── hold the worst case ──▶ real provider ──▶ final message
 *                  │ the cap could break                                        │
 *                  └─▶ onRefuse, SpendCapError. Nothing is sent.                └─▶ settle to usage.cost
 *
 * A pi-durable hook cannot do this: a hook that throws is reported and skipped, the call still goes
 * out, and compaction calls run no hooks.
 *
 * Prices are pi-ai's catalog prices; there is no table here. Where a call's bill is not known, the
 * budget assumes the worst: no usage, or a reply cut off part-way, is charged the whole hold, and a
 * model the catalog does not list is never called. A 4xx status counts as free: the provider
 * refused the request instead of running it.
 *
 * The hold assumes the input fits the catalog's context window. OpenAI takes longer inputs for some
 * models, at a dearer tier; pi-durable's compaction and the judge's packet bound keep calls inside.
 */

import type {
  Api,
  AssistantMessage,
  AssistantMessageEventStream,
  Model,
  StreamOptions,
} from '@earendil-works/pi-ai'
import {
  createModels,
  type Models,
  type Provider,
} from '@earendil-works/pi-ai/models'
import { SpendCapError } from './types'

/**
 * One hard spend cap for one CLI invocation, enforced where calls leave: around each provider.
 * Agent, judge and pi-durable's compaction calls all pass through `models`.
 */
export interface Budget {
  /**
   * The same providers, metered. One hold pays for one request, so `maxRetries` is forced to 0: a
   * caller that wants a retry makes another call. A model may think in silence for as long as the
   * caller's `signal` lets it, up to `SILENCE_LIMIT_MS`. Credentials come from the environment; a
   * custom credential store of the wrapped collection is not carried over.
   */
  readonly models: Models
  /**
   * USD settled so far: the real cost of a finished call, the whole hold of one whose bill is not known,
   * nothing for a request the provider refused.
   */
  spent(): number
  /** True once any call was refused. */
  refused(): boolean
  /** Calls `listener` on each refusal, before the refusal is thrown. Returns an unsubscribe function. */
  onRefuse(listener: () => void): () => void
}

export function budgetedModels(models: Models, capUsd: number): Budget {
  const listeners = new Set<() => void>()
  const inFlight = new Set<{ readonly usd: number }>()
  let settled = 0
  let refused = false

  // "out of budget" is load-bearing: pi-ai's retry classifier reads it as final. Without it, an amount
  // such as $500 reads as an HTTP status, and pi-durable would retry the refusal instead of ending.
  function refuse(why: string): never {
    refused = true
    for (const listener of listeners) listener()
    throw new SpendCapError(`out of budget: ${why}`)
  }

  /** Holds the call's worst case or refuses it, sends it, and settles it on its final message. */
  const send: Send = (provider, model, options, call) => {
    const name = `${provider.id}/${model.id}`
    // The catalog's record, not the caller's copy: a copy could carry a smaller window or price.
    const listed = provider.getModels().find(({ id }) => id === model.id)
    if (listed === undefined)
      refuse(`${name} is not in pi-ai's catalog, so no cap can hold its cost`)
    const maxTokens = outputLimit(options?.maxTokens, listed)
    const hold = { usd: worstCaseUsd(listed, maxTokens) }
    const committed = [...inFlight].reduce((sum, { usd }) => sum + usd, settled)
    // `!(… <= cap)`, not `… > cap`: a price or a cap that is not a number must refuse, not pass.
    if (!(committed + hold.usd <= capUsd))
      refuse(
        `a ${name} call could cost ${dollars(hold.usd)}; ${dollars(committed)} of ${dollars(capUsd)} is spent or held`,
      )

    inFlight.add(hold)
    let status = 0
    const settle = (message?: AssistantMessage) => {
      inFlight.delete(hold)
      // Refused, not run: nothing is billed.
      if (status >= 400 && status < 500) return
      settled += billedUsd(message, hold.usd)
    }
    let stream: AssistantMessageEventStream
    try {
      stream = call(
        withinHold(provider, options, maxTokens, (seen) => {
          status = seen
        }),
      )
    } catch (error) {
      settle()
      throw error
    }
    // Subscribed before the caller sees the stream, so the hold is gone before its next call.
    stream.result().then(settle, () => settle())
    return stream
  }

  const budgeted = createModels()
  for (const provider of models.getProviders())
    budgeted.setProvider(metered(provider, send))

  return {
    models: budgeted,
    spent: () => settled,
    refused: () => refused,
    onRefuse(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}

type Send = (
  provider: Provider,
  model: Model<Api>,
  options: StreamOptions | undefined,
  /** Makes the call, with the caller's options as `withinHold` changed them. */
  call: (options: StreamOptions) => AssistantMessageEventStream,
) => AssistantMessageEventStream

/**
 * `inner` with its two chat calls going through `send`. Each member is named: a spread or a Proxy
 * would break the ones that need `this`. What the cap cannot price is left out (deferred results,
 * images, classifiers), and pi-ai then reports it as unsupported.
 */
function metered(inner: Provider, send: Send): Provider {
  return {
    id: inner.id,
    name: inner.name,
    baseUrl: inner.baseUrl,
    headers: inner.headers,
    auth: inner.auth,
    getModels: () => inner.getModels(),
    getAllModels: inner.getAllModels?.bind(inner),
    refreshModels: inner.refreshModels?.bind(inner),
    refreshModelsAuth: inner.refreshModelsAuth,
    filterModels: inner.filterModels?.bind(inner),
    filterAllModels: inner.filterAllModels?.bind(inner),
    stream: (model, context, options) =>
      send(inner, model, options, (changed) =>
        inner.stream(model, context, changed as typeof options),
      ),
    streamSimple: (model, context, options) =>
      send(inner, model, options, (changed) =>
        inner.streamSimple(model, context, changed),
      ),
  }
}

/**
 * The caller's options, changed so that the call can cost no more than its hold: one request, the output
 * limit that was held for, and OpenAI's standard service tier. Without a tier in the request, the OpenAI
 * project's own default applies, and that can be twice the price.
 */
function withinHold(
  provider: Provider,
  options: StreamOptions | undefined,
  maxTokens: number,
  onStatus: (status: number) => void,
): StreamOptions {
  return {
    ...options,
    maxTokens,
    maxRetries: 0,
    fetch: options?.fetch ?? patientFetch,
    // Set in the body, because pi-ai's simple path drops the `serviceTier` option.
    async onPayload(payload, model) {
      const body = (await options?.onPayload?.(payload, model)) ?? payload
      return provider.id === 'openai'
        ? { ...(body as object), service_tier: 'default' }
        : body
    },
    async onResponse(response, model) {
      onStatus(response.status)
      await options?.onResponse?.(response, model)
    },
  }
}

/** A response silent for this long is a dead connection, not a model that thinks. */
const SILENCE_LIMIT_MS = 30 * 60_000

/**
 * Bun's `fetch` ends a response that stays silent for five minutes. A model may think for longer before
 * its first word, and that call would be billed and lost.
 */
const patientFetch: typeof fetch = Object.assign(
  (input: Parameters<typeof fetch>[0], init?: BunFetchRequestInit) =>
    fetch(input, { ...init, timeout: SILENCE_LIMIT_MS }),
  { preconnect: fetch.preconnect },
)

/**
 * The limit to hold for and to send. pi-ai leaves an unusable one out of the request, and the model may then
 * write up to its own maximum.
 */
function outputLimit(asked: number | undefined, model: Model<Api>): number {
  const usable = asked !== undefined && asked > 0 && Number.isFinite(asked)
  return usable ? asked : model.maxTokens
}

/** OpenAI takes no lower limit, so pi-ai raises a lower one to this. */
const MIN_OUTPUT_TOKENS = 16

/**
 * The most one call can cost: a full context window at the dearest input-side price, plus `maxTokens`
 * at the dearest output price. A price tier counts when its threshold lies inside the window.
 */
function worstCaseUsd(model: Model<Api>, maxTokens: number): number {
  const { cost, contextWindow } = model
  const reachable = (cost.tiers ?? []).filter(
    (tier) => tier.inputTokensAbove < contextWindow,
  )
  const rates = [cost, ...reachable]
  const input = Math.max(
    ...rates.flatMap((rate) => [rate.input, rate.cacheWrite, rate.cacheRead]),
  )
  const output = Math.max(...rates.map((rate) => rate.output))
  const outputTokens = Math.max(maxTokens, MIN_OUTPUT_TOKENS)
  // Catalog prices are USD per million tokens.
  return (contextWindow * input + outputTokens * output) / 1_000_000
}

/** What a finished call is charged. Usage seen before an `error` or `aborted` end may be partial. */
function billedUsd(
  message: AssistantMessage | undefined,
  holdUsd: number,
): number {
  if (message === undefined) return holdUsd
  const { usage, stopReason } = message
  const tokens = usage.input + usage.output + usage.cacheRead + usage.cacheWrite
  const complete =
    tokens > 0 && stopReason !== 'error' && stopReason !== 'aborted'
  return complete ? usage.cost.total : Math.max(usage.cost.total, holdUsd)
}

function dollars(amount: number): string {
  return `$${amount.toFixed(2)}`
}
