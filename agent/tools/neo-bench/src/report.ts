/** Markdown rendering of a RunReport. JSON is written unchanged beside it. */

import type { MemorySummary } from './memory'
import type { RunReport, ScenarioResult } from './runner'

function fmt(value: number, digits = 1): string {
  if (!Number.isFinite(value)) return 'n/a'
  return value.toFixed(digits)
}

function fmtMiB(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 'n/a'
  return (value / (1024 * 1024)).toFixed(1)
}

function fmtCount(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 'n/a'
  return String(Math.round(value))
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
    `- Mode: ${report.mode.runs} measured runs, ${report.mode.warmup} warmup, ${report.mode.cold ? 'cold (fresh setup each iteration)' : 'warm (setup once)'}, ${report.mode.noBrowser ? 'no-browser (skips browser scenarios)' : 'browser scenarios on'}, concurrency ${report.mode.concurrency}${report.mode.parallel ? `, parallel sweep levels ${report.mode.parallel.levels.join('/')} (${report.mode.parallel.iterationsPerLevel} iterations per level)` : ''}`,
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

  if (report.scenarios.length > 0) {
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
  }

  if (report.parallel) {
    const parallel = report.parallel
    push('## Parallel concurrency sweep')
    push()
    push(
      `Each level runs a fixed **${parallel.iterationsPerLevel} scenario iterations** across **N independent MCP clients** (one handshake and its own task/page work per client), so total work per level is identical and wall time / throughput / latency compare directly. Wall time starts after client handshakes and covers only measured iterations. Per-call latency is client-side across every call at that level; throughput is completed tool calls per second. \`speedup\` and latency overhead compare each level with the concurrency-1 reference for the same fixed iteration count; \`efficiency\` is speedup / N (100% = ideal linear scaling); \`wall saved\` is the wall-time reduction vs sequential.`,
    )
    push()
    push('| Group | Scenario | Calls/iter | Steps | Status |')
    push('|---|---|---:|---|---|')
    for (const scenario of parallel.scenarios) {
      const status =
        scenario.status === 'ok'
          ? 'ok'
          : scenario.status === 'failed'
            ? `FAILED${scenario.reason ? `: ${scenario.reason}` : ''}`
            : `skipped (${scenario.reason ?? 'skipped'})`
      push(
        `| ${scenario.group} | \`${scenario.id}\` | ${scenario.callsPerIteration} | ${scenario.steps.join(' -> ')} | ${status} |`,
      )
    }
    push()
    for (const scenario of parallel.scenarios) {
      push(`### \`${scenario.id}\` — ${scenario.title}`)
      push()
      push(scenario.description)
      if (scenario.note) push()
      if (scenario.note) push(scenario.note)
      push()
      if (scenario.levels.length === 0) {
        if (scenario.reason) {
          push(`Result: **${scenario.status}** — ${scenario.reason}`)
          push()
        }
        continue
      }
      push(
        '| N | Workers | Iters | Calls | wall ms | ops/sec | p50 ms | p95 ms | p99 ms | mean ms | errors | failed calls | speedup | efficiency | latency overhead | wall saved |',
      )
      push('|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
      for (const level of scenario.levels) {
        const vs = level.vsSequential
        push(
          `| ${level.concurrency} | ${level.workerWallMs.length} | ${level.iterations} | ${level.calls} | ${fmt(level.wallMs)} | ${fmt(level.throughput, 1)} | ${fmt(level.latency.p50)} | ${fmt(level.latency.p95)} | ${fmt(level.latency.p99)} | ${fmt(level.latency.mean)} | ${level.errors} | ${level.failedCalls} | ${vs ? `${fmt(vs.throughputSpeedup, 2)}x` : 'n/a'} | ${vs ? `${fmt(vs.parallelEfficiencyPct, 1)}%` : 'n/a'} | ${vs ? `${fmt(vs.latencyOverheadPct, 1)}%` : 'n/a'} | ${vs ? `${fmt(vs.wallSavingsPct, 1)}%` : 'n/a'} |`,
        )
      }
      push()
      if (scenario.sequentialBaseline) {
        const base = scenario.sequentialBaseline
        push(
          `Sequential reference (not a requested level): ${base.iterations} iterations, wall ${fmt(base.wallMs)} ms, ${fmt(base.throughput, 1)} ops/sec, p50 ${fmt(base.latency.p50)} ms.`,
        )
        push()
      }
      const withOps = scenario.levels.filter((level) => level.serverOps)
      if (withOps.length > 0) {
        push('| N | sample runs | server run ms | client calls ms | client-side overhead ms | operations total ms |')
        push('|---:|---:|---:|---:|---:|---:|')
        for (const level of withOps) {
          const ops = level.serverOps!
          push(
            `| ${level.concurrency} | ${ops.runs} | ${fmt(ops.durationMs)} | ${fmt(ops.serverVsClient.clientCallMs)} | ${fmt(ops.serverVsClient.overheadMs)} (${fmt(ops.serverVsClient.overheadPct)}%) | ${fmt(ops.operationMs)} |`,
          )
        }
        push()
        for (const level of withOps) {
          const ops = level.serverOps!
          push(`#### \`${scenario.id}\` N=${level.concurrency} operations (sample)`)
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
      const levelErrors = scenario.levels.filter((level) => level.errorSamples && level.errorSamples.length > 0)
      if (levelErrors.length > 0) {
        push('Error samples:')
        push()
        for (const level of levelErrors) {
          for (const sample of level.errorSamples ?? []) {
            push(`- N=${level.concurrency}: ${sample}`)
          }
        }
        push()
      }
    }
  }

  const scenarioMemory = report.scenarios.filter(
    (result): result is ScenarioResult & { memory: MemorySummary } => result.memory !== undefined,
  )
  const parallelMemory = (report.parallel?.scenarios ?? []).flatMap((scenario) =>
    scenario.levels
      .filter((level) => level.memory !== undefined)
      .map((level) => ({ scenarioId: scenario.id, level, memory: level.memory as MemorySummary })),
  )
  if (report.memory || scenarioMemory.length > 0 || parallelMemory.length > 0) {
    push('## Memory')
    push()
    if (report.memory) {
      const m = report.memory
      push(
        `- Memory windows: ${m.sampled} sampled; max peak RSS ${fmtMiB(m.maxPeakRssBytes)} MiB (max delta ${fmtMiB(m.maxDeltaRssBytes)} MiB); max peak cgroup ${fmtMiB(m.maxPeakCgroupBytes)} MiB; max JS heap active/ready ${fmtMiB(m.maxJsHeapActiveBytes)}/${fmtMiB(m.maxJsHeapReadyBytes)} MiB; max queue peak runs queued/confirm/holder ${fmtCount(m.maxJsRunsQueuedPeak)}/${fmtCount(m.maxConfirmQueuePeak)}/${fmtCount(m.maxHolderFeedPeak)}; max pressure state ${fmtCount(m.maxPressureStatePeak)}; refused busy/oom ${m.totalRunsRefusedBusy}/${m.totalRunsRefusedOom}; pressure transitions ${m.totalPressureTransitions}; errors ${m.totalErrors}.`,
      )
      push()
    }
    push(
      'Sampled by neo-bench-server off the request path and collected at scenario / level boundaries, so latency numbers above are unchanged. Byte columns are MiB (1 MiB = 1,048,576 bytes); pressure state is 0 normal, 1 watch, 2 pressure, 3 critical.',
    )
    push()
    if (scenarioMemory.length > 0) {
      push('### Memory by scenario')
      push()
      push(
        '| Scenario | samples | baseline RSS | peak RSS | delta RSS | peak cgroup | JS active peak | JS ready peak | queued peak | confirm peak | holder peak | pressure peak | refused busy/oom | transitions/errors |',
      )
      push('|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
      for (const result of scenarioMemory) {
        const m = result.memory
        push(
          `| \`${result.id}\` | ${m.samples} | ${fmtMiB(m.baselineRssBytes)} | ${fmtMiB(m.peakRssBytes)} | ${fmtMiB(m.deltaRssBytes)} | ${fmtMiB(m.peakCgroupBytes)} | ${fmtMiB(m.jsHeapActivePeakBytes)} | ${fmtMiB(m.jsHeapReadyPeakBytes)} | ${fmtCount(m.queuePeaks.jsRunsQueued)} | ${fmtCount(m.queuePeaks.confirmQueue)} | ${fmtCount(m.queuePeaks.holderFeed)} | ${fmtCount(m.pressureStatePeak)} | ${m.drops.runsRefusedBusy}/${m.drops.runsRefusedOom} | ${m.drops.pressureTransitions}/${m.drops.errorsTotal} |`,
        )
      }
      push()
    }
    if (parallelMemory.length > 0) {
      push('### Memory by parallel level')
      push()
      push(
        '| Scenario | N | samples | baseline RSS | peak RSS | delta RSS | peak cgroup | JS active peak | JS ready peak | queued peak | confirm peak | holder peak | pressure peak | refused busy/oom | transitions/errors |',
      )
      push('|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
      for (const entry of parallelMemory) {
        const m = entry.memory
        push(
          `| \`${entry.scenarioId}\` | ${entry.level.concurrency} | ${m.samples} | ${fmtMiB(m.baselineRssBytes)} | ${fmtMiB(m.peakRssBytes)} | ${fmtMiB(m.deltaRssBytes)} | ${fmtMiB(m.peakCgroupBytes)} | ${fmtMiB(m.jsHeapActivePeakBytes)} | ${fmtMiB(m.jsHeapReadyPeakBytes)} | ${fmtCount(m.queuePeaks.jsRunsQueued)} | ${fmtCount(m.queuePeaks.confirmQueue)} | ${fmtCount(m.queuePeaks.holderFeed)} | ${fmtCount(m.pressureStatePeak)} | ${m.drops.runsRefusedBusy}/${m.drops.runsRefusedOom} | ${m.drops.pressureTransitions}/${m.drops.errorsTotal} |`,
        )
      }
      push()
    }
  }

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

  const parallelScenarios = report.parallel?.scenarios ?? []
  const failed = [
    ...report.scenarios.filter((result) => result.status === 'failed'),
    ...parallelScenarios.filter((result) => result.status === 'failed'),
  ]
  const skipped = [
    ...report.scenarios.filter((result) => result.status === 'skipped' && !report.parallel),
    ...parallelScenarios.filter((result) => result.status === 'skipped'),
  ]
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
