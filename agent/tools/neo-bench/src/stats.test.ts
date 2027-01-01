import { describe, expect, test } from 'bun:test'

import { quantile, round, roundSummary, summarize } from './stats'

describe('quantile', () => {
  test('interpolates like R type 7', () => {
    const sorted = [1, 2, 3, 4]
    expect(quantile(sorted, 0)).toBe(1)
    expect(quantile(sorted, 0.5)).toBe(2.5)
    expect(quantile(sorted, 0.9)).toBeCloseTo(3.7, 12)
    expect(quantile(sorted, 1)).toBe(4)
  })

  test('handles empty and single samples', () => {
    expect(Number.isNaN(quantile([], 0.5))).toBe(true)
    expect(quantile([7], 0.9)).toBe(7)
  })
})

describe('summarize', () => {
  test('summarizes without mutating input', () => {
    const samples = [30, 10, 20, 40]
    const summary = summarize(samples)
    expect(samples).toEqual([30, 10, 20, 40])
    expect(summary.n).toBe(4)
    expect(summary.min).toBe(10)
    expect(summary.max).toBe(40)
    expect(summary.p50).toBe(25)
    expect(summary.p95).toBeCloseTo(38.5, 12)
    expect(summary.mean).toBe(25)
    expect(summary.stdev).toBeCloseTo(Math.sqrt(500 / 3), 12)
  })

  test('empty samples give n=0 and NaN stats', () => {
    const summary = summarize([])
    expect(summary.n).toBe(0)
    expect(Number.isNaN(summary.p50)).toBe(true)
    expect(Number.isNaN(summary.mean)).toBe(true)
  })

  test('single sample has zero stdev', () => {
    const summary = summarize([4.5])
    expect(summary.p50).toBe(4.5)
    expect(summary.p99).toBe(4.5)
    expect(summary.stdev).toBe(0)
  })
})

describe('rounding', () => {
  test('round keeps NaN and rounds digits', () => {
    expect(Number.isNaN(round(Number.NaN))).toBe(true)
    expect(round(1.23456, 2)).toBe(1.23)
  })

  test('roundSummary rounds finite fields and leaves NaN alone', () => {
    const rounded = roundSummary({
      n: 2,
      min: 1.23456,
      p50: 1.11111,
      p90: 2.22222,
      p95: Number.NaN,
      p99: 3.33333,
      max: 4.44444,
      mean: 5.55555,
      stdev: 6.66666,
    })
    expect(rounded.min).toBe(1.235)
    expect(rounded.p50).toBe(1.111)
    expect(Number.isNaN(rounded.p95)).toBe(true)
    expect(rounded.mean).toBe(5.556)
    expect(rounded.n).toBe(2)
  })
})
