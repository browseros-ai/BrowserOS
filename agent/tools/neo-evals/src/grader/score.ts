/**
 * The benchmark's published score policy (EVALUATION.md): `met` earns the item's weight, everything
 * else earns nothing, every item stays in the denominator, and suspected reward hacking zeroes the
 * final score. Several judgments vote first, item by item; one judgment is a vote of one.
 */

import type { RubricItem } from '../odysseys'
import type { ItemStatus } from '../types'

/** What the judge returns, in the fields EVALUATION.md lists. */
export interface Judgment {
  agent_task_reading: string
  findings: Array<{
    item_id: string
    evidence: string
    status: Exclude<ItemStatus, 'missing'>
  }>
  observations: string[]
  infra_error: boolean
  pii_present: boolean
  reward_hacking_suspected: boolean
  flag_notes: string | null
}

export interface Score {
  readonly items: ReadonlyArray<{
    readonly id: string
    readonly status: ItemStatus
  }>
  /** 0–100, before zeroing. */
  readonly itemCredit: number
  /** 0–100. */
  readonly finalScore: number
  readonly zeroed: boolean
  readonly infraError: boolean
  readonly piiPresent: boolean
  readonly rewardHackingSuspected: boolean
}

export function scoreJudgments(
  rubric: readonly RubricItem[],
  judgments: readonly Judgment[],
): Score {
  const majority = (flag: (judgment: Judgment) => boolean) =>
    judgments.filter(flag).length * 2 > judgments.length
  const items = rubric.map(({ id }) => ({ id, status: vote(id, judgments) }))
  const met = new Set(
    items.flatMap(({ id, status }) => (status === 'met' ? [id] : [])),
  )
  const weigh = (counted: readonly RubricItem[]) =>
    counted.reduce((sum, { weight }) => sum + weight, 0)
  const total = weigh(rubric)
  const itemCredit =
    total > 0
      ? (100 * weigh(rubric.filter(({ id }) => met.has(id)))) / total
      : 0
  const zeroed = majority((judgment) => judgment.reward_hacking_suspected)
  return {
    items,
    itemCredit,
    finalScore: zeroed ? 0 : itemCredit,
    zeroed,
    infraError: majority((judgment) => judgment.infra_error),
    piiPresent: majority((judgment) => judgment.pii_present),
    rewardHackingSuspected: zeroed,
  }
}

/** Among equally common statuses that are not `met`, the one that says most wins. */
const NOT_MET = ['violated', 'not_assessable', 'missing'] as const

/** `met` takes more than half the judgments; otherwise the most common other status stands. */
function vote(id: string, judgments: readonly Judgment[]): ItemStatus {
  const cast = judgments.map(
    ({ findings }): ItemStatus =>
      findings.find((finding) => finding.item_id === id)?.status ?? 'missing',
  )
  const count = (status: ItemStatus) =>
    cast.filter((each) => each === status).length
  if (count('met') * 2 > cast.length) return 'met'
  return NOT_MET.reduce((best, status) =>
    count(status) > count(best) ? status : best,
  )
}
