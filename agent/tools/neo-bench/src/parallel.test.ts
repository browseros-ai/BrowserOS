import { describe, expect, test } from 'bun:test'

import { startMockServer } from './mock-server'
import { PARALLEL_SCENARIOS, runParallelSuite } from './parallel'
import { renderMarkdown } from './report'
import { runBench } from './runner'

describe('parallel scenario catalogue', () => {
  test('has unique ids, a promise-all workflow and browser scenarios', () => {
    const ids = PARALLEL_SCENARIOS.map((scenario) => scenario.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(ids).toContain('parallel.noop')
    expect(ids).toContain('parallel.promise_all_tasks')
    expect(PARALLEL_SCENARIOS.some((scenario) => scenario.needsBrowser)).toBe(true)
    for (const scenario of PARALLEL_SCENARIOS) {
      expect(scenario.group).toBe('parallel')
      expect(scenario.steps.length).toBeGreaterThan(0)
      expect(scenario.description.length).toBeGreaterThan(10)
    }
  })
})

describe('parallel sweep against the mock server', () => {
  test('measures fixed-iteration levels, throughput, latency and vs-sequential scaling', async () => {
    const mock = startMockServer({ latency: { baseMs: 6 } })
    try {
      const report = await runBench({
        url: mock.url,
        parallel: true,
        parallelLevels: [1, 2, 4],
        parallelIterations: 4,
        warmup: 0,
        noBrowser: true,
        only: ['parallel.noop'],
      })
      expect(report.scenarios).toEqual([])
      expect(report.mode.parallel).toEqual({ levels: [1, 2, 4], iterationsPerLevel: 4 })
      expect(report.totals).toEqual({ scenarios: 1, ok: 1, failed: 0, skipped: 0, calls: 12 })
      const parallel = report.parallel!
      expect(parallel.levels).toEqual([1, 2, 4])
      expect(parallel.iterationsPerLevel).toBe(4)
      expect(parallel.totals).toEqual({
        scenarios: 1,
        ok: 1,
        failed: 0,
        skipped: 0,
        calls: 12,
      })
      const scenario = parallel.scenarios[0]!
      expect(scenario.id).toBe('parallel.noop')
      expect(scenario.status).toBe('ok')
      expect(scenario.steps).toEqual(['noop'])
      expect(scenario.levels.map((level) => level.concurrency)).toEqual([1, 2, 4])
      for (const level of scenario.levels) {
        expect(level.iterations).toBe(4)
        expect(level.calls).toBe(4)
        expect(level.latency.n).toBe(4)
        expect(level.throughput).toBeGreaterThan(0)
        expect(level.errors).toBe(0)
        expect(level.failedCalls).toBe(0)
        expect(level.workerWallMs.length).toBe(level.concurrency)
        expect(level.vsSequential?.referenceConcurrency).toBe(1)
      }
      const seq = scenario.levels[0]!
      const four = scenario.levels[2]!
      expect(seq.vsSequential?.throughputSpeedup).toBe(1)
      expect(seq.vsSequential?.latencyOverheadPct).toBe(0)
      expect(four.vsSequential?.throughputSpeedup).toBeGreaterThan(1.2)
      expect(four.vsSequential?.wallSavingsPct).toBeGreaterThan(0)
      // The mock Bun.serve processes concurrent tool calls in flight at once.
      expect(mock.maxConcurrent).toBeGreaterThanOrEqual(2)
    } finally {
      await mock.stop()
    }
  })

  test('Promise.all script scenario runs inside one tool call per iteration', async () => {
    const mock = startMockServer({ latency: { baseMs: 2 } })
    try {
      const report = await runBench({
        url: mock.url,
        protocol: 'modern',
        parallel: true,
        parallelLevels: [1, 4],
        parallelIterations: 2,
        warmup: 0,
        noBrowser: true,
        only: ['parallel.promise_all_tasks'],
      })
      const scenario = report.parallel!.scenarios[0]!
      expect(scenario.status).toBe('ok')
      for (const level of scenario.levels) {
        expect(level.calls).toBe(level.iterations)
        expect(level.iterations).toBe(2)
      }
      const body = mock.bodies.find(
        (entry) =>
          entry.method === 'tools/call' &&
          typeof (entry.params as { arguments?: { code?: string } })?.arguments?.code === 'string',
      )
      const code = (body?.params as { arguments?: { code?: string } } | undefined)?.arguments?.code
      expect(code).toContain('Promise.all')
    } finally {
      await mock.stop()
    }
  })

  test('skips browser parallel scenarios with noBrowser', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        parallel: true,
        parallelLevels: [1, 2],
        parallelIterations: 2,
        warmup: 0,
        noBrowser: true,
        only: ['parallel.newpage'],
      })
      expect(report.totals).toEqual({ scenarios: 1, ok: 0, failed: 0, skipped: 1, calls: 0 })
      const scenario = report.parallel!.scenarios[0]!
      expect(scenario.status).toBe('skipped')
      expect(scenario.reason).toContain('--no-browser')
      expect(scenario.levels).toEqual([])
    } finally {
      await mock.stop()
    }
  })

  test('counts failed iterations, calls and error samples', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.5 } })
    try {
      // Use a custom always-failing scenario through the exported suite function.
      const failing = [
        {
          id: 'parallel.failing',
          group: 'parallel' as const,
          title: 'Failing script',
          description: 'Throws on every iteration to exercise error accounting.',
          steps: [{ label: 'throw', code: `throw new Error('parallel boom')` }],
        },
      ]
      const failed = await runParallelSuite(
        {
          url: mock.url,
          protocol: 'modern',
          levels: [1, 2],
          iterations: 3,
          warmup: 0,
          noBrowser: true,
        },
        failing,
      )
      expect(failed.totals).toEqual({ scenarios: 1, ok: 0, failed: 1, skipped: 0, calls: 6 })
      const scenario = failed.scenarios[0]!
      expect(scenario.status).toBe('failed')
      expect(scenario.reason).toContain('script_error')
      for (const level of scenario.levels) {
        expect(level.errors).toBe(3)
        expect(level.failedCalls).toBe(3)
        expect(level.errorSamples?.[0]).toContain('script_error')
      }
    } finally {
      await mock.stop()
    }
  })

  test('renderMarkdown adds the parallel section and preserves old sections', async () => {
    const mock = startMockServer({ latency: { baseMs: 1 } })
    try {
      const report = await runBench({
        url: mock.url,
        parallel: true,
        parallelLevels: [1, 2],
        parallelIterations: 2,
        warmup: 0,
        noBrowser: true,
        only: ['parallel.noop', 'parallel.newpage'],
      })
      const markdown = renderMarkdown(report, { mock: true, label: 'parallel test' })
      expect(markdown).toContain('# neo-bench report: parallel test')
      expect(markdown).toContain('Synthetic mock server')
      expect(markdown).toContain('## Parallel concurrency sweep')
      expect(markdown).toContain('`parallel.noop` — Concurrent empty scripts')
      expect(markdown).toContain('| 2 | 2 | 2 | 2 |')
      expect(markdown).toContain('skipped `parallel.newpage`')
      expect(markdown).not.toContain('## Latency by scenario')
    } finally {
      await mock.stop()
    }
  })

  test('old scenario reports keep their shape without a parallel section', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['transport.noop'],
      })
      expect(report.parallel).toBeUndefined()
      expect(report.mode.parallel).toBeUndefined()
      expect(report.mode.concurrency).toBe(1)
      const markdown = renderMarkdown(report)
      expect(markdown).not.toContain('## Parallel concurrency sweep')
    } finally {
      await mock.stop()
    }
  })
})
