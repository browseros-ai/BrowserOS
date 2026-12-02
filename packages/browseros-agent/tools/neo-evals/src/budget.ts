/** STUB (phase 0): worker A replaces this file. The signature is the contract. */

import type { Models } from '@earendil-works/pi-ai/models'

/**
 * One hard spend cap for one CLI invocation, enforced where calls leave: around each provider.
 * Agent, judge and pi-durable's compaction calls all pass through `models`.
 */
export interface Budget {
  readonly models: Models
  /** USD settled so far: real cost of finished calls, full reserve for a call that reported no usage. */
  spent(): number
  /** True once any call was refused. */
  refused(): boolean
  /** Calls `listener` on each refusal, before the refusal is thrown. Returns an unsubscribe function. */
  onRefuse(listener: () => void): () => void
}

export function budgetedModels(_models: Models, _capUsd: number): Budget {
  throw new Error('not implemented: budgetedModels')
}
