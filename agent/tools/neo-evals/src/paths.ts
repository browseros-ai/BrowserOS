/**
 * Where the runner keeps everything that must stay out of git: the pinned benchmark checkout and
 * every run's results. One root, `NEO_EVALS_HOME` (default `~/.cache/neo-evals`), outside the repo,
 * so nothing private can be committed and no container ever mounts it.
 */

import { homedir } from 'node:os'
import { join } from 'node:path'

export function evalsHome(): string {
  return process.env.NEO_EVALS_HOME ?? join(homedir(), '.cache', 'neo-evals')
}

/** `runs/<stamp>/`: scores.csv, `.sealed/<task>/` and one folder per task. */
export function runsRoot(): string {
  return join(evalsHome(), 'runs')
}

/** Pinned benchmark checkouts, one folder per commit. */
export function benchmarksRoot(): string {
  return join(evalsHome(), 'benchmarks')
}
