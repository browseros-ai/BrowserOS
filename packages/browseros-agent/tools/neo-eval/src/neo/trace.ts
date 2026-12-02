/**
 * Neo's host-API run records as the harness's domain types. Wire shapes (openapi.yaml `Run`,
 * `Operation`) stay in this file; metrics, evidence and reports read `RunRecord` and `Op` only.
 */

import type { RawRun } from './host-api'

/** The Jev verbs, the single list everything else derives from. */
export const JEV_VERBS = [
  'neo.find',
  'neo.findAll',
  'neo.check',
  'neo.choose',
  'neo.stop',
] as const
export type JevVerb = (typeof JEV_VERBS)[number]

export function isJevVerb(name: string): name is JevVerb {
  return (JEV_VERBS as readonly string[]).includes(name)
}

export interface Op {
  id: string
  /** The operation this one ran inside (a helper's own reads); null for the script's own calls. */
  parentId: string | null
  name: string
  kind: string
  effect: string
  /** The script call site; null for Neo's own work and helper-internal reads. */
  site: { line: number; column: number } | null
  tabId: number | null
  page: { url: string; title: string } | null
  args: unknown
  result: unknown
  argsTruncated: boolean
  resultTruncated: boolean
  outcome: string | null
  delivery: string | null
  errorCode: string | null
  hasScreenshot: boolean
  internal: boolean
  startedAt: number
  durationMs: number | null
}

export interface RunRecord {
  id: string
  status: string
  effects: string | null
  complete: boolean
  traceGaps: number
  startedAt: number
  endedAt: number | null
  hostData: Record<string, unknown> | null
  /** The script's returned value as Neo stored it. */
  result: unknown
  ops: Op[]
  downloads: Array<{
    index: number
    suggestedFilename: string
    state: string
    size?: number
  }>
}

function num(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback
}

function str(value: unknown): string | null {
  return typeof value === 'string' ? value : null
}

export function toRunRecord(raw: RawRun): RunRecord {
  const operations = Array.isArray(raw.operations)
    ? (raw.operations as RawRun[])
    : []
  return {
    id: str(raw.id) ?? '',
    status: str(raw.status) ?? 'unknown',
    effects: str(raw.effects),
    complete: raw.complete === true,
    traceGaps: num(raw.traceGaps, 0),
    startedAt: num(raw.startedAt, 0),
    endedAt: typeof raw.endedAt === 'number' ? raw.endedAt : null,
    hostData: (raw.hostData as Record<string, unknown> | undefined) ?? null,
    result: raw.result ?? null,
    ops: operations.map(toOp),
    downloads: Array.isArray(raw.downloads)
      ? (raw.downloads as RunRecord['downloads'])
      : [],
  }
}

function toOp(raw: RawRun): Op {
  const site = raw.site as { line?: unknown; column?: unknown } | undefined
  const page = raw.page as { url?: unknown; title?: unknown } | undefined
  const error = raw.error as { code?: unknown } | undefined
  return {
    id: str(raw.id) ?? '',
    parentId: str(raw.parentId),
    name: str(raw.name) ?? '',
    kind: str(raw.kind) ?? '',
    effect: str(raw.effect) ?? '',
    site:
      site && typeof site.line === 'number' && typeof site.column === 'number'
        ? { line: site.line, column: site.column }
        : null,
    tabId: typeof raw.tabId === 'number' ? raw.tabId : null,
    page: page
      ? { url: str(page.url) ?? '', title: str(page.title) ?? '' }
      : null,
    args: raw.args ?? null,
    result: raw.result ?? null,
    argsTruncated: raw.argsTruncated === true,
    resultTruncated: raw.resultTruncated === true,
    outcome: str(raw.outcome),
    delivery: str(raw.delivery),
    errorCode: error ? str(error.code) : null,
    hasScreenshot: raw.hasScreenshot === true,
    internal: raw.internal === true,
    startedAt: num(raw.startedAt, 0),
    durationMs: typeof raw.durationMs === 'number' ? raw.durationMs : null,
  }
}
