/**
 * The harness side of Neo's agent door: MCP over streamable HTTP at `http://127.0.0.1:<port>/mcp`,
 * serving one tool, `run`. Neo's MCP is stateless (no session id), so every request is one POST,
 * and the reply comes back as plain JSON or as an SSE stream whose `data:` frames carry the
 * JSON-RPC message. Neo sends SSE keep-alives while a run is going and notices a client that went
 * away at the next one, so an aborted call frees Neo within seconds.
 *
 * Two failures are kept apart, because the caller treats them differently:
 * - `McpUnreachableError`: no usable answer at all (refused or reset, a non-2xx status, a stream
 *   that ended before the reply, a start-up request unanswered past its deadline). For the eval
 *   that is Neo down.
 * - `McpRpcError`: Neo answered, with a JSON-RPC error. Neo refuses a bad call as a tool result,
 *   so this is rare; the caller decides.
 * An aborted caller's signal surfaces as the fetch's own abort error, untouched.
 */

import type { NeoTool, RunReply } from '../types'

/** The newest legacy revision Neo serves statelessly; the draft kit ran it against real Neo. */
const PROTOCOL = '2025-06-18'

/** Where a host's ids travel with a run, and where Neo's run id comes back. */
export const RUN_META_KEY = 'com.browseros.neo/run'

export class McpUnreachableError extends Error {
  override readonly name = 'McpUnreachableError'
}

export class McpRpcError extends Error {
  override readonly name = 'McpRpcError'

  constructor(
    message: string,
    readonly code: number | null,
  ) {
    super(message)
  }
}

export interface McpTool {
  readonly name: string
  readonly description: string
  readonly inputSchema: Readonly<Record<string, unknown>>
}

/**
 * The host's ids for one run. `taskId` binds every run of an instance to the same task's tabs;
 * a fresh `requestId` per call keeps Neo's replay guard from answering a new run with an old
 * reply and lets the host find the run's record even when its reply never arrived.
 */
export interface RunMeta {
  readonly requestId: string
  readonly taskId: string
  readonly hostData: Readonly<Record<string, unknown>>
}

export class NeoMcp {
  private nextId = 0

  /**
   * `requestTimeoutMs` bounds each start-up request (initialize, its notification, each tools/list
   * page) on top of the caller's signal: they come before the task's time limit has begun, so a Neo
   * that took the connection and froze would otherwise hold the run until Ctrl-C. A `run` is
   * bounded by its caller instead, from the run's own timeout.
   */
  constructor(
    readonly url: URL,
    private readonly requestTimeoutMs: number,
  ) {}

  async initialize(signal?: AbortSignal): Promise<void> {
    await this.call(
      'initialize',
      {
        protocolVersion: PROTOCOL,
        capabilities: {},
        clientInfo: { name: 'neo-evals', version: '0.1.0' },
      },
      signal,
      this.requestTimeoutMs,
    )
    await this.post(
      { jsonrpc: '2.0', method: 'notifications/initialized' },
      signal,
      this.requestTimeoutMs,
    )
  }

  /** Every tool Neo lists, across pages. */
  async listTools(signal?: AbortSignal): Promise<McpTool[]> {
    const tools: McpTool[] = []
    let cursor: string | undefined
    do {
      const page = (await this.call(
        'tools/list',
        cursor ? { cursor } : {},
        signal,
        this.requestTimeoutMs,
      )) as { tools?: unknown[]; nextCursor?: unknown } | null
      for (const tool of page?.tools ?? []) tools.push(toTool(tool))
      cursor =
        typeof page?.nextCursor === 'string' ? page.nextCursor : undefined
    } while (cursor)
    return tools
  }

  /** One `tools/call` of `run`. `timeout` is Neo's own limit for the script, in milliseconds. */
  async run(
    args: { readonly code: string; readonly timeout: number },
    meta: RunMeta,
    signal?: AbortSignal,
  ): Promise<RunReply> {
    const result = await this.call(
      'tools/call',
      { name: 'run', arguments: args, _meta: { [RUN_META_KEY]: meta } },
      signal,
    )
    return toRunReply(result)
  }

  private async call(
    method: string,
    params: unknown,
    signal?: AbortSignal,
    timeoutMs?: number,
  ): Promise<unknown> {
    const id = ++this.nextId
    const { contentType, body } = await this.post(
      { jsonrpc: '2.0', id, method, params },
      signal,
      timeoutMs,
    )
    const message = parseRpcBody(contentType, body, id)
    if (message.error !== undefined) {
      const error = message.error as { code?: unknown; message?: unknown }
      throw new McpRpcError(
        `${method}: ${typeof error?.message === 'string' ? error.message : JSON.stringify(message.error)}`,
        typeof error?.code === 'number' ? error.code : null,
      )
    }
    return message.result
  }

  /** One POST, answered in full; `timeoutMs` bounds the answer, body included, when given. */
  private async post(
    payload: { readonly method: string; readonly [key: string]: unknown },
    signal?: AbortSignal,
    timeoutMs?: number,
  ): Promise<{ contentType: string; body: string }> {
    const deadline =
      timeoutMs === undefined ? undefined : AbortSignal.timeout(timeoutMs)
    let response: Response
    let body: string
    try {
      response = await fetch(this.url, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json, text/event-stream',
          'mcp-protocol-version': PROTOCOL,
        },
        body: JSON.stringify(payload),
        signal:
          signal && deadline
            ? AbortSignal.any([signal, deadline])
            : (deadline ?? signal),
      })
      // An SSE reply ends when Neo closes the stream after the message; a connection that drops
      // first (the container died mid-run) rejects here or leaves a body without the reply.
      body = await response.text()
    } catch (error) {
      if (signal?.aborted) throw error
      if (deadline?.aborted) {
        throw new McpUnreachableError(
          `${this.url}: no answer to ${payload.method} within ${(timeoutMs ?? 0) / 1_000} s`,
        )
      }
      throw new McpUnreachableError(`${this.url}: ${errorText(error)}`)
    }
    if (!response.ok) {
      throw new McpUnreachableError(
        `${this.url}: HTTP ${response.status} ${body.slice(0, 200)}`.trim(),
      )
    }
    return { contentType: response.headers.get('content-type') ?? '', body }
  }
}

export interface JsonRpcMessage {
  readonly id?: unknown
  readonly result?: unknown
  readonly error?: unknown
}

/**
 * The JSON-RPC message answering `id`, from a plain JSON body or an SSE stream (keep-alive and
 * priming frames skipped). No such message means the answer never fully arrived.
 */
export function parseRpcBody(
  contentType: string,
  body: string,
  id: number,
): JsonRpcMessage {
  const messages = contentType.includes('text/event-stream')
    ? sseMessages(body)
    : jsonMessages(body)
  const message = messages.find((candidate) => candidate.id === id)
  if (!message) {
    throw new McpUnreachableError(
      `the reply to request ${id} never arrived (${body.length} bytes of ${contentType || 'unknown content'})`,
    )
  }
  return message
}

function sseMessages(body: string): JsonRpcMessage[] {
  const messages: JsonRpcMessage[] = []
  for (const frame of body.split(/\r?\n\r?\n/)) {
    const data = frame
      .split(/\r?\n/)
      .filter((line) => line.startsWith('data:'))
      .map((line) => line.slice('data:'.length).replace(/^ /, ''))
      .join('\n')
      .trim()
    if (data) messages.push(...jsonMessages(data))
  }
  return messages
}

function jsonMessages(text: string): JsonRpcMessage[] {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return []
  }
  const list = Array.isArray(parsed) ? parsed : [parsed]
  return list.filter(
    (entry): entry is JsonRpcMessage =>
      typeof entry === 'object' && entry !== null,
  )
}

/**
 * A `tools/call` result as the contract's `RunReply`. Neo's own fields ride in
 * `_meta["com.browseros.neo/run"]`: `id` (the run, the key to its record) and `status` (`ok`,
 * `error`, `cancelled`, `timeout`). A script that threw is `isError` with status `error`; it is
 * a reply like any other.
 */
function toRunReply(result: unknown): RunReply {
  const value = (result ?? {}) as {
    content?: unknown
    isError?: unknown
    _meta?: Record<string, unknown>
  }
  const meta = (value._meta?.[RUN_META_KEY] ?? {}) as Record<string, unknown>
  const parts = Array.isArray(value.content) ? value.content : []
  const text = parts
    .map((part) => {
      const block = part as { type?: unknown; text?: unknown }
      if (block.type === 'text')
        return typeof block.text === 'string' ? block.text : ''
      return `[${String(block.type)} content omitted]`
    })
    .join('\n')
  return {
    text,
    isError: value.isError === true,
    runId: typeof meta.id === 'string' && meta.id !== '' ? meta.id : null,
    status: typeof meta.status === 'string' ? meta.status : 'unknown',
  }
}

function toTool(raw: unknown): McpTool {
  const tool = (raw ?? {}) as Record<string, unknown>
  return {
    name: typeof tool.name === 'string' ? tool.name : '',
    description: typeof tool.description === 'string' ? tool.description : '',
    inputSchema:
      typeof tool.inputSchema === 'object' && tool.inputSchema !== null
        ? (tool.inputSchema as Record<string, unknown>)
        : {},
  }
}

/**
 * Neo's `run` tool as the contract's `NeoTool`, from what `tools/list` returned. Refuses anything
 * but exactly one tool named `run`: the agent forwards to that tool and shows the model its
 * description, so any other surface means a different Neo than the one the eval measures.
 */
export function onlyRunTool(tools: readonly McpTool[]): NeoTool {
  const [tool] = tools
  if (tools.length !== 1 || tool?.name !== 'run') {
    throw new Error(
      `Neo must offer exactly one MCP tool, run; it offers ${tools.map((entry) => entry.name || '(unnamed)').join(', ') || 'none'}`,
    )
  }
  return {
    name: 'run',
    description: tool.description,
    inputSchema: tool.inputSchema,
  }
}

export function errorText(error: unknown): string {
  if (error instanceof Error) {
    const code = (error as { code?: unknown }).code
    return typeof code === 'string' && !error.message.includes(code)
      ? `${error.message} (${code})`
      : error.message
  }
  return String(error)
}
