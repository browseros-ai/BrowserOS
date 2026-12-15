/**
 * Whole-file writes for every file a later step reads back: attempt.json, run.json, verdict.json,
 * scores.csv and the sealed files. A run or grading killed mid-write must leave the file as it was
 * before, never half of a new one that the next `grade` cannot parse. The text goes to a temporary
 * file beside the target, so on the same filesystem, and then takes the target's name by rename,
 * which POSIX makes atomic.
 */

import { randomUUID } from 'node:crypto'
import { rename, rm, writeFile } from 'node:fs/promises'
import { basename, dirname, join } from 'node:path'

export async function writeWhole(
  path: string,
  text: string,
  mode = 0o666,
): Promise<void> {
  const temporary = join(dirname(path), `.${basename(path)}.${randomUUID()}`)
  try {
    // `wx` makes a new file, so `mode` applies from its first byte and no link is followed.
    await writeFile(temporary, text, { mode, flag: 'wx' })
    await rename(temporary, path)
  } catch (error) {
    await rm(temporary, { force: true })
    throw error
  }
}

/** `value` as indented JSON with a closing newline, written whole. */
export function writeJsonWhole(path: string, value: unknown): Promise<void> {
  return writeWhole(path, `${JSON.stringify(value, null, 2)}\n`)
}
