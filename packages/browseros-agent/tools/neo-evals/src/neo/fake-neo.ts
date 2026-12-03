/**
 * The in-memory `NeoInstance` adapter, for tests and the $0 rehearsal's no-Docker half. It records
 * every request, answers from a script the test supplies, and writes `neo-runs.jsonl` in the real
 * format, so the agent, attempt and grader run unchanged against it.
 */

import { appendFile, mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import {
  type EvidenceSummary,
  NeoDownError,
  type NeoInstance,
  type NeoRunLine,
  type RunReply,
  type RunRequest,
  type StartNeo,
  type StartNeoOptions,
} from '../types'

export interface FakeRun {
  readonly text?: string
  readonly isError?: boolean
  readonly status?: string
  /** Pages this run "visited": they land in neo-runs.jsonl, where leak rule 1 reads addresses. */
  readonly pages?: ReadonlyArray<{ url: string; title: string }>
}

export interface FakeNeoOptions {
  /** One reply per request. Default: `ok`, echoing the code, no pages. */
  readonly reply?: (request: RunRequest) => FakeRun | Promise<FakeRun>
  /** From this step on, `run` throws `NeoDownError`, as an unreachable container would. */
  readonly downFromStep?: number
  /** These steps get a `missing` line instead of a record, as an unreadable run record would. */
  readonly missingRecords?: readonly number[]
  readonly image?: string
}

export interface FakeNeo extends NeoInstance {
  readonly requests: readonly RunRequest[]
  readonly stopped: boolean
  readonly collected: boolean
}

export function fakeNeo(options: FakeNeoOptions = {}): FakeNeo {
  const requests: RunRequest[] = []
  const runs: Array<{ request: RunRequest; runId: string; run: FakeRun }> = []
  let stopped = false
  let collected = false

  return {
    image: options.image ?? 'neo-sdk:fake',
    tool: {
      name: 'run',
      description: 'Run an async JavaScript function body against the browser.',
      inputSchema: {
        type: 'object',
        properties: { code: { type: 'string' } },
        required: ['code'],
      },
    },
    toolsSeen: ['run'],
    get requests() {
      return requests
    },
    get stopped() {
      return stopped
    },
    get collected() {
      return collected
    },
    async run(request: RunRequest): Promise<RunReply> {
      if (stopped) throw new NeoDownError('fake Neo is stopped')
      request.signal?.throwIfAborted()
      requests.push(request)
      if (
        options.downFromStep !== undefined &&
        request.step >= options.downFromStep
      ) {
        throw new NeoDownError(
          `fake Neo is down from step ${options.downFromStep}`,
        )
      }
      const run = (await options.reply?.(request)) ?? {}
      const runId = `fake-run-${request.step}`
      runs.push({ request, runId, run })
      return {
        text: run.text ?? `ran: ${request.code}`,
        isError: run.isError ?? false,
        runId,
        status: run.status ?? 'ok',
      }
    },
    async collectEvidence(dir: string): Promise<EvidenceSummary> {
      if (stopped) throw new NeoDownError('fake Neo is stopped')
      collected = true
      await mkdir(dir, { recursive: true })
      const missing = new Set(options.missingRecords ?? [])
      const lines: NeoRunLine[] = runs.map(({ request, runId, run }) =>
        missing.has(request.step)
          ? {
              kind: 'missing',
              step: request.step,
              by: request.by,
              runId,
              error: 'fake: record unreadable',
            }
          : {
              kind: 'run',
              step: request.step,
              by: request.by,
              runId,
              status: run.status ?? 'ok',
              complete: true,
              pages: run.pages ?? [],
              screenshots: [],
              downloads: [],
              missingFiles: [],
              raw: { id: runId, complete: true, fake: true },
            },
      )
      await appendFile(
        join(dir, 'neo-runs.jsonl'),
        lines.map((line) => `${JSON.stringify(line)}\n`).join(''),
      )
      return {
        runs: lines.length,
        missingRecords: lines.filter((line) => line.kind === 'missing').length,
        missingFiles: 0,
      }
    },
    async stop(): Promise<void> {
      stopped = true
    },
  }
}

/** A `StartNeo` that hands out fake instances and keeps them for the test to inspect. */
export function fakeStartNeo(
  options: FakeNeoOptions | ((start: StartNeoOptions) => FakeNeoOptions) = {},
): StartNeo & { readonly started: FakeNeo[] } {
  const started: FakeNeo[] = []
  const start = async (startOptions: StartNeoOptions) => {
    startOptions.signal?.throwIfAborted()
    const instance = fakeNeo(
      typeof options === 'function' ? options(startOptions) : options,
    )
    started.push(instance)
    return instance
  }
  return Object.assign(start, { started })
}
