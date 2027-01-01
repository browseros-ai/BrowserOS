import { describe, expect, test } from 'bun:test'

import {
  collectMemoryWindow,
  type MemoryResponse,
  resetMemoryWindow,
  rollupMemorySummary,
  summarizeMemoryResponse,
} from './memory'
import { startMockServer } from './mock-server'
import { renderMarkdown } from './report'
import { runBench } from './runner'
import { SCENARIOS } from './scenarios'

const MiB = 1024 * 1024

function memoryResponse(): MemoryResponse {
  return {
    now: {
      rssBytes: 130 * MiB,
      metricsOk: true,
    },
    window: {
      samples: 12,
      elapsedMs: 850,
      baseline: {
        rssBytes: 100 * MiB,
        vmHwmBytes: 101 * MiB,
        cgroupCurrentBytes: 120 * MiB,
        cgroupAvailable: true,
        smapsAvailable: true,
        metricsOk: true,
        jsHeapActiveBytes: 1 * MiB,
        jsHeapReadyBytes: 2 * MiB,
        memoryLimitBytes: 1024 * MiB,
      },
      peak: {
        rssBytes: 130 * MiB,
        vmHwmBytes: 140 * MiB,
        anonBytes: 90 * MiB,
        fileBytes: 40 * MiB,
        threads: 20,
        fds: 100,
        pssBytes: 110 * MiB,
        smapsAnonymousBytes: 88 * MiB,
        privateDirtyBytes: 70 * MiB,
        cgroupCurrentBytes: 150 * MiB,
        cgroupPeakBytes: 160 * MiB,
        cgroupAvailable: true,
        smapsAvailable: true,
        metricsOk: true,
        jsHeapReadyBytes: 5 * MiB,
        jsHeapActiveBytes: 34 * MiB,
        jsRealmsReady: 2,
        jsRealmsActive: 3,
        jsPoolTarget: 4,
        jsRunsActive: 3,
        jsRunsQueued: 4,
        pressureState: 2,
        memoryLimitBytes: 1024 * MiB,
        holderFeedDepth: 5,
        confirmQueueDepth: 2,
        requestLedgerEntries: 7,
        tabRegistryTabs: 9,
        traceSqlitePoolConnections: 4,
      },
      delta: { rssBytes: 30 * MiB },
      counters: {
        baseline: { runsAdmitted: 10, pressureTransitions: 1, errorsTotal: 1 },
        now: {
          runsAdmitted: 20,
          runsRefusedBusy: 3,
          runsRefusedOom: 0,
          pressureTransitions: 2,
          errorsTotal: 3,
        },
        delta: {
          runsAdmitted: 10,
          runsRefusedBusy: 3,
          runsRefusedOom: 0,
          pressureTransitions: 1,
          errorsTotal: 2,
        },
      },
    },
  }
}

describe('memory response summarization', () => {
  test('extracts baseline, peak, delta, queue peaks and dropped counters', () => {
    const summary = summarizeMemoryResponse(memoryResponse())
    expect(summary).toBeDefined()
    expect(summary?.samples).toBe(12)
    expect(summary?.elapsedMs).toBe(850)
    expect(summary?.baselineRssBytes).toBe(100 * MiB)
    expect(summary?.peakRssBytes).toBe(130 * MiB)
    expect(summary?.deltaRssBytes).toBe(30 * MiB)
    expect(summary?.peakVmHwmBytes).toBe(140 * MiB)
    expect(summary?.peakPssBytes).toBe(110 * MiB)
    expect(summary?.baselineCgroupBytes).toBe(120 * MiB)
    expect(summary?.peakCgroupBytes).toBe(150 * MiB)
    expect(summary?.peakCgroupPeakBytes).toBe(160 * MiB)
    expect(summary?.jsHeapActivePeakBytes).toBe(34 * MiB)
    expect(summary?.jsHeapReadyPeakBytes).toBe(5 * MiB)
    expect(summary?.queuePeaks).toEqual({
      jsRunsQueued: 4,
      confirmQueue: 2,
      holderFeed: 5,
      requestLedger: 7,
    })
    expect(summary?.drops).toEqual({
      runsRefusedBusy: 3,
      runsRefusedOom: 0,
      pressureTransitions: 1,
      errorsTotal: 2,
    })
    expect(summary?.pressureStatePeak).toBe(2)
    expect(summary?.metricsOk).toBe(true)
    expect(summary?.cgroupAvailable).toBe(true)
    expect(summary?.smapsAvailable).toBe(true)
  })

  test('returns undefined when the window or snapshots are missing', () => {
    expect(summarizeMemoryResponse({})).toBeUndefined()
    expect(summarizeMemoryResponse({ window: { samples: 2 } })).toBeUndefined()
    expect(
      summarizeMemoryResponse({ window: { baseline: { rssBytes: 1 }, peak: { rssBytes: 2 } } })
        ?.deltaRssBytes,
    ).toBe(1)
  })

  test('rolls up the maximum peaks and total refusal counters', () => {
    const first = summarizeMemoryResponse(memoryResponse())!
    const second = summarizeMemoryResponse({
      window: {
        samples: 4,
        baseline: { rssBytes: 200 * MiB },
        peak: {
          rssBytes: 260 * MiB,
          cgroupCurrentBytes: 300 * MiB,
          jsHeapActiveBytes: 12 * MiB,
          jsHeapReadyBytes: 8 * MiB,
          jsRunsQueued: 9,
          confirmQueueDepth: 3,
          holderFeedDepth: 1,
          pressureState: 1,
        },
        counters: { delta: { runsRefusedBusy: 1, runsRefusedOom: 4 } },
      },
    })!
    const rollup = rollupMemorySummary([first, undefined, second])
    expect(rollup).toBeDefined()
    expect(rollup?.sampled).toBe(2)
    expect(rollup?.maxPeakRssBytes).toBe(260 * MiB)
    expect(rollup?.maxDeltaRssBytes).toBe(60 * MiB)
    expect(rollup?.maxPeakCgroupBytes).toBe(300 * MiB)
    expect(rollup?.maxJsHeapActiveBytes).toBe(34 * MiB)
    expect(rollup?.maxJsHeapReadyBytes).toBe(8 * MiB)
    expect(rollup?.maxJsRunsQueuedPeak).toBe(9)
    expect(rollup?.maxConfirmQueuePeak).toBe(3)
    expect(rollup?.maxPressureStatePeak).toBe(2)
    expect(rollup?.totalRunsRefusedBusy).toBe(4)
    expect(rollup?.totalRunsRefusedOom).toBe(4)
    expect(rollup?.totalPressureTransitions).toBe(1)
    expect(rollup?.totalErrors).toBe(2)
  })
})

describe('memory endpoint client', () => {
  test('resets the window and collects the server window', async () => {
    let resets = 0
    let reads = 0
    const server = Bun.serve({
      port: 0,
      fetch(request) {
        const url = new URL(request.url)
        if (url.pathname === '/memory/reset' && request.method === 'POST') {
          resets += 1
          return Response.json({ reset: true, window: memoryResponse().window })
        }
        if (url.pathname === '/memory') {
          reads += 1
          return Response.json(memoryResponse())
        }
        return new Response('not found', { status: 404 })
      },
    })
    try {
      const memoryUrl = `http://127.0.0.1:${server.port}/memory`
      expect(await resetMemoryWindow(memoryUrl)).toBe(true)
      const summary = await collectMemoryWindow(memoryUrl)
      expect(summary?.peakRssBytes).toBe(130 * MiB)
      expect(resets).toBe(1)
      expect(reads).toBe(1)
      // A bare base URL is normalized to /memory as well.
      expect(await resetMemoryWindow(`http://127.0.0.1:${server.port}/`)).toBe(true)
      expect(resets).toBe(2)
    } finally {
      server.stop(true)
    }
  })

  test('failures are reported without throwing', async () => {
    const failing = Bun.serve({
      port: 0,
      fetch() {
        return new Response('error', { status: 503 })
      },
    })
    try {
      const url = `http://127.0.0.1:${failing.port}/memory`
      expect(await resetMemoryWindow(url)).toBe(false)
      expect(await collectMemoryWindow(url)).toBeUndefined()
    } finally {
      failing.stop(true)
    }
    expect(await resetMemoryWindow('http://127.0.0.1:1/memory')).toBe(false)
    expect(await collectMemoryWindow('http://127.0.0.1:1/memory')).toBeUndefined()
  })
})

describe('memory-only scenario catalogue', () => {
  test('memory stress scenarios are marked and excluded from baselines', () => {
    const memory = SCENARIOS.filter((scenario) => scenario.memoryOnly)
    expect(memory.length).toBeGreaterThanOrEqual(6)
    expect(memory.map((scenario) => scenario.id)).toContain('memory.alloc_peak')
    expect(memory.map((scenario) => scenario.id)).toContain('memory.dom_snapshot')
    expect(memory.every((scenario) => scenario.group === 'memory')).toBe(true)
    expect(memory.every((scenario) => scenario.note?.includes('Memory-only'))).toBe(true)
    expect(memory.every((scenario) => scenario.steps.length > 0)).toBe(true)
  })
})

describe('memory reporting in bench reports', () => {
  test('scenario runs carry memory and render a Markdown memory section', async () => {
    const memory = Bun.serve({
      port: 0,
      fetch(request) {
        const url = new URL(request.url)
        if (url.pathname === '/memory/reset' && request.method === 'POST') {
          return Response.json({ reset: true, window: memoryResponse().window })
        }
        if (url.pathname === '/memory') return Response.json(memoryResponse())
        return new Response('not found', { status: 404 })
      },
    })
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 2,
        warmup: 0,
        noBrowser: true,
        only: ['transport.noop', 'transport.result_1k'],
        memoryUrl: `http://127.0.0.1:${memory.port}/memory`,
      })
      expect(report.scenarios.length).toBe(2)
      for (const result of report.scenarios) {
        expect(result.memory?.peakRssBytes).toBe(130 * MiB)
        expect(result.memory?.queuePeaks.jsRunsQueued).toBe(4)
        expect(result.memory?.drops.runsRefusedBusy).toBe(3)
      }
      expect(report.memory?.sampled).toBe(2)
      expect(report.memory?.maxPeakRssBytes).toBe(130 * MiB)
      const markdown = renderMarkdown(report)
      expect(markdown).toContain('## Memory')
      expect(markdown).toContain('### Memory by scenario')
      expect(markdown).toContain('`transport.noop`')
      expect(markdown).toContain('130.0')
      expect(markdown).toContain('Memory windows: 2 sampled')
    } finally {
      await mock.stop()
      memory.stop(true)
    }
  })

  test('parallel levels carry memory and render a Markdown memory-by-level table', async () => {
    let resets = 0
    let reads = 0
    const memory = Bun.serve({
      port: 0,
      fetch(request) {
        const url = new URL(request.url)
        if (url.pathname === '/memory/reset' && request.method === 'POST') {
          resets += 1
          return Response.json({ reset: true, window: memoryResponse().window })
        }
        if (url.pathname === '/memory') {
          reads += 1
          return Response.json(memoryResponse())
        }
        return new Response('not found', { status: 404 })
      },
    })
    const mock = startMockServer({ latency: { baseMs: 2 } })
    try {
      const report = await runBench({
        url: mock.url,
        parallel: true,
        parallelLevels: [1, 2],
        parallelIterations: 2,
        warmup: 0,
        noBrowser: true,
        only: ['parallel.noop'],
        memoryUrl: `http://127.0.0.1:${memory.port}/memory`,
      })
      expect(report.parallel?.scenarios[0]?.levels.length).toBe(2)
      for (const level of report.parallel!.scenarios[0]!.levels) {
        expect(level.memory?.peakRssBytes).toBe(130 * MiB)
      }
      expect(resets).toBeGreaterThanOrEqual(2)
      expect(reads).toBeGreaterThanOrEqual(2)
      expect(report.memory?.sampled).toBe(2)
      const markdown = renderMarkdown(report)
      expect(markdown).toContain('## Memory')
      expect(markdown).toContain('### Memory by parallel level')
      expect(markdown).toContain('| `parallel.noop` | 1 |')
      expect(markdown).toContain('| `parallel.noop` | 2 |')
      // Latency tables and metrics stay intact.
      expect(report.parallel?.scenarios[0]?.status).toBe('ok')
      expect(report.parallel?.scenarios[0]?.levels[1]?.vsSequential).toBeDefined()
    } finally {
      await mock.stop()
      memory.stop(true)
    }
  })

  test('CLI rejects conflicting memory flags and documents them in help', () => {
    const help = Bun.spawnSync({
      cmd: ['bun', 'src/cli.ts', '--help'],
      stdout: 'pipe',
      stderr: 'pipe',
    })
    expect(help.exitCode).toBe(0)
    const helpText = new TextDecoder().decode(help.stdout)
    expect(helpText).toContain('--memory-url')
    expect(helpText).toContain('--memory-only')
    expect(helpText).toContain('--include-memory-only')

    const both = Bun.spawnSync({
      cmd: ['bun', 'src/cli.ts', '--memory-only', '--include-memory-only'],
      stdout: 'pipe',
      stderr: 'pipe',
    })
    expect(both.exitCode).toBe(2)
    expect(new TextDecoder().decode(both.stderr)).toContain('exclusive')

    const parallelOnly = Bun.spawnSync({
      cmd: ['bun', 'src/cli.ts', '--memory-only', '--parallel'],
      stdout: 'pipe',
      stderr: 'pipe',
    })
    expect(parallelOnly.exitCode).toBe(2)
    expect(new TextDecoder().decode(parallelOnly.stderr)).toContain('--parallel')

    const badUrl = Bun.spawnSync({
      cmd: ['bun', 'src/cli.ts', '--memory-url', 'not-a-url'],
      stdout: 'pipe',
      stderr: 'pipe',
    })
    expect(badUrl.exitCode).toBe(2)
    expect(new TextDecoder().decode(badUrl.stderr)).toContain('http(s) URL')
  })

  test('memory-only scenarios run only when requested', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const onlyMemory = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        memoryOnly: true,
        only: ['memory.alloc_peak', 'transport.noop'],
      })
      expect(onlyMemory.scenarios.map((result) => result.id)).toEqual(['memory.alloc_peak'])
      expect(onlyMemory.scenarios[0]?.memoryOnly).toBe(true)
      expect(onlyMemory.scenarios[0]?.status).toBe('ok')

      const explicitOnly = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['memory.alloc_churn'],
      })
      expect(explicitOnly.scenarios.map((result) => result.id)).toEqual(['memory.alloc_churn'])

      const included = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        includeMemoryOnly: true,
        only: ['transport.noop', 'memory.alloc_peak'],
      })
      expect(included.scenarios.map((result) => result.id).sort()).toEqual([
        'memory.alloc_peak',
        'transport.noop',
      ])
      // Without any memoryUrl, no memory fields are invented.
      expect(included.memory).toBeUndefined()
      expect(included.scenarios.every((result) => result.memory === undefined)).toBe(true)
    } finally {
      await mock.stop()
    }
  })
})
