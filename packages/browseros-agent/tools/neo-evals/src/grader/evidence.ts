/**
 * Reads what an attempt left in its task folder: our own file formats and nothing else, so grading
 * needs neither Docker nor pi-durable. An evidence file that was never written reads as empty; what
 * that means for the attempt is for `decideStatus` to say.
 */

import { readFile } from 'node:fs/promises'
import { join, resolve, sep } from 'node:path'
import type { AttemptRecord, NeoRunLine, TrajectoryStep } from '../types'
import type { ChosenScreenshot, LoadedScreenshot, OutputFile } from './packet'

export interface Attempt {
  readonly record: AttemptRecord
  readonly steps: readonly TrajectoryStep[]
  readonly runs: readonly NeoRunLine[]
  readonly answer: string | null
}

export async function readAttempt(dir: string): Promise<Attempt> {
  const record = await readIfThere(join(dir, 'attempt.json'))
  if (record === null) {
    throw new Error(`${dir} has no attempt.json: there is nothing to grade`)
  }
  return {
    record: JSON.parse(record) as AttemptRecord,
    steps: await readLines<TrajectoryStep>(join(dir, 'trajectory.jsonl')),
    runs: await readLines<NeoRunLine>(join(dir, 'neo-runs.jsonl')),
    answer: await readIfThere(join(dir, 'answer.md')),
  }
}

async function readIfThere(path: string): Promise<string | null> {
  try {
    return await readFile(path, 'utf8')
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null
    throw error
  }
}

async function readLines<T>(path: string): Promise<T[]> {
  const lines = ((await readIfThere(path)) ?? '').split('\n')
  return lines.flatMap((line, index) => {
    if (line.trim() === '') return []
    try {
      return [JSON.parse(line) as T]
    } catch {
      throw new Error(`${path}:${index + 1} is not a line of JSON`)
    }
  })
}

/** Reads the chosen screenshots. One that is gone or is no JPEG is named by step, not sent. */
export async function loadScreenshots(
  dir: string,
  chosen: readonly ChosenScreenshot[],
): Promise<{ screenshots: LoadedScreenshot[]; unreadableSteps: number[] }> {
  const screenshots: LoadedScreenshot[] = []
  const unreadableSteps: number[] = []
  for (const { file, ...shot } of chosen) {
    const jpeg = await readEvidence(dir, file)
    // One image the provider cannot decode would fail the whole judge call.
    if (jpeg?.[0] === 0xff && jpeg[1] === 0xd8) {
      screenshots.push({ ...shot, jpeg })
    } else {
      unreadableSteps.push(shot.step)
    }
  }
  return { screenshots, unreadableSteps }
}

/** Far above any text deliverable; a larger file is a video or an archive. */
const LARGEST_OUTPUT_FILE = 10_000_000

/** The files the browser downloaded, with their text where they are text. */
export async function readOutputFiles(
  dir: string,
  runs: readonly NeoRunLine[],
): Promise<OutputFile[]> {
  const downloads = runs.flatMap((run) =>
    run.kind === 'run' ? run.downloads : [],
  )
  return Promise.all(
    downloads.map(async ({ name, size, file }) => {
      const without = (reason: string) => ({ name, size, text: null, reason })
      if (file === null) return without('the browser kept no copy')
      if (size > LARGEST_OUTPUT_FILE) return without('too large to show')
      const bytes = await readEvidence(dir, file)
      if (!bytes) return without('could not be read')
      if (bytes.includes(0)) return without('binary, not extracted')
      return { name, size, text: bytes.toString('utf8'), reason: null }
    }),
  )
}

/**
 * A file the evidence names, or null. Download names come from web pages, and what is read here is
 * sent to the judge's provider, so a name that leads out of the task folder reads as missing.
 */
async function readEvidence(dir: string, file: string): Promise<Buffer | null> {
  const path = resolve(dir, file)
  if (!path.startsWith(resolve(dir) + sep)) return null
  return readFile(path).catch(() => null)
}
