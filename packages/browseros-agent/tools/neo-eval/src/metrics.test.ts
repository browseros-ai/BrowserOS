import { describe, expect, test } from 'bun:test'
import { attemptMetrics, summarizeEgress } from './metrics'
import type { Op, RunRecord } from './neo/trace'

function op(name: string, extra: Partial<Op> = {}): Op {
  return {
    id: crypto.randomUUID(),
    parentId: null,
    name,
    kind: 'builtin',
    effect: 'read',
    site: { line: 1, column: 1 },
    tabId: 1,
    page: { url: 'https://en.wikipedia.org/', title: 'Wikipedia' },
    args: null,
    result: null,
    argsTruncated: false,
    resultTruncated: false,
    outcome: 'ok',
    delivery: 'done',
    errorCode: null,
    hasScreenshot: false,
    internal: false,
    startedAt: 0,
    durationMs: 1,
    ...extra,
  }
}

function record(ops: Op[], result: unknown = null, status = 'ok'): RunRecord {
  return {
    id: crypto.randomUUID(),
    status,
    effects: 'none',
    complete: true,
    traceGaps: 0,
    startedAt: 0,
    endedAt: 1,
    hostData: null,
    result,
    ops,
    downloads: [],
  }
}

describe('attemptMetrics', () => {
  test("counts the model's helper calls, not a helper's own inner reads", () => {
    const find = op('neo.find')
    const records = [
      record([
        find,
        op('page.ariaSnapshot', { parentId: find.id, site: null }),
        op('neo.check'),
      ]),
      record(
        [op('locator.click', { effect: 'write', errorCode: 'covered' })],
        { stopped: { why: 'unsure' } },
        'ok',
      ),
      record([op('neo.find'), op('neo.stop')], null, 'error'),
    ]
    const metrics = attemptMetrics({
      turns: 4,
      steps: [
        { startedAt: 0, endedAt: 2_000 },
        { startedAt: 3_000, endedAt: 4_000 },
      ],
      records,
      modelLatenciesMs: [1_000, 1_500],
      modelStartedAt: 0,
      loopEndedAt: 10_000,
      screenshots: 3,
      missing: [{ what: 'run record' }, { what: 'screenshot' }],
      egress: { reached: [], refused: [] },
      usage: [],
    })
    expect(metrics.missingEvidence).toEqual({
      runRecords: 1,
      screenshots: 1,
      downloads: 0,
    })
    expect(metrics.helperCalls).toMatchObject({
      'neo.find': 2,
      'neo.check': 1,
      'neo.stop': 1,
    })
    expect(metrics.helperCallsTotal).toBe(4)
    expect(metrics.helperStops).toBe(1)
    expect(metrics.runStatuses).toEqual({ ok: 2, error: 1 })
    expect(metrics.errorCodes).toEqual({ covered: 1 })
    expect(metrics.writes).toBe(1)
    expect(metrics.seconds).toBe(10)
    expect(metrics.neoSeconds).toBe(3)
    expect(metrics.modelSeconds).toBe(2.5)
  })
})

describe('summarizeEgress', () => {
  test('groups the proxy log by host and decision', () => {
    const log = [
      '{"kind":"ready"}',
      '{"t":"x","kind":"connect","host":"en.wikipedia.org","port":443,"ip":"1.2.3.4","decision":"allowed","up":10,"down":100}',
      '{"t":"x","kind":"connect","host":"en.wikipedia.org","port":443,"ip":"1.2.3.4","decision":"allowed","up":5,"down":50}',
      '{"t":"x","kind":"http","host":"host.docker.internal","port":9200,"decision":"refused","reason":"denied host (.internal)"}',
      'not json',
    ].join('\n')
    const summary = summarizeEgress(log)
    expect(summary.reached).toEqual([
      {
        host: 'en.wikipedia.org',
        port: 443,
        connections: 2,
        up: 15,
        down: 150,
      },
    ])
    expect(summary.refused).toEqual([
      {
        host: 'host.docker.internal',
        port: 9200,
        reason: 'denied host (.internal)',
        count: 1,
      },
    ])
  })
})
