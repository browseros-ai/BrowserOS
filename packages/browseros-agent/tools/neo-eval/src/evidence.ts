/**
 * Evidence read from Neo before it stops: each step's run record (the host API's authoritative
 * trace), the JPEGs Neo took per operation, and any downloaded files, all saved under the attempt
 * folder. A record Neo had not finished writing is kept as it is and counted incomplete in metrics.
 * Evidence Neo could not hand over is listed with its error and counted too, so a judge score over
 * missing evidence can be told apart from a poor attempt.
 */

import type { DownloadedFile, Screenshot, Step } from './benchmarks/benchmark'
import type { NeoInstance } from './neo/docker-neo'
import { type Op, type RunRecord, toRunRecord } from './neo/trace'
import type { Store } from './store'

export interface MissingEvidence {
  step: number
  runId: string
  /** A missing run record also means that step's screenshots and downloads are missing. */
  what: 'run record' | 'screenshot' | 'download'
  error: string
}

export interface GatheredEvidence {
  records: RunRecord[]
  screenshots: Screenshot[]
  downloads: DownloadedFile[]
  /** Every page address the operations recorded, in first-seen order. */
  visitedUrls: string[]
  missing: MissingEvidence[]
}

export async function gatherEvidence(
  neo: NeoInstance,
  steps: Step[],
  store: Store,
): Promise<GatheredEvidence> {
  const out: GatheredEvidence = {
    records: [],
    screenshots: [],
    downloads: [],
    visitedUrls: [],
    missing: [],
  }
  const seen = new Set<string>()
  for (const step of steps) {
    const runId = step.runId
    if (!runId) continue
    const pad = String(step.index).padStart(3, '0')
    let raw: Awaited<ReturnType<NeoInstance['host']['runRecord']>>
    try {
      raw = await neo.host.runRecord(runId)
    } catch (error) {
      out.missing.push({
        step: step.index,
        runId,
        what: 'run record',
        error: errorText(error),
      })
      continue
    }
    await store.json(`runs/${pad}-${runId}.json`, raw)
    const record = toRunRecord(raw)
    out.records.push(record)
    for (const op of record.ops) {
      if (op.page?.url && !seen.has(op.page.url)) {
        seen.add(op.page.url)
        out.visitedUrls.push(op.page.url)
      }
    }
    await saveScreenshots(neo, store, { step, runId, pad }, record.ops, out)
    await saveDownloads(neo, store, { step, runId, pad }, record, out)
  }
  return out
}

interface StepFiles {
  step: Step
  runId: string
  pad: string
}

async function saveScreenshots(
  neo: NeoInstance,
  store: Store,
  { step, runId, pad }: StepFiles,
  ops: Op[],
  out: GatheredEvidence,
): Promise<void> {
  let shot = 0
  for (const op of ops) {
    if (!op.hasScreenshot) continue
    const fetched = await fetchBytes(() => neo.host.screenshot(op.id))
    if ('error' in fetched) {
      out.missing.push({
        step: step.index,
        runId,
        what: 'screenshot',
        error: `operation ${op.id}: ${fetched.error}`,
      })
      continue
    }
    shot += 1
    const file = `screenshots/${pad}-${String(shot).padStart(2, '0')}-${op.id}.jpg`
    await store.bytes(file, fetched.bytes)
    out.screenshots.push({
      step: step.index,
      runId,
      operationId: op.id,
      file,
      url: op.page?.url ?? '',
      title: op.page?.title ?? '',
    })
  }
}

async function saveDownloads(
  neo: NeoInstance,
  store: Store,
  { step, runId, pad }: StepFiles,
  record: RunRecord,
  out: GatheredEvidence,
): Promise<void> {
  for (const download of record.downloads) {
    let bytes: Uint8Array | null = null
    if (download.state === 'completed') {
      const fetched = await fetchBytes(() =>
        neo.host.download(runId, download.index),
      )
      if ('error' in fetched) {
        out.missing.push({
          step: step.index,
          runId,
          what: 'download',
          error: `download ${download.index}: ${fetched.error}`,
        })
      } else {
        bytes = fetched.bytes
      }
    }
    const name =
      download.suggestedFilename
        .replace(/[^A-Za-z0-9._-]/g, '_')
        .slice(0, 100) || `download-${download.index}`
    const file = bytes ? `downloads/${pad}-${download.index}-${name}` : null
    if (bytes && file) await store.bytes(file, bytes)
    out.downloads.push({
      step: step.index,
      name: download.suggestedFilename,
      size: bytes?.length ?? download.size ?? 0,
      file,
    })
  }
}

/** Bytes from the host API, or why there are none. */
async function fetchBytes(
  get: () => Promise<Uint8Array | null>,
): Promise<{ bytes: Uint8Array } | { error: string }> {
  try {
    const bytes = await get()
    return bytes ? { bytes } : { error: 'Neo has no such file' }
  } catch (error) {
    return { error: errorText(error) }
  }
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
