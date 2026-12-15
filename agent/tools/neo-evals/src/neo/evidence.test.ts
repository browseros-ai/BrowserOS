import { afterEach, describe, expect, test } from 'bun:test'
import { mkdtemp, readdir, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { NeoDownError, type NeoRunLine } from '../types'
import {
  collectEvidence,
  type EvidenceSource,
  type LoggedRun,
} from './evidence'
import { HostApiError, HostUnreachableError, type RawRecord } from './host-api'

const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xd9])
const dirs: string[] = []
afterEach(async () => {
  for (const dir of dirs.splice(0))
    await rm(dir, { recursive: true, force: true })
})

async function taskDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'neo-evidence-'))
  dirs.push(dir)
  return dir
}

/** A record shaped like the host API's `Run`. */
function record(id: string, extra: Partial<RawRecord> = {}): RawRecord {
  return {
    id,
    status: 'ok',
    complete: true,
    operations: [
      {
        id: `${id}.1`,
        name: 'page.goto',
        hasScreenshot: true,
        page: { tabId: 1, url: 'https://shop.test/', title: '' },
      },
      {
        id: `${id}.2`,
        name: 'page.title',
        hasScreenshot: false,
        page: { tabId: 1, url: 'https://shop.test/', title: 'Shop' },
      },
      {
        id: `${id}.3`,
        name: 'locator.click',
        hasScreenshot: true,
        page: { tabId: 1, url: 'https://shop.test/cart', title: 'Cart' },
      },
      {
        id: `${id}.4`,
        name: 'page.title',
        hasScreenshot: false,
        page: { tabId: 1, url: 'https://shop.test/', title: 'Shop' },
      },
      { id: `${id}.5`, name: 'neo.cdp', hasScreenshot: false },
    ],
    ...extra,
  }
}

function source(
  overrides: Partial<EvidenceSource> & {
    records?: Record<string, RawRecord>
  } = {},
): EvidenceSource {
  return {
    settings: async () => ({}),
    runRecord: async (runId) => {
      const found = overrides.records?.[runId]
      if (!found) throw new HostApiError(`GET /v1/runs/${runId}: HTTP 404`, 404)
      return found
    },
    runIdForRequest: async () => null,
    screenshot: async () => JPEG,
    download: async () => new Uint8Array([1, 2, 3]),
    ...overrides,
  }
}

async function lines(dir: string): Promise<NeoRunLine[]> {
  const text = await readFile(join(dir, 'neo-runs.jsonl'), 'utf8')
  return text.trim() === ''
    ? []
    : text
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line) as NeoRunLine)
}

const run = (
  step: number,
  runId: string | null,
  by: 'harness' | 'model' = 'model',
): LoggedRun => ({
  step,
  by,
  requestId: `req-${step}`,
  runId,
})

describe('collectEvidence', () => {
  test('one line per run in step order, with pages, saved screenshots, downloads and the raw record', async () => {
    const dir = await taskDir()
    const downloads = [
      {
        index: 0,
        suggestedFilename: 'quote.pdf',
        state: 'completed',
        size: 3,
        url: 'https://shop.test/q',
      },
      {
        index: 1,
        suggestedFilename: 'big.zip',
        state: 'in_progress',
        url: 'https://shop.test/z',
      },
    ]
    const records = {
      'run-a': record('run-a'),
      'run-b': record('run-b', { status: 'error', downloads }),
    }
    const summary = await collectEvidence(
      source({ records }),
      [run(1, 'run-b'), run(0, 'run-a', 'harness')],
      dir,
      'cmub-042',
    )

    expect(summary).toEqual({ runs: 2, missingRecords: 0, missingFiles: 0 })
    const [first, second] = await lines(dir)
    expect(first).toMatchObject({
      kind: 'run',
      step: 0,
      by: 'harness',
      runId: 'run-a',
      status: 'ok',
      complete: true,
    })
    if (first?.kind !== 'run' || second?.kind !== 'run')
      throw new Error('expected run lines')
    expect(first.pages).toEqual([
      { url: 'https://shop.test/', title: '' },
      { url: 'https://shop.test/', title: 'Shop' },
      { url: 'https://shop.test/cart', title: 'Cart' },
    ])
    expect(first.screenshots).toEqual([
      {
        file: 'screenshots/000-01-run-a.1.jpg',
        operationId: 'run-a.1',
        url: 'https://shop.test/',
        title: '',
      },
      {
        file: 'screenshots/000-02-run-a.3.jpg',
        operationId: 'run-a.3',
        url: 'https://shop.test/cart',
        title: 'Cart',
      },
    ])
    expect(first.raw).toEqual(records['run-a'])
    expect(second.status).toBe('error')
    expect(second.downloads).toEqual([
      {
        name: 'quote.pdf',
        url: 'https://shop.test/q',
        size: 3,
        file: 'downloads/001-0-quote.pdf',
      },
      { name: 'big.zip', url: 'https://shop.test/z', size: 0, file: null },
    ])
    expect((await readdir(join(dir, 'screenshots'))).sort()).toEqual([
      '000-01-run-a.1.jpg',
      '000-02-run-a.3.jpg',
      '001-01-run-b.1.jpg',
      '001-02-run-b.3.jpg',
    ])
    expect(
      new Uint8Array(
        await Bun.file(
          join(dir, 'screenshots/000-01-run-a.1.jpg'),
        ).arrayBuffer(),
      ),
    ).toEqual(JPEG)
    expect(await readdir(join(dir, 'downloads'))).toEqual(['001-0-quote.pdf'])
  })

  test('a record that cannot be read becomes a missing line, never an error', async () => {
    const dir = await taskDir()
    const summary = await collectEvidence(
      source({
        records: { 'run-a': record('run-a') },
        runRecord: async (runId) => {
          if (runId === 'run-b')
            throw new HostApiError(
              'GET /v1/runs/run-b: HTTP 500 trace_unavailable',
              500,
            )
          return record(runId)
        },
      }),
      [run(1, 'run-a'), run(2, 'run-b')],
      dir,
      'cmub-042',
    )
    expect(summary).toEqual({ runs: 2, missingRecords: 1, missingFiles: 0 })
    expect((await lines(dir))[1]).toEqual({
      kind: 'missing',
      step: 2,
      by: 'model',
      runId: 'run-b',
      error: 'GET /v1/runs/run-b: HTTP 500 trace_unavailable',
    })
  })

  test('files Neo lists but cannot hand over are listed in missingFiles', async () => {
    const dir = await taskDir()
    const downloads = [
      {
        index: 0,
        suggestedFilename: '../../etc/passwd',
        state: 'completed',
        size: 9,
      },
    ]
    await collectEvidence(
      source({
        records: { 'run-a': record('run-a', { downloads }) },
        screenshot: async (id) => (id === 'run-a.3' ? null : JPEG),
        download: async () => {
          throw new HostApiError('GET download: HTTP 500', 500)
        },
      }),
      [run(1, 'run-a')],
      dir,
      'cmub-042',
    ).then((summary) =>
      expect(summary).toEqual({ runs: 1, missingRecords: 0, missingFiles: 2 }),
    )
    const [line] = await lines(dir)
    if (line?.kind !== 'run') throw new Error('expected a run line')
    expect(line.missingFiles).toEqual([
      'screenshot run-a.3: Neo has no such file',
      'download 0 (../../etc/passwd): GET download: HTTP 500',
    ])
    expect(line.screenshots.map((shot) => shot.operationId)).toEqual([
      'run-a.1',
    ])
    expect(line.downloads).toEqual([
      { name: '../../etc/passwd', url: null, size: 9, file: null },
    ])
  })

  test('a download name cannot leave the downloads folder', async () => {
    const dir = await taskDir()
    const downloads = [
      {
        index: 0,
        suggestedFilename: '../../evil.sh',
        state: 'completed',
        size: 3,
      },
    ]
    await collectEvidence(
      source({ records: { 'run-a': record('run-a', { downloads }) } }),
      [run(4, 'run-a')],
      dir,
      't',
    )
    expect(await readdir(join(dir, 'downloads'))).toEqual(['004-0-_.._evil.sh'])
  })

  test('a run whose reply never came is found by its request id; one Neo never started is skipped', async () => {
    const dir = await taskDir()
    const asked: string[] = []
    const summary = await collectEvidence(
      source({
        records: { 'run-late': record('run-late') },
        runIdForRequest: async (requestId, taskId) => {
          asked.push(`${requestId}@${taskId}`)
          return requestId === 'req-5' ? 'run-late' : null
        },
      }),
      [run(5, null), run(6, null)],
      dir,
      'cmub-042',
    )
    expect(asked).toEqual(['req-5@cmub-042', 'req-6@cmub-042'])
    expect(summary.runs).toBe(1)
    expect((await lines(dir))[0]).toMatchObject({
      kind: 'run',
      step: 5,
      runId: 'run-late',
    })
  })

  test('a record Neo never finished is kept, marked incomplete', async () => {
    const dir = await taskDir()
    await collectEvidence(
      source({
        records: { r: record('r', { complete: false, status: 'running' }) },
      }),
      [run(1, 'r')],
      dir,
      't',
    )
    expect((await lines(dir))[0]).toMatchObject({
      kind: 'run',
      complete: false,
      status: 'running',
    })
  })

  test('a record Neo calls complete but did not keep whole is marked incomplete', async () => {
    const dir = await taskDir()
    const records = {
      gaps: record('gaps', { operationCount: 5, traceGaps: 2 }),
      interrupted: record('interrupted', {
        operationCount: 5,
        status: 'interrupted',
      }),
      restarted: record('restarted', {
        operationCount: 5,
        codeWithheld: 'unavailable',
      }),
      short: record('short', { operationCount: 7 }),
      whole: record('whole', { operationCount: 5, resultTruncated: true }),
    }
    await collectEvidence(
      source({ records }),
      Object.keys(records).map((id, step) => run(step, id)),
      dir,
      't',
    )
    expect(
      (await lines(dir)).map((line) => [
        line.runId,
        line.kind === 'run' && line.complete,
      ]),
    ).toEqual([
      ['gaps', false],
      ['interrupted', false],
      ['restarted', false],
      ['short', false],
      ['whole', true],
    ])
  })

  test('one unreachable read with Neo still answering is a missing line', async () => {
    const dir = await taskDir()
    const summary = await collectEvidence(
      source({
        runRecord: async () => {
          throw new HostUnreachableError('GET /v1/runs/r: socket closed')
        },
      }),
      [run(1, 'r')],
      dir,
      't',
    )
    expect(summary.missingRecords).toBe(1)
  })

  test('Neo unreachable as a whole throws NeoDownError, keeping the lines already read', async () => {
    const dir = await taskDir()
    let down = false
    const error = await collectEvidence(
      source({
        settings: async () => {
          if (down) throw new HostUnreachableError('connection refused')
          return {}
        },
        runRecord: async (runId) => {
          if (runId === 'r2') {
            down = true
            throw new HostUnreachableError(
              'GET /v1/runs/r2: connection refused',
            )
          }
          return record(runId)
        },
      }),
      [run(1, 'r1'), run(2, 'r2'), run(3, 'r3')],
      dir,
      't',
    ).catch((caught) => caught)
    expect(error).toBeInstanceOf(NeoDownError)
    expect((await lines(dir)).map((line) => line.runId)).toEqual(['r1'])
  })

  test('no runs still writes an empty neo-runs.jsonl', async () => {
    const dir = await taskDir()
    expect(await collectEvidence(source(), [], dir, 't')).toEqual({
      runs: 0,
      missingRecords: 0,
      missingFiles: 0,
    })
    expect(await readFile(join(dir, 'neo-runs.jsonl'), 'utf8')).toBe('')
  })
})
