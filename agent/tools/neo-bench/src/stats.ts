/** Quantile summaries for latency samples. All values are milliseconds. */

export interface Summary {
  n: number
  min: number
  p50: number
  p90: number
  p95: number
  p99: number
  max: number
  mean: number
  stdev: number
}

/** Linear-interpolation quantile (R's type 7 / NumPy's default) over ascending-sorted values. */
export function quantile(sorted: readonly number[], p: number): number {
  if (sorted.length === 0) return Number.NaN
  if (sorted.length === 1) return sorted[0] as number
  const position = (sorted.length - 1) * p
  const lower = Math.floor(position)
  const upper = Math.ceil(position)
  const lo = sorted[lower] as number
  const hi = sorted[upper] as number
  return lo + (hi - lo) * (position - lower)
}

export function summarize(samples: readonly number[]): Summary {
  if (samples.length === 0) {
    return { n: 0, min: NaN, p50: NaN, p90: NaN, p95: NaN, p99: NaN, max: NaN, mean: NaN, stdev: NaN }
  }
  const sorted = [...samples].sort((a, b) => a - b)
  const n = sorted.length
  const sum = sorted.reduce((acc, value) => acc + value, 0)
  const mean = sum / n
  // Sample standard deviation (n - 1), 0 for a single sample.
  const variance =
    n > 1 ? sorted.reduce((acc, value) => acc + (value - mean) ** 2, 0) / (n - 1) : 0
  return {
    n,
    min: sorted[0] as number,
    p50: quantile(sorted, 0.5),
    p90: quantile(sorted, 0.9),
    p95: quantile(sorted, 0.95),
    p99: quantile(sorted, 0.99),
    max: sorted[n - 1] as number,
    mean,
    stdev: Math.sqrt(variance),
  }
}

/** Rounds every numeric field of a summary to `digits` decimals for stable report text. */
export function roundSummary(summary: Summary, digits = 3): Summary {
  const result = { ...summary }
  for (const key of Object.keys(result) as (keyof Summary)[]) {
    const value = result[key]
    if (typeof value === 'number' && Number.isFinite(value)) {
      const factor = 10 ** digits
      result[key] = Math.round(value * factor) / factor
    }
  }
  return result
}

export function round(value: number, digits = 3): number {
  if (!Number.isFinite(value)) return value
  const factor = 10 ** digits
  return Math.round(value * factor) / factor
}
