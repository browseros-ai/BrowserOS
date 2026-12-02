/**
 * Where the harness keeps everything that must stay out of git: the pinned benchmark checkout, the
 * Neo source snapshots and image records, every run's results, and the shared spend ledger. One root
 * (`NEO_EVAL_CACHE`, default `~/.cache/neo-eval`) so a single folder holds all of it and nothing
 * lands in the repository tree.
 */

import { homedir } from 'node:os'
import { join } from 'node:path'

export function cacheRoot(): string {
  return process.env.NEO_EVAL_CACHE ?? join(homedir(), '.cache', 'neo-eval')
}

/** `packages/browseros-agent`, resolved from this file so the CLI works from any working folder. */
export function agentRoot(): string {
  return join(import.meta.dir, '..', '..', '..')
}

/** This package's folder (`tools/neo-eval`): specs and prompts are resolved against it. */
export function packageRoot(): string {
  return join(import.meta.dir, '..')
}
