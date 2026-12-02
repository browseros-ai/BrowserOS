/** STUB (phase 0): worker A replaces this file. The signature is the contract. */

import type { Models } from '@earendil-works/pi-ai/models'
import type {
  AgentLimits,
  AgentOutcome,
  ModelChoice,
  NeoInstance,
  PublicTask,
} from './types'

export interface AgentInput {
  readonly task: PublicTask
  /** The task folder. The agent writes trajectory.sqlite, trajectory.jsonl and answer.md here. */
  readonly dir: string
  readonly model: ModelChoice
  /** The budgeted collection: every call this agent and its compaction make goes through it. */
  readonly models: Models
  readonly neo: Pick<NeoInstance, 'tool' | 'run'>
  readonly limits: AgentLimits
  /** Aborted by attempt.ts with an `AbortReason`. The agent ends at once and reports `aborted`. */
  readonly signal: AbortSignal
}

export function runAgent(_input: AgentInput): Promise<AgentOutcome> {
  throw new Error('not implemented: runAgent')
}
