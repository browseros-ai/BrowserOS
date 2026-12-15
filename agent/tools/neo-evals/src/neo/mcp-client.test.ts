import { afterAll, describe, expect, test } from 'bun:test'
import {
  McpRpcError,
  McpUnreachableError,
  NeoMcp,
  onlyRunTool,
  parseRpcBody,
  RUN_META_KEY,
} from './mcp-client'

/** What the stand-in endpoint answers next, and what it was sent. */
let answer: (id: number) => Response | Promise<Response> = () =>
  new Response(null, { status: 500 })
const received: Array<{
  method: string
  params: Record<string, unknown>
  headers: Headers
}> = []

const server = Bun.serve({
  hostname: '127.0.0.1',
  port: 0,
  idleTimeout: 0,
  async fetch(request) {
    const message = (await request.json()) as {
      id: number
      method: string
      params: Record<string, unknown>
    }
    received.push({
      method: message.method,
      params: message.params,
      headers: request.headers,
    })
    return answer(message.id)
  },
})
afterAll(() => server.stop(true))

const url = () => new URL(`http://127.0.0.1:${server.port}/mcp`)
const mcp = (requestTimeoutMs = 5_000) => new NeoMcp(url(), requestTimeoutMs)
/** An answer that never comes: Neo took the request and froze. */
const never = () => new Promise<Response>(() => {})
const meta = {
  requestId: 'req-1',
  taskId: 'cmub-042',
  hostData: { by: 'model', step: 3 },
}

function runResult(runId: string, status: string, text: string) {
  return {
    content: [{ type: 'text', text }],
    isError: status !== 'ok',
    _meta: {
      [RUN_META_KEY]: {
        id: runId,
        status,
        effects: 'none',
        unknown: [],
        tasks: [],
        tabsScope: 'task',
      },
    },
  }
}

function sse(...messages: unknown[]): Response {
  const frames = [
    ': priming',
    ...messages.map(
      (message) => `event: message\ndata: ${JSON.stringify(message)}`,
    ),
  ]
  return new Response(`${frames.join('\n\n')}\n\n`, {
    headers: { 'content-type': 'text/event-stream' },
  })
}

describe('NeoMcp.run', () => {
  test('sends one tools/call of run with the code, Neo timeout and host metadata', async () => {
    answer = (id) =>
      Response.json({
        jsonrpc: '2.0',
        id,
        result: runResult('run-1', 'ok', '42'),
      })
    received.length = 0
    const reply = await mcp().run({ code: 'return 42', timeout: 120_000 }, meta)
    expect(reply).toEqual({
      text: '42',
      isError: false,
      runId: 'run-1',
      status: 'ok',
    })
    expect(received).toHaveLength(1)
    expect(received[0]?.method).toBe('tools/call')
    expect(received[0]?.params).toEqual({
      name: 'run',
      arguments: { code: 'return 42', timeout: 120_000 },
      _meta: { [RUN_META_KEY]: meta },
    })
    expect(received[0]?.headers.get('accept')).toBe(
      'application/json, text/event-stream',
    )
  })

  test('reads the reply from an SSE stream, past priming and other messages', async () => {
    answer = (id) =>
      sse(
        { jsonrpc: '2.0', method: 'notifications/progress', params: {} },
        {
          jsonrpc: '2.0',
          id: id + 100,
          result: runResult('other', 'ok', 'not mine'),
        },
        {
          jsonrpc: '2.0',
          id,
          result: runResult('run-2', 'ok', 'from the stream'),
        },
      )
    expect(await mcp().run({ code: 'return 1', timeout: 1_000 }, meta)).toEqual(
      {
        text: 'from the stream',
        isError: false,
        runId: 'run-2',
        status: 'ok',
      },
    )
  })

  test('a script that threw or timed out is a reply, not an error', async () => {
    for (const status of ['error', 'timeout']) {
      answer = (id) =>
        sse({
          jsonrpc: '2.0',
          id,
          result: runResult('run-3', status, 'TypeError: x is undefined'),
        })
      const reply = await mcp().run({ code: 'x.y', timeout: 1_000 }, meta)
      expect(reply).toEqual({
        text: 'TypeError: x is undefined',
        isError: true,
        runId: 'run-3',
        status,
      })
    }
  })

  test('a JSON-RPC error is McpRpcError: Neo answered', async () => {
    answer = (id) =>
      Response.json({
        jsonrpc: '2.0',
        id,
        error: { code: -32602, message: 'invalid params' },
      })
    const error = await mcp()
      .run({ code: '', timeout: 1 }, meta)
      .catch((caught) => caught)
    expect(error).toBeInstanceOf(McpRpcError)
    expect((error as McpRpcError).code).toBe(-32602)
  })

  test('no usable answer is McpUnreachableError: a bad status, a stream cut short, a closed port', async () => {
    answer = () => new Response('bad gateway', { status: 502 })
    await expect(
      mcp().run({ code: '', timeout: 1 }, meta),
    ).rejects.toBeInstanceOf(McpUnreachableError)

    answer = () =>
      new Response(': keep-alive\n\n', {
        headers: { 'content-type': 'text/event-stream' },
      })
    await expect(mcp().run({ code: '', timeout: 1 }, meta)).rejects.toThrow(
      /never arrived/,
    )

    const closed = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch: () => new Response(),
    })
    const port = closed.port
    closed.stop(true)
    const gone = new NeoMcp(new URL(`http://127.0.0.1:${port}/mcp`), 5_000)
    await expect(
      gone.run({ code: '', timeout: 1 }, meta),
    ).rejects.toBeInstanceOf(McpUnreachableError)
  })

  test('an aborted call rejects with the abort, not as unreachable', async () => {
    answer = () =>
      new Response(new ReadableStream({ start() {} }), {
        headers: { 'content-type': 'text/event-stream' },
      })
    const controller = new AbortController()
    const call = mcp().run({ code: '', timeout: 1 }, meta, controller.signal)
    setTimeout(() => controller.abort(new Error('time_limit')), 20)
    const error = await call.catch((caught) => caught)
    expect(error).not.toBeInstanceOf(McpUnreachableError)
    expect(controller.signal.aborted).toBe(true)
  })
})

describe('start-up calls', () => {
  test('initialize, then every tool across pages', async () => {
    received.length = 0
    let page = 0
    answer = (id) => {
      const method = received.at(-1)?.method
      if (method === 'notifications/initialized')
        return new Response(null, { status: 202 })
      if (method === 'initialize')
        return Response.json({
          jsonrpc: '2.0',
          id,
          result: { protocolVersion: '2025-06-18' },
        })
      page += 1
      return Response.json({
        jsonrpc: '2.0',
        id,
        result:
          page === 1
            ? {
                tools: [{ name: 'run', description: 'd', inputSchema: {} }],
                nextCursor: 'p2',
              }
            : { tools: [{ name: 'extra' }] },
      })
    }
    const client = mcp()
    await client.initialize()
    const tools = await client.listTools()
    expect(received.map((entry) => entry.method)).toEqual([
      'initialize',
      'notifications/initialized',
      'tools/list',
      'tools/list',
    ])
    expect(tools.map((tool) => tool.name)).toEqual(['run', 'extra'])
  })

  test('a start-up request Neo takes and never answers is McpUnreachableError at its deadline', async () => {
    const unanswered = async (call: Promise<unknown>, method: string) => {
      const error = await call.catch((caught) => caught)
      expect(error).toBeInstanceOf(McpUnreachableError)
      expect((error as Error).message).toBe(
        `${url()}: no answer to ${method} within 0.1 s`,
      )
    }
    answer = never
    await unanswered(mcp(100).initialize(), 'initialize')

    answer = (id) =>
      received.at(-1)?.method === 'initialize'
        ? Response.json({ jsonrpc: '2.0', id, result: {} })
        : never()
    await unanswered(mcp(100).initialize(), 'notifications/initialized')

    // Headers sent, and a body that never ends.
    answer = () =>
      new Response(new ReadableStream({ start() {} }), {
        headers: { 'content-type': 'text/event-stream' },
      })
    await unanswered(mcp(100).listTools(), 'tools/list')
  })

  test("the caller's abort still ends a start-up request as the abort, not as unreachable", async () => {
    answer = never
    const controller = new AbortController()
    const call = mcp(5_000).initialize(controller.signal)
    setTimeout(() => controller.abort(new Error('interrupted')), 20)
    const error = await call.catch((caught) => caught)
    expect(error).not.toBeInstanceOf(McpUnreachableError)
    expect(controller.signal.aborted).toBe(true)
  })
})

describe('onlyRunTool', () => {
  test('passes exactly one tool named run, with its description and schema', () => {
    expect(
      onlyRunTool([
        {
          name: 'run',
          description: 'Runs JS',
          inputSchema: { type: 'object' },
        },
      ]),
    ).toEqual({
      name: 'run',
      description: 'Runs JS',
      inputSchema: { type: 'object' },
    })
  })

  test('refuses any other surface', () => {
    const tool = (name: string) => ({ name, description: '', inputSchema: {} })
    expect(() => onlyRunTool([])).toThrow(
      /exactly one MCP tool, run; it offers none/,
    )
    expect(() => onlyRunTool([tool('run'), tool('snapshot')])).toThrow(
      /offers run, snapshot/,
    )
    expect(() => onlyRunTool([tool('evaluate')])).toThrow(/offers evaluate/)
  })
})

describe('parseRpcBody', () => {
  test('plain JSON, a JSON batch, and SSE with CRLF frames', () => {
    expect(
      parseRpcBody('application/json', '{"jsonrpc":"2.0","id":7,"result":1}', 7)
        .result,
    ).toBe(1)
    expect(
      parseRpcBody(
        'application/json',
        '[{"id":1,"result":"a"},{"id":2,"result":"b"}]',
        2,
      ).result,
    ).toBe('b')
    const body =
      'event: message\r\ndata: {"jsonrpc":"2.0",\r\ndata: "id":3,"result":"ok"}\r\n\r\n'
    expect(
      parseRpcBody('text/event-stream; charset=utf-8', body, 3).result,
    ).toBe('ok')
  })

  test('a body without the answer is a reply that never arrived', () => {
    expect(() => parseRpcBody('application/json', 'not json', 1)).toThrow(
      McpUnreachableError,
    )
    expect(() =>
      parseRpcBody('text/event-stream', 'data: {"id":2}\n\n', 1),
    ).toThrow(McpUnreachableError)
  })
})
