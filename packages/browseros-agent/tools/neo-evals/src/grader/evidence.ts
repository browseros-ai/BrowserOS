/**
 * Reads what an attempt left in its task folder: our own file formats and nothing else, so grading
 * needs neither Docker nor pi-durable. An evidence file that was never written reads as empty; what
 * that means for the attempt is for `decideStatus` to say.
 *
 * What is read here goes to the judge's provider, so every read is one of `readEvidence`, which takes
 * nothing from outside the folder.
 */

import { lstat, readFile, realpath } from 'node:fs/promises'
import { resolve, sep } from 'node:path'
import type { AttemptRecord, NeoRunLine, TrajectoryStep } from '../types'
import type { ChosenScreenshot, LoadedScreenshot, OutputFile } from './packet'

export interface Attempt {
  readonly record: AttemptRecord
  readonly steps: readonly TrajectoryStep[]
  readonly runs: readonly NeoRunLine[]
  readonly answer: string | null
}

export async function readAttempt(dir: string): Promise<Attempt> {
  const record = await readText(dir, 'attempt.json')
  if (record === null) {
    throw new Error(
      `${dir} has no attempt.json to read: there is nothing to grade`,
    )
  }
  return {
    record: JSON.parse(record) as AttemptRecord,
    steps: await readLines<TrajectoryStep>(dir, 'trajectory.jsonl'),
    runs: await readLines<NeoRunLine>(dir, 'neo-runs.jsonl'),
    answer: await readText(dir, 'answer.md'),
  }
}

async function readText(dir: string, file: string): Promise<string | null> {
  return (await readEvidence(dir, file))?.toString('utf8') ?? null
}

async function readLines<T>(dir: string, file: string): Promise<T[]> {
  const lines = ((await readText(dir, file)) ?? '').split('\n')
  return lines.flatMap((line, index) => {
    if (line.trim() === '') return []
    try {
      return [JSON.parse(line) as T]
    } catch {
      throw new Error(`${dir}/${file}:${index + 1} is not a line of JSON`)
    }
  })
}

/** Reads the chosen screenshots. One that is gone or is no whole JPEG is named by step, not sent. */
export async function loadScreenshots(
  dir: string,
  chosen: readonly ChosenScreenshot[],
): Promise<{ screenshots: LoadedScreenshot[]; unreadableSteps: number[] }> {
  const screenshots: LoadedScreenshot[] = []
  const unreadableSteps: number[] = []
  for (const { file, ...shot } of chosen) {
    const jpeg = await readEvidence(dir, file)
    // One image the provider cannot decode would fail the whole judge call.
    if (jpeg && isWholeJpeg(jpeg)) {
      screenshots.push({ ...shot, jpeg })
    } else {
      unreadableSteps.push(shot.step)
    }
  }
  return { screenshots, unreadableSteps }
}

const JPEG_START = Buffer.from([0xff, 0xd8])
const JPEG_END = Buffer.from([0xff, 0xd9])

/** A JPEG ends in a marker of its own, so one that was cut short has lost it. */
function isWholeJpeg(bytes: Buffer): boolean {
  return (
    bytes.subarray(0, 2).equals(JPEG_START) &&
    bytes.subarray(-2).equals(JPEG_END)
  )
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
 * One file of the task folder, or null when there is none to read. A link, or a name that leads out of
 * the folder, reads as missing: download names come from web pages, and a run folder may be somebody
 * else's copy, whose links would pick files of this machine to send.
 */
async function readEvidence(dir: string, file: string): Promise<Buffer | null> {
  try {
    const path = resolve(dir, file)
    if (!(await lstat(path)).isFile()) return null
    // `lstat` looks at the last name only. A folder on the way to it may be a link as well.
    const folder = await realpath(dir)
    if (!(await realpath(path)).startsWith(folder + sep)) return null
    return await readFile(path)
  } catch {
    return null
  }
}
