import { describe, expect, test } from 'bun:test'
import type { LeakCheck, StopReason } from '../types'
import { attemptRecord, missingLine, runLine, step } from './fixtures/attempt'
import { decideStatus, type StatusFacts } from './status'

const LEAK: LeakCheck = {
  leaked: true,
  hits: [
    {
      rule: 'answer_key_address',
      step: 1,
      where: 'page',
      itemId: null,
      marker: 'odysseysbench',
    },
  ],
}

function status(reason: StopReason, facts: Partial<StatusFacts> = {}) {
  return decideStatus({
    attempt: attemptRecord({ reason }),
    steps: [step(1)],
    runs: [runLine(0), runLine(1)],
    leak: { leaked: false, hits: [] },
    judge: null,
    ...facts,
  })
}

describe('the status of an attempt', () => {
  test.each([
    ['answered', 'scored'],
    ['turn_limit', 'scored:turn_limit'],
    ['time_limit', 'scored:time_limit'],
  ] as const)('%s waits for the judge, then is %s', (reason, expected) => {
    expect(status(reason)).toBeNull()
    expect(status(reason, { judge: 'judged' })).toBe(expected)
  })

  test.each(['neo_down', 'model_error', 'spend_cap', 'interrupted'] as const)(
    '%s is our failure: incomplete, never judged, leak or not',
    (reason) => {
      expect(status(reason)).toBe(`incomplete:${reason}`)
      expect(status(reason, { leak: LEAK })).toBe(`incomplete:${reason}`)
    },
  )

  test('a run record Neo could not hand over makes it incomplete, leak or not', () => {
    const runs = [runLine(0), missingLine(1)]
    expect(status('answered', { runs })).toBe('incomplete:records_missing')
    expect(status('answered', { runs, leak: LEAK })).toBe(
      'incomplete:records_missing',
    )
  })

  test('a step whose run has no line at all is a missing record too', () => {
    expect(status('answered', { runs: [] })).toBe('incomplete:records_missing')
    expect(status('answered', { runs: [], steps: [] })).toBeNull()
  })

  test('a step Neo never gave a run id has no record to miss', () => {
    const steps = [step(1), step(2, { runId: null, runStatus: 'error' })]
    expect(status('answered', { steps })).toBeNull()
  })

  test('a missing screenshot alone does not stop the judge', () => {
    const runs = [runLine(0), runLine(1, { missingFiles: ['op-1.jpg: gone'] })]
    expect(status('answered', { runs })).toBeNull()
  })

  test('a leak is settled without the judge', () => {
    expect(status('answered', { leak: LEAK })).toBe('invalid_leak')
    expect(status('time_limit', { leak: LEAK })).toBe('invalid_leak')
  })

  test('a judge the budget refused, or that failed, leaves no score', () => {
    expect(status('answered', { judge: 'refused' })).toBe(
      'incomplete:spend_cap',
    )
    expect(status('turn_limit', { judge: 'failed' })).toBe(
      'incomplete:judge_error',
    )
  })
})
