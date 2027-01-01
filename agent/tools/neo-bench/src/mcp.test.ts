import { describe, expect, test } from 'bun:test'

import { McpTransportError, NeoMcpClient, parseRpcBody } from './mcp'
import { startMockServer } from './mock-server'

describe('parseRpcBody', () => {
  test('reads JSON replies and JSON-RPC batches', () => {
    expect(parseRpcBody('{"jsonrpc":"2.0","id":3,"result":{"ok":true}}', 'application/json', 3)).toEqual({
      jsonrpc: '2.0',
      id: 3,
      result: { ok: true },
    })
    const batch = parseRpcBody(
      '[{"jsonrpc":"2.0","id":1,"result":1},{"jsonrpc":"2.0","id":2,"result":2}]',
      'application/json',
      2,
    )
    expect(batch).toEqual({ jsonrpc: '2.0', id: 2, result: 2 })
  })

  test('finds the reply event in SSE, skipping comments, priming retry and malformed events', () => {
    const body = [
      'retry: 3000',
      'id: 0',
      'data: {"jsonrpc":"2.0","method":"notifications/progress"}',
      '',
      ': keep-alive',
      'event: message',
      'data: not-json',
      '',
      'event: message',
      'data: {"jsonrpc":"2.0","id":4,"result":{"a":1}}',
      '',
    ].join('\n')
    expect(parseRpcBody(body, 'text/event-stream; charset=utf-8', 4)).toEqual({
      jsonrpc: '2.0',
      id: 4,
      result: { a: 1 },
    })
    expect(parseRpcBody(body, 'text/event-stream', 99)).toBeNull()
  })
})

for (const sse of [false, true]) {
  describe(`NeoMcpClient against the mock (${sse ? 'SSE' : 'JSON'} replies)`, () => {
    for (const protocol of ['legacy', 'modern'] as const) {
      test(`hands off, lists tools and runs one script (${protocol})`, async () => {
        const mock = startMockServer({ sse })
        try {
          const client = new NeoMcpClient({ url: mock.url, protocol })
          const handshake = await client.handshake()
          expect(handshake.toolName).toBe('run')
          expect(handshake.toolDescriptionChars).toBeGreaterThan(20)
          expect(handshake.toolsListMs).toBeGreaterThanOrEqual(0)
          if (protocol === 'legacy') {
            expect(handshake.serverVersion).toBe('0.1.0')
            expect(handshake.protocolVersion).toBe('2025-11-25')
            expect(handshake.initializeMs).toBeGreaterThanOrEqual(0)
          } else {
            expect(handshake.serverVersion).toBeNull()
            expect(handshake.protocolVersion).toBe('2026-07-28')
            expect(handshake.initializeMs).toBe(0)
          }
          const reply = await client.run('return 42')
          expect(reply.ok).toBe(true)
          expect(reply.value).toBe(42)
          expect(reply.valueChars).toBe(2)
          expect(reply.meta?.id).toBeNumber()
          expect(reply.timing.ms).toBeGreaterThan(0)
          expect(reply.timing.bytes).toBeGreaterThan(0)
          // handshake is initialize + initialized notification + tools/list (legacy) or just
          // tools/list (modern), then one POST per run on both.
          expect(mock.requests).toBe(protocol === 'modern' ? 2 : 4)
        } finally {
          await mock.stop()
        }
      })
    }

    test('modern requests carry the 2026-07-28 routing headers', async () => {
      const mock = startMockServer({ sse })
      try {
        const modern = new NeoMcpClient({ url: mock.url, protocol: 'modern' })
        await modern.run('return 1')
        const [headers] = mock.headers
        expect(headers['mcp-method']).toBe('tools/call')
        expect(headers['mcp-name']).toBe('run')
        expect(headers['mcp-protocol-version']).toBe('2026-07-28')
        const meta = (mock.bodies[0].params as { _meta?: Record<string, unknown> })._meta
        expect(meta?.['io.modelcontextprotocol/protocolVersion']).toBe('2026-07-28')
        expect(meta?.['io.modelcontextprotocol/clientCapabilities']).toEqual({})
        const legacy = new NeoMcpClient({ url: mock.url, protocol: 'legacy' })
        await legacy.initialize()
        const legacyInit = mock.headers[mock.headers.length - 2]
        expect(legacyInit['mcp-method']).toBeUndefined()
        expect(legacyInit['mcp-name']).toBeUndefined()
      } finally {
        await mock.stop()
      }
    })

    test('modern run skips the initialize round trip; legacy does not', async () => {
      const mock = startMockServer({ sse })
      try {
        const before = mock.requests
        const modern = new NeoMcpClient({ url: mock.url, protocol: 'modern' })
        expect((await modern.run('return 1')).ok).toBe(true)
        expect(mock.requests - before).toBe(1)
        const afterModern = mock.requests
        const legacy = new NeoMcpClient({ url: mock.url, protocol: 'legacy' })
        expect((await legacy.run('return 1')).ok).toBe(true)
        // initialize + notifications/initialized + tools/call
        expect(mock.requests - afterModern).toBe(3)
      } finally {
        await mock.stop()
      }
    })

    test('a failing script is a tool error, not a transport error', async () => {
      const mock = startMockServer({ sse })
      try {
        const client = new NeoMcpClient({ url: mock.url, protocol: 'modern' })
        const reply = await client.run("throw new Error('x')")
        expect(reply.ok).toBe(false)
        expect(reply.error).toMatchObject({ code: 'script_error', owner: 'script' })
        expect(reply.meta?.status).toBe('error')
        expect(reply.valueChars).toBe(0)
      } finally {
        await mock.stop()
      }
    })
  })
}

describe('NeoMcpClient transport errors', () => {
  test('HTTP errors throw McpTransportError with timing', async () => {
    const client = new NeoMcpClient({
      url: 'http://127.0.0.1:1/mcp',
      protocol: 'modern',
      timeoutMs: 2000,
    })
    let caught: unknown
    try {
      await client.run('return 1')
    } catch (error) {
      caught = error
    }
    expect(caught).toBeInstanceOf(McpTransportError)
    const timing = (caught as McpTransportError).timing
    expect(timing.status).toBe(0)
    expect(timing.ms).toBeGreaterThanOrEqual(0)
  })
})
