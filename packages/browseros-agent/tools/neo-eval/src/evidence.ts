/**
 * Evidence read from Neo before it stops: each step's run record (the host API's authoritative
 * trace), the JPEGs Neo took per operation, and any downloaded files, all saved under the attempt
 * folder. A record Neo had not finished writing is kept as it is and counted incomplete in metrics.
 */

import type { DownloadedFile, Screenshot, Step } from './benchmarks/benchmark'
import type { NeoInstance } from './neo/docker-neo'
import { type Op, type RunRecord, toRunRecord } from './neo/trace'
import type { Store } from './store'

export interface GatheredEvidence {
  records: RunRecord[]
  screenshots: Screenshot[]
  downloads: DownloadedFile[]
  /** Every page address the operations recorded, in first-seen order. */
  visitedUrls: string[]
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
  }
  const seen = new Set<string>()
  for (const step of steps) {
    if (!step.runId) continue
    const pad = String(step.index).padStart(3, '0')
    const raw = await neo.host.runRecord(step.runId).catch(() => null)
    if (!raw) continue
    await store.json(`runs/${pad}-${step.runId}.json`, raw)
    const record = toRunRecord(raw)
    out.records.push(record)
    for (const op of record.ops) {
      if (op.page?.url && !seen.has(op.page.url)) {
        seen.add(op.page.url)
        out.visitedUrls.push(op.page.url)
      }
    }
    await saveScreenshots(neo, store, step, pad, record.ops, out.screenshots)
    await saveDownloads(neo, store, step, pad, record, out.downloads)
  }
  return out
}

async function saveScreenshots(
  neo: NeoInstance,
  store: Store,
  step: Step,
  pad: string,
  ops: Op[],
  into: Screenshot[],
): Promise<void> {
  let shot = 0
  for (const op of ops) {
    if (!op.hasScreenshot || !step.runId) continue
    const bytes = await neo.host.screenshot(op.id).catch(() => null)
    if (!bytes) continue
    shot += 1
    const file = `screenshots/${pad}-${String(shot).padStart(2, '0')}-${op.id}.jpg`
    await store.bytes(file, bytes)
    into.push({
      step: step.index,
      runId: step.runId,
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
  step: Step,
  pad: string,
  record: RunRecord,
  into: DownloadedFile[],
): Promise<void> {
  for (const download of record.downloads) {
    const bytes =
      download.state === 'completed' && step.runId
        ? await neo.host.download(step.runId, download.index).catch(() => null)
        : null
    const name =
      download.suggestedFilename
        .replace(/[^A-Za-z0-9._-]/g, '_')
        .slice(0, 100) || `download-${download.index}`
    const file = bytes ? `downloads/${pad}-${download.index}-${name}` : null
    if (bytes && file) await store.bytes(file, bytes)
    into.push({
      step: step.index,
      name: download.suggestedFilename,
      size: bytes?.length ?? download.size ?? 0,
      file,
    })
  }
}
