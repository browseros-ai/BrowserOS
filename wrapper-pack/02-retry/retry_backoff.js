// retry_backoff.js — JS mirror of retry_client.py (wrapper-pack 02, NEW in W2-15).
//
// Same ladder as the Python helper (Agent 32 GUIDE §1.2, Agent 30 §3.4):
//   primary fails (retryable) -> sleep 5s, retry same shape once
//                             -> sleep 15s, switch to fallback shape #1
//                             -> sleep 30s, switch to fallback shape #2
//                             -> exhausted: RetryExhaustedError (verbatim log)
//
// Zero dependencies (node builtins only). Semantics match retry_client.py:
// typed `retryable:false` / NEO_BUDGET_CAP_EXCEEDED abort immediately;
// `Unknown page` means dead handle -> switch shape, don't retry same shape.
// Pair with 01-gate/neo-guard.js: guard errors carry code/retryable, and
// this helper consumes exactly those fields via classifyError().

export const RETRYABLE = 'retryable'
export const SWITCH_SHAPE = 'switch_shape'
export const NON_RETRYABLE = 'non_retryable'

export const DEFAULT_POLICY = {
  delaysMs: [5_000, 15_000, 30_000],
  scale: 1,
  maxPrimaryAttempts: 2,
  jitterMs: 0,
}

const RETRYABLE_RE =
  /page_target_changed|\b504\b|gateway time|run exceeded|goto exceeded|timed out|timeout after|queue_timeout|cdp call timed out|operation was aborted|aborterror/i

export function classifyError(err) {
  if (!err || typeof err !== 'object') {
    return RETRYABLE_RE.test(String(err ?? '')) ? RETRYABLE : NON_RETRYABLE
  }
  if (err.retryable === false) return NON_RETRYABLE
  if (err.code === 'NEO_BUDGET_CAP_EXCEEDED' || err.code === 'NEO_INVALID_BUDGET') {
    return NON_RETRYABLE
  }
  const message = String(err.message ?? err)
  if (/unknown page/i.test(message)) return SWITCH_SHAPE
  if (err.retryable === true) return RETRYABLE
  if (err.code === 'NEO_TIMEOUT' || err.code === 'NEO_PAGE_TARGET_CHANGED' || err.code === 'queue_timeout') {
    return RETRYABLE
  }
  return RETRYABLE_RE.test(message) ? RETRYABLE : NON_RETRYABLE
}

export class RetryExhaustedError extends Error {
  constructor(attempts) {
    super(
      `retry ladder exhausted after ${attempts.length} attempt(s): ` +
        attempts
          .map((a) => `shape${a.shapeIndex}#attempt${a.attemptInShape} [${a.classification}]: ${a.error}`)
          .join('; '),
    )
    this.name = 'RetryExhaustedError'
    this.attempts = attempts
  }

  get verbatimErrors() {
    return this.attempts.map((a) => a.error)
  }
}

const defaultSleep = (ms) => new Promise((r) => setTimeout(r, ms))

/**
 * Run shapes[0] (primary), then shapes[1..] fallbacks in order.
 * Each shape is `async () => result` (sync returns also work).
 * Options: policy {delaysMs, scale, maxPrimaryAttempts, jitterMs},
 *          sleep (injectable, default setTimeout promise),
 *          jitterFn (injectable, default Math.random-based uniform).
 */
export async function runWithLadder(shapes, options = {}) {
  if (!Array.isArray(shapes) || shapes.length === 0) {
    throw new TypeError('runWithLadder requires at least one shape function')
  }
  const policy = { ...DEFAULT_POLICY, ...(options.policy ?? {}) }
  const sleep = options.sleep ?? defaultSleep
  const jitterFn = options.jitterFn ?? ((max) => Math.random() * max)
  const attempts = []
  let retryIndex = 0
  let sleptBeforeMs = 0

  const delayFor = (i) => {
    const base = policy.delaysMs[Math.min(i, policy.delaysMs.length - 1)] ?? 0
    let wait = base * (policy.scale ?? 1)
    if (policy.jitterMs > 0) wait += jitterFn(policy.jitterMs * (policy.scale ?? 1))
    return wait
  }

  for (let shapeIndex = 0; shapeIndex < shapes.length; shapeIndex += 1) {
    const shape = shapes[shapeIndex]
    const maxAttempts = shapeIndex === 0 ? policy.maxPrimaryAttempts : 1
    for (let attemptInShape = 1; attemptInShape <= maxAttempts; attemptInShape += 1) {
      try {
        return await shape()
      } catch (err) {
        const classification = classifyError(err)
        attempts.push({
          shapeIndex,
          attemptInShape,
          error: String(err?.message ?? err),
          classification,
          sleptBeforeMs,
        })
        if (classification === NON_RETRYABLE) throw err
        const isLastOverall =
          shapeIndex === shapes.length - 1 && attemptInShape === maxAttempts
        if (isLastOverall) throw new RetryExhaustedError(attempts)
        sleptBeforeMs = delayFor(retryIndex)
        retryIndex += 1
        await sleep(sleptBeforeMs)
        if (classification === SWITCH_SHAPE) break
      }
    }
  }
  // Unreachable: last shape either returns, rethrows, or exhausts.
  throw new RetryExhaustedError(attempts)
}
