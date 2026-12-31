/**
 * Minimal MCP client for Neo's single `run` tool, with client-side timing split into
 * headers/body/parse. Speaks the stateless streamable HTTP transport that neo-server serves on
 * `/mcp`: JSON or SSE replies, legacy `initialize` (2025-11-25, optional Mcp-Session-Id) or the
 * stateless 2026-07-28 revision that skips the handshake.
 */

import { now } from './clock'

export type Protocol = 'legacy' | 'modern'

export interface CallTiming {
  /** Whole call: request sent to reply body fully read (ms). */
  ms: number
  /** Request sent to response headers received (ms). */
  headersMs: number
  /** Headers received to body fully read (ms). */
  bodyMs: number
  /** Body read to JSON-RPC message parsed (ms). */
  parseMs: number
  /** Reply body bytes. */
  bytes: number
  /** HTTP status, 0 when fetch itself failed. */
  status: number
}

export interface RunReply {
  ok: boolean
  /** `structuredContent.value` when ok. */
  value?: unknown
  /** `structuredContent.error` or an MCP/transport error string when not ok. */
  error?: unknown
  /** Text content (the value as JSON plus console lines and tips). */
  text: string
  /** `_meta["com.browseros.neo/run"]` when present. */
  meta?: RunMeta
  /** JSON-RPC error when the request itself failed. */
  rpcError?: unknown
  /** Bytes of the text content, a proxy for tokens read back by a model. */
  textChars: number
  /** JSON length of the returned value, a proxy for the tokens the model reads. */
  valueChars: number
  timing: CallTiming
}

export interface RunMeta {
  id?: number
  status?: string
  effects?: number
  tasks?: unknown
  tabsScope?: string
  error?: { owner?: string; code?: string; message?: string }
  [key: string]: unknown
}

export interface HandshakeTiming {
  initializeMs: number
  initializedMs: number
  toolsListMs: number
  serverVersion: string | null
  protocolVersion: string | null
  toolName: string | null
  toolDescriptionChars: number
}

export interface McpClientOptions {
  url: string
  name?: string
  protocol?: Protocol
  /** Per-request timeout (ms). Default 90_000. */
  timeoutMs?: number
}

export class McpTransportError extends Error {
  constructor(
    message: string,
    readonly timing: CallTiming,
  ) {
    super(message)
    this.name = 'McpTransportError'
  }
}

interface JsonRpcMessage {
  jsonrpc?: string
  id?: number | string | null
  result?: any
  error?: { code?: number; message?: string; data?: unknown }
}


const round = (value: number): number => Math.round(value * 1000) / 1000

/**
 * Hosts with an unsynchronized TSC across vCPUs (some cloud VMs) can step the monotonic clock
 * backwards when a process migrates cores; clamp so a phase never reports negative latency and
 * the phases still add up to the whole call. Pin both sides (taskset) for stable micro-timings.
 */
const delta = (from: number, to: number): number => {
  const value = to - from
  return Number.isFinite(value) && value > 0 ? value : 0
}

/** Parses an SSE body into its `data:` payloads, or the JSON body itself. */
export function parseRpcBody(body: string, contentType: string, id: number): JsonRpcMessage | null {
  if (contentType.includes('text/event-stream')) {
    let matched: JsonRpcMessage | null = null
    for (const line of body.split(/\r?\n/)) {
      if (!line.startsWith('data:')) continue
      const payload = line.slice(line.startsWith('data: ') ? 6 : 5).trim()
      if (!payload) continue
      try {
        const message = JSON.parse(payload) as JsonRpcMessage
        if (message.id === id) matched = message
      } catch {
        // Ignore keep-alive comments and malformed events; a later matching event wins.
      }
    }
    return matched
  }
  const trimmed = body.trim()
  if (!trimmed) return null
  const parsed = JSON.parse(trimmed) as JsonRpcMessage
  if (Array.isArray(parsed)) {
    return (parsed as JsonRpcMessage[]).find((message) => message.id === id) ?? null
  }
  return parsed
}

export class NeoMcpClient {
  #url: string
  #name: string
  #protocol: Protocol
  #timeoutMs: number
  #nextId = 0
  #sessionId: string | null = null
  #negotiatedVersion: string | null = null
  #initialized = false

  constructor(options: McpClientOptions) {
    this.#url = options.url
    this.#name = options.name ?? 'neo-bench'
    this.#protocol = options.protocol ?? 'legacy'
    this.#timeoutMs = options.timeoutMs ?? 90_000
  }

  get url(): string {
    return this.#url
  }

  get protocol(): Protocol {
    return this.#protocol
  }

  // 2026-07-28 (SEP-2243) routes requests by header: Mcp-Method on every request and
  // Mcp-Name on tools/call. The tool name is always the ASCII `run`, so no base64 wrapping.
  #headers(payload?: Record<string, unknown>): Record<string, string> {
    const headers: Record<string, string> = {
      'Content-Type': 'application/json',
      Accept: 'application/json, text/event-stream',
    }
    if (this.#protocol === 'modern') {
      headers['MCP-Protocol-Version'] = '2026-07-28'
      const method = typeof payload?.method === 'string' ? payload.method : ''
      if (method) {
        headers['Mcp-Method'] = method
        const params = payload?.params as { name?: unknown } | undefined
        if (method === 'tools/call' && typeof params?.name === 'string') {
          headers['Mcp-Name'] = params.name
        }
      }
    } else {
      if (this.#sessionId) headers['Mcp-Session-Id'] = this.#sessionId
      if (this.#initialized) {
        headers['MCP-Protocol-Version'] = this.#negotiatedVersion ?? '2025-11-25'
      }
    }
    return headers
  }

  /** One JSON-RPC POST with phase timing. Throws McpTransportError on HTTP/transport failure. */
  async #post(
    payload: Record<string, unknown>,
    timeoutMs = this.#timeoutMs,
  ): Promise<{ message: JsonRpcMessage | null; timing: CallTiming; status: number }> {
    // 2026-07-28 also requires per-request client context in `params._meta` (SEP-2575);
    // rmcp's stateless server rejects requests without protocolVersion and clientCapabilities.
    const request =
      this.#protocol === 'modern' && typeof payload.method === 'string'
        ? {
            ...payload,
            params: {
              ...(payload.params as Record<string, unknown> | undefined),
              _meta: {
                'io.modelcontextprotocol/protocolVersion': '2026-07-28',
                'io.modelcontextprotocol/clientCapabilities': {},
                'io.modelcontextprotocol/clientInfo': { name: this.#name, version: '1' },
                ...((payload.params as { _meta?: Record<string, unknown> } | undefined)?._meta ??
                  {}),
              },
            },
          }
        : payload
    const started = now()
    let headersAt = started
    let status = 0
    let contentType = ''
    let body = ''
    const controller = new AbortController()
    const timer = setTimeout(() => controller.abort(), timeoutMs)
    try {
      const response = await fetch(this.#url, {
        method: 'POST',
        headers: this.#headers(request),
        body: JSON.stringify(request),
        signal: controller.signal,
      })
      headersAt = now()
      status = response.status
      const session = response.headers.get('mcp-session-id')
      if (session) this.#sessionId = session
      contentType = response.headers.get('content-type') ?? ''
      body = await response.text()
    } catch (error) {
      const ended = now()
      const headersMs = round(delta(started, headersAt))
      const bodyMs = round(delta(headersAt, ended))
      const timing: CallTiming = {
        ms: round(headersMs + bodyMs),
        headersMs,
        bodyMs,
        parseMs: 0,
        bytes: 0,
        status,
      }
      const reason =
        error instanceof Error && error.name === 'AbortError'
          ? `timed out after ${timeoutMs} ms`
          : String(error)
      throw new McpTransportError(`POST ${this.#url}: ${reason}`, timing)
    } finally {
      clearTimeout(timer)
    }
    const bodyAt = now()
    const id = typeof payload.id === 'number' ? payload.id : -1
    let message: JsonRpcMessage | null = null
    let parseError: string | null = null
    try {
      message = parseRpcBody(body, contentType, id)
    } catch (error) {
      parseError = String(error)
    }
    const parseAt = now()
    const headersMs = round(delta(started, headersAt))
    const bodyMs = round(delta(headersAt, bodyAt))
    const parseMs = round(delta(bodyAt, parseAt))
    const timing: CallTiming = {
      ms: round(headersMs + bodyMs + parseMs),
      headersMs,
      bodyMs,
      parseMs,
      bytes: body.length,
      status,
    }
    if (status >= 400) {
      throw new McpTransportError(
        `POST ${this.#url}: HTTP ${status} ${body.slice(0, 200)}`,
        timing,
      )
    }
    if (parseError) {
      throw new McpTransportError(`POST ${this.#url}: bad reply: ${parseError}`, timing)
    }
    return { message, timing, status }
  }

  /** Legacy handshake: `initialize` then `notifications/initialized`. No-op on 2026-07-28. */
  async initialize(): Promise<{ ms: number; serverVersion: string | null; protocolVersion: string | null }> {
    if (this.#protocol === 'modern') {
      this.#initialized = true
      return { ms: 0, serverVersion: null, protocolVersion: '2026-07-28' }
    }
    const id = ++this.#nextId
    const started = now()
    const { message, timing } = await this.#post({
      jsonrpc: '2.0',
      id,
      method: 'initialize',
      params: {
        protocolVersion: '2025-11-25',
        capabilities: {},
        clientInfo: { name: this.#name, version: '1' },
      },
    })
    if (!message || message.error) {
      throw new McpTransportError(
        `initialize failed: ${message?.error?.message ?? 'no reply'}`,
        timing,
      )
    }
    this.#negotiatedVersion = (message.result?.protocolVersion as string | undefined) ?? '2025-11-25'
    await this.#post({ jsonrpc: '2.0', method: 'notifications/initialized' })
    this.#initialized = true
    return {
      ms: round(delta(started, now())),
      serverVersion: (message.result?.serverInfo?.version as string | undefined) ?? null,
      protocolVersion: this.#negotiatedVersion,
    }
  }

  /** Full handshake plus `tools/list`, timed separately: the cold start a host pays once. */
  async handshake(): Promise<HandshakeTiming> {
    const initialize = await this.initialize()
    const tools = await this.listTools()
    return {
      initializeMs: initialize.ms,
      initializedMs: 0,
      toolsListMs: tools.timing.ms,
      serverVersion: initialize.serverVersion,
      protocolVersion: initialize.protocolVersion,
      toolName: tools.name,
      toolDescriptionChars: tools.descriptionChars,
    }
  }

  async listTools(): Promise<{
    name: string | null
    descriptionChars: number
    timing: CallTiming
  }> {
    const id = ++this.#nextId
    const { message, timing } = await this.#post({
      jsonrpc: '2.0',
      id,
      method: 'tools/list',
      params: {},
    })
    if (message?.error) {
      throw new McpTransportError(`tools/list failed: ${message.error.message}`, timing)
    }
    const tools = (message?.result?.tools ?? []) as Array<{ name?: string; description?: string }>
    const tool = tools.find((candidate) => candidate.name === 'run') ?? tools[0]
    return {
      name: tool?.name ?? null,
      descriptionChars: tool?.description?.length ?? 0,
      timing,
    }
  }

  /**
   * One `tools/call` of `run`. A script that fails is a normal tool result (`ok: false`); a
   * transport failure throws McpTransportError carrying its own timing.
   */
  async run(
    code: string,
    options: { timeoutMs?: number; runTimeoutMs?: number; maxChars?: number } = {},
  ): Promise<RunReply> {
    if (this.#protocol === 'legacy' && !this.#initialized) await this.initialize()
    const id = ++this.#nextId
    const args: Record<string, unknown> = {
      code,
      timeout: options.runTimeoutMs ?? 60_000,
    }
    if (options.maxChars !== undefined) args.maxChars = options.maxChars
    const { message, timing } = await this.#post(
      {
        jsonrpc: '2.0',
        id,
        method: 'tools/call',
        params: { name: 'run', arguments: args },
      },
      options.timeoutMs ?? this.#timeoutMs,
    )
    if (!message) {
      return {
        ok: false,
        error: 'empty reply',
        text: '',
        textChars: 0,
        valueChars: 0,
        timing,
      }
    }
    if (message.error) {
      return {
        ok: false,
        error: message.error,
        rpcError: message.error,
        text: '',
        textChars: 0,
        valueChars: 0,
        timing,
      }
    }
    const result = message.result ?? {}
    const text = (result.content ?? [])
      .filter((block: { type?: string }) => block?.type === 'text')
      .map((block: { text?: string }) => block.text ?? '')
      .join('\n')
    const structured = result.structuredContent as
      | { value?: unknown; error?: unknown }
      | undefined
    const meta = (result._meta?.['com.browseros.neo/run'] ??
      result.meta?.['com.browseros.neo/run']) as RunMeta | undefined
    const ok = result.isError !== true && structured !== undefined && 'value' in structured
    const value = structured ? (ok ? structured.value : structured.error) : undefined
    let valueChars = 0
    if (ok) {
      try {
        valueChars = JSON.stringify(value ?? null).length
      } catch {
        valueChars = 0
      }
    }
    return {
      ok,
      value,
      error: ok ? undefined : (structured?.error ?? text ?? 'tool error'),
      text,
      meta,
      textChars: text.length,
      valueChars,
      timing,
    }
  }
}

/** Convenience for a single call on a fresh legacy client, timed. */
export async function oneRun(
  url: string,
  code: string,
  options: { protocol?: Protocol; timeoutMs?: number } = {},
): Promise<{ reply: RunReply; initializeMs: number }> {
  const client = new NeoMcpClient({
    url,
    protocol: options.protocol ?? 'legacy',
    timeoutMs: options.timeoutMs,
  })
  const init = await client.initialize()
  const reply = await client.run(code, { timeoutMs: options.timeoutMs })
  return { reply, initializeMs: init.ms }
}
