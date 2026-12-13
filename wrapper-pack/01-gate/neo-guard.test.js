// neo-guard.test.js — Agent 07 Issue 2 fix tests (zero dependencies).
//
// Covers: typed stage timeouts, queue drain after a timeout, the
// concurrency cap, queue-stage timeouts, budget resolution/cap errors,
// wrapping of bare upstream 504 / "run exceeded" / page_target_changed
// strings, gate release on error, and unchanged pass-through for
// non-gated tools. Budgets are scaled-down stand-ins for the real
// 60s values; the logic under test is duration-agnostic.

import { test } from 'node:test'
import assert from 'node:assert/strict'

import {
  createNeoGuard,
  resolveBudget,
  inferStage,
  NeoTimeoutError,
  NeoBudgetCapError,
} from './neo-guard.js' // wrapper-pack: was '../server/neo-guard.js' in agent07 clone (file now sits beside the module)

const sleep = (ms, signal) =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(resolve, ms)
    signal?.addEventListener?.(
      'abort',
      () => {
        clearTimeout(timer)
        const err = new Error('aborted')
        err.name = 'AbortError'
        reject(err)
      },
      { once: true },
    )
  })

test('fast single call passes through unchanged (no queue wait)', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 2 })
  const payload = { content: [{ type: 'text', text: 'ok' }] }
  const { result, meta } = await guard.execute({
    toolName: 'run',
    executor: async () => payload,
  })
  assert.equal(result, payload) // same object, untouched
  assert.ok(meta.queueWaitMs <= 5, `expected ~no queue wait, got ${meta.queueWaitMs}ms`)
  assert.match(meta.requestId, /^neo-/)
  assert.deepEqual(guard.stats(), {
    active: 0,
    queued: 0,
    maxConcurrent: 2,
    maxObservedActive: 1,
    maxObservedQueue: 0,
  })
})

test('slow navigation exceeding budget -> typed navigation timeout', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 2 })
  await assert.rejects(
    guard.execute({
      toolName: 'run',
      timeoutMs: 120,
      executor: async ({ signal, onStage }) => {
        onStage('navigation')
        await sleep(5_000, signal) // would blow the old 60s budget at real scale
        return 'never'
      },
    }),
    (err) => {
      assert.ok(err instanceof NeoTimeoutError)
      assert.equal(err.code, 'NEO_TIMEOUT')
      assert.equal(err.stage, 'navigation')
      assert.equal(err.retryable, true)
      assert.equal(err.budgetMs, 120)
      assert.match(err.requestId, /^neo-/)
      assert.ok(err.elapsedMs >= 100 && err.elapsedMs < 1_000)
      assert.ok(err.suggestedBackoffMs > 0)
      const json = err.toJSON()
      assert.equal(json.stage, 'navigation')
      assert.equal(json.retryable, true)
      assert.ok(json.requestId)
      return true
    },
  )
  assert.equal(guard.stats().active, 0) // slot released on timeout
})

test('never-settling page -> typed settle timeout', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  await assert.rejects(
    guard.execute({
      toolName: 'run',
      timeoutMs: 120,
      executor: async ({ signal, onStage }) => {
        onStage('navigation')
        onStage('settle')
        await sleep(5_000, signal)
      },
    }),
    (err) => {
      assert.ok(err instanceof NeoTimeoutError)
      assert.equal(err.stage, 'settle')
      assert.equal(err.retryable, true)
      return true
    },
  )
})

test('queued second request succeeds after first times out', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  const first = guard.execute({
    toolName: 'run',
    timeoutMs: 150,
    executor: async ({ signal, onStage }) => {
      onStage('navigation')
      await sleep(5_000, signal)
      return 'first'
    },
  })
  const second = guard.execute({
    toolName: 'run',
    timeoutMs: 2_000,
    executor: async () => {
      await sleep(30)
      return 'second-ok'
    },
  })
  await assert.rejects(first, (err) => {
    assert.ok(err instanceof NeoTimeoutError)
    assert.equal(err.stage, 'navigation')
    return true
  })
  const { result, meta } = await second
  assert.equal(result, 'second-ok')
  assert.ok(meta.queueWaitMs > 0, `expected queue wait, got ${meta.queueWaitMs}`)
  assert.equal(guard.stats().active, 0)
})

test('concurrency cap honored: max simultaneous opens <= cap, FIFO starts', async () => {
  const CAP = 2
  const guard = createNeoGuard({ maxConcurrentOpens: CAP })
  let inFlight = 0
  let maxSeen = 0
  const startOrder = []
  const tasks = Array.from({ length: 6 }, (_, i) =>
    guard.execute({
      toolName: 'run',
      timeoutMs: 5_000,
      executor: async () => {
        startOrder.push(i)
        inFlight += 1
        maxSeen = Math.max(maxSeen, inFlight)
        await sleep(60)
        inFlight -= 1
        return i
      },
    }),
  )
  const results = await Promise.all(tasks)
  assert.deepEqual(results.map((r) => r.result), [0, 1, 2, 3, 4, 5])
  assert.ok(maxSeen <= CAP, `max simultaneous opens ${maxSeen} exceeded cap ${CAP}`)
  assert.equal(guard.stats().maxObservedActive, CAP)
  assert.deepEqual(startOrder, [0, 1, 2, 3, 4, 5]) // FIFO
})

test('queue wait beyond queue timeout -> typed queue-stage timeout', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1, queueTimeoutMs: 100 })
  const blocker = guard.execute({
    toolName: 'run',
    timeoutMs: 2_000,
    executor: async () => {
      await sleep(400)
      return 'blocker'
    },
  })
  const waiter = guard.execute({
    toolName: 'run',
    timeoutMs: 2_000,
    executor: async () => 'should-not-run',
  })
  await assert.rejects(waiter, (err) => {
    assert.ok(err instanceof NeoTimeoutError)
    assert.equal(err.stage, 'queue')
    assert.equal(err.retryable, true)
    assert.ok(err.queueWaitMs >= 90)
    return true
  })
  const { result } = await blocker
  assert.equal(result, 'blocker')
})

test('budget: defaults unchanged, over-cap is a clear typed error, raised cap allows >60s', () => {
  assert.deepEqual(resolveBudget({}), {
    budgetMs: 60_000,
    capped: false,
    requestedMs: undefined,
  })
  assert.throws(
    () => resolveBudget({ requestedMs: 120_000 }),
    (err) => {
      assert.ok(err instanceof NeoBudgetCapError)
      assert.equal(err.code, 'NEO_BUDGET_CAP_EXCEEDED')
      assert.equal(err.retryable, false)
      assert.equal(err.capMs, 60_000)
      assert.equal(err.requestedMs, 120_000)
      return true
    },
  )
  // Operator raises the deployment maximum -> 120s budget now allowed.
  assert.equal(
    resolveBudget({ requestedMs: 120_000, maxMs: 180_000 }).budgetMs,
    120_000,
  )
  // Clamp mode (opt-in) instead of erroring.
  assert.deepEqual(resolveBudget({ requestedMs: 120_000, onExceed: 'clamp' }), {
    budgetMs: 60_000,
    capped: true,
    requestedMs: 120_000,
  })
  // Invalid budgets are typed too.
  assert.throws(() => resolveBudget({ requestedMs: -5 }), /positive finite/)
})

test('budget cap error surfaces through execute before queueing', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  let ran = false
  await assert.rejects(
    guard.execute({
      toolName: 'run',
      timeoutMs: 120_000, // > default 60s deployment cap
      executor: async () => {
        ran = true
      },
    }),
    (err) => err instanceof NeoBudgetCapError && err.code === 'NEO_BUDGET_CAP_EXCEEDED',
  )
  assert.equal(ran, false)
  assert.equal(guard.stats().active, 0)
})

test('extended budget runs when the deployment cap is raised', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1, maxBudgetMs: 180_000 })
  const { result, meta } = await guard.execute({
    toolName: 'run',
    timeoutMs: 600, // stand-in for a >60s-at-real-scale budget
    executor: async ({ budgetMs }) => {
      await sleep(200)
      return budgetMs
    },
  })
  assert.equal(result, 600)
  assert.equal(meta.budgetMs, 600)
})

test('bare upstream timeout strings are wrapped with stage + retryable', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  const cases = [
    ['run exceeded 60000ms', 'navigation'],
    ['page.goto exceeded the 55s run budget', 'settle'],
    ['504 Gateway Timeout', 'navigation'],
    ['CDP call timed out after 30000ms', 'navigation'],
    ['MCP error -32001: AbortError: This operation was aborted', 'navigation'],
  ]
  for (const [message, stage] of cases) {
    await assert.rejects(
      guard.execute({
        toolName: 'run',
        executor: async () => {
          throw new Error(message)
        },
      }),
      (err) => {
        assert.ok(err instanceof NeoTimeoutError, message)
        assert.equal(err.stage, stage, message)
        assert.equal(err.retryable, true, message)
        assert.equal(err.upstreamMessage, message)
        return true
      },
    )
    assert.equal(guard.stats().active, 0, `slot leaked after: ${message}`)
  }
})

test('page_target_changed is typed and retryable (Issue 1 overlap)', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  await assert.rejects(
    guard.execute({
      toolName: 'run',
      executor: async () => {
        throw new Error('page_target_changed: tab 12 was replaced; retry the call')
      },
    }),
    (err) => {
      assert.ok(err instanceof NeoTimeoutError)
      assert.equal(err.code, 'NEO_PAGE_TARGET_CHANGED')
      assert.equal(err.stage, 'navigation')
      assert.equal(err.retryable, true)
      return true
    },
  )
})

test('non-timeout upstream errors propagate unchanged', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  const boom = new Error('selector .missing not found')
  await assert.rejects(
    guard.execute({
      toolName: 'run',
      executor: async () => {
        throw boom
      },
    }),
    (err) => err === boom,
  )
  assert.equal(guard.stats().active, 0)
})

test('non-gated tools bypass a full gate (unchanged single-agent behaviour)', async () => {
  const guard = createNeoGuard({ maxConcurrentOpens: 1 })
  const blocker = guard.execute({
    toolName: 'run',
    timeoutMs: 2_000,
    executor: async () => {
      await sleep(300)
      return 'blocker'
    },
  })
  const started = performance.now()
  const { result, meta } = await guard.execute({
    toolName: 'read_output',
    executor: async () => 'cheap-result',
  })
  assert.equal(result, 'cheap-result')
  assert.equal(meta.gated, false)
  assert.ok(performance.now() - started < 300, 'read_output waited behind the gate')
  await blocker
})

test('inferStage attribution table', () => {
  assert.equal(inferStage('page.goto exceeded the 40s run budget'), 'settle')
  assert.equal(inferStage('timed out after 30000ms waiting for selector .x'), 'settle')
  assert.equal(inferStage('run exceeded 60000ms'), 'navigation')
  assert.equal(inferStage('navigation to https://example.com timed out'), 'navigation')
  assert.equal(inferStage('something unrelated'), 'navigation')
  assert.equal(inferStage('something unrelated', 'read'), 'read')
})
