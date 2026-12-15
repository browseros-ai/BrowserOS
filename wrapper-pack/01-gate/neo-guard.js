// neo-guard.js — Issue 2 fix prototype (Agent 07, 2026-12-13)
//
// Sits between the MCP client and the inner BrowserOS neo server and adds:
//
//   1. Typed timeout errors with stage attribution
//      (queue / navigation / settle / read) + `retryable: true` + a
//      per-request id, instead of a bare "504" / "run exceeded Nms".
//   2. A FIFO server-side (wrapper-side) queue with a configurable cap on
//      concurrent "open-class" calls (default 2), so multi-agent
//      Promise.all fan-out queues instead of colliding on one Chromium.
//   3. A configurable run budget. Defaults preserve today's behaviour
//      exactly (60_000 ms default and maximum). Operators may raise the
//      deployment maximum via NEO_RUN_BUDGET_MAX_MS; a caller asking for
//      more than the configured maximum gets a clear typed
//      NEO_BUDGET_CAP_EXCEEDED error instead of a silent clamp or an
//      opaque gateway timeout.
//
// Single-agent behaviour is unchanged: non-gated tools pass straight
// through, and a gated call with a free slot incurs no queue wait and
// returns the inner result object untouched.
//
// Zero dependencies (node: builtins only) so it can be unit-tested with
// `node --test` without installing the MCP SDK.

let requestCounter = 0

export const STAGES = ['queue', 'navigation', 'settle', 'read']

const BACKOFF_BY_STAGE = {
  queue: 250,
  navigation: 1000,
  settle: 1000,
  read: 500,
}

function nextRequestId() {
  requestCounter += 1
  const rand = Math.floor(Math.random() * 0xffffff).toString(16).padStart(6, '0')
  return `neo-${requestCounter}-${rand}`
}

function envInt(name) {
  const raw = process.env[name]
  if (raw === undefined || raw === '') return undefined
  const value = Number(raw)
  return Number.isFinite(value) ? Math.floor(value) : undefined
}

/**
 * Typed timeout. This is what replaces a bare 504 / "run exceeded".
 * `stage` says where the time went; `retryable` + `suggestedBackoffMs`
 * tell orchestrators to back off (and drop concurrency) instead of
 * retry-storming.
 */
export class NeoTimeoutError extends Error {
  constructor({
    stage = 'navigation',
    requestId,
    budgetMs,
    elapsedMs = 0,
    queueWaitMs = 0,
    queueDepth = 0,
    upstreamMessage,
    code = 'NEO_TIMEOUT',
  } = {}) {
    const stageSafe = STAGES.includes(stage) ? stage : 'navigation'
    const backoff = BACKOFF_BY_STAGE[stageSafe] ?? 500
    super(
      `BrowserOS neo timeout after ${Math.round(elapsedMs)}ms in stage '${stageSafe}' ` +
        `(request ${requestId ?? 'unknown'}, budget ${budgetMs ?? '?'}ms). ` +
        `retryable: retry after ~${backoff}ms, preferably with lower concurrency.` +
        (upstreamMessage ? ` Upstream said: ${upstreamMessage}` : ''),
    )
    this.name = 'NeoTimeoutError'
    this.code = code
    this.stage = stageSafe
    this.requestId = requestId ?? nextRequestId()
    this.retryable = true
    this.budgetMs = budgetMs
    this.elapsedMs = Math.round(elapsedMs)
    this.queueWaitMs = Math.round(queueWaitMs)
    this.queueDepth = queueDepth
    this.suggestedBackoffMs = backoff
    this.retryAfterMs = backoff
    if (upstreamMessage !== undefined) this.upstreamMessage = String(upstreamMessage)
  }

  toJSON() {
    return {
      error: this.name,
      code: this.code,
      message: this.message,
      stage: this.stage,
      requestId: this.requestId,
      retryable: this.retryable,
      budgetMs: this.budgetMs,
      elapsedMs: this.elapsedMs,
      queueWaitMs: this.queueWaitMs,
      queueDepth: this.queueDepth,
      suggestedBackoffMs: this.suggestedBackoffMs,
      retryAfterMs: this.retryAfterMs,
      ...(this.upstreamMessage !== undefined
        ? { upstreamMessage: this.upstreamMessage }
        : {}),
    }
  }
}

/**
 * The caller asked for a budget above the configured deployment maximum.
 * Not retryable as-is: retrying with the same budget will fail the same
 * way. Raising the cap is an operator decision (NEO_RUN_BUDGET_MAX_MS),
 * and the inner server may still enforce its own maximum underneath.
 */
export class NeoBudgetCapError extends Error {
  constructor({ requestId, requestedMs, capMs, defaultMs } = {}) {
    super(
      `BrowserOS neo run budget ${requestedMs}ms exceeds the configured maximum ` +
        `of ${capMs}ms (request ${requestId ?? 'unknown'}). Omit the budget to use ` +
        `the default (${defaultMs}ms), request at most ${capMs}ms, or have the ` +
        `operator raise NEO_RUN_BUDGET_MAX_MS.`,
    )
    this.name = 'NeoBudgetCapError'
    this.code = 'NEO_BUDGET_CAP_EXCEEDED'
    this.requestId = requestId ?? nextRequestId()
    this.retryable = false
    this.requestedMs = requestedMs
    this.capMs = capMs
    this.defaultMs = defaultMs
  }

  toJSON() {
    return {
      error: this.name,
      code: this.code,
      message: this.message,
      requestId: this.requestId,
      retryable: this.retryable,
      requestedMs: this.requestedMs,
      capMs: this.capMs,
      defaultMs: this.defaultMs,
    }
  }
}

const TIMEOUT_MESSAGE_PATTERNS = [
  /\b504\b/,
  /gateway time/i,
  /request timeout/i,
  /timed?\s*out/i,
  /timeout after/i,
  /exceeded the .*budget/i,
  /run exceeded/i,
  /goto exceeded/i,
  /cdp call timed out/i,
  // SDK aborts surface as e.g. "MCP error -32001: AbortError: This
  // operation was aborted" — a deadline firing, not a dead connection,
  // so it must not trigger reconnect-and-retry in the wrapper.
  /aborterror|operation was aborted|request aborted/i,
]

export function isTimeoutLikeMessage(message) {
  if (typeof message !== 'string') return false
  return TIMEOUT_MESSAGE_PATTERNS.some((re) => re.test(message))
}

export function isTimeoutLikeError(err) {
  if (!err || typeof err !== 'object') return false
  if (typeof err.code === 'string' && err.code.startsWith('NEO_')) return true
  return isTimeoutLikeMessage(err.message ?? String(err))
}

/**
 * Attribute a stage from an upstream error string. Order matters:
 * settle waits (goto/settle/waitFor*) outrank generic navigation words,
 * because a never-settling SPA is reported as a goto budget breach.
 */
export function inferStage(message, fallback = 'navigation') {
  if (typeof message !== 'string') return fallback
  if (/goto exceeded|never settles|settle|stopped changing/i.test(message)) return 'settle'
  if (/waiting for (selector|text|function)|waitForSelector|waitForText/i.test(message)) return 'settle'
  if (/page\.read|\bread\b.*timed|grep.*timed|timed.*\bread\b/i.test(message)) return 'read'
  if (/browser\.open|page\.goto|navigat/i.test(message)) return 'navigation'
  return fallback
}

export function isPageTargetChanged(message) {
  return typeof message === 'string' && message.includes('page_target_changed')
}

/**
 * Resolve the effective budget for one call.
 * - omitted        -> defaultMs (today: 60_000, unchanged)
 * - requested <= cap -> requested
 * - requested >  cap -> throw NeoBudgetCapError, or clamp if asked to
 */
export function resolveBudget({
  requestedMs,
  defaultMs = 60_000,
  maxMs = 60_000,
  onExceed = 'error',
  requestId,
} = {}) {
  const cap = Math.max(1, Math.floor(maxMs))
  const dflt = Math.min(Math.max(1, Math.floor(defaultMs)), cap)
  if (requestedMs === undefined || requestedMs === null) {
    return { budgetMs: dflt, capped: false, requestedMs: undefined }
  }
  const requested = Number(requestedMs)
  if (!Number.isFinite(requested) || requested <= 0) {
    const err = new NeoBudgetCapError({ requestId, requestedMs, capMs: cap, defaultMs: dflt })
    err.code = 'NEO_INVALID_BUDGET'
    err.message =
      `BrowserOS neo run budget must be a positive finite number of milliseconds ` +
      `(got ${requestedMs}ms, request ${err.requestId}).`
    throw err
  }
  if (requested > cap) {
    if (onExceed === 'clamp') return { budgetMs: cap, capped: true, requestedMs: requested }
    throw new NeoBudgetCapError({ requestId, requestedMs: requested, capMs: cap, defaultMs: dflt })
  }
  return { budgetMs: Math.floor(requested), capped: false, requestedMs: requested }
}

/**
 * FIFO semaphore for concurrent opens. Excess calls wait in order;
 * a waiter that waits past its queue deadline fails with a typed
 * stage='queue' timeout instead of colliding with the browser.
 */
export class OpenGate {
  constructor({ maxConcurrent = 2, now = () => performance.now() } = {}) {
    this.maxConcurrent = Math.max(1, Math.floor(maxConcurrent) || 1)
    this._now = now
    this.active = 0
    this.waiters = []
    this.maxObservedActive = 0
    this.maxObservedQueue = 0
  }

  stats() {
    return {
      active: this.active,
      queued: this.waiters.length,
      maxConcurrent: this.maxConcurrent,
      maxObservedActive: this.maxObservedActive,
      maxObservedQueue: this.maxObservedQueue,
    }
  }

  /**
   * Resolve to { release, waitMs }. `release` is idempotent.
   * Rejects with NeoTimeoutError{stage:'queue'} after queueTimeoutMs,
   * or if `signal` aborts while waiting.
   */
  acquire({ requestId, budgetMs, queueTimeoutMs, signal } = {}) {
    const startedAt = this._now()
    return new Promise((resolve, reject) => {
      let settled = false
      let timer = null

      const cleanup = () => {
        if (timer) clearTimeout(timer)
        if (signal) signal.removeEventListener?.('abort', onAbort)
      }

      const grant = () => {
        if (settled) return
        settled = true
        cleanup()
        this.active += 1
        this.maxObservedActive = Math.max(this.maxObservedActive, this.active)
        let released = false
        resolve({
          waitMs: this._now() - startedAt,
          release: () => {
            if (released) return
            released = true
            this.active -= 1
            this._pump()
          },
        })
      }

      const fail = (err) => {
        if (settled) return
        settled = true
        cleanup()
        const idx = this.waiters.indexOf(entry)
        if (idx >= 0) this.waiters.splice(idx, 1)
        reject(err)
      }

      const onAbort = () => {
        fail(
          new NeoTimeoutError({
            stage: 'queue',
            requestId,
            budgetMs,
            elapsedMs: this._now() - startedAt,
            queueWaitMs: this._now() - startedAt,
            queueDepth: this.waiters.length,
            upstreamMessage: 'caller aborted while queued',
          }),
        )
      }

      const entry = { grant, fail }

      if (signal?.aborted) {
        onAbort()
        return
      }
      if (signal) signal.addEventListener?.('abort', onAbort, { once: true })

      if (queueTimeoutMs !== undefined && queueTimeoutMs !== null) {
        timer = setTimeout(() => {
          fail(
            new NeoTimeoutError({
              stage: 'queue',
              requestId,
              budgetMs,
              elapsedMs: this._now() - startedAt,
              queueWaitMs: this._now() - startedAt,
              queueDepth: this.waiters.length,
              upstreamMessage: `queue wait exceeded ${queueTimeoutMs}ms`,
            }),
          )
        }, Math.max(0, queueTimeoutMs))
        timer.unref?.()
      }

      // Fast path only when nobody is already queued (FIFO fairness).
      if (this.active < this.maxConcurrent && this.waiters.length === 0) {
        grant()
      } else {
        this.waiters.push(entry)
        this.maxObservedQueue = Math.max(this.maxObservedQueue, this.waiters.length)
      }
    })
  }

  _pump() {
    while (this.active < this.maxConcurrent && this.waiters.length > 0) {
      const next = this.waiters.shift()
      next.grant()
    }
  }
}

const DEFAULT_GATED_TOOLS = new Set([
  'run',
  'navigate',
  'tabs',
  'open',
  'browser_open',
])

/**
 * Create a guard. Options (all optional, env-backed defaults):
 *   maxConcurrentOpens  NEO_MAX_CONCURRENT_OPENS   (default 2)
 *   defaultBudgetMs     NEO_RUN_BUDGET_DEFAULT_MS  (default 60_000)
 *   maxBudgetMs         NEO_RUN_BUDGET_MAX_MS      (default 60_000)
 *   queueTimeoutMs      NEO_QUEUE_TIMEOUT_MS       (default: the call budget)
 *   budgetExceedMode    'error' | 'clamp'          (default 'error')
 *   gatedTools          tool names subject to the gate (default above)
 *   isGated(toolName, params) -> boolean override
 */
export function createNeoGuard(options = {}) {
  const maxConcurrentOpens =
    options.maxConcurrentOpens ?? envInt('NEO_MAX_CONCURRENT_OPENS') ?? 2
  const defaultBudgetMs =
    options.defaultBudgetMs ?? envInt('NEO_RUN_BUDGET_DEFAULT_MS') ?? 60_000
  const maxBudgetMs =
    options.maxBudgetMs ?? envInt('NEO_RUN_BUDGET_MAX_MS') ?? 60_000
  const queueTimeoutMs = options.queueTimeoutMs ?? envInt('NEO_QUEUE_TIMEOUT_MS') ?? null
  const budgetExceedMode = options.budgetExceedMode ?? 'error'
  const gatedTools = options.gatedTools ?? DEFAULT_GATED_TOOLS
  const isGated =
    options.isGated ?? ((toolName) => gatedTools.has(String(toolName ?? '')))

  const gate = new OpenGate({ maxConcurrent: maxConcurrentOpens })
  const config = {
    maxConcurrentOpens: gate.maxConcurrent,
    defaultBudgetMs,
    maxBudgetMs,
    queueTimeoutMs,
    budgetExceedMode,
  }

  /**
   * Run one tool call through the guard.
   * executor({ signal, onStage, requestId, budgetMs }) -> Promise<result>
   * Resolves { result, meta } where result is the executor's untouched
   * return value. Rejects with NeoTimeoutError / NeoBudgetCapError for
   * timeout & budget failures; other upstream errors propagate as-is
   * unless recognised as timeout/504/page_target_changed.
   */
  async function execute({ toolName, params = {}, executor, timeoutMs, signal } = {}) {
    if (typeof executor !== 'function') {
      throw new TypeError('neo-guard execute requires an executor function')
    }
    const requestId = params?._requestId ?? params?.requestId ?? nextRequestId()
    const startedAt = performance.now()

    if (!isGated(toolName, params)) {
      // Pass-through: single-agent behaviour for cheap tools is untouched.
      const result = await executor({
        signal,
        onStage: () => {},
        requestId,
        budgetMs: undefined,
      })
      return {
        result,
        meta: {
          requestId,
          gated: false,
          queueWaitMs: 0,
          elapsedMs: performance.now() - startedAt,
        },
      }
    }

    const { budgetMs } = resolveBudget({
      requestedMs: timeoutMs,
      defaultMs: defaultBudgetMs,
      maxMs: maxBudgetMs,
      onExceed: budgetExceedMode,
      requestId,
    })

    const effectiveQueueTimeout = queueTimeoutMs ?? budgetMs
    const lease = await gate.acquire({
      requestId,
      budgetMs,
      queueTimeoutMs: Math.min(effectiveQueueTimeout, budgetMs),
      signal,
    })
    const queueWaitMs = lease.waitMs

    let stage = 'navigation'
    const controller = new AbortController()
    const onCallerAbort = () => controller.abort()
    if (signal) {
      if (signal.aborted) controller.abort()
      else signal.addEventListener?.('abort', onCallerAbort, { once: true })
    }

    let timer = null
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => {
        controller.abort()
        reject(
          new NeoTimeoutError({
            stage,
            requestId,
            budgetMs,
            elapsedMs: performance.now() - startedAt,
            queueWaitMs,
            queueDepth: gate.stats().queued,
          }),
        )
      }, budgetMs)
      timer.unref?.()
    })

    try {
      const result = await Promise.race([
        executor({
          signal: controller.signal,
          onStage: (next) => {
            if (STAGES.includes(next) && next !== 'queue') stage = next
          },
          requestId,
          budgetMs,
        }),
        deadline,
      ])
      return {
        result,
        meta: {
          requestId,
          gated: true,
          stageReached: stage,
          budgetMs,
          queueWaitMs: Math.round(queueWaitMs),
          elapsedMs: performance.now() - startedAt,
        },
      }
    } catch (err) {
      const elapsedMs = performance.now() - startedAt
      if (err instanceof NeoTimeoutError || err instanceof NeoBudgetCapError) throw err
      const message = err?.message ?? String(err)
      if (isPageTargetChanged(message)) {
        throw new NeoTimeoutError({
          stage: 'navigation',
          requestId,
          budgetMs,
          elapsedMs,
          queueWaitMs,
          queueDepth: gate.stats().queued,
          upstreamMessage: message,
          code: 'NEO_PAGE_TARGET_CHANGED',
        })
      }
      if (isTimeoutLikeMessage(message)) {
        // Prefer an explicit stage the executor reported; otherwise
        // attribute from the upstream string (settle vs navigation vs read).
        const attributed =
          stage !== 'navigation' ? stage : inferStage(message, stage)
        throw new NeoTimeoutError({
          stage: attributed,
          requestId,
          budgetMs,
          elapsedMs,
          queueWaitMs,
          queueDepth: gate.stats().queued,
          upstreamMessage: message,
        })
      }
      throw err
    } finally {
      if (timer) clearTimeout(timer)
      if (signal) signal.removeEventListener?.('abort', onCallerAbort)
      // Always release — including on timeout — so one wedged navigation
      // cannot leak a slot and cascade into every later call.
      lease.release()
    }
  }

  return { execute, gate, config, stats: () => gate.stats() }
}

/** Shape a guard error as an MCP tool result (isError + JSON text). */
export function errorToToolResult(err) {
  const payload =
    err && typeof err.toJSON === 'function' ? err.toJSON() : { error: String(err?.message ?? err) }
  return {
    content: [{ type: 'text', text: JSON.stringify(payload) }],
    isError: true,
  }
}
