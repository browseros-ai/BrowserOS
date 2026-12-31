import { describe, expect, test } from 'bun:test'

import { startMockServer } from './mock-server'
import { renderMarkdown } from './report'
import { runBench, scenarioMatches } from './runner'
import { SCENARIOS } from './scenarios'

describe('scenarioMatches', () => {
  const scenario = SCENARIOS.find((candidate) => candidate.id === 'transport.noop')!

  test('matches everything when no filter is given', () => {
    expect(scenarioMatches(scenario, undefined)).toBe(true)
    expect(scenarioMatches(scenario, [])).toBe(true)
  })

  test('matches id, group prefix and substring', () => {
    expect(scenarioMatches(scenario, ['transport.noop'])).toBe(true)
    expect(scenarioMatches(scenario, ['transport'])).toBe(true)
    expect(scenarioMatches(scenario, ['transport.'])).toBe(true)
    expect(scenarioMatches(scenario, ['noop'])).toBe(true)
    expect(scenarioMatches(scenario, ['tabs'])).toBe(false)
  })

  test('scenario ids are unique and baseline links exist', () => {
    const ids = SCENARIOS.map((candidate) => candidate.id)
    expect(new Set(ids).size).toBe(ids.length)
    const idSet = new Set(ids)
    for (const candidate of SCENARIOS) {
      if (candidate.baseline) expect(idSet.has(candidate.baseline)).toBe(true)
    }
  })
})

describe('runBench against the mock server', () => {
  test('reports latency, per-step, token proxy and expected error scenarios', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 2,
        warmup: 1,
        noBrowser: true,
        only: ['transport.noop', 'transport.result_1k', 'transport.error', 'transport.tools_list'],
      })
      expect(report.totals).toEqual({ scenarios: 4, ok: 4, failed: 0, skipped: 0, calls: 8 })
      const byId = new Map(report.scenarios.map((result) => [result.id, result]))
      const noop = byId.get('transport.noop')!
      expect(noop.status).toBe('ok')
      expect(noop.iterations).toBe(2)
      expect(noop.latency.n).toBe(2)
      expect(noop.latency.p50).toBeGreaterThan(0)
      expect(noop.steps.map((step) => step.label)).toEqual(['noop'])
      expect(noop.tokens.meanValueChars).toBe(1)
      expect(noop.phase.bodyMs.n).toBe(2)

      const big = byId.get('transport.result_1k')!
      expect(big.tokens.meanValueChars).toBeGreaterThan(2000)
      expect(big.sample?.valueChars).toBe(big.tokens.meanValueChars)

      const err = byId.get('transport.error')!
      expect(err.status).toBe('ok')
      expect(err.expectedErrors).toBe(2)
      expect(err.errors).toBe(0)

      const tools = byId.get('transport.tools_list')!
      expect(tools.status).toBe('ok')
      expect(tools.tokens.meanValueChars).toBeGreaterThan(20)
      expect(tools.steps[0]?.label).toBe('tools_list')
      expect(report.handshake.toolName).toBe('run')
    } finally {
      await mock.stop()
    }
  })

  test('skips browser scenarios with noBrowser and marks them', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['tabs.open_close'],
      })
      expect(report.totals).toEqual({ scenarios: 1, ok: 0, failed: 0, skipped: 1, calls: 0 })
      expect(report.scenarios[0]?.status).toBe('skipped')
      expect(report.scenarios[0]?.reason).toContain('--no-browser')
    } finally {
      await mock.stop()
    }
  })

  test('setup scripts and saved variables feed subsequent steps', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['task.create_close', 'task.lookup_warm'],
      })
      expect(report.totals).toEqual({ scenarios: 2, ok: 2, failed: 0, skipped: 0, calls: 2 })
      const lookup = report.scenarios.find((result) => result.id === 'task.lookup_warm')!
      expect(lookup.status).toBe('ok')
      expect(lookup.callsPerIteration).toBe(1)
      expect(lookup.steps.map((step) => step.label)).toEqual(['lookup'])
      expect(lookup.setupMs).toBeGreaterThanOrEqual(0)
      expect(lookup.sample?.preview).toBe('0')
    } finally {
      await mock.stop()
    }
  })

  test('cold mode pays setup per iteration and reports no shared setup', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 2,
        warmup: 1,
        cold: true,
        noBrowser: true,
        only: ['task.create_close'],
      })
      const result = report.scenarios[0]!
      expect(result.status).toBe('ok')
      expect(report.mode.cold).toBe(true)
      expect(result.setupMs).toBeUndefined()
      expect(result.latency.n).toBe(2)
    } finally {
      await mock.stop()
    }
  })

  test('mock server with SSE replies drives the same report', async () => {
    const mock = startMockServer({ sse: true, latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        protocol: 'modern',
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['transport.noop'],
      })
      expect(report.scenarios[0]?.status).toBe('ok')
      expect(report.protocol).toBe('modern')
    } finally {
      await mock.stop()
    }
  })

  test('renderMarkdown contains banner, scenario table and skipped list', async () => {
    const mock = startMockServer({ latency: { baseMs: 0.2 } })
    try {
      const report = await runBench({
        url: mock.url,
        runs: 1,
        warmup: 0,
        noBrowser: true,
        only: ['transport.noop', 'tabs.open_close'],
      })
      const markdown = renderMarkdown(report, { mock: true, label: 'test run' })
      expect(markdown).toContain('# neo-bench report: test run')
      expect(markdown).toContain('Synthetic mock server')
      expect(markdown).toContain('| transport | `transport.noop` | 1 |')
      expect(markdown).toContain('## Per-step (client-side) breakdown')
      expect(markdown).toContain('| `transport.noop` | noop | 1 |')
      expect(markdown).toContain('## Failures and skipped scenarios')
      expect(markdown).toContain('skipped `tabs.open_close`')
    } finally {
      await mock.stop()
    }
  })
})
