/**
 * The sealed folder of one attempt (0700, files 0600): everything that quotes the rubric. Nothing
 * outside `grader/` reads or writes it, and no container mounts it.
 */

import { chmod, mkdir, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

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
 * folder never mixes two gradings and each file is created anew with its own mode.
 */
export async function openSealedDir(dir: string): Promise<Seal> {
  await mkdir(dir, { recursive: true, mode: 0o700 })
  // `mkdir` leaves the mode of a folder that was already there.
  await chmod(dir, 0o700)
  for (const name of FILES) await rm(join(dir, name), { force: true })
  return (name, value) =>
    writeFile(join(dir, name), `${JSON.stringify(value, null, 2)}\n`, {
      mode: 0o600,
    })
}
