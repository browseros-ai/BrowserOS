/**
 * A local stand-in for neo-server's `/mcp`, used to self-test this harness and to demo its
 * reports with no browser and no Rust build. It answers the same stateless JSON-RPC surface
 * (initialize, notifications/initialized, tools/list, tools/call run) with a small synthetic
 * latency model: base overhead plus a little script parsing plus named per-operation costs.
 * Numbers from `--mock` are NOT BrowserOS measurements; only the pure-harness overhead and the
 * report shape they produce mean anything.
 */

export interface MockLatencyModel {
  /** Fixed round-trip overhead per call (ms). */
  baseMs?: number
  /** Per script character (ms). */
  perCharMs?: number
  /** Added when the script calls `ariaSnapshot` (ms). */
  snapshotMs?: number
  /** Added per `.goto(` occurrence (ms). */
  gotoMs?: number
  /** Added per `.click(` / `.fill(` / `.press(` occurrence (ms). */
  actionMs?: number
  /** Added when the script calls `neo.createTask` (ms). */
  createTaskMs?: number
  /** Added per `extractTable` / `extractLinks` call (ms). */
  extractMs?: number
}

export interface MockServerOptions {
  port?: number
  latency?: MockLatencyModel
  /** Reply with text/event-stream for `tools/call` (exercises the SSE parser). */
  sse?: boolean
}

export interface MockServer {
  url: string
  stop(): Promise<void>
  requests: number
  /** Peak number of `tools/call` runs in flight at the same time. */
  maxConcurrent: number
  /** Headers of each POST /mcp request in arrival order (lower-case keys). */
  headers: Record<string, string>[]
  /** Parsed bodies of each POST /mcp request in arrival order. */
  bodies: Record<string, unknown>[]
}

const DEFAULT_LATENCY: Required<MockLatencyModel> = {
  baseMs: 1.2,
  perCharMs: 0.001,
  snapshotMs: 18,
  gotoMs: 45,
  actionMs: 6,
  createTaskMs: 0.8,
  extractMs: 5,
}

const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => setTimeout(resolve, Math.max(0, ms)))

function simulatedMs(code: string, model: Required<MockLatencyModel>): number {
  let ms = model.baseMs + code.length * model.perCharMs
  if (code.includes('ariaSnapshot')) ms += model.snapshotMs
  if (code.includes('extractTable') || code.includes('extractLinks')) ms += model.extractMs
  ms += (code.match(/\.goto\(/g)?.length ?? 0) * model.gotoMs
  ms += (code.match(/\.(click|fill|press|check|uncheck|selectOption)\(/g)?.length ?? 0) * model.actionMs
  if (code.includes('neo.createTask')) ms += model.createTaskMs
  return ms
}

const MARKER = /\/\*mock:value=([\s\S]*?)\*\//

function mockValue(code: string): unknown {
  const marker = MARKER.exec(code)
  if (marker) return JSON.parse(marker[1] as string)
  // Shapes a few task/tab scenarios need so the offline self-test can pass.
  if (/return\s*\{\s*taskId:\s*t\.id\s*\}/.test(code)) return { taskId: 'mock-task' }
  if (/^return Array\.from\(\{ length: 100 \}/.test(code)) {
    return Array.from({ length: 100 }, (_, i) => ({ id: i, title: 'row ' + i, ok: true }))
  }
  if (code.includes('t.pages().length')) return 0
  if (code.includes('t.id.length')) return 'mock-task'.length
  if (code.includes('p.isClosed()')) return true
  if (code.includes('context.pages().map')) return []
  const simple = /^\s*return\s+(-?\d+(?:\.\d+)?|true|false|null|"[^"]*")\s*;?\s*$/.exec(code)
  if (simple) return JSON.parse(simple[1] as string)
  return { mock: true, codeChars: code.length }
}

export function startMockServer(options: MockServerOptions = {}): MockServer {
  const model = { ...DEFAULT_LATENCY, ...(options.latency ?? {}) }
  let nextRunId = 1
  let requests = 0
  let activeCalls = 0
  let maxConcurrent = 0
  const requestHeaders: Record<string, string>[] = []
  const requestBodies: Record<string, unknown>[] = []
  const toolDescription =
    'Runs JavaScript in the user\'s browser and returns what the script returns. ' +
    'Mock stand-in for the Neo benchmark harness; not a real server.'
  const toolSchema = {
    type: 'object',
    properties: { code: { type: 'string' }, timeout: { type: 'number' }, maxChars: { type: 'number' } },
    required: ['code'],
  }

  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: options.port ?? 0,
    async fetch(request) {
      const url = new URL(request.url)
      if (request.method === 'GET' && url.pathname === '/system/ready') {
        return new Response(JSON.stringify({ ready: true }), {
          headers: { 'content-type': 'application/json' },
        })
      }
      if (request.method !== 'POST' || url.pathname !== '/mcp') {
        return new Response('not found', { status: 404 })
      }
      requests += 1
      requestHeaders.push(Object.fromEntries(request.headers.entries()))
      const body = (await request.json()) as {
        jsonrpc?: string
        id?: number
        method?: string
        params?: Record<string, unknown>
      }
      requestBodies.push(body as Record<string, unknown>)
      // Notifications need no JSON-RPC reply.
      if (body.id === undefined || body.id === null) {
        return new Response(null, { status: 202 })
      }
      const reply = (result: unknown): Response => {
        const payload = JSON.stringify({ jsonrpc: '2.0', id: body.id, result })
        const wantsSse = options.sse === true
        if (wantsSse) {
          return new Response(`event: message\ndata: ${payload}\n\n`, {
            headers: { 'content-type': 'text/event-stream' },
          })
        }
        return new Response(payload, { headers: { 'content-type': 'application/json' } })
      }
      const fail = (code: number, message: string): Response =>
        new Response(JSON.stringify({ jsonrpc: '2.0', id: body.id, error: { code, message } }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })

      if (body.method === 'initialize') {
        return reply({
          protocolVersion:
            (body.params?.protocolVersion as string | undefined) ?? '2025-11-25',
          capabilities: { tools: {} },
          serverInfo: { name: 'neo-bench-mock', version: '0.1.0' },
        })
      }
      if (body.method === 'tools/list') {
        return reply({ tools: [{ name: 'run', description: toolDescription, inputSchema: toolSchema }] })
      }
      if (body.method === 'tools/call') {
        const params = body.params ?? {}
        if (params.name !== 'run') return fail(-32602, `unknown tool ${String(params.name)}`)
        const args = (params.arguments ?? {}) as { code?: string }
        const code = typeof args.code === 'string' ? args.code : ''
        activeCalls += 1
        maxConcurrent = Math.max(maxConcurrent, activeCalls)
        try {
          await sleep(simulatedMs(code, model))
        } finally {
          activeCalls -= 1
        }
        const runId = nextRunId++
        const meta = {
          id: runId,
          status: 'ok',
          effects: 0,
          unknown: [],
          tasks: [],
          tabsScope: 'task',
        }
        if (/^\s*throw\b/.test(code)) {
          meta.status = 'error'
          const error = { owner: 'script', code: 'script_error', message: 'Error: mock failure', retryable: true }
          ;(meta as Record<string, unknown>).error = error
          return reply({
            content: [{ type: 'text', text: JSON.stringify({ error }) }],
            structuredContent: { error },
            isError: true,
            _meta: { 'com.browseros.neo/run': meta },
          })
        }
        const value = mockValue(code)
        const text = JSON.stringify({ value })
        return reply({
          content: [{ type: 'text', text }],
          structuredContent: { value },
          isError: false,
          _meta: { 'com.browseros.neo/run': meta },
        })
      }
      return fail(-32601, `unknown method ${String(body.method)}`)
    },
  })

  return {
    url: `http://127.0.0.1:${server.port}/mcp`,
    get requests() {
      return requests
    },
    get maxConcurrent() {
      return maxConcurrent
    },
    get headers() {
      return requestHeaders
    },
    get bodies() {
      return requestBodies
    },
    async stop() {
      await server.stop(true)
    },
  }
}
