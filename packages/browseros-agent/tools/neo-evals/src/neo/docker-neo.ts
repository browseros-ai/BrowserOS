/** STUB (phase 0): worker B replaces this file. The signatures are the contract. */

import type { StartNeo } from '../types'

/** Starts one disposable Docker Neo for one task. See `NeoInstance`. */
export const startNeo: StartNeo = async () => {
  throw new Error('not implemented: startNeo')
}

/**
 * Removes Docker objects this tool left behind (a crash, a kill -9), found by this tool's label
 * only. Never touches another tool's containers, such as neo-grpo's or neo-viewer's.
 */
export async function cleanupStale(): Promise<{ removed: string[] }> {
  throw new Error('not implemented: cleanupStale')
}
