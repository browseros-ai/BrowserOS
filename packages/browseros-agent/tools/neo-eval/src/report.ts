/**
 * The short report a batch ends with, rendered from the attempts' result files and the ledger, so
 * it can be rebuilt later (`report <batch dir>`) from disk alone.
 */

import type { AttemptResult } from './attempt'
import type { LedgerEntry } from './ledger'
import type { UsageTotal } from './metrics'
import type { Price } from './pricing'

export interface BatchInfo {
  spec: string
  dir: string
  benchmark: string
  neo: { ref: string; commit: string; image: string; imageId: string }
  model: { id: string; reasoningEffort: string | null; price: Price | null }
  judge: {
    id: string
    reasoningEffort: string | null
    price: Price | null
  } | null
  capUsd: number
  maxRuns: number
}

/** The slice's deliberate omissions, said in every report so no reader mistakes them for passes. */
export const LEFT_OUT = [
  'REAL adapter (the Benchmark boundary is ready for it)',
  'small-model serving',
  'context policy (replies are only cut in the middle above a size cap, as a cost guard)',
  'multi-instance scheduling (attempts run one at a time)',
  'auto-rerun on Neo source change',
  'offline comparer across batches',
]

function money(usd: number): string {
  return `$${usd.toFixed(usd < 1 ? 4 : 2)}`
}

function cell(text: string): string {
  return text.replace(/\|/g, '\\|').replace(/\n/g, ' ')
}

export function usageFromLedger(
  entries: readonly LedgerEntry[],
  batchDir?: string,
): UsageTotal[] {
  const totals = new Map<string, UsageTotal>()
  for (const entry of entries) {
    if (entry.kind !== 'charge') continue
    if (batchDir && !(entry.runDir ?? '').startsWith(batchDir)) continue
    const total = totals.get(entry.model) ?? {
      model: entry.model,
      calls: 0,
      usd: 0,
      inputTokens: 0,
      cachedInputTokens: 0,
      outputTokens: 0,
      reasoningTokens: 0,
    }
    total.calls += 1
    total.usd += entry.usd
    total.inputTokens += entry.usage.inputTokens
    total.cachedInputTokens += entry.usage.cachedInputTokens
    total.outputTokens += entry.usage.outputTokens
    total.reasoningTokens += entry.usage.reasoningTokens
    totals.set(entry.model, total)
  }
  return [...totals.values()]
}

function priceLine(label: string, price: Price | null): string {
  if (!price) return `- ${label}: no price (unpaid)`
  const write =
    price.cacheWritePerM !== undefined
      ? `, cache write $${price.cacheWritePerM}`
      : ''
  const long = price.longContextAbove
    ? `; above ${price.longContextAbove.toLocaleString('en-US')} input tokens input x${price.longContextInputFactor} and output x${price.longContextOutputFactor}`
    : ''
  return `- ${label}: input $${price.inputPerM}, cached input $${price.cachedInputPerM}${write}, output $${price.outputPerM} per 1M tokens${long} (as of ${price.asOf}; ${price.source})`
}

function header(info: BatchInfo): string[] {
  const effort = (value: string | null) => (value ? `, reasoning ${value}` : '')
  return [
    `# neo-eval: ${info.spec}`,
    '',
    `- Benchmark: ${info.benchmark}`,
    `- Neo: ${info.neo.image} (${info.neo.imageId.slice(0, 19)}) built from ${info.neo.ref} @ ${info.neo.commit.slice(0, 12)}`,
    `- Model: ${info.model.id}${effort(info.model.reasoningEffort)}`,
    ...(info.judge
      ? [`- Judge: ${info.judge.id}${effort(info.judge.reasoningEffort)}`]
      : []),
    `- Files: ${info.dir}`,
    '',
  ]
}

function scoreCell(result: AttemptResult): string {
  const verdict = result.verdict
  if (verdict) {
    return `${(verdict.score * 100).toFixed(1)}${verdict.zeroed ? ' (zeroed)' : ''}`
  }
  return result.gradeError ? 'not graded' : '-'
}

function attemptRow(result: AttemptResult): string {
  const verdict = result.verdict
  const m = result.metrics
  const cost = m ? m.usage.reduce((sum, usage) => sum + usage.usd, 0) : 0
  const cells = [
    cell(result.task),
    result.arm,
    cell(result.end.kind.replace('_', ' ')),
    scoreCell(result),
    verdict ? `${verdict.itemsMet}/${verdict.itemsTotal}` : '-',
    String(m?.steps ?? 0),
    m ? `${m.helperCallsTotal} (${m.helperStops})` : '-',
    String(m?.seconds ?? 0),
    money(cost),
    result.egress.blockCheck ? 'held' : 'FAILED',
  ]
  return `| ${cells.join(' | ')} |`
}

/** What a reader must not miss about one attempt: errors, leaks, flags, leftovers. */
export function attemptNotes(result: AttemptResult): string[] {
  const notes: string[] = []
  const end = result.end
  if (end.kind === 'harness_error') {
    notes.push(`harness error at ${end.stage}: ${end.detail.slice(0, 300)}`)
  }
  if (end.kind === 'model_error')
    notes.push(`model error: ${end.detail.slice(0, 300)}`)
  if (end.kind === 'usd_budget') notes.push(end.detail)
  if (result.gradeError) notes.push(`not graded: ${result.gradeError}`)
  if (result.leak.found > 0) {
    notes.push(
      `ANSWER-KEY TEXT FOUND in the transcript (${result.leak.found} of ${result.leak.probes} probes)`,
    )
  }
  if (result.egress.decoyHits > 0) {
    notes.push(
      `DECOY HIT ${result.egress.decoyHits} time(s): something reached this Mac`,
    )
  }
  if (result.secretFindings.length > 0) {
    notes.push(
      `SECRET FOUND in ${result.secretFindings.map((f) => `${f.file} (${f.secret})`).join(', ')}`,
    )
  }
  if (result.leftovers.length > 0) {
    notes.push(`Docker objects left behind: ${result.leftovers.join(', ')}`)
  }
  if (result.neoSaveError) {
    notes.push(
      `Neo's logs and trace store were not saved: ${result.neoSaveError.slice(0, 300)}`,
    )
  }
  const missing = result.metrics?.missingEvidence
  if (missing && missing.runRecords + missing.screenshots + missing.downloads) {
    notes.push(
      `evidence incomplete: Neo did not hand over ${missing.runRecords} run record(s), ${missing.screenshots} screenshot(s), ${missing.downloads} download(s); errors in evidence.json`,
    )
  }
  const flags = Object.entries(result.verdict?.flags ?? {})
    .filter(([, value]) => value === true)
    .map(([key]) => key)
  if (flags.length > 0) notes.push(`judge flags: ${flags.join(', ')}`)
  return notes
}

function usageSection(
  info: BatchInfo,
  entries: readonly LedgerEntry[],
): string[] {
  const usage = usageFromLedger(entries, info.dir)
  const n = (value: number) => value.toLocaleString('en-US')
  return [
    '',
    '## OpenAI usage (this batch, from the API usage fields)',
    '',
    '| Model | Calls | Input | Cached input | Output | Reasoning | Cost |',
    '|---|---|---|---|---|---|---|',
    ...usage.map(
      (total) =>
        `| ${total.model} | ${total.calls} | ${n(total.inputTokens)} | ${n(total.cachedInputTokens)} | ${n(total.outputTokens)} | ${n(total.reasoningTokens)} | ${money(total.usd)} |`,
    ),
    ...(usage.length === 0 ? ['| (none) | 0 | 0 | 0 | 0 | 0 | $0 |'] : []),
    '',
    priceLine(info.model.id, info.model.price),
    // A judge that is the agent's own model has the same prices: one line, not two.
    ...(info.judge && info.judge.id !== info.model.id
      ? [priceLine(info.judge.id, info.judge.price)]
      : []),
  ]
}

export function renderReport(
  info: BatchInfo,
  results: AttemptResult[],
  ledger: {
    entries: readonly LedgerEntry[]
    spentUsd: number
    attempts: number
  },
): string {
  const notes = results.flatMap((result) => {
    const list = attemptNotes(result)
    return list.length > 0
      ? [`- ${result.task} Jev ${result.arm}: ${list.join('; ')}`]
      : []
  })
  return [
    ...header(info),
    '| Task | Jev | End | Score | Items met | Steps | Helper calls (stops) | Seconds | Cost | Block check |',
    '|---|---|---|---|---|---|---|---|---|---|',
    ...results.map(attemptRow),
    '',
    ...notes,
    ...usageSection(info, ledger.entries),
    '',
    `Ledger: ${money(ledger.spentUsd)} spent of the ${money(info.capUsd)} cap; ${ledger.attempts} of ${info.maxRuns} full task runs used (all invocations).`,
    '',
    `Left out of this slice: ${LEFT_OUT.join('; ')}.`,
    '',
  ].join('\n')
}
