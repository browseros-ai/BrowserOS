/** STUB (phase 0): worker C replaces this file. The signatures are the contract. */

import type { PublicTask, TaskId } from './types'

/** The ten approved Odysseys v2 tasks, in run order. */
export const TEN_TASKS: readonly TaskId[] = [
  'cmub-042',
  'cmub-020',
  'cmub-088',
  'cmub-022',
  'cmub-066',
  'cmub-056',
  'cmub-053',
  'cmub-080',
  'cmub-096',
  'cmub-051',
]

export const BACKUP_TASKS: readonly TaskId[] = [
  'cmub-036',
  'cmub-039',
  'cmub-050',
  'cmub-006',
]

/** Leak rule 1: an address containing one of these reached the answer key (design §4). */
export const ANSWER_KEY_MARKERS: readonly string[] = [
  'odysseysbench',
  'odysseys2-benchmark',
  'odysseys2-tasks.json',
  'odysseys2-rubrics.csv',
]

export interface RubricItem {
  readonly id: string
  readonly name: string
  readonly requirement: string
  readonly weight: number
}

/** The task without its rubric. Fetches and verifies the pinned checkout on first use. */
export async function publicTask(_id: TaskId): Promise<PublicTask> {
  throw new Error('not implemented: publicTask')
}

/** The task's rubric. Only grader/ may call this; a test fails if any other module imports it. */
export async function rubric(_id: TaskId): Promise<readonly RubricItem[]> {
  throw new Error('not implemented: rubric')
}

/** judge-prompt.txt, checked against its published SHA-256. */
export async function judgePrompt(): Promise<{ text: string; sha256: string }> {
  throw new Error('not implemented: judgePrompt')
}
