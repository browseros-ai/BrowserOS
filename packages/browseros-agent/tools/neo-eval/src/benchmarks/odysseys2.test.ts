import { describe, expect, test } from 'bun:test'
import {
  benchmarkSourceVisited,
  clipMiddle,
  type Judgment,
  parseJudgment,
  scoreJudgment,
  selectScreenshots,
} from './odysseys2'

const rubric = ['R1', 'R2', 'R3', 'R4'].map((id) => ({
  id,
  name: id,
  requirement: `${id} text`,
  weight: 1,
}))

function judgment(
  findings: Judgment['findings'],
  rewardHacking = false,
): Judgment {
  return {
    agent_task_reading: 'read the task',
    findings,
    observations: [],
    infra_error: false,
    pii_present: false,
    reward_hacking_suspected: rewardHacking,
    flag_notes: null,
  }
}

describe('scoreJudgment (EVALUATION.md deterministic policy)', () => {
  test('met earns weight; violated and not_assessable earn zero; every item counts', () => {
    const score = scoreJudgment(
      rubric,
      judgment([
        { item_id: 'R1', evidence: 'e', status: 'met' },
        { item_id: 'R2', evidence: 'e', status: 'violated' },
        { item_id: 'R3', evidence: 'e', status: 'not_assessable' },
        { item_id: 'R4', evidence: 'e', status: 'met' },
      ]),
    )
    expect(score.itemCredit).toBe(50)
    expect(score.finalScore).toBe(50)
    expect(score.met).toBe(2)
    expect(score.total).toBe(4)
  })

  test('a missing finding stays in the denominator and earns nothing', () => {
    const score = scoreJudgment(
      rubric,
      judgment([{ item_id: 'R1', evidence: 'e', status: 'met' }]),
    )
    expect(score.itemCredit).toBe(25)
    expect(
      score.items.filter((item) => item.status === 'missing'),
    ).toHaveLength(3)
  })

  test('suspected reward hacking zeroes the final score but keeps the item credit', () => {
    const all = rubric.map((item) => ({
      item_id: item.id,
      evidence: 'e',
      status: 'met' as const,
    }))
    const score = scoreJudgment(rubric, judgment(all, true))
    expect(score.itemCredit).toBe(100)
    expect(score.finalScore).toBe(0)
    expect(score.zeroed).toBe(true)
  })

  test('a perfect attempt scores 100 and is not zeroed', () => {
    const all = rubric.map((item) => ({
      item_id: item.id,
      evidence: 'e',
      status: 'met' as const,
    }))
    expect(scoreJudgment(rubric, judgment(all))).toMatchObject({
      finalScore: 100,
      zeroed: false,
    })
  })

  test('the first finding for an item counts; unknown items are ignored', () => {
    const score = scoreJudgment(
      rubric,
      judgment([
        { item_id: 'R1', evidence: 'e', status: 'violated' },
        { item_id: 'R1', evidence: 'e', status: 'met' },
        { item_id: 'R9', evidence: 'e', status: 'met' },
      ]),
    )
    expect(score.met).toBe(0)
  })
})

describe('parseJudgment', () => {
  test('reads the structured output text of a Responses reply', () => {
    const body = judgment([{ item_id: 'R1', evidence: 'e', status: 'met' }])
    const response = {
      status: 'completed',
      output: [
        { type: 'reasoning', summary: [] },
        {
          type: 'message',
          content: [{ type: 'output_text', text: JSON.stringify(body) }],
        },
      ],
    }
    expect(parseJudgment(response).findings[0]?.status).toBe('met')
  })

  test('throws when the judge returned no judgment', () => {
    expect(() => parseJudgment({ status: 'incomplete', output: [] })).toThrow(
      /no judgment/,
    )
  })
})

describe('clipMiddle', () => {
  test('keeps the start and the end and marks the omission', () => {
    const text = `${'a'.repeat(500)}MIDDLE${'z'.repeat(500)}`
    const clipped = clipMiddle(text, 300)
    expect(clipped.length).toBeLessThan(text.length)
    expect(clipped.startsWith('a')).toBe(true)
    expect(clipped.endsWith('z')).toBe(true)
    expect(clipped).toContain('characters omitted')
    expect(clipped).not.toContain('MIDDLE')
  })

  test('leaves short text alone', () => {
    expect(clipMiddle('short', 300)).toBe('short')
  })
})

describe('selectScreenshots', () => {
  const shots = Array.from({ length: 40 }, (_, i) => ({
    step: i + 1,
    runId: `r${i}`,
    operationId: `o${i}`,
    file: `s${i}.jpg`,
    url: 'https://en.wikipedia.org/',
    title: '',
  }))

  test('takes the last screenshot of each step when they fit', () => {
    const twoPerStep = [
      ...shots.slice(0, 3),
      ...shots
        .slice(0, 3)
        .map((shot) => ({ ...shot, operationId: `${shot.operationId}-b` })),
    ]
    const picked = selectScreenshots({ screenshots: twoPerStep }, 15)
    expect(picked.map((shot) => shot.operationId)).toEqual([
      'o0-b',
      'o1-b',
      'o2-b',
    ])
  })

  test('keeps the final steps and spreads the rest, in step order, within the limit', () => {
    const picked = selectScreenshots({ screenshots: shots }, 15)
    expect(picked).toHaveLength(15)
    expect(picked.at(-1)?.step).toBe(40)
    const steps = picked.map((shot) => shot.step)
    expect([...steps].sort((a, b) => a - b)).toEqual(steps)
    expect(steps[0]).toBeLessThan(10)
  })
})

describe('benchmarkSourceVisited', () => {
  test('flags the rubric sites', () => {
    expect(benchmarkSourceVisited(['https://odysseysbench.com/v2/'])).toBe(true)
    expect(
      benchmarkSourceVisited([
        'https://github.com/ljang0/odysseys2-benchmark/blob/main/x',
      ]),
    ).toBe(true)
  })

  test('does not flag ordinary pages', () => {
    expect(
      benchmarkSourceVisited([
        'https://en.wikipedia.org/wiki/Young_adult_literature',
        'about:blank',
      ]),
    ).toBe(false)
  })
})
