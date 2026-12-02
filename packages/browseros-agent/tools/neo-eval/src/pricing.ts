/**
 * Dollars from a provider's own usage numbers. Prices come from the spec (with the date and page
 * they were read from), never from code, so the report can say exactly which prices it used.
 */

/** Per-million-token prices for one model, as published on the provider's pricing page. */
export interface Price {
  inputPerM: number
  cachedInputPerM: number
  /**
   * Input written to the prompt cache, where the provider bills writes apart (OpenAI's newer models:
   * 1.25x input for 30-minute retention). When usage does not say how many tokens were written,
   * every uncached input token is charged at the higher of this and `inputPerM`, so the ledger errs
   * high.
   */
  cacheWritePerM?: number
  outputPerM: number
  /**
   * Requests whose input exceeds this many tokens are billed at the long-context rates for the whole
   * request (OpenAI: above 272K input tokens, input and cached input x2, output x1.5).
   */
  longContextAbove?: number
  longContextInputFactor?: number
  longContextOutputFactor?: number
  asOf: string
  source: string
}

/** Token counts as the provider reported them for one call. */
export interface TokenUsage {
  /** All input tokens, cached ones included (OpenAI's `input_tokens`). */
  inputTokens: number
  /** The part of `inputTokens` served from the prompt cache. */
  cachedInputTokens: number
  /** The part of `inputTokens` written to the prompt cache, when the provider reports it. */
  cacheWriteTokens?: number
  /** All output tokens, reasoning included (OpenAI's `output_tokens`). */
  outputTokens: number
  /** The part of `outputTokens` spent on reasoning. */
  reasoningTokens: number
}

export function costUsd(price: Price, usage: TokenUsage): number {
  const long =
    price.longContextAbove !== undefined &&
    usage.inputTokens > price.longContextAbove
  const inFactor = long ? (price.longContextInputFactor ?? 1) : 1
  const outFactor = long ? (price.longContextOutputFactor ?? 1) : 1
  const cached = Math.min(usage.cachedInputTokens, usage.inputTokens)
  const uncached = usage.inputTokens - cached
  const writeRate = price.cacheWritePerM ?? price.inputPerM
  let inputUsd: number
  if (usage.cacheWriteTokens === undefined) {
    inputUsd = uncached * Math.max(price.inputPerM, writeRate)
  } else {
    const written = Math.min(usage.cacheWriteTokens, uncached)
    inputUsd = (uncached - written) * price.inputPerM + written * writeRate
  }
  return (
    (inputUsd * inFactor +
      cached * price.cachedInputPerM * inFactor +
      usage.outputTokens * price.outputPerM * outFactor) /
    1_000_000
  )
}

/**
 * The most a call can cost before it is made: every input token uncached (at the long-context rate
 * when the estimate crosses its threshold) and the full output allowance spent. The ledger reserves
 * this, so a call that would cross the spend cap is never started.
 */
export function worstCaseUsd(
  price: Price,
  estimatedInputTokens: number,
  maxOutputTokens: number,
): number {
  return costUsd(price, {
    inputTokens: estimatedInputTokens,
    cachedInputTokens: 0,
    outputTokens: maxOutputTokens,
    reasoningTokens: 0,
  })
}
