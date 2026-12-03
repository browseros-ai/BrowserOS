/**
 * The evidence a Docker Neo leaves before teardown, read from its host API into the task folder:
 *
 *   for each logged run, in step order:
 *     GET /v1/runs/{id}?wait=60 (≤3 reads) ─▶ pages, screenshot ops, downloads ─▶ one NeoRunLine
 *     GET /v1/operations/{op}/screenshot      ─▶ screenshots/<step>-<n>-<op>.jpg
 *     GET /v1/runs/{id}/downloads/{index}     ─▶ downloads/<step>-<index>-<name>
 *
 * Lines are appended as each run is read, so a Neo that dies halfway leaves what was read. One
 * record that cannot be read becomes a `missing` line, and one Neo did not keep whole a line with
 * `complete: false` (both the grader's `records_missing`); one file Neo cannot hand over is listed
 * in its line's `missingFiles` (noted, not incomplete). Only a Neo that is unreachable as a whole,
 * which the host API's own settings read confirms, throws.
 */

import { appendFile, mkdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import {
  type DownloadedFile,
  type EvidenceSummary,
  NeoDownError,
  type NeoRunLine,
  type RunSource,
  type Screenshot,
} from '../types'
import { HostUnreachableError, type RawRecord } from './host-api'
import { errorText } from './mcp-client'

/** One run an instance sent, logged before it was sent; `runId` once Neo's reply named it. */
export interface LoggedRun {
  readonly step: number
  readonly by: RunSource
  readonly requestId: string
  runId: string | null
}

/** What evidence collection reads; `HostApi` is the real one. */
export interface EvidenceSource {
  settings(): Promise<unknown>
  runRecord(runId: string): Promise<RawRecord>
  runIdForRequest(requestId: string, taskId: string): Promise<string | null>
  screenshot(operationId: string): Promise<Uint8Array | null>
  download(runId: string, index: number): Promise<Uint8Array | null>
}

export async function collectEvidence(
  source: EvidenceSource,
  log: readonly LoggedRun[],
  dir: string,
  neoTaskId: string,
): Promise<EvidenceSummary> {
  await mkdir(join(dir, 'screenshots'), { recursive: true })
  await mkdir(join(dir, 'downloads'), { recursive: true })
  const file = join(dir, 'neo-runs.jsonl')
  await writeFile(file, '')
  const ordered = [...log].sort((a, b) => a.step - b.step)
  const summary = { runs: 0, missingRecords: 0, missingFiles: 0 }
  for (const entry of ordered) {
    const line = await readRun(source, entry, dir, neoTaskId)
    if (!line) continue
    await appendFile(file, `${JSON.stringify(line)}\n`)
    summary.runs += 1
    if (line.kind === 'missing') summary.missingRecords += 1
    else summary.missingFiles += line.missingFiles.length
  }
  return summary
}

/** One run's line, null when Neo never started the run; throws only when Neo is gone as a whole. */
async function readRun(
  source: EvidenceSource,
  entry: LoggedRun,
  dir: string,
  neoTaskId: string,
): Promise<NeoRunLine | null> {
  let found = entry.runId
  let record: RawRecord
  try {
    // A run whose reply never came (aborted, or cut off by the time limit) may still have run in
    // the browser; its record is found by the request id it was sent with. None found: Neo never
    // started it, so there is nothing to show.
    found ??= await source.runIdForRequest(entry.requestId, neoTaskId)
    if (!found) return null
    record = await source.runRecord(found)
  } catch (error) {
    await failUnlessReachable(source, error)
    return {
      kind: 'missing',
      step: entry.step,
      by: entry.by,
      runId: found ?? '',
      error: errorText(error),
    }
  }
  const runId = found
  const pad = String(entry.step).padStart(3, '0')
  const missingFiles: string[] = []
  const screenshots: Screenshot[] = []
  for (const op of screenshotOperations(record)) {
    const saved = await fetchFile(source, () => source.screenshot(op.id))
    if ('error' in saved) {
      missingFiles.push(`screenshot ${op.id}: ${saved.error}`)
      continue
    }
    const name = `screenshots/${pad}-${String(screenshots.length + 1).padStart(2, '0')}-${safeName(op.id)}.jpg`
    await writeFile(join(dir, name), saved.bytes)
    screenshots.push({
      file: name,
      operationId: op.id,
      url: op.url,
      title: op.title,
    })
  }
  const downloads: DownloadedFile[] = []
  for (const download of recordDownloads(record)) {
    let file: string | null = null
    let size = download.size
    if (download.state === 'completed') {
      const saved = await fetchFile(source, () =>
        source.download(runId, download.index),
      )
      if ('error' in saved) {
        missingFiles.push(
          `download ${download.index} (${download.name}): ${saved.error}`,
        )
      } else {
        file = `downloads/${pad}-${download.index}-${safeName(download.name) || 'download'}`
        await writeFile(join(dir, file), saved.bytes)
        size = saved.bytes.length
      }
    }
    downloads.push({ name: download.name, url: download.url, size, file })
  }
  return {
    kind: 'run',
    step: entry.step,
    by: entry.by,
    runId,
    status: typeof record.status === 'string' ? record.status : 'unknown',
    complete: recordWhole(record),
    pages: recordPages(record),
    screenshots,
    downloads,
    missingFiles,
    raw: record,
  }
}

/**
 * Whether Neo's record holds the whole run. Neo's own `complete` says the run ended and its
 * screenshot work finished, but a Neo that restarts marks the runs it cut off complete too. So a
 * record is also partial when Neo dropped operation events under disk pressure (`traceGaps`),
 * stopped or lost its store before the run's end was kept (status `interrupted`, or the restart
 * marker `codeWithheld`; the end is what records downloads and last screenshots), or lists fewer
 * operations than it counted. Values cut to Neo's storage bound (`resultTruncated`) leave a record
 * whole.
 */
function recordWhole(record: RawRecord): boolean {
  const gaps = typeof record.traceGaps === 'number' ? record.traceGaps : 0
  const counted =
    typeof record.operationCount === 'number' ? record.operationCount : 0
  return (
    record.complete === true &&
    gaps === 0 &&
    record.status !== 'interrupted' &&
    record.codeWithheld !== 'unavailable' &&
    operations(record).length >= counted
  )
}

/**
 * A read failed. If the host API does not answer even its settings, Neo is gone as a whole and
 * no later read can succeed: that is `NeoDownError`, not a run of `missing` lines.
 */
async function failUnlessReachable(
  source: EvidenceSource,
  error: unknown,
): Promise<void> {
  if (!(error instanceof HostUnreachableError)) return
  try {
    await source.settings()
  } catch (probe) {
    if (probe instanceof HostUnreachableError) {
      throw new NeoDownError(
        `Neo's host API stopped answering while its evidence was read: ${errorText(error)}`,
      )
    }
  }
}

async function fetchFile(
  source: EvidenceSource,
  get: () => Promise<Uint8Array | null>,
): Promise<{ bytes: Uint8Array } | { error: string }> {
  try {
    const bytes = await get()
    return bytes ? { bytes } : { error: 'Neo has no such file' }
  } catch (error) {
    await failUnlessReachable(source, error)
    return { error: errorText(error) }
  }
}

function operations(record: RawRecord): RawRecord[] {
  return Array.isArray(record.operations)
    ? record.operations.filter(
        (op): op is RawRecord => typeof op === 'object' && op !== null,
      )
    : []
}

function pageOf(op: RawRecord): { url: string; title: string } | null {
  const page = op.page as { url?: unknown; title?: unknown } | undefined
  if (!page || typeof page !== 'object') return null
  return {
    url: typeof page.url === 'string' ? page.url : '',
    title: typeof page.title === 'string' ? page.title : '',
  }
}

/** Each page an operation recorded, address and title, in first-seen order. */
function recordPages(record: RawRecord): Array<{ url: string; title: string }> {
  const seen = new Set<string>()
  const pages: Array<{ url: string; title: string }> = []
  for (const op of operations(record)) {
    const page = pageOf(op)
    if (!page || page.url === '') continue
    const key = JSON.stringify([page.url, page.title])
    if (seen.has(key)) continue
    seen.add(key)
    pages.push(page)
  }
  return pages
}

/** The operations Neo pictured, with the page each one left. */
function screenshotOperations(
  record: RawRecord,
): Array<{ id: string; url: string; title: string }> {
  return operations(record)
    .filter((op) => op.hasScreenshot === true && typeof op.id === 'string')
    .map((op) => {
      const page = pageOf(op)
      return {
        id: op.id as string,
        url: page?.url ?? '',
        title: page?.title ?? '',
      }
    })
}

/** The files the run's script was handed, as the record lists them. */
function recordDownloads(record: RawRecord): Array<{
  index: number
  name: string
  url: string | null
  state: string
  size: number
}> {
  const list = Array.isArray(record.downloads) ? record.downloads : []
  return list
    .filter(
      (entry): entry is RawRecord =>
        typeof entry === 'object' && entry !== null,
    )
    .map((entry, position) => ({
      index: typeof entry.index === 'number' ? entry.index : position,
      name:
        typeof entry.suggestedFilename === 'string'
          ? entry.suggestedFilename
          : '',
      url: typeof entry.url === 'string' ? entry.url : null,
      state: typeof entry.state === 'string' ? entry.state : 'unknown',
      size: typeof entry.size === 'number' ? entry.size : 0,
    }))
}

/** A file-name-safe form of an id or a suggested name: no path separators, bounded length. */
function safeName(text: string): string {
  return text
    .replace(/[^A-Za-z0-9._-]/g, '_')
    .replace(/^\.+/, '')
    .slice(0, 100)
}
