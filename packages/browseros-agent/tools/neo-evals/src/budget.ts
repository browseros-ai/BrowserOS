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
 * A hold is the most the provider can bill for the request as it goes out:
 *
 *   input    a full context window, or what the request itself can come to when that is more. The
 *            catalog's window is no limit: OpenAI takes longer inputs for some models, at a dearer tier
 *   output   the limit that goes out with the request, which `withinHold` sets and then checks in OpenAI's
 *            finished body
 *   prices   the dearest ones of every tier such an input can reach, at OpenAI's standard service tier,
 *            which `withinHold` pins
 *
 * Prices are pi-ai's catalog prices; there is no table here. Where a call's bill is not known, the
 * budget assumes the worst: no usage, or a reply cut off part-way, is charged the whole hold, and a
 * model the catalog does not list is never called. A 4xx status counts as free: the provider
 * refused the request instead of running it.
 */

import type {
  Api,
  AssistantMessage,
  AssistantMessageEventStream,
  Model,
  StreamOptions,
  TranscriptContext,
  Usage,
} from '@earendil-works/pi-ai'
import {
  createModels,
  type Models,
  type Provider,
} from '@earendil-works/pi-ai/models'
import { type MeasuredMessage, measure } from './message-size'
import { SpendCapError } from './types'

/**
 * One hard spend cap for one CLI invocation, enforced where calls leave: around each provider.
 * Agent, judge and pi-durable's compaction calls all pass through `models`.
 */
export interface Budget {
  /**
   * The same providers, metered. One hold pays for one request, so `maxRetries` is forced to 0: a
   * caller that wants a retry makes another call. A call whose `onPayload` hook changes the body is
   * refused; a hook may only look. So is one with `samplingParams`, and an OpenAI one whose body lacks the
   * output limit that was held for, as with any key that does not start with `sk-`. Call it with this
   * collection's own model records. pi-ai takes a reply's price, the URL and more `samplingParams` from the
   * record it is given, and nothing here checks those. A model may think in silence for as long as the
   * caller's `signal` lets it, up to `SILENCE_LIMIT_MS`. Credentials come from the environment; a custom
   * credential store of the wrapped collection is not carried over.
   */
  readonly models: Models
  /**
   * USD settled so far: the real cost of a finished call, the whole hold of one whose bill is not known,
   * nothing for one that a refusal or a throwing hook ended before it was sent, or that the provider refused.
   */
  spent(): number
  /** True once any call was refused. */
  refused(): boolean
  /** Calls `listener` on each refusal, before the refusal is thrown. Returns an unsubscribe function. */
  onRefuse(listener: () => void): () => void
}

/** A request the provider answered, and the input tokens it billed for it. */
interface Answered {
  readonly request: readonly MeasuredMessage[]
  readonly inputTokens: number
}

export function budgetedModels(models: Models, capUsd: number): Budget {
  const listeners = new Set<() => void>()
  const inFlight = new Set<{ readonly usd: number }>()
  /** The last one of each model. */
  const answered = new Map<string, Answered>()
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
  const send: Send = (provider, model, context, options, call) => {
    const name = `${provider.id}/${model.id}`
    // The catalog's record, not the caller's copy: a copy could carry a smaller window or price.
    const listed = provider.getModels().find(({ id }) => id === model.id)
    if (listed === undefined)
      refuse(`${name} is not in pi-ai's catalog, so no cap can hold its cost`)
    // pi-ai writes these over the finished body: the limit, the input, even the model.
    if (options?.samplingParams !== undefined)
      refuse(`a ${name} call sets samplingParams, so no cap can hold its cost`)
    // The whole request: pi-ai has folded the system prompt and the tool list into the first message.
    const request = context.messages.map(measure)
    const inputTokens = maxInputTokens(request, answered.get(name))
    const maxTokens = outputLimit(options?.maxTokens, listed)
    const hold = { usd: worstCaseUsd(listed, inputTokens, maxTokens) }
    const committed = [...inFlight].reduce((sum, { usd }) => sum + usd, settled)
    // `!(… <= cap)`, not `… > cap`: a price or a cap that is not a number must refuse, not pass.
    if (!(committed + hold.usd <= capUsd))
      refuse(
        `a ${name} call could cost ${dollars(hold.usd)}; ${dollars(committed)} of ${dollars(capUsd)} is spent or held`,
      )

    inFlight.add(hold)
    let notSent = false
    let status = 0
    const settle = (message?: AssistantMessage) => {
      inFlight.delete(hold)
      // Ended before it went out, or refused by the provider instead of run: nothing is billed.
      if (notSent || (status >= 400 && status < 500)) return
      const usage = finalUsage(message)
      if (usage === null) {
        settled += Math.max(message?.usage.cost.total ?? 0, hold.usd)
        return
      }
      settled += usage.cost.total
      answered.set(name, {
        request,
        inputTokens: usage.input + usage.cacheRead + usage.cacheWrite,
      })
    }
    let stream: AssistantMessageEventStream
    try {
      stream = call(
        withinHold(provider, options, maxTokens, {
          stop: (problem) => refuse(`the ${name} request ${problem}`),
          onUnsent() {
            notSent = true
          },
          onStatus(seen) {
            status = seen
          },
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
  context: TranscriptContext,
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
      send(inner, model, context, options, (changed) =>
        inner.stream(model, context, changed as typeof options),
      ),
    streamSimple: (model, context, options) =>
      send(inner, model, context, options, (changed) =>
        inner.streamSimple(model, context, changed),
      ),
  }
}

/** What `withinHold` sees of a call on its way out and back. */
interface CallWatch {
  /** The finished body is not what was held for. Throws, so the call ends before it goes out. */
  stop(problem: string): never
  /** The call ended before pi-ai had a body to send, so it costs nothing. */
  onUnsent(): void
  onStatus(status: number): void
}

/**
 * The caller's options, changed so that the call can cost no more than its hold: one request, with the body
 * and the output limit that were held for, at OpenAI's standard service tier. Without a tier in the request,
 * the OpenAI project's own default applies, and that can be twice the price.
 */
function withinHold(
  provider: Provider,
  options: StreamOptions | undefined,
  maxTokens: number,
  { stop, onUnsent, onStatus }: CallWatch,
): StreamOptions {
  const openAi = provider.id === 'openai'
  return {
    ...options,
    maxTokens,
    maxRetries: 0,
    fetch: options?.fetch ?? patientFetch,
    // pi-ai prices a reply by the tier it names, or else by this option, so a caller's own would misprice it.
    ...(openAi ? { serviceTier: 'default' } : {}),
    async onPayload(payload, model) {
      try {
        // The hold is for the messages this body was built from, so a hook may look at it but not change it.
        // The JSON is compared, because a hook can also change the body in place. A changed one is refused, not
        // measured again: the next request counts the part it repeats at the tokens this one is billed, and a
        // hook's additions would be in that bill but not in the messages.
        const held = JSON.stringify(payload)
        const body = (await options?.onPayload?.(payload, model)) ?? payload
        if (JSON.stringify(body) !== held)
          stop('was changed by a hook after its cost was held')
        // Another provider's body can hold bytes or a signal, which a JSON copy would lose.
        if (!openAi) return body
        // What goes out is the checked text, read back. The body shares objects with the hook and with the
        // caller's tools, and the SDK writes it out only some steps after this check: an edit in between would
        // be sent.
        const request: Record<string, unknown> = JSON.parse(held)
        // pi-ai leaves the limit out for a key that does not start with `sk-` (it takes it for a ChatGPT
        // sign-in token) and for a model whose `compat` drops it. The model may then write up to its own
        // maximum.
        const limit = request.max_output_tokens
        const covered = heldOutputTokens(maxTokens)
        if (!(typeof limit === 'number' && limit <= covered))
          stop(
            `would go out with max_output_tokens ${limit}, but its cost was held for ${covered}`,
          )
        // In the body too, because pi-ai's simple path drops the `serviceTier` option.
        return { ...request, service_tier: 'default' }
      } catch (error) {
        // pi-ai sends only what this returns. So a throw, the hook's own or one of `stop`, means nothing went out.
        onUnsent()
        throw error
      }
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
 * OpenAI's own wrapper around a request, and nothing else: the text it puts before the prompt and around the
 * tool list. The prompt and the tools themselves are measured, as part of the first message.
 */
const FRAMING_TOKENS = 2_000

/**
 * The most input tokens `request` can be billed as. An agent's turn repeats the request before it and adds
 * to it. The repeated part comes to what the provider counted last time; only the rest is bounded by its
 * size. By size alone a long conversation would be held at three to four times its tokens, and an aborted
 * call is charged its hold.
 */
function maxInputTokens(
  request: readonly MeasuredMessage[],
  last: Answered = { request: [], inputTokens: 0 },
): number {
  const repeats = last.request.every(
    ({ json }, index) => json === request[index]?.json,
  )
  const added = repeats ? request.slice(last.request.length) : request
  return added.reduce(
    (sum, { maxTokens }) => sum + maxTokens,
    FRAMING_TOKENS + (repeats ? last.inputTokens : 0),
  )
}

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

/** The output a hold pays for: what a request may ask for at most, and what `worstCaseUsd` prices. */
function heldOutputTokens(maxTokens: number): number {
  return Math.max(maxTokens, MIN_OUTPUT_TOKENS)
}

/**
 * The most a call can cost: its input at the dearest input-side price and its output at the dearest output
 * price, over every tier the input can reach. The input is never put below a full window, so nothing
 * depends on how well a short request was measured.
 */
function worstCaseUsd(
  { cost, contextWindow }: Model<Api>,
  requestTokens: number,
  maxTokens: number,
): number {
  const inputTokens = Math.max(contextWindow, requestTokens)
  const reachable = (cost.tiers ?? []).filter(
    (tier) => tier.inputTokensAbove < inputTokens,
  )
  const rates = [cost, ...reachable]
  const input = Math.max(
    ...rates.flatMap((rate) => [rate.input, rate.cacheWrite, rate.cacheRead]),
  )
  const output = Math.max(...rates.map((rate) => rate.output))
  // Catalog prices are USD per million tokens.
  return (
    (inputTokens * input + heldOutputTokens(maxTokens) * output) / 1_000_000
  )
}

/** The usage of a reply that came to its end, or null. Before an `error` or `aborted` end it may be partial. */
function finalUsage(message: AssistantMessage | undefined): Usage | null {
  if (message === undefined) return null
  const { usage, stopReason } = message
  const tokens = usage.input + usage.output + usage.cacheRead + usage.cacheWrite
  const ended = stopReason !== 'error' && stopReason !== 'aborted'
  return ended && tokens > 0 ? usage : null
}

function dollars(amount: number): string {
  return `$${amount.toFixed(2)}`
}
