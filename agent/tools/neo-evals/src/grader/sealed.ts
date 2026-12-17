/**
 * The sealed folder of one attempt (0700, files 0600): everything that quotes the rubric, and the
 * error of a grading that threw. Nothing outside `grader/` reads or writes it except through this
 * file's writers, and no container mounts it.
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
  await prepare(dir)
  for (const name of FILES) await rm(join(dir, name), { force: true })
  return (name, value) =>
    writeWhole(join(dir, name), `${JSON.stringify(value, null, 2)}\n`, 0o600)
}

/**
 * Seals the whole error of a grading that threw, stack included, as `grade-error.txt`: it may quote
 * the rubric or the judge, so the verdict names only its class. What the grading sealed before it
 * threw stays beside it.
 */
export async function sealGradeError(
  dir: string,
  error: unknown,
): Promise<void> {
  await prepare(dir)
  const text =
    error instanceof Error
      ? (error.stack ?? `${error.name}: ${error.message}`)
      : String(error)
  await writeWhole(join(dir, 'grade-error.txt'), `${text}\n`, 0o600)
}

/** Makes the folder 0700, or takes one that is there, but never a link. */
async function prepare(dir: string): Promise<void> {
  await mkdir(dir, { recursive: true, mode: 0o700 })
  // `mkdir` accepts a link to a folder, and the rubric would then land wherever the link points.
  if (!(await lstat(dir)).isDirectory()) {
    throw new Error(`${dir} is a link, so nothing is sealed in it`)
  }
  // `mkdir` leaves the mode of a folder that was already there.
  await chmod(dir, 0o700)
}
