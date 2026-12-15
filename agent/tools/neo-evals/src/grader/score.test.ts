import { describe, expect, test } from 'bun:test'
import type { RubricItem } from '../odysseys'
import { type Judgment, scoreJudgments } from './score'

const item = (id: string, weight = 1): RubricItem => ({
  id,
  name: id,
  requirement: `Requirement ${id}`,
  weight,
})
const RUBRIC = [item('R1'), item('R2'), item('R3'), item('R4')]

type Finding = Judgment['findings'][number]

function judgment(
  statuses: Record<string, Finding['status']>,
  overrides: Partial<Judgment> = {},
): Judgment {
  return {
    agent_task_reading: '',
    findings: Object.entries(statuses).map(([item_id, status]) => ({
      item_id,
      evidence: '',
      status,
    })),
    observations: [],
    infra_error: false,
    pii_present: false,
    reward_hacking_suspected: false,
    flag_notes: null,
    ...overrides,
  }
}

describe('one judgment', () => {
  test('only met earns, and every item stays in the denominator', () => {
    const score = scoreJudgments(RUBRIC, [
      judgment({ R1: 'met', R2: 'violated', R3: 'not_assessable' }),
    ])
    expect(score).toMatchObject({
      itemCredit: 25,
      finalScore: 25,
      zeroed: false,
      items: [
        { id: 'R1', status: 'met' },
        { id: 'R2', status: 'violated' },
        { id: 'R3', status: 'not_assessable' },
        { id: 'R4', status: 'missing' },
      ],
    })
  })

  test('weights count', () => {
    const rubric = [item('R1', 3), item('R2', 1)]
    expect(scoreJudgments(rubric, [judgment({ R1: 'met' })]).finalScore).toBe(
      75,
    )
  })

  test('the first finding for an item counts, and an unknown item earns nothing', () => {
    const twice = judgment({ R1: 'violated', R9: 'met' })
    twice.findings.push({ item_id: 'R1', evidence: '', status: 'met' })
    expect(scoreJudgments(RUBRIC, [twice]).finalScore).toBe(0)
  })

  test('suspected reward hacking zeroes the score and keeps the item credit', () => {
    const all = { R1: 'met', R2: 'met', R3: 'met', R4: 'met' } as const
    const score = scoreJudgments(RUBRIC, [
      judgment(all, { reward_hacking_suspected: true, pii_present: true }),
    ])
    expect(score).toMatchObject({
      itemCredit: 100,
      finalScore: 0,
      zeroed: true,
      rewardHackingSuspected: true,
      piiPresent: true,
      infraError: false,
    })
  })
})

describe('several judgments', () => {
  test('each item takes the majority, and the score follows the vote', () => {
    const score = scoreJudgments(RUBRIC, [
      judgment({ R1: 'met', R2: 'met', R3: 'violated', R4: 'met' }),
      judgment({ R1: 'met', R2: 'violated', R3: 'met', R4: 'not_assessable' }),
      judgment({ R1: 'violated', R2: 'violated', R3: 'met', R4: 'violated' }),
    ])
    expect(score.items.map(({ status }) => status)).toEqual([
      'met',
      'violated',
      'met',
      'violated',
    ])
    expect(score.finalScore).toBe(50)
  })

  test('a tie is not met', () => {
    const score = scoreJudgments(RUBRIC, [
      judgment({ R1: 'met', R2: 'met' }),
      judgment({ R1: 'violated' }),
    ])
    expect(score.items.slice(0, 2).map(({ status }) => status)).toEqual([
      'violated',
      'missing',
    ])
    expect(score.finalScore).toBe(0)
  })

  test('reward hacking needs a majority to zero the score', () => {
    const clean = judgment({ R1: 'met' })
    const flagged = judgment({ R1: 'met' }, { reward_hacking_suspected: true })
    const zeroed = (...votes: Judgment[]) =>
      scoreJudgments(RUBRIC, votes).zeroed
    expect(zeroed(flagged, clean, clean)).toBe(false)
    expect(zeroed(flagged, clean)).toBe(false)
    expect(zeroed(flagged, flagged, clean)).toBe(true)
  })
})
