/**
 * Reads what an attempt left in its task folder: our own file formats and nothing else, so grading
 * needs neither Docker nor pi-durable. An evidence file that was never written reads as empty; what
 * that means for the attempt is for `missingRecords` to say.
 *
 * What is read here goes to the judge's provider, so every read is one of `readEvidence`, which takes
 * nothing from outside the folder.
 */

import { lstat, readdir, readFile, realpath } from 'node:fs/promises'
import { resolve, sep } from 'node:path'
import { recordWhole } from '../run-record'
import {
  type AttemptRecord,
  type DownloadedFile,
  type NeoRunLine,
  REPLIES_FILE,
  type ReplyLine,
  type TrajectoryStep,
} from '../types'
import type { ChosenScreenshot, LoadedScreenshot, OutputFile } from './packet'

export interface Attempt {
  readonly record: AttemptRecord
  readonly steps: readonly TrajectoryStep[]
  readonly runs: readonly NeoRunLine[]
  /** For the leak check only. Null in a run saved before they were kept, which is no gap in its records. */
  readonly replies: readonly ReplyLine[] | null
  readonly answer: string | null
  /** Lines of the three logs that hold no whole record, such as `trajectory.jsonl:3`. */
  readonly tornLines: readonly string[]
}

export async function readAttempt(dir: string): Promise<Attempt> {
  const text = await readText(dir, 'attempt.json')
  if (text === null) {
    throw new Error(
      `${dir} has no attempt.json to read: there is nothing to grade`,
    )
  }
  const record = JSON.parse(text) as AttemptRecord
  const steps = await readLog<TrajectoryStep>(dir, 'trajectory.jsonl')
  const runs = await readLog<NeoRunLine>(dir, 'neo-runs.jsonl')
  const replies = await readLog<ReplyLine>(dir, REPLIES_FILE)
  // A record that says its runner kept replies holds, whatever became of the file. An older one does not say,
  // and then the file's name tells: one that is there but empty, or that cannot be read, has lost its lines.
  const keptReplies =
    record.repliesKept || (await readdir(dir)).includes(REPLIES_FILE)
  return {
    record,
    steps: steps.records,
    runs: runs.records.map(upToDate),
    replies: keptReplies ? replies.records : null,
    answer: await readText(dir, 'answer.md'),
    tornLines: [...steps.torn, ...runs.torn, ...replies.torn],
  }
}

/**
 * A run line as today's runner would write it. An older one called a record complete that Neo had not
 * kept whole, and left out the addresses of downloads. Neo's own record, `raw`, still tells both, and
 * without them a re-grade could score an attempt that reached the answer key.
 */
function upToDate(line: NeoRunLine): NeoRunLine {
  if (line.kind !== 'run') return line
  return {
    ...line,
    // Only ever stricter: what the runner itself called partial stays so.
    complete: line.complete && recordWhole(line.raw),
    downloads: withAddresses(line.downloads, recordedDownloads(line.raw)),
  }
}

/**
 * Entries pair up with Neo's by place: the runner writes one for each, in Neo's order, while names repeat.
 * An address that is still in no entry gets one of its own.
 */
function withAddresses(
  downloads: readonly DownloadedFile[],
  recorded: readonly DownloadedFile[],
): DownloadedFile[] {
  const entries = downloads.map((entry, place) => ({
    ...entry,
    url: entry.url ?? recorded[place]?.url ?? null,
  }))
  const listed = new Set(entries.map(({ url }) => url))
  const unlisted = recorded.filter(({ url }) => url && !listed.has(url))
  return [...entries, ...unlisted]
}

/** The downloads in Neo's own record. What is not as Neo writes it reads as absent. */
function recordedDownloads(raw: unknown): DownloadedFile[] {
  const { downloads } = (raw ?? {}) as { downloads?: unknown }
  if (!Array.isArray(downloads)) return []
  return downloads
    .filter((entry) => typeof entry === 'object' && entry !== null)
    .map(({ suggestedFilename, url, size }: Record<string, unknown>) => ({
      name: typeof suggestedFilename === 'string' ? suggestedFilename : '',
      url: typeof url === 'string' ? url : null,
      size: typeof size === 'number' ? size : 0,
      file: null,
    }))
}

async function readText(dir: string, file: string): Promise<string | null> {
  return (await readEvidence(dir, file))?.toString('utf8') ?? null
}

/** A log's records. A line that a killed writer left half done is named, and the others still count. */
async function readLog<T>(
  dir: string,
  file: string,
): Promise<{ records: T[]; torn: string[] }> {
  const records: T[] = []
  const torn: string[] = []
  const lines = ((await readText(dir, file)) ?? '').split('\n')
  for (const [index, line] of lines.entries()) {
    if (line.trim() === '') continue
    try {
      records.push(JSON.parse(line) as T)
    } catch {
      torn.push(`${file}:${index + 1}`)
    }
  }
  return { records, torn }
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
