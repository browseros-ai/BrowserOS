/**
 * Whole-file writes for the files a later step reads back (attempt.json, verdict.json, run.json). A
 * crash or Ctrl-C mid-write must leave the old file or the new one, never a torn one that the next
 * `grade` cannot parse. The text goes to a temp file in the same folder, so on the same filesystem,
 * and then takes the target's name by rename, which POSIX makes atomic.
 */

import { rename, rm, writeFile } from 'node:fs/promises'
import { basename, dirname, join } from 'node:path'

export async function writeFileAtomic(
  path: string,
  text: string,
  options: { readonly mode?: number } = {},
): Promise<void> {
  const temp = join(
    dirname(path),
    `.${basename(path)}.${crypto.randomUUID()}.tmp`,
  )
  try {
    // The temp file is always new, so `mode` holds (less the umask) whatever the target had.
    await writeFile(temp, text, { mode: options.mode ?? 0o666 })
    await rename(temp, path)
  } catch (error) {
    await rm(temp, { force: true })
    throw error
  }
}

export function writeJsonAtomic(path: string, value: unknown): Promise<void> {
  return writeFileAtomic(path, `${JSON.stringify(value, null, 2)}\n`)
}
