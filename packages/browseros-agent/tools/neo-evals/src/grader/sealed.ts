/**
 * The sealed folder of one attempt (0700, files 0600): everything that quotes the rubric. Nothing
 * outside `grader/` reads or writes it, and no container mounts it.
 *
 * Every write stays inside the folder the caller hands over, and each file appears whole. A re-grade
 * relies on both: it hands over a staging folder and swaps it in at the end, so one that is
 * interrupted leaves the old score with the old evidence behind it.
 */

import { chmod, lstat, mkdir, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { writeWhole } from '../write-whole'

const FILES = [
  'rubric.json',
  'judge-request.json',
  'judge-verdict.json',
] as const

export type Seal = (
  name: (typeof FILES)[number],
  value: unknown,
) => Promise<void>

/**
 * Creates the folder and returns its only writer. Files of an earlier grading go first, so the
 * folder never mixes two gradings.
 */
export async function openSealedDir(dir: string): Promise<Seal> {
  await mkdir(dir, { recursive: true, mode: 0o700 })
  // `mkdir` accepts a link to a folder, and the rubric would then land wherever the link points.
  if (!(await lstat(dir)).isDirectory()) {
    throw new Error(`${dir} is a link, so nothing is sealed in it`)
  }
  // `mkdir` leaves the mode of a folder that was already there.
  await chmod(dir, 0o700)
  for (const name of FILES) await rm(join(dir, name), { force: true })
  return (name, value) =>
    writeWhole(join(dir, name), `${JSON.stringify(value, null, 2)}\n`, 0o600)
}
