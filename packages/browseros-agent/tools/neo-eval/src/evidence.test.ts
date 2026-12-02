import { describe, expect, test } from 'bun:test'
import type { Step } from './benchmarks/benchmark'
import { gatherEvidence } from './evidence'
import type { NeoInstance } from './neo/docker-neo'
import type { Store } from './store'

/** A store that only remembers what it was asked to write. */
function fakeStore(written: string[]): Store {
  const remember = async (rel: string) => {
    written.push(rel)
  }
  return { json: remember, bytes: remember } as unknown as Store
}

/** Neo whose first run record and one screenshot fail to load. */
const neo = {
  host: {
    runRecord: async (runId: string) => {
      if (runId === 'run-1') throw new Error('host API: HTTP 503')
      return {
        id: runId,
        status: 'ok',
        complete: true,
        operations: [
          {
            id: 'op-a',
            name: 'page.goto',
            hasScreenshot: true,
            page: { url: 'https://example.com/', title: 'Example' },
          },
          { id: 'op-b', name: 'locator.click', hasScreenshot: true },
        ],
      }
    },
    screenshot: async (operationId: string) =>
      operationId === 'op-a' ? new Uint8Array([0xff, 0xd8]) : null,
    download: async () => null,
  },
} as unknown as NeoInstance

describe('gatherEvidence', () => {
  test('lists each piece of evidence Neo could not hand over, with its error', async () => {
    const written: string[] = []
    const steps = [
      { index: 1, runId: 'run-1' },
      { index: 2, runId: 'run-2' },
    ] as unknown as Step[]
    const evidence = await gatherEvidence(neo, steps, fakeStore(written))
    expect(evidence.missing).toEqual([
      {
        step: 1,
        runId: 'run-1',
        what: 'run record',
        error: 'host API: HTTP 503',
      },
      {
        step: 2,
        runId: 'run-2',
        what: 'screenshot',
        error: 'operation op-b: Neo has no such file',
      },
    ])
    expect(evidence.records).toHaveLength(1)
    expect(evidence.screenshots.map((shot) => shot.operationId)).toEqual([
      'op-a',
    ])
    expect(evidence.visitedUrls).toEqual(['https://example.com/'])
    expect(written).toEqual([
      'runs/002-run-2.json',
      'screenshots/002-01-op-a.jpg',
    ])
  })
})
