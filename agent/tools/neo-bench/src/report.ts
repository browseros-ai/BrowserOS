/** Markdown rendering of a RunReport. JSON is written unchanged beside it. */

import type { RunReport, ScenarioResult } from './runner'

function fmt(value: number, digits = 1): string {
  if (!Number.isFinite(value)) return 'n/a'
  return value.toFixed(digits)
}

function groupResults(results: ScenarioResult[]): Map<string, ScenarioResult[]> {
  const groups = new Map<string, ScenarioResult[]>()
  for (const result of results) {
    const list = groups.get(result.group) ?? []
    list.push(result)
    groups.set(result.group, list)
  }
  return groups
}

export interface MarkdownOptions {
  label?: string
  /** Add a banner saying the numbers came from the synthetic mock server. */
  mock?: boolean
  notes?: string
}

export function renderMarkdown(report: RunReport, options: MarkdownOptions = {}): string {
  const lines: string[] = []
  const push = (line = ''): void => {
    lines.push(line)
  }

  push(`# neo-bench report${options.label ? `: ${options.label}` : ''}`)
  push()
  if (options.mock) {
    push(
      '> **Synthetic mock server.** Every number below comes from `--mock`, a local stand-in with a simple latency model. It validates the harness and report shape only; it is not a measurement of BrowserOS.',
    )
    push()
  }
  push(`- URL: \`${report.url}\` (${report.protocol} protocol)`)
  push(`- Generated: ${report.timestamp}`)
  push(
    `- Mode: ${report.mode.runs} measured runs, ${report.mode.warmup} warmup, ${report.mode.cold ? 'cold (fresh setup each iteration)' : 'warm (setup once)'}, ${report.mode.noBrowser ? 'no-browser (skips browser scenarios)' : 'browser scenarios on'}, concurrency ${report.mode.concurrency}`,
  )
  push(`- Environment: bun ${report.environment.bun}, ${report.environment.platform}`)
  const h = report.handshake
  push(
    `- Handshake: initialize ${fmt(h.initializeMs)} ms, tools/list ${fmt(h.toolsListMs)} ms (${h.toolDescriptionChars} description chars), server ${h.serverVersion ?? 'n/a'}, protocol ${h.protocolVersion ?? 'n/a'}`,
  )
  push(
    `- Totals: ${report.totals.scenarios} scenarios, ${report.totals.ok} ok, ${report.totals.failed} failed, ${report.totals.skipped} skipped, ${report.totals.calls} measured calls`,
  )
  push()

  push('## Latency by scenario')
  push()
  push(
    'Iteration latency is the sum of every `run` call in one scenario iteration (chain scenarios have two calls). `value chars` is the JSON length returned to the model per iteration, a proxy for tokens read back.',
  )
  push()
  push(
    '| Group | Scenario | Calls/iter | p50 ms | p95 ms | p99 ms | mean ms | value chars | text chars | Status |',
  )
  push('|---|---|---:|---:|---:|---:|---:|---:|---:|---|')
  for (const result of report.scenarios) {
    const status =
      result.status === 'ok'
        ? 'ok'
        : result.status === 'failed'
          ? `FAILED (${result.errors}/${result.iterations})`
          : 'skipped'
    push(
      `| ${result.group} | \`${result.id}\` | ${result.callsPerIteration} | ${fmt(result.latency.p50)} | ${fmt(result.latency.p95)} | ${fmt(result.latency.p99)} | ${fmt(result.latency.mean)} | ${fmt(result.tokens.meanValueChars, 0)} | ${fmt(result.tokens.meanTextChars, 0)} | ${status} |`,
    )
  }
  push()

  const baselines = report.scenarios.filter((result) => result.baseline)
  if (baselines.length > 0) {
    push('## Round-trip savings (macro vs pre-macro chain)')
    push()
    push(
      'One MCP round trip saved eliminates the model turn and the tool-call overhead that goes with it, which is usually far larger than the transport milliseconds shown here. `ms saved` counts only the SDK-side time measured in this run.',
    )
    push()
    push(
      '| Macro | Baseline | Calls base -> macro | Calls saved | Median ms base -> macro | ms saved |',
    )
    push('|---|---|---:|---:|---:|---:|')
    for (const result of baselines) {
      const b = result.baseline!
      push(
        `| \`${result.id}\` | \`${b.baseline}\` | ${b.baselineCalls} -> ${b.calls} | ${b.callsSaved} (${fmt(b.callsSavedPct)}%) | ${fmt(b.baselineMedianMs)} -> ${fmt(b.medianMs)} | ${fmt(b.msSavedPct)}% |`,
      )
    }
    push()
  }

  const ok = report.scenarios.filter((result) => result.status === 'ok')
  if (ok.length > 0) {
    push('## Per-step (client-side) breakdown')
    push()
    push(
      'Each scenario iteration is broken into its script steps, i.e. the tool calls or phases a host pays for. Internal SDK operations are timed server-side under **Trace operation breakdown** below when a host API was supplied.',
    )
    push()
    push('| Scenario | Step | Samples | p50 ms | p95 ms | mean ms |')
    push('|---|---|---:|---:|---:|---:|')
    for (const result of ok) {
      if (result.steps.length === 0) continue
      for (const step of result.steps) {
        push(
          `| \`${result.id}\` | ${step.label} | ${step.calls} | ${fmt(step.summary.p50)} | ${fmt(step.summary.p95)} | ${fmt(step.summary.mean)} |`,
        )
      }
    }
    push()

    push('## Reply phase breakdown')
    push()
    push(
      'Mean milliseconds per call: request sent to response headers, headers to body read, body read to JSON parse.',
    )
    push()
    push('| Scenario | calls | headers ms | body ms | parse ms | reply bytes/iter |')
    push('|---|---:|---:|---:|---:|---:|')
    for (const result of ok) {
      push(
        `| \`${result.id}\` | ${result.latency.n} | ${fmt(result.phase.headersMs.mean)} | ${fmt(result.phase.bodyMs.mean)} | ${fmt(result.phase.parseMs.mean)} | ${fmt(result.tokens.meanBytes, 0)} |`,
      )
    }
    push()
  }

  const withOps = report.scenarios.filter((result) => result.serverOps)
  if (withOps.length > 0) {
    push('## Trace operation breakdown (host API)')
    push()
    push(
      'Client wall time vs the server run record (`endedAt - startedAt`) and the sum of operation durations by SDK method name, from `GET /v1/runs/{id}` for the last measured iteration. Nested operations (with a `parentId`) are counted inside their parents, so the operations total can exceed the run duration.',
    )
    push()
    push(
      '| Scenario | runs | server run ms | client calls ms | client-side overhead ms | operations total ms |',
    )
    push('|---|---:|---:|---:|---:|---:|')
    for (const result of withOps) {
      const ops = result.serverOps!
      push(
        `| \`${result.id}\` | ${ops.runs} | ${fmt(ops.durationMs)} | ${fmt(ops.serverVsClient.clientCallMs)} | ${fmt(ops.serverVsClient.overheadMs)} (${fmt(ops.serverVsClient.overheadPct)}%) | ${fmt(ops.operationMs)} |`,
      )
    }
    push()
    for (const result of withOps) {
      const ops = result.serverOps!
      push(`### \`${result.id}\` operations`)
      push()
      push('| Operation | Count | total ms | mean ms | max ms |')
      push('|---|---:|---:|---:|---:|')
      for (const op of ops.ops) {
        push(
          `| ${op.name} | ${op.count} | ${fmt(op.totalMs, 2)} | ${fmt(op.meanMs, 2)} | ${fmt(op.maxMs, 2)} |`,
        )
      }
      push()
    }
  }

  const failed = report.scenarios.filter((result) => result.status === 'failed')
  const skipped = report.scenarios.filter((result) => result.status === 'skipped')
  if (failed.length > 0 || skipped.length > 0) {
    push('## Failures and skipped scenarios')
    push()
    for (const result of failed) {
      push(`- **FAILED** \`${result.id}\`: ${result.reason ?? 'unknown'}`)
    }
    for (const result of skipped) {
      push(`- skipped \`${result.id}\`: ${result.reason ?? 'skipped'}`)
    }
    push()
  }

  if (options.notes) {
    push('## Notes')
    push()
    push(options.notes)
    push()
  }

  return lines.join('\n')
}
