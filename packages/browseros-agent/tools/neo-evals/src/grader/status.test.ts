import { describe, expect, test } from 'bun:test'
import type { StopReason } from '../types'
import { decideStatus, type StatusFacts } from './status'

function status(reason: StopReason, facts: Partial<StatusFacts> = {}) {
  return decideStatus({
    reason,
    leaked: false,
    recordsWhole: true,
    judge: null,
    ...facts,
  })
}

const THE_AGENTS_END = ['answered', 'turn_limit', 'time_limit'] as const
const OUR_FAILURE = [
  'neo_down',
  'model_error',
  'spend_cap',
  'interrupted',
] as const

describe('the status of an attempt', () => {
  test.each([
    ['answered', 'scored'],
    ['turn_limit', 'scored:turn_limit'],
    ['time_limit', 'scored:time_limit'],
  ] as const)('%s waits for the judge, then is %s', (reason, expected) => {
    expect(status(reason)).toBeNull()
    expect(status(reason, { judge: 'judged' })).toBe(expected)
  })

  test('a failure of ours is incomplete and never judged, whatever it left of the records', () => {
    for (const reason of OUR_FAILURE) {
      const expected = `incomplete:${reason}` as const
      expect(status(reason)).toBe(expected)
      expect(status(reason, { recordsWhole: false })).toBe(expected)
    }
  })

  test('a gap in the records is our failure too, and never judged', () => {
    for (const reason of THE_AGENTS_END) {
      expect(status(reason, { recordsWhole: false })).toBe(
        'incomplete:records_missing',
      )
    }
  })

  test('a leak outranks every end and every gap, and is never judged', () => {
    for (const reason of [...THE_AGENTS_END, ...OUR_FAILURE]) {
      for (const recordsWhole of [true, false]) {
        expect(status(reason, { leaked: true, recordsWhole })).toBe(
          'invalid_leak',
        )
      }
    }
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
