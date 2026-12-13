// Smoke tests for retry_backoff.js (JS mirror). Zero deps, fake sleeper.
//   node --test retry_backoff.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

import {
  classifyError,
  runWithLadder,
  RetryExhaustedError,
  RETRYABLE,
  SWITCH_SHAPE,
  NON_RETRYABLE,
} from './retry_backoff.js'

const fastSleep = () => {
  const calls = []
  return { calls, sleep: async (ms) => { calls.push(ms) } }
}
const FAST = { delaysMs: [5, 15, 30] }

test('primary succeeds first try, no sleep', async () => {
  const { calls, sleep } = fastSleep()
  const out = await runWithLadder([async () => 'ok'], { sleep, policy: FAST })
  assert.equal(out, 'ok')
  assert.deepEqual(calls, [])
})

test('same-shape retry once, then switch shape (never 3rd primary try)', async () => {
  const { calls, sleep } = fastSleep()
  let primaryTries = 0
  const primary = async () => {
    primaryTries += 1
    throw new Error('page_target_changed: t; retry the call')
  }
  const out = await runWithLadder([primary, async () => 'fallback-ok'], { sleep, policy: FAST })
  assert.equal(out, 'fallback-ok')
  assert.equal(primaryTries, 2)
  assert.deepEqual(calls, [5, 15])
})

test('exhaustion carries verbatim log', async () => {
  const { sleep } = fastSleep()
  await assert.rejects(
    runWithLadder(
      [async () => { throw new Error('504 Gateway Timeout') }],
      { sleep, policy: FAST },
    ),
    (err) => {
      assert.ok(err instanceof RetryExhaustedError)
      assert.equal(err.attempts.length, 2)
      assert.deepEqual(err.verbatimErrors, ['504 Gateway Timeout', '504 Gateway Timeout'])
      return true
    },
  )
})

test('Unknown page switches shape immediately', async () => {
  const { calls, sleep } = fastSleep()
  let tries = 0
  const out = await runWithLadder(
    [
      async () => { tries += 1; throw new Error('Unknown page 1375') },
      async () => 'fresh',
    ],
    { sleep, policy: FAST },
  )
  assert.equal(out, 'fresh')
  assert.equal(tries, 1)
  assert.deepEqual(calls, [5])
})

test('typed budget-cap error aborts unwrapped', async () => {
  const { calls, sleep } = fastSleep()
  const boom = new Error('over cap')
  boom.code = 'NEO_BUDGET_CAP_EXCEEDED'
  boom.retryable = false
  await assert.rejects(
    runWithLadder([async () => { throw boom }], { sleep, policy: FAST }),
    (err) => err === boom,
  )
  assert.deepEqual(calls, [])
})

test('classifyError table', () => {
  assert.equal(classifyError(new Error('504 Gateway Timeout')), RETRYABLE)
  assert.equal(classifyError(new Error('Unknown page 9')), SWITCH_SHAPE)
  assert.equal(classifyError(new Error('selector missing')), NON_RETRYABLE)
  const typed = new Error('x')
  typed.code = 'NEO_TIMEOUT'
  typed.retryable = true
  assert.equal(classifyError(typed), RETRYABLE)
})
