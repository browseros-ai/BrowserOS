/**
 * pi-ai's faux provider with a bill. On its own it reports a cost of 0 whatever its models' prices
 * are. Here every call that reports usage costs `usdPerCall`, so a test can watch a budget settle.
 */

import type {
  AssistantMessage,
  AssistantMessageEventStream,
} from '@earendil-works/pi-ai'
import { createModels, type Models } from '@earendil-works/pi-ai/models'
import {
  type FauxProviderHandle,
  fauxProvider,
  type RegisterFauxProviderOptions,
} from '@earendil-works/pi-ai/providers/faux'
import { createAssistantMessageEventStream } from '@earendil-works/pi-ai/utils/event-stream'

export interface BilledFaux {
  readonly faux: FauxProviderHandle
  /** The unbudgeted collection holding the one billed provider. */
  readonly models: Models
}

export function billedFaux(
  usdPerCall: number,
  options: RegisterFauxProviderOptions,
): BilledFaux {
  const faux = fauxProvider(options)
  const { provider } = faux
  const models = createModels()
  models.setProvider({
    ...provider,
    stream: (...args) => bill(provider.stream(...args), usdPerCall),
    streamSimple: (...args) => bill(provider.streamSimple(...args), usdPerCall),
  })
  return { faux, models }
}

function bill(
  inner: AssistantMessageEventStream,
  usd: number,
): AssistantMessageEventStream {
  const outer = createAssistantMessageEventStream()
  const billed = (message: AssistantMessage): AssistantMessage =>
    message.usage.totalTokens === 0
      ? message
      : {
          ...message,
          usage: {
            ...message.usage,
            cost: { ...message.usage.cost, total: usd },
          },
        }
  void (async () => {
    for await (const event of inner) {
      if (event.type === 'done')
        outer.push({ ...event, message: billed(event.message) })
      else if (event.type === 'error')
        outer.push({ ...event, error: billed(event.error) })
      else outer.push(event)
    }
  })()
  return outer
}
