import { describe, expect, test } from 'bun:test'
import { costUsd, type Price, worstCaseUsd } from './pricing'

const astra: Price = {
  inputPerM: 8,
  cachedInputPerM: 0.4,
  cacheWritePerM: 10,
  outputPerM: 40,
  longContextAbove: 272_000,
  longContextInputFactor: 2,
  longContextOutputFactor: 1.5,
  asOf: '2026-12-01',
  source: 'test',
}

describe('costUsd', () => {
  test('cached, written and plain input are each billed at their own rate', () => {
    const usd = costUsd(astra, {
      inputTokens: 100_000,
      cachedInputTokens: 80_000,
      cacheWriteTokens: 15_000,
      outputTokens: 2_000,
      reasoningTokens: 1_500,
    })
    // 5k plain at $8, 15k written at $10, 80k cached at $0.40, 2k out at $40 (per million).
    expect(usd).toBeCloseTo(
      (5_000 * 8 + 15_000 * 10 + 80_000 * 0.4 + 2_000 * 40) / 1e6,
      10,
    )
  })

  test('without a reported write count, uncached input is charged at the higher write rate', () => {
    const usd = costUsd(astra, {
      inputTokens: 10_000,
      cachedInputTokens: 0,
      outputTokens: 0,
      reasoningTokens: 0,
    })
    expect(usd).toBeCloseTo((10_000 * 10) / 1e6, 10)
  })

  test('above the long-context threshold the whole request is billed at the long rates', () => {
    const usd = costUsd(astra, {
      inputTokens: 300_000,
      cachedInputTokens: 0,
      cacheWriteTokens: 0,
      outputTokens: 1_000,
      reasoningTokens: 0,
    })
    expect(usd).toBeCloseTo((300_000 * 8 * 2 + 1_000 * 40 * 1.5) / 1e6, 10)
  })

  test('a model without cache-write pricing bills uncached input at the input rate', () => {
    const plain: Price = {
      inputPerM: 0.2,
      cachedInputPerM: 0.02,
      outputPerM: 1.2,
      asOf: 'x',
      source: 'y',
    }
    expect(
      costUsd(plain, {
        inputTokens: 1_000_000,
        cachedInputTokens: 0,
        outputTokens: 0,
        reasoningTokens: 0,
      }),
    ).toBeCloseTo(0.2)
  })
})

describe('worstCaseUsd', () => {
  test('is never below what the call can actually cost', () => {
    const worst = worstCaseUsd(astra, 50_000, 16_000)
    for (const cached of [0, 10_000, 49_000]) {
      for (const written of [0, 1_000, 40_000]) {
        const actual = costUsd(astra, {
          inputTokens: 50_000,
          cachedInputTokens: cached,
          cacheWriteTokens: Math.min(written, 50_000 - cached),
          outputTokens: 16_000,
          reasoningTokens: 0,
        })
        expect(worst).toBeGreaterThanOrEqual(actual)
      }
    }
  })
})
