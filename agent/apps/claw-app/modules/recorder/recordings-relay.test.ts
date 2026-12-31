import { describe, expect, it } from 'bun:test'
import type {
  NewRecordingBatch,
  RecordingOutbox,
  StoredRecordingBatch,
} from './recordings-outbox'
import {
  createRecordingsRelay,
  RECORDINGS_QUEUE_MAX_BYTES,
} from './recordings-relay'

const serverBaseUrl = 'http://127.0.0.1:9511'
const documentIds = {
  retrying: '33D25F3CF060E81B14070BC356FF1871',
  restart: '8395FF2EF4A1D8579F1917B3B54ADECE',
  oldSidecar: '9E84CDCAB8762569B5B109D125F60147',
  gap: 'A18F47A71C2B7DEF81230123456789AC',
  evicted: 'B18F47A71C2B7DEF81230123456789AD',
  retained: 'C18F47A71C2B7DEF81230123456789AE',
  oversized: 'D18F47A71C2B7DEF81230123456789AF',
} as const

function createMemoryOutbox(): RecordingOutbox & {
  batches: StoredRecordingBatch[]
  gaps: Map<string, string>
} {
  let sequence = 0
  let gapSequence = 0
  const batches: StoredRecordingBatch[] = []
  const gaps = new Map<string, string>()
  return {
    batches,
    gaps,
    async add(batch: NewRecordingBatch) {
      batches.push({ ...batch, sequence: ++sequence })
    },
    async list() {
      return [...batches].sort((left, right) => left.sequence - right.sequence)
    },
    async remove(batchId) {
      const index = batches.findIndex((batch) => batch.batchId === batchId)
      if (index !== -1) batches.splice(index, 1)
    },
    async markGap(documentId, tabId) {
      gaps.set(documentId, `${tabId.toString()}-${(++gapSequence).toString()}`)
    },
    async getGap(documentId) {
      const token = gaps.get(documentId)
      return token ? { documentId, tabId: 0, token } : undefined
    },
    async clearGap(documentId, token) {
      if (gaps.get(documentId) === token) gaps.delete(documentId)
    },
  }
}

interface FakeTimer {
  id: number
  at: number
  callback: () => void | Promise<void>
}

function createFakeClock() {
  let now = 0
  let nextTimerId = 1
  const timers: FakeTimer[] = []
  return {
    now: () => now,
    setTimeout(callback: () => void, delayMs: number) {
      const timer = { id: nextTimerId++, at: now + delayMs, callback }
      timers.push(timer)
      return timer.id as unknown as ReturnType<typeof globalThis.setTimeout>
    },
    clearTimeout(handle: ReturnType<typeof globalThis.setTimeout>) {
      const index = timers.findIndex((timer) => timer.id === Number(handle))
      if (index !== -1) timers.splice(index, 1)
    },
    async advanceBy(delayMs: number) {
      now += delayMs
      timers.sort((left, right) => left.at - right.at)
      const due = timers.splice(
        0,
        timers.findLastIndex((timer) => timer.at <= now) + 1,
      )
      for (const timer of due) await timer.callback()
    },
    pendingTimers: () => timers.length,
  }
}

function asRequest(
  input: Parameters<typeof globalThis.fetch>[0],
  init?: Parameters<typeof globalThis.fetch>[1],
): Request {
  return input instanceof Request ? input : new Request(input, init)
}

function requestHeader(request: Request, name: string): string {
  return request.headers.get(name) ?? ''
}

function systemResponse(version: number | null = 2, maxBytes = 4_194_304) {
  return Response.json({
    capabilities: {
      recordingIngestVersion: version ?? undefined,
      recordingIngestMaxBytes: maxBytes,
    },
  })
}

describe('createRecordingsRelay', () => {
  it('an empty batch acknowledges only after earlier document batches are durable', async () => {
    const outbox = createMemoryOutbox()
    const add = outbox.add
    let release: () => void = () => {}
    const persistence = new Promise<void>((resolve) => {
      release = resolve
    })
    let started: () => void = () => {}
    const writing = new Promise<void>((resolve) => {
      started = resolve
    })
    outbox.add = async (batch) => {
      if (batch.ndjson) {
        started()
        await persistence
      }
      await add(batch)
    }
    const delivered: string[] = []
    const relay = createRecordingsRelay({
      outbox,
      resolveServerBaseUrl: async () => serverBaseUrl,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        delivered.push(await request.text())
        return Response.json({ accepted: 0, stop: false })
      },
    })
    const tail = '{"ts":100,"type":3,"data":{}}'
    const posting = relay.post(7, documentIds.restart, tail)
    await writing
    let acknowledged = false
    const barrier = relay.post(7, documentIds.restart, '').then(() => {
      acknowledged = true
    })
    await Promise.resolve()
    expect(acknowledged).toBe(false)
    release()
    await Promise.all([posting, barrier])
    expect(delivered).toEqual([tail, ''])
    expect(outbox.batches).toEqual([])
    expect(outbox.gaps.size).toBe(0)
  })

  it('invokes fetch without a receiver so a queued batch reaches ingest', async () => {
    const outbox = createMemoryOutbox()
    const requests: Array<{
      url: string
      method: string
      body: string
      contentType: string
      tabId: string
      documentId: string
      batchId: string
      hasGap: string
    }> = []
    const receivers: unknown[] = []
    const ndjson =
      '{"timestamp":100,"type":2,"data":{"href":"https://example.com"}}'

    async function receiverSensitiveFetch(
      this: void,
      input: Parameters<typeof globalThis.fetch>[0],
      init?: Parameters<typeof globalThis.fetch>[1],
    ): Promise<Response> {
      receivers.push(this)
      if (this !== undefined) {
        throw new TypeError("Failed to execute 'fetch': Illegal invocation")
      }

      const request = asRequest(input, init)
      const url = request.url
      const headers = request.headers
      requests.push({
        url,
        method: request.method,
        body: await request.clone().text(),
        contentType: headers.get('content-type') ?? '',
        tabId: headers.get('x-recording-tab-id') ?? '',
        documentId: headers.get('x-recording-document-id') ?? '',
        batchId: headers.get('x-recording-batch-id') ?? '',
        hasGap: headers.get('x-recording-has-gap') ?? '',
      })
      if (url.endsWith('/api/v1/system')) return systemResponse()
      return Response.json({ accepted: 1 })
    }

    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: receiverSensitiveFetch,
      warn: () => {},
    })

    await relay.post(42, documentIds.retrying, ndjson, true)

    expect(requests).toHaveLength(2)
    expect(requests[0]).toMatchObject({
      url: `${serverBaseUrl}/api/v1/system`,
      method: 'GET',
    })
    expect(requests[1]).toMatchObject({
      url: `${serverBaseUrl}/api/v1/recordings/events`,
      method: 'POST',
      body: ndjson,
      contentType: 'application/x-ndjson',
      tabId: '42',
      documentId: documentIds.retrying,
      hasGap: 'true',
    })
    expect(requests[1]?.batchId).toBeString()
    expect(outbox.batches).toEqual([])
    expect(receivers).toEqual([undefined, undefined])
  })

  it('persists before delivery and retries stable document batches without tab discovery', async () => {
    const clock = createFakeClock()
    const outbox = createMemoryOutbox()
    const attempts: Array<{
      url: string
      body: string
      batchId: string
      tabId: string
      documentId: string
      sessionId: string
      pageId: string
      targetId: string
    }> = []
    let serverUp = false
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        const url = request.url
        if (url.endsWith('/api/v1/system')) return systemResponse()
        attempts.push({
          url,
          body: await request.clone().text(),
          batchId: requestHeader(request, 'X-Recording-Batch-Id'),
          tabId: requestHeader(request, 'X-Recording-Tab-Id'),
          documentId: requestHeader(request, 'X-Recording-Document-Id'),
          sessionId: requestHeader(request, 'X-Browser-Session-Id'),
          pageId: requestHeader(request, 'X-Recording-Page-Id'),
          targetId: requestHeader(request, 'X-Recording-Target-Id'),
        })
        if (!serverUp) throw new TypeError('connection refused')
        return Response.json({ accepted: 1 })
      },
      now: clock.now,
      setTimeout: clock.setTimeout,
      clearTimeout: clock.clearTimeout,
      warn: () => {},
    })

    await relay.post(42, documentIds.retrying, 'first')
    await relay.post(42, documentIds.retrying, 'second')

    expect(outbox.batches.map((batch) => batch.ndjson)).toEqual([
      'first',
      'second',
    ])
    expect(attempts.some(({ url }) => url.endsWith('/api/v1/tabs'))).toBe(false)
    const firstBatchId = outbox.batches[0]?.batchId
    expect(firstBatchId).toBeString()

    serverUp = true
    await clock.advanceBy(5_000)

    const successful = attempts.slice(-2)
    expect(successful.map(({ body }) => body)).toEqual(['first', 'second'])
    expect(successful[0]?.batchId).toBe(firstBatchId)
    expect(successful[0]).toMatchObject({
      url: `${serverBaseUrl}/api/v1/recordings/events`,
      tabId: '42',
      documentId: documentIds.retrying,
      sessionId: '',
      pageId: '',
      targetId: '',
    })
    expect(outbox.batches).toEqual([])
    expect(clock.pendingTimers()).toBe(0)
  })

  it('resumes the same durable batch after a background restart', async () => {
    const outbox = createMemoryOutbox()
    let firstAttemptId = ''
    const firstRelay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        firstAttemptId = requestHeader(request, 'X-Recording-Batch-Id')
        throw new TypeError('worker stopped')
      },
      setTimeout: () =>
        1 as unknown as ReturnType<typeof globalThis.setTimeout>,
      warn: () => {},
    })
    await firstRelay.post(7, documentIds.restart, 'persisted')

    let resumedId = ''
    const resumedRelay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        resumedId = requestHeader(request, 'X-Recording-Batch-Id')
        return Response.json({ accepted: 1 })
      },
      warn: () => {},
    })
    await resumedRelay.start()

    expect(resumedId).toBe(firstAttemptId)
    expect(outbox.batches).toEqual([])
  })

  it('keeps events until an older sidecar advertises ingest v2', async () => {
    const clock = createFakeClock()
    const outbox = createMemoryOutbox()
    let version: number | null = null
    const postedBodies: string[] = []
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) {
          return systemResponse(version)
        }
        postedBodies.push(await request.clone().text())
        return Response.json({ accepted: 1 })
      },
      now: clock.now,
      setTimeout: clock.setTimeout,
      clearTimeout: clock.clearTimeout,
      warn: () => {},
    })

    await relay.post(1, documentIds.oldSidecar, 'queued')
    expect(postedBodies).toEqual([])
    expect(outbox.batches).toHaveLength(1)

    version = 2
    await clock.advanceBy(60_000)

    expect(postedBodies).toEqual(['queued'])
    expect(outbox.batches).toEqual([])
  })

  it('sends durable gap metadata and requests a new checkpoint after ack', async () => {
    const outbox = createMemoryOutbox()
    const recoveredTabs: number[] = []
    let gapHeader = ''
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        gapHeader = requestHeader(request, 'X-Recording-Has-Gap')
        return Response.json({ accepted: 1 })
      },
      warn: () => {},
    })
    relay.onTabRecoveredAfterLoss((tabId) => recoveredTabs.push(tabId))

    await relay.post(12, documentIds.gap, 'checkpoint', true)

    expect(gapHeader).toBe('true')
    expect(outbox.gaps.has(documentIds.gap)).toBe(false)
    expect(recoveredTabs).toEqual([12])
  })

  it('signals a retired tab only when the server reports the session ended', async () => {
    const outbox = createMemoryOutbox()
    const retiredTabs: number[] = []
    let stop = false
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        return Response.json({ accepted: 1, stop })
      },
      warn: () => {},
    })
    relay.onTabRecordingRetired((tabId) => retiredTabs.push(tabId))

    await relay.post(19, documentIds.retrying, 'live')
    expect(retiredTabs).toEqual([])

    stop = true
    await relay.post(19, documentIds.retrying, 'ended')
    expect(retiredTabs).toEqual([19])
  })

  it('bounds the durable outbox and marks the evicted document incomplete', async () => {
    const outbox = createMemoryOutbox()
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        if (asRequest(input, init).url.endsWith('/api/v1/system')) {
          return systemResponse(null)
        }
        return Response.json({ accepted: 1 })
      },
      setTimeout: () =>
        1 as unknown as ReturnType<typeof globalThis.setTimeout>,
      warn: () => {},
    })

    const batchBytes = Math.floor(RECORDINGS_QUEUE_MAX_BYTES * 0.6)
    await relay.post(1, documentIds.evicted, 'a'.repeat(batchBytes))
    await relay.post(2, documentIds.retained, 'b'.repeat(batchBytes))

    expect(
      outbox.batches.reduce((sum, batch) => sum + batch.bytes, 0),
    ).toBeLessThanOrEqual(RECORDINGS_QUEUE_MAX_BYTES)
    expect(outbox.gaps.has(documentIds.evicted)).toBe(true)
    expect(
      outbox.batches.every((batch) => batch.documentId !== documentIds.evicted),
    ).toBe(true)
  })

  it('loads the outbox queue once and commits multi-line messages in one bulk write', async () => {
    const outbox = createMemoryOutbox()
    let listCalls = 0
    let addCalls = 0
    let addManyCalls = 0
    const list = outbox.list.bind(outbox)
    const add = outbox.add.bind(outbox)
    outbox.list = async () => {
      listCalls += 1
      return list()
    }
    outbox.add = async (batch) => {
      addCalls += 1
      await add(batch)
    }
    outbox.addMany = async (batches) => {
      addManyCalls += 1
      for (const batch of batches) await add(batch)
    }
    const relay = createRecordingsRelay({
      outbox,
      resolveServerBaseUrl: async () => serverBaseUrl,
      fetch: async (input, init) => {
        if (asRequest(input, init).url.endsWith('/api/v1/system')) {
          return systemResponse()
        }
        return Response.json({ accepted: 1 })
      },
      warn: () => {},
    })

    await relay.post(1, documentIds.retrying, '{"a":1}\n{"a":2}')
    await relay.post(1, documentIds.retrying, '{"a":3}')

    expect(listCalls).toBe(1)
    expect(addManyCalls).toBe(2)
    expect(addCalls).toBe(0)
    expect(outbox.batches).toEqual([])
  })

  it('caches durable gap reads per document until a gap mutation invalidates them', async () => {
    const outbox = createMemoryOutbox()
    let getGapCalls = 0
    const getGap = outbox.getGap.bind(outbox)
    outbox.getGap = async (documentId) => {
      getGapCalls += 1
      return getGap(documentId)
    }
    const gapHeaders: string[] = []
    const relay = createRecordingsRelay({
      outbox,
      resolveServerBaseUrl: async () => serverBaseUrl,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system')) return systemResponse()
        gapHeaders.push(requestHeader(request, 'X-Recording-Has-Gap'))
        return Response.json({ accepted: 1 })
      },
      warn: () => {},
    })

    await relay.post(3, documentIds.gap, 'one')
    await relay.post(3, documentIds.gap, 'two')
    expect(getGapCalls).toBe(1)
    expect(gapHeaders).toEqual(['', ''])

    await relay.post(3, documentIds.gap, 'three', true)
    expect(getGapCalls).toBe(2)
    await relay.post(3, documentIds.gap, 'four')

    expect(getGapCalls).toBe(2)
    expect(gapHeaders).toEqual(['', '', 'true', ''])
    expect(outbox.gaps.size).toBe(0)
  })

  it('drops a server-rejected oversized event but marks the next batch gapped', async () => {
    const outbox = createMemoryOutbox()
    const gapHeaders: string[] = []
    const relay = createRecordingsRelay({
      resolveServerBaseUrl: async () => serverBaseUrl,
      outbox,
      fetch: async (input, init) => {
        const request = asRequest(input, init)
        if (request.url.endsWith('/api/v1/system'))
          return systemResponse(2, 100)
        gapHeaders.push(requestHeader(request, 'X-Recording-Has-Gap'))
        return Response.json({ accepted: 1 })
      },
      warn: () => {},
    })

    await relay.post(5, documentIds.oversized, 'x'.repeat(101))
    expect(outbox.gaps.has(documentIds.oversized)).toBe(true)
    await relay.post(5, documentIds.oversized, 'small')

    expect(gapHeaders).toEqual(['true'])
    expect(outbox.gaps.has(documentIds.oversized)).toBe(false)
  })
})
