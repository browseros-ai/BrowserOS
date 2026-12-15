/**
 * The harness side of Neo's host API (`/v1`, `crates/neo-sdk/neo-sdk-api/openapi.yaml`): each run's
 * authoritative record (operations, the pages they saw, downloads), the operations' screenshots,
 * the downloads' bytes and the settings in force. Neo serves it on a Unix socket that macOS cannot
 * reach inside Docker Desktop's VM, so the container also serves it on TCP (`CLAW_HOST_TCP`,
 * bearer token only), published on 127.0.0.1. The token lives in this object and in a 0600 file
 * the container mounts, nowhere else.
 *
 * As in the MCP client, an endpoint that gives no answer (`HostUnreachableError`) is kept apart
 * from a live Neo that answers with an error status (`HostApiError`).
 */

import { errorText } from './mcp-client'

export class HostUnreachableError extends Error {
  override readonly name = 'HostUnreachableError'
}

export class HostApiError extends Error {
  override readonly name = 'HostApiError'

  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
  }
}

export type RawRecord = Record<string, unknown>

/** Longest Neo holds a run read (`wait`, its maximum) before answering with the record as it is. */
const RECORD_WAIT_SECONDS = 60
/** A read gives up this long after Neo's own hold should have ended: a frozen Neo is a gone one. */
const REQUEST_SLACK_MS = 15_000

export class HostApi {
  constructor(
    readonly url: URL,
    private readonly token: string,
  ) {}

  /** `GET /v1/settings`: the settings in force and how the startup file loaded. */
  async settings(signal?: AbortSignal): Promise<RawRecord> {
    return this.json('/v1/settings', signal)
  }

  /**
   * One run's full record. Neo holds each read until the run is `complete` (ended, its
   * screenshots written) or `waitSeconds` pass; a record still incomplete after `tries` reads is
   * returned as it is, and its line says `complete: false`.
   */
  async runRecord(
    runId: string,
    options: { readonly waitSeconds?: number; readonly tries?: number } = {},
  ): Promise<RawRecord> {
    const waitSeconds = options.waitSeconds ?? RECORD_WAIT_SECONDS
    const tries = options.tries ?? 3
    let record: RawRecord = {}
    for (let attempt = 0; attempt < tries; attempt++) {
      record = await this.json(
        `/v1/runs/${encodeURIComponent(runId)}?wait=${waitSeconds}`,
        undefined,
        waitSeconds * 1_000 + REQUEST_SLACK_MS,
      )
      if (record.complete === true) break
    }
    return record
  }

  /** The id of the run a request produced, or null when Neo never started one for it. */
  async runIdForRequest(
    requestId: string,
    taskId: string,
  ): Promise<string | null> {
    const query = new URLSearchParams({ requestId, taskId, limit: '1' })
    const list = (await this.json(`/v1/runs?${query}`)) as {
      items?: Array<{ id?: unknown }>
    }
    const id = list.items?.[0]?.id
    return typeof id === 'string' && id !== '' ? id : null
  }

  /** An operation's JPEG; null when it has none (404) or retention removed it (410). */
  async screenshot(operationId: string): Promise<Uint8Array | null> {
    return this.bytes(
      `/v1/operations/${encodeURIComponent(operationId)}/screenshot`,
    )
  }

  /** Neo's copy of one of a run's downloads; null when it kept none (404). */
  async download(runId: string, index: number): Promise<Uint8Array | null> {
    return this.bytes(
      `/v1/runs/${encodeURIComponent(runId)}/downloads/${index}`,
    )
  }

  private async bytes(path: string): Promise<Uint8Array | null> {
    const response = await this.get(path)
    if (response.status === 404 || response.status === 410) {
      await response.arrayBuffer().catch(() => null)
      return null
    }
    if (!response.ok) {
      throw new HostApiError(
        `GET ${path}: HTTP ${response.status}`,
        response.status,
      )
    }
    try {
      return new Uint8Array(await response.arrayBuffer())
    } catch (error) {
      throw new HostUnreachableError(`GET ${path}: ${errorText(error)}`)
    }
  }

  private async json(
    path: string,
    signal?: AbortSignal,
    timeoutMs = REQUEST_SLACK_MS,
  ): Promise<RawRecord> {
    const response = await this.get(path, signal, timeoutMs)
    let text: string
    try {
      text = await response.text()
    } catch (error) {
      if (signal?.aborted) throw error
      throw new HostUnreachableError(`GET ${path}: ${errorText(error)}`)
    }
    if (!response.ok) {
      throw new HostApiError(
        `GET ${path}: HTTP ${response.status} ${text.slice(0, 200)}`.trim(),
        response.status,
      )
    }
    try {
      const value = JSON.parse(text) as unknown
      if (typeof value === 'object' && value !== null) return value as RawRecord
    } catch {
      // Answered below: a body that is not a JSON object is no record.
    }
    throw new HostApiError(`GET ${path}: not a JSON object`, response.status)
  }

  private async get(
    path: string,
    signal?: AbortSignal,
    timeoutMs = REQUEST_SLACK_MS,
  ): Promise<Response> {
    const deadline = AbortSignal.timeout(timeoutMs)
    try {
      return await fetch(new URL(path, this.url), {
        headers: { authorization: `Bearer ${this.token}` },
        signal: signal ? AbortSignal.any([signal, deadline]) : deadline,
      })
    } catch (error) {
      if (signal?.aborted) throw error
      throw new HostUnreachableError(`GET ${path}: ${errorText(error)}`)
    }
  }
}
