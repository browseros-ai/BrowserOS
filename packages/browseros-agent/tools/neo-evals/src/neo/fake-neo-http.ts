/**
 * A stand-in for the Neo inside a container, for unit tests: Neo's MCP (`/mcp`, one `run` tool,
 * JSON or SSE replies) and its host API (`/v1/settings`, run records, screenshots, downloads) on
 * two 127.0.0.1 ports. `fake-docker.ts` boots one per `docker run`, handing it the container's
 * mounts: it reads the token and the settings file from there, as Neo reads its own.
 */

import { readFileSync } from 'node:fs'
import type { BootNeo, FakeContainer } from './fake-docker'

/** What one `run` call does in the fake browser. */
export interface FakeRunScript {
  readonly text?: string
  readonly isError?: boolean
  readonly status?: string
  /** Pages the run's operations recorded, in order; each picture is the page after it. */
  readonly pages?: ReadonlyArray<{
    url: string
    title: string
    screenshot?: boolean
  }>
  readonly downloads?: ReadonlyArray<{ name: string; bytes?: Uint8Array }>
  /** Reply as an SSE stream (Neo's usual answer) rather than plain JSON. */
  readonly sse?: boolean
  /** Answer with a JSON-RPC error instead of a result. */
  readonly rpcError?: { code: number; message: string }
  /** Record the run, then never answer: a run the caller has to give up on. */
  readonly hang?: boolean
}

export interface FakeNeoHttpOptions {
  readonly tools?: ReadonlyArray<{ name: string; description: string }>
  readonly health?: FakeContainer['health']
  /** The startup file's load state Neo reports; `applied` by default. */
  readonly fileState?: string
  /** An MCP method this Neo takes and never answers, as a Neo that froze would. */
  readonly freezeOn?: string
  readonly run?: (
    args: { code: string; timeout: number },
    meta: Record<string, unknown>,
  ) => FakeRunScript
}

export interface FakeNeoCall {
  readonly args: { code: string; timeout: number }
  readonly meta: Record<string, unknown>
}

export interface FakeNeoHttp {
  readonly boot: BootNeo
  /** Every `tools/call`, across every container booted. */
  readonly calls: FakeNeoCall[]
  /** The settings each booted Neo read from its mounted settings file. */
  readonly settingsRead: unknown[]
}

export const FAKE_RUN_DESCRIPTION =
  'Runs JavaScript in the browser and returns what the script returns.'

const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 0x10, 0xff, 0xd9])
const RUN_META_KEY = 'com.browseros.neo/run'

export function fakeNeoHttp(options: FakeNeoHttpOptions = {}): FakeNeoHttp {
  const calls: FakeNeoCall[] = []
  const settingsRead: unknown[] = []
  const boot: BootNeo = async (container) => {
    const neo = new FakeNeo(container, options, calls)
    settingsRead.push(neo.settings)
    const mcp = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      idleTimeout: 0,
      fetch: (request) => neo.mcp(request),
    })
    const host = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch: (request) => neo.host(request),
    })
    return {
      ports: { 9010: mcp.port as number, 9300: host.port as number },
      health: options.health ?? 'healthy',
      stop: () => {
        mcp.stop(true)
        host.stop(true)
      },
    }
  }
  return { boot, calls, settingsRead }
}

/** One container's Neo: what it read at start, the runs it recorded, the files it kept. */
class FakeNeo {
  readonly settings: Record<string, unknown>
  private readonly token: string | null
  private readonly runs = new Map<string, Record<string, unknown>>()
  private readonly files = new Map<string, Uint8Array<ArrayBuffer>>()
  private seq = 0

  constructor(
    container: FakeContainer,
    private readonly options: FakeNeoHttpOptions,
    private readonly calls: FakeNeoCall[],
  ) {
    const mountOf = (target: string) =>
      Object.entries(container.mounts).find(
        ([, inside]) => inside === target,
      )?.[0]
    const tokenFile = mountOf('/run/neo-evals/host-token')
    const settingsFile = mountOf('/etc/neo/settings.json')
    this.token = tokenFile ? readFileSync(tokenFile, 'utf8').trim() : null
    this.settings = settingsFile
      ? (JSON.parse(readFileSync(settingsFile, 'utf8')) as Record<
          string,
          unknown
        >)
      : {}
  }

  async mcp(request: Request): Promise<Response> {
    const message = (await request.json()) as {
      id?: number
      method: string
      params?: Record<string, unknown>
    }
    if (message.method === this.options.freezeOn)
      return new Promise<Response>(() => {})
    if (message.id === undefined) return new Response(null, { status: 202 })
    if (message.method === 'initialize') {
      return rpc(message.id, {
        protocolVersion: '2025-06-18',
        capabilities: { tools: {} },
        serverInfo: { name: 'fake-neo', version: '0' },
      })
    }
    if (message.method === 'tools/list') {
      const tools = this.options.tools ?? [
        { name: 'run', description: FAKE_RUN_DESCRIPTION },
      ]
      const schema = {
        type: 'object',
        properties: { code: { type: 'string' } },
      }
      return rpc(message.id, {
        tools: tools.map((tool) => ({ ...tool, inputSchema: schema })),
      })
    }
    return this.call(message.id, message.params ?? {})
  }

  private call(
    id: number,
    params: Record<string, unknown>,
  ): Promise<Response> | Response {
    const args = params.arguments as { code: string; timeout: number }
    const meta = ((params._meta as Record<string, unknown> | undefined)?.[
      RUN_META_KEY
    ] ?? {}) as Record<string, unknown>
    this.calls.push({ args, meta })
    const script = this.options.run?.(args, meta) ?? {}
    if (script.rpcError) {
      return Response.json({ jsonrpc: '2.0', id, error: script.rpcError })
    }
    const { runId, status } = this.record(args, meta, script)
    if (script.hang) return new Promise<Response>(() => {})
    const result = {
      content: [{ type: 'text', text: script.text ?? `ran: ${args.code}` }],
      isError: script.isError ?? status !== 'ok',
      _meta: {
        [RUN_META_KEY]: {
          id: runId,
          status,
          effects: 'done',
          unknown: [],
          tasks: [],
          tabsScope: 'task',
        },
      },
    }
    if (!script.sse) return rpc(id, result)
    const message = JSON.stringify({ jsonrpc: '2.0', id, result })
    return new Response(
      `: keep-alive\n\nevent: message\ndata: ${message}\n\n`,
      {
        headers: { 'content-type': 'text/event-stream' },
      },
    )
  }

  /** Records the run as the host API will serve it: one operation per page, each pictured. */
  private record(
    args: { code: string },
    meta: Record<string, unknown>,
    script: FakeRunScript,
  ): { runId: string; status: string } {
    const runId = `run-${String(++this.seq).padStart(4, '0')}`
    const operations = (script.pages ?? []).map((page, index) => {
      const id = `${runId}.${index + 1}`
      const pictured = page.screenshot !== false
      if (pictured) this.files.set(`shot:${id}`, JPEG)
      return {
        id,
        runId,
        name: 'page.goto',
        kind: 'builtin',
        effect: 'write',
        page: { tabId: 1, url: page.url, title: page.title },
        hasScreenshot: pictured,
        internal: false,
      }
    })
    const downloads = (script.downloads ?? []).map((download, index) => {
      const bytes = download.bytes ? new Uint8Array(download.bytes) : null
      if (bytes) this.files.set(`download:${runId}:${index}`, bytes)
      return {
        index,
        url: 'https://example.test/file',
        suggestedFilename: download.name,
        state: bytes ? 'completed' : 'failed',
        ...(bytes ? { size: bytes.length } : {}),
      }
    })
    const status = script.status ?? (script.isError ? 'error' : 'ok')
    this.runs.set(runId, {
      id: runId,
      taskId: meta.taskId,
      requestId: meta.requestId,
      hostData: meta.hostData,
      status,
      complete: true,
      startedAt: Date.now(),
      operationCount: operations.length,
      tabs: [1],
      operations,
      downloads,
      code: args.code,
    })
    return { runId, status }
  }

  host(request: Request): Response {
    if (
      !this.token ||
      request.headers.get('authorization') !== `Bearer ${this.token}`
    ) {
      return Response.json({ code: 'unauthorized' }, { status: 401 })
    }
    const url = new URL(request.url)
    for (const [pattern, answer] of this.routes) {
      const match = pattern.exec(url.pathname)
      if (match) return answer(match.slice(1).map(decodeURIComponent), url)
    }
    return Response.json({ code: 'not_found' }, { status: 404 })
  }

  private readonly routes: ReadonlyArray<
    [RegExp, (parts: string[], url: URL) => Response]
  > = [
    [
      /^\/v1\/settings$/,
      () =>
        Response.json({
          settings: this.settings,
          defaults: {},
          file: {
            state: this.options.fileState ?? 'applied',
            unknown: [],
            unknownValues: [],
            invalid: [],
          },
        }),
    ],
    [
      /^\/v1\/runs$/,
      (_, url) =>
        Response.json({
          items: [...this.runs.values()]
            .filter(
              (run) =>
                run.requestId === url.searchParams.get('requestId') &&
                run.taskId === url.searchParams.get('taskId'),
            )
            .map(({ id, status }) => ({ id, status })),
        }),
    ],
    [
      /^\/v1\/runs\/([^/]+)$/,
      ([runId = '']) => jsonOr404(this.runs.get(runId)),
    ],
    [
      /^\/v1\/operations\/([^/]+)\/screenshot$/,
      ([id = '']) => bytesOr404(this.files.get(`shot:${id}`)),
    ],
    [
      /^\/v1\/runs\/([^/]+)\/downloads\/(\d+)$/,
      ([runId = '', index = '']) =>
        bytesOr404(this.files.get(`download:${runId}:${index}`)),
    ],
  ]
}

function rpc(id: number, result: unknown): Response {
  return Response.json({ jsonrpc: '2.0', id, result })
}

function jsonOr404(value: unknown): Response {
  return value === undefined
    ? Response.json({ code: 'not_found' }, { status: 404 })
    : Response.json(value)
}

function bytesOr404(bytes: Uint8Array<ArrayBuffer> | undefined): Response {
  return bytes ? new Response(bytes) : new Response(null, { status: 404 })
}
