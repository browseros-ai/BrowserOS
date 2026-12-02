/**
 * The harness side of Neo's agent door: streamable-HTTP MCP at `http://127.0.0.1:<port>/mcp`, which
 * serves one tool, `run`. Neo's MCP is stateless (no session id), so every request is one POST; the
 * reply comes back as plain JSON or as an SSE stream whose `data:` frames carry the JSON-RPC message.
 *
 * Host metadata rides in `_meta["com.browseros.neo/run"]`: the `taskId` binds every run of an attempt
 * to the attempt's own tabs (task scope), a fresh `requestId` per call keeps Neo's replay guard from
 * answering a new run with an old reply, and `hostData` tags who sent the run (harness or model) so
 * the trace can be split without guessing.
 */

const PROTOCOL = '2025-06-18'
const META_KEY = 'com.browseros.neo/run'

export interface McpTool {
  name: string
  description: string
  inputSchema: Record<string, unknown>
}

export interface RunMeta {
  requestId: string
  taskId: string
  hostData: Record<string, unknown>
}

/** One `run` reply, as Neo sent it. */
export interface RunReply {
  /** The reply's text content: the script's value plus console lines and notes. */
  text: string
  structured: unknown
  isError: boolean
  /** Neo's run id (`_meta[...].id`), the key to the run's trace record. */
  runId: string | null
  status: string
  effects: string | null
  error: unknown
}

export class McpError extends Error {
  override readonly name = 'McpError'
}

export class NeoMcp {
  private nextId = 0

  constructor(readonly url: URL) {}

  async initialize(signal?: AbortSignal): Promise<{ server: string }> {
    const result = (await this.call(
      'initialize',
      {
        protocolVersion: PROTOCOL,
        capabilities: {},
        clientInfo: { name: 'neo-eval', version: '0.1.0' },
      },
      signal,
    )) as { serverInfo?: { name?: string; version?: string } }
    await this.notify('notifications/initialized')
    const info = result.serverInfo ?? {}
    return { server: `${info.name ?? '?'} ${info.version ?? ''}`.trim() }
  }

  /** Every tool, across pages. */
  async listTools(signal?: AbortSignal): Promise<McpTool[]> {
    const tools: McpTool[] = []
    let cursor: string | undefined
    do {
      const page = (await this.call(
        'tools/list',
        cursor ? { cursor } : {},
        signal,
      )) as { tools?: McpTool[]; nextCursor?: string }
      tools.push(...(page.tools ?? []))
      cursor = page.nextCursor
    } while (cursor)
    return tools
  }

  async run(
    args: { code: string; timeout?: number },
    meta: RunMeta,
    signal?: AbortSignal,
  ): Promise<RunReply> {
    const result = (await this.call(
      'tools/call',
      {
        name: 'run',
        arguments: args,
        _meta: { [META_KEY]: meta },
      },
      signal,
    )) as {
      content?: Array<{ type: string; text?: string }>
      structuredContent?: unknown
      isError?: boolean
      _meta?: Record<string, Record<string, unknown> | undefined>
    }
    const runMeta = result._meta?.[META_KEY] ?? {}
    return {
      text: (result.content ?? [])
        .filter((part) => part.type === 'text')
        .map((part) => part.text ?? '')
        .join('\n'),
      structured: result.structuredContent ?? null,
      isError: result.isError === true,
      runId: typeof runMeta.id === 'string' ? runMeta.id : null,
      status: typeof runMeta.status === 'string' ? runMeta.status : 'unknown',
      effects: typeof runMeta.effects === 'string' ? runMeta.effects : null,
      error: runMeta.error ?? null,
    }
  }

  private async notify(method: string): Promise<void> {
    const response = await fetch(this.url, {
      method: 'POST',
      headers: this.headers(),
      body: JSON.stringify({ jsonrpc: '2.0', method, params: {} }),
    })
    await response.arrayBuffer()
  }

  private headers(): Record<string, string> {
    return {
      'content-type': 'application/json',
      accept: 'application/json, text/event-stream',
      'mcp-protocol-version': PROTOCOL,
    }
  }

  private async call(
    method: string,
    params: unknown,
    signal?: AbortSignal,
  ): Promise<unknown> {
    const id = ++this.nextId
    const response = await fetch(this.url, {
      method: 'POST',
      headers: this.headers(),
      body: JSON.stringify({ jsonrpc: '2.0', id, method, params }),
      signal,
    })
    const body = await response.text()
    if (!response.ok) {
      throw new McpError(
        `${method}: HTTP ${response.status} ${body.slice(0, 300)}`,
      )
    }
    const message = (response.headers.get('content-type') ?? '').includes(
      'event-stream',
    )
      ? messageFromSse(body, id)
      : (JSON.parse(body) as JsonRpcMessage)
    if (!message)
      throw new McpError(`${method}: the stream ended without a reply`)
    if (message.error) {
      throw new McpError(
        `${method}: ${JSON.stringify(message.error).slice(0, 500)}`,
      )
    }
    return message.result
  }
}

interface JsonRpcMessage {
  id?: number
  result?: unknown
  error?: unknown
}

/** The JSON-RPC message answering `id` in an SSE body; empty priming frames are skipped. */
export function messageFromSse(
  body: string,
  id: number,
): JsonRpcMessage | null {
  for (const frame of body.split(/\r?\n\r?\n/)) {
    const data = frame
      .split(/\r?\n/)
      .filter((line) => line.startsWith('data:'))
      .map((line) => line.slice(5).trimStart())
      .join('\n')
      .trim()
    if (!data) continue
    let message: JsonRpcMessage
    try {
      message = JSON.parse(data) as JsonRpcMessage
    } catch {
      continue
    }
    if (message.id === id) return message
  }
  return null
}
