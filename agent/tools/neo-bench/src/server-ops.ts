/**
 * Host API trace lookup shared by the sequential scenario runner and the parallel sweep.
 * `GET /v1/runs/{id}?wait=5` returns the server's run record (`startedAt`/`endedAt` epoch
 * milliseconds, quantized to ~4 ms on the benchmark VPS) and the SDK operations inside it.
 */

export interface ServerOpSummary {
  name: string
  count: number
  totalMs: number
  meanMs: number
  maxMs: number
}

export interface ServerRunBreakdown {
  runIds: string[]
  runs: number
  durationMs: number
  operationMs: number
  ops: ServerOpSummary[]
  serverVsClient: {
    serverRunMs: number
    clientCallMs: number
    overheadMs: number
    overheadPct: number
  }
}

const round = (value: number): number => Math.round(value * 1000) / 1000

export async function fetchServerOps(
  hostApi: { url: string; token: string },
  runIds: string[],
): Promise<ServerRunBreakdown | undefined> {
  if (runIds.length === 0) return undefined
  const byName = new Map<string, { count: number; totalMs: number; maxMs: number }>()
  let durationMs = 0
  let fetched = 0
  for (const runId of runIds) {
    try {
      const response = await fetch(
        `${hostApi.url.replace(/\/$/, '')}/v1/runs/${encodeURIComponent(runId)}?wait=5`,
        { headers: { authorization: `Bearer ${hostApi.token}` } },
      )
      if (!response.ok) continue
      // The host API's Run uses epoch milliseconds (`startedAt`/`endedAt`), not a duration field.
      const run = (await response.json()) as {
        durationMs?: number
        startedAt?: number
        endedAt?: number
        operations?: Array<{
          name?: string
          durationMs?: number | null
          startedAt?: number
          endedAt?: number | null
          kind?: string
          parentId?: string
        }>
      }
      fetched += 1
      durationMs +=
        typeof run.endedAt === 'number' && typeof run.startedAt === 'number'
          ? run.endedAt - run.startedAt
          : typeof run.durationMs === 'number'
            ? run.durationMs
            : 0
      for (const op of run.operations ?? []) {
        const name = op.name ?? '(unknown)'
        const ms =
          typeof op.endedAt === 'number' && typeof op.startedAt === 'number'
            ? op.endedAt - op.startedAt
            : typeof op.durationMs === 'number'
              ? op.durationMs
              : 0
        const entry = byName.get(name) ?? { count: 0, totalMs: 0, maxMs: 0 }
        entry.count += 1
        entry.totalMs += ms
        entry.maxMs = Math.max(entry.maxMs, ms)
        byName.set(name, entry)
      }
    } catch {
      // A missing host API record must never fail a scenario; the client-side numbers stand.
    }
  }
  if (fetched === 0) return undefined
  const ops: ServerOpSummary[] = [...byName.entries()]
    .map(([name, entry]) => ({
      name,
      count: entry.count,
      totalMs: round(entry.totalMs),
      meanMs: round(entry.totalMs / entry.count),
      maxMs: round(entry.maxMs),
    }))
    .sort((a, b) => b.totalMs - a.totalMs)
  const operationMs = ops.reduce((acc, op) => acc + op.totalMs, 0)
  return {
    runIds,
    runs: fetched,
    durationMs: round(durationMs),
    operationMs: round(operationMs),
    ops,
    serverVsClient: {
      serverRunMs: 0,
      clientCallMs: 0,
      overheadMs: 0,
      overheadPct: 0,
    },
  }
}
