import { randomUUID } from 'node:crypto'
import { rename, rm, writeFile } from 'node:fs/promises'
import { basename, dirname, join } from 'node:path'

/**
 * Writes a result file whole or not at all: a temporary file beside it, then a rename over its name.
 * A grading killed mid-write leaves the file of the grading before it, never half of a new one.
 */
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
