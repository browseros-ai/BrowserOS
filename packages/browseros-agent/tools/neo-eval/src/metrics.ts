/**
 * An attempt's numbers, derived from the evidence alone (steps, Neo's run records, the model's
 * usage, the proxy's host log), so a report can be rebuilt from the files on disk. Helper calls
 * count the Jev verbs the model's scripts called (operations with no parent); a helper's own reads
 * are its business, not the model's.
 */

import type { EgressEvent } from './egress/gateway'
import { isJevVerb, JEV_VERBS, type RunRecord } from './neo/trace'
import { costUsd, type Price, type TokenUsage } from './pricing'

export interface UsageTotal extends TokenUsage {
  model: string
  calls: number
  usd: number
}

export interface AttemptMetrics {
  turns: number
  steps: number
  /** Wall seconds from the model's first turn to the loop's end. */
  seconds: number
  modelSeconds: number
  neoSeconds: number
  helperCalls: Record<string, number>
  helperCallsTotal: number
  /** Runs a helper stopped (`{ stopped: … }`), handing the page back to the model. */
  helperStops: number
  runStatuses: Record<string, number>
  errorCodes: Record<string, number>
  operations: number
  writes: number
  screenshots: number
  /** Runs whose record Neo had not finished writing when it was read. */
  incompleteRecords: number
  /** Evidence Neo could not hand over; evidence.json lists each item with its error. */
  missingEvidence: {
    runRecords: number
    screenshots: number
    downloads: number
  }
  hostsReached: number
  hostsRefused: number
  usage: UsageTotal[]
}

export function addUsage(
  totals: Map<string, UsageTotal>,
  model: string,
  usage: TokenUsage,
  price?: Price,
): void {
  const total = totals.get(model) ?? {
    model,
    calls: 0,
    usd: 0,
    inputTokens: 0,
    cachedInputTokens: 0,
    outputTokens: 0,
    reasoningTokens: 0,
  }
  total.calls += 1
  total.inputTokens += usage.inputTokens
  total.cachedInputTokens += usage.cachedInputTokens
  total.outputTokens += usage.outputTokens
  total.reasoningTokens += usage.reasoningTokens
  total.usd += price ? costUsd(price, usage) : 0
  totals.set(model, total)
}

/** Neo's JSON lines from the proxy: allowed and refused hosts with counts. */
export function summarizeEgress(log: string): {
  reached: Array<{
    host: string
    port: number
    connections: number
    up: number
    down: number
  }>
  refused: Array<{ host: string; port: number; reason: string; count: number }>
} {
  const reached = new Map<
    string,
    {
      host: string
      port: number
      connections: number
      up: number
      down: number
    }
  >()
  const refused = new Map<
    string,
    { host: string; port: number; reason: string; count: number }
  >()
  for (const line of log.split('\n')) {
    let event: EgressEvent
    try {
      event = JSON.parse(line) as EgressEvent
    } catch {
      continue
    }
    if (event.kind !== 'connect' && event.kind !== 'http') continue
    const key = `${event.host}:${event.port}`
    if (event.decision === 'allowed') {
      const entry = reached.get(key) ?? {
        host: event.host,
        port: event.port,
        connections: 0,
        up: 0,
        down: 0,
      }
      entry.connections += 1
      entry.up += event.up ?? 0
      entry.down += event.down ?? 0
      reached.set(key, entry)
    } else if (event.decision === 'refused') {
      const entry = refused.get(key) ?? {
        host: event.host,
        port: event.port,
        reason: event.reason ?? '',
        count: 0,
      }
      entry.count += 1
      refused.set(key, entry)
    }
  }
  const byCount = <T extends { host: string }>(a: T, b: T) =>
    a.host.localeCompare(b.host)
  return {
    reached: [...reached.values()].sort(byCount),
    refused: [...refused.values()].sort(byCount),
  }
}

export function attemptMetrics(input: {
  turns: number
  steps: Array<{ startedAt: number; endedAt: number }>
  records: RunRecord[]
  modelLatenciesMs: number[]
  modelStartedAt: number
  loopEndedAt: number
  screenshots: number
  missing: ReadonlyArray<{ what: 'run record' | 'screenshot' | 'download' }>
  egress: ReturnType<typeof summarizeEgress>
  usage: UsageTotal[]
}): AttemptMetrics {
  const helperCalls: Record<string, number> = Object.fromEntries(
    JEV_VERBS.map((verb) => [verb, 0]),
  )
  const runStatuses: Record<string, number> = {}
  const errorCodes: Record<string, number> = {}
  let operations = 0
  let writes = 0
  let helperStops = 0
  let incompleteRecords = 0
  for (const record of input.records) {
    runStatuses[record.status] = (runStatuses[record.status] ?? 0) + 1
    if (!record.complete) incompleteRecords += 1
    const result = record.result as { stopped?: unknown } | null
    if (result && typeof result === 'object' && 'stopped' in result)
      helperStops += 1
    for (const op of record.ops) {
      operations += 1
      if (op.effect === 'write') writes += 1
      if (op.errorCode)
        errorCodes[op.errorCode] = (errorCodes[op.errorCode] ?? 0) + 1
      if (isJevVerb(op.name) && op.parentId === null)
        helperCalls[op.name] = (helperCalls[op.name] ?? 0) + 1
    }
  }
  return {
    turns: input.turns,
    steps: input.steps.length,
    seconds: Math.round((input.loopEndedAt - input.modelStartedAt) / 100) / 10,
    modelSeconds:
      Math.round(input.modelLatenciesMs.reduce((a, b) => a + b, 0) / 100) / 10,
    neoSeconds:
      Math.round(
        input.steps.reduce(
          (sum, step) => sum + (step.endedAt - step.startedAt),
          0,
        ) / 100,
      ) / 10,
    helperCalls,
    helperCallsTotal: Object.values(helperCalls).reduce((a, b) => a + b, 0),
    helperStops,
    runStatuses,
    errorCodes,
    operations,
    writes,
    screenshots: input.screenshots,
    incompleteRecords,
    missingEvidence: {
      runRecords: input.missing.filter((m) => m.what === 'run record').length,
      screenshots: input.missing.filter((m) => m.what === 'screenshot').length,
      downloads: input.missing.filter((m) => m.what === 'download').length,
    },
    hostsReached: input.egress.reached.length,
    hostsRefused: input.egress.refused.length,
    usage: input.usage,
  }
}
