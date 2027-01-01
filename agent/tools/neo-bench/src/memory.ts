/**
 * Client side of the `neo-bench-server` memory observer (P2-2).
 *
 * Before a measured level the client resets the server's rolling window (`POST /memory/reset`);
 * after the level it reads the window (`GET /memory`) for the baseline, peak, deltas, queue
 * peaks and admission/error counter deltas. Sampling happens in the server process off the
 * request path, so latency measurement stays unchanged.
 */

export interface MemoryCounters {
  runsAdmitted?: number
  runsQueued?: number
  runsRefusedBusy?: number
  runsRefusedOom?: number
  pressureTransitions?: number
  errorsTotal?: number
}

export interface MemorySnapshot {
  atMs?: number
  rssBytes?: number
  vmHwmBytes?: number
  anonBytes?: number
  fileBytes?: number
  threads?: number
  fds?: number
  pssBytes?: number | null
  smapsAnonymousBytes?: number | null
  privateDirtyBytes?: number | null
  cgroupCurrentBytes?: number | null
  cgroupPeakBytes?: number | null
  jsHeapReadyBytes?: number | null
  jsHeapActiveBytes?: number | null
  jsRealmsReady?: number | null
  jsRealmsActive?: number | null
  jsPoolTarget?: number | null
  jsRunsActive?: number | null
  jsRunsQueued?: number | null
  pressureState?: number | null
  memoryLimitBytes?: number | null
  traceSqlitePoolConnections?: number | null
  holderFeedDepth?: number | null
  confirmQueueDepth?: number | null
  requestLedgerEntries?: number | null
  tabRegistryTabs?: number | null
  smapsAvailable?: boolean
  cgroupAvailable?: boolean
  metricsOk?: boolean
  counters?: MemoryCounters
}

export interface MemoryWindow {
  samples?: number
  elapsedMs?: number
  resets?: number
  baseline?: MemorySnapshot
  peak?: MemorySnapshot
  latest?: MemorySnapshot
  delta?: Record<string, number | null>
  counters?: {
    baseline?: MemoryCounters
    now?: MemoryCounters
    delta?: MemoryCounters
  }
}

export interface MemoryResponse {
  now?: MemorySnapshot
  window?: MemoryWindow
}

export interface MemoryRollup {
  sampled: number
  maxPeakRssBytes: number | null
  maxDeltaRssBytes: number | null
  maxPeakCgroupBytes: number | null
  maxJsHeapActiveBytes: number | null
  maxJsHeapReadyBytes: number | null
  maxJsRunsQueuedPeak: number | null
  maxConfirmQueuePeak: number | null
  maxHolderFeedPeak: number | null
  maxPressureStatePeak: number | null
  totalRunsRefusedBusy: number
  totalRunsRefusedOom: number
  totalPressureTransitions: number
  totalErrors: number
}

export interface MemorySummary {
  samples: number
  elapsedMs: number | null
  baselineRssBytes: number
  peakRssBytes: number
  deltaRssBytes: number
  peakVmHwmBytes: number
  peakAnonBytes: number
  peakFileBytes: number
  peakPssBytes: number | null
  peakSmapsAnonymousBytes: number | null
  peakPrivateDirtyBytes: number | null
  baselineCgroupBytes: number | null
  peakCgroupBytes: number | null
  peakCgroupPeakBytes: number | null
  cgroupAvailable: boolean
  smapsAvailable: boolean
  metricsOk: boolean
  memoryLimitBytes: number | null
  jsHeapReadyPeakBytes: number | null
  jsHeapActivePeakBytes: number | null
  jsRealmsReadyPeak: number | null
  jsRealmsActivePeak: number | null
  jsPoolTargetPeak: number | null
  jsRunsActivePeak: number | null
  pressureStatePeak: number | null
  tabRegistryTabsPeak: number | null
  peakThreads: number
  peakFds: number
  queuePeaks: {
    jsRunsQueued: number | null
    confirmQueue: number | null
    holderFeed: number | null
    requestLedger: number | null
  }
  drops: {
    runsRefusedBusy: number
    runsRefusedOom: number
    pressureTransitions: number
    errorsTotal: number
  }
}

function endpoint(memoryUrl: string): string {
  const trimmed = memoryUrl.replace(/\/+$/, '')
  return trimmed.endsWith('/memory') ? trimmed : `${trimmed}/memory`
}

export async function resetMemoryWindow(memoryUrl: string): Promise<boolean> {
  try {
    const reply = await fetch(`${endpoint(memoryUrl)}/reset`, { method: 'POST' })
    return reply.ok
  } catch {
    return false
  }
}

function numOrNull(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

function numOr(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback
}

export function summarizeMemoryResponse(response: MemoryResponse): MemorySummary | undefined {
  const window = response.window
  const baseline = window?.baseline
  const peak = window?.peak
  if (!window || !baseline || !peak) return undefined
  const baselineRss = numOr(baseline.rssBytes, 0)
  const peakRss = numOr(peak.rssBytes, baselineRss)
  const counters = window.counters?.delta
  return {
    samples: numOr(window.samples, 0),
    elapsedMs: numOrNull(window.elapsedMs),
    baselineRssBytes: baselineRss,
    peakRssBytes: peakRss,
    deltaRssBytes: Math.max(0, peakRss - baselineRss),
    peakVmHwmBytes: numOr(peak.vmHwmBytes, 0),
    peakAnonBytes: numOr(peak.anonBytes, 0),
    peakFileBytes: numOr(peak.fileBytes, 0),
    peakPssBytes: numOrNull(peak.pssBytes),
    peakSmapsAnonymousBytes: numOrNull(peak.smapsAnonymousBytes),
    peakPrivateDirtyBytes: numOrNull(peak.privateDirtyBytes),
    baselineCgroupBytes: numOrNull(baseline.cgroupCurrentBytes),
    peakCgroupBytes: numOrNull(peak.cgroupCurrentBytes),
    peakCgroupPeakBytes: numOrNull(peak.cgroupPeakBytes),
    cgroupAvailable: Boolean(peak.cgroupAvailable),
    smapsAvailable: Boolean(peak.smapsAvailable),
    metricsOk: Boolean(peak.metricsOk ?? response.now?.metricsOk),
    memoryLimitBytes: numOrNull(peak.memoryLimitBytes ?? baseline.memoryLimitBytes),
    jsHeapReadyPeakBytes: numOrNull(peak.jsHeapReadyBytes),
    jsHeapActivePeakBytes: numOrNull(peak.jsHeapActiveBytes),
    jsRealmsReadyPeak: numOrNull(peak.jsRealmsReady),
    jsRealmsActivePeak: numOrNull(peak.jsRealmsActive),
    jsPoolTargetPeak: numOrNull(peak.jsPoolTarget),
    jsRunsActivePeak: numOrNull(peak.jsRunsActive),
    pressureStatePeak: numOrNull(peak.pressureState),
    tabRegistryTabsPeak: numOrNull(peak.tabRegistryTabs),
    peakThreads: numOr(peak.threads, 0),
    peakFds: numOr(peak.fds, 0),
    queuePeaks: {
      jsRunsQueued: numOrNull(peak.jsRunsQueued),
      confirmQueue: numOrNull(peak.confirmQueueDepth),
      holderFeed: numOrNull(peak.holderFeedDepth),
      requestLedger: numOrNull(peak.requestLedgerEntries),
    },
    drops: {
      runsRefusedBusy: numOr(counters?.runsRefusedBusy, 0),
      runsRefusedOom: numOr(counters?.runsRefusedOom, 0),
      pressureTransitions: numOr(counters?.pressureTransitions, 0),
      errorsTotal: numOr(counters?.errorsTotal, 0),
    },
  }
}

export async function collectMemoryWindow(memoryUrl: string): Promise<MemorySummary | undefined> {
  try {
    const reply = await fetch(endpoint(memoryUrl))
    if (!reply.ok) return undefined
    const body = (await reply.json()) as MemoryResponse
    return summarizeMemoryResponse(body)
  } catch {
    return undefined
  }
}

/** Peak across every memory summary in a set (for a report-level rollup). */
export function rollupMemorySummary(
  summaries: readonly (MemorySummary | undefined)[],
): MemoryRollup | undefined {
  const present = summaries.filter((summary): summary is MemorySummary => summary !== undefined)
  if (present.length === 0) return undefined
  const maxOf = (values: (number | null)[]): number | null => {
    const finite = values.filter((value): value is number => value !== null)
    return finite.length > 0 ? Math.max(...finite) : null
  }
  const sumOf = (values: number[]): number => values.reduce((acc, value) => acc + value, 0)
  return {
    sampled: present.length,
    maxPeakRssBytes: maxOf(present.map((summary) => summary.peakRssBytes)),
    maxDeltaRssBytes: maxOf(present.map((summary) => summary.deltaRssBytes)),
    maxPeakCgroupBytes: maxOf(present.map((summary) => summary.peakCgroupBytes)),
    maxJsHeapActiveBytes: maxOf(present.map((summary) => summary.jsHeapActivePeakBytes)),
    maxJsHeapReadyBytes: maxOf(present.map((summary) => summary.jsHeapReadyPeakBytes)),
    maxJsRunsQueuedPeak: maxOf(present.map((summary) => summary.queuePeaks.jsRunsQueued)),
    maxConfirmQueuePeak: maxOf(present.map((summary) => summary.queuePeaks.confirmQueue)),
    maxHolderFeedPeak: maxOf(present.map((summary) => summary.queuePeaks.holderFeed)),
    maxPressureStatePeak: maxOf(present.map((summary) => summary.pressureStatePeak)),
    totalRunsRefusedBusy: sumOf(present.map((summary) => summary.drops.runsRefusedBusy)),
    totalRunsRefusedOom: sumOf(present.map((summary) => summary.drops.runsRefusedOom)),
    totalPressureTransitions: sumOf(present.map((summary) => summary.drops.pressureTransitions)),
    totalErrors: sumOf(present.map((summary) => summary.drops.errorsTotal)),
  }
}
