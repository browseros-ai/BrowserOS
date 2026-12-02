/**
 * The harness side of Neo's host API (`/v1`, `crates/neo-sdk/neo-sdk-api/openapi.yaml`): the
 * authoritative record of each run (operations, page states, Jev verdicts, stops), its screenshots
 * and downloads, and the effective settings. Neo serves it on a Unix socket that macOS cannot reach
 * inside Docker Desktop's VM, so the container also serves it on TCP (`CLAW_HOST_TCP`, token only),
 * published on 127.0.0.1. The token stays in this object and in the scrubber, nowhere else.
 */

export type RawRun = Record<string, unknown>

export class HostApiError extends Error {
  override readonly name = 'HostApiError'
}

export class HostApi {
  constructor(
    readonly url: URL,
    private readonly token: string,
  ) {}

  private async get(path: string, signal?: AbortSignal): Promise<Response> {
    return fetch(new URL(path, this.url), {
      headers: { authorization: `Bearer ${this.token}` },
      signal,
    })
  }

  private async json(path: string, signal?: AbortSignal): Promise<unknown> {
    const response = await this.get(path, signal)
    const text = await response.text()
    if (!response.ok) {
      throw new HostApiError(
        `GET ${path}: HTTP ${response.status} ${text.slice(0, 300)}`,
      )
    }
    return JSON.parse(text)
  }

  /** `GET /v1/settings`: the settings in force and the startup file report. */
  async settings(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return (await this.json('/v1/settings', signal)) as Record<string, unknown>
  }

  /**
   * One run's full record. Neo holds the read up to `waitSeconds` (max 60) until the run is
   * `complete` (its operations and screenshots written); a record still incomplete after `tries`
   * reads is returned as it is, and the caller marks the telemetry incomplete.
   */
  async runRecord(runId: string, waitSeconds = 60, tries = 3): Promise<RawRun> {
    let record: RawRun = {}
    for (let attempt = 0; attempt < tries; attempt++) {
      record = (await this.json(
        `/v1/runs/${encodeURIComponent(runId)}?wait=${waitSeconds}`,
      )) as RawRun
      if (record.complete === true) break
    }
    return record
  }

  /** An operation's JPEG, or null when it has none (404) or retention removed it (410). */
  async screenshot(operationId: string): Promise<Uint8Array | null> {
    const response = await this.get(
      `/v1/operations/${encodeURIComponent(operationId)}/screenshot`,
    )
    if (response.status === 404 || response.status === 410) {
      await response.arrayBuffer()
      return null
    }
    if (!response.ok) {
      throw new HostApiError(
        `screenshot ${operationId}: HTTP ${response.status}`,
      )
    }
    return new Uint8Array(await response.arrayBuffer())
  }

  /** Neo's copy of one of a run's downloads, or null when it kept none. */
  async download(runId: string, index: number): Promise<Uint8Array | null> {
    const response = await this.get(
      `/v1/runs/${encodeURIComponent(runId)}/downloads/${index}`,
    )
    if (!response.ok) {
      await response.arrayBuffer()
      return null
    }
    return new Uint8Array(await response.arrayBuffer())
  }
}
