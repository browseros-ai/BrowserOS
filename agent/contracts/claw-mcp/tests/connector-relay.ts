/**
 * The hosted connector relay, answered on loopback so no case can reach the real worker.
 *
 * The server only ever talks to the relay: it sends the licence the test gateway signed and gets
 * back the provider's reply, marked with `x-neo-delivery`. This stands in for both, with one app,
 * one read action and no connected accounts, and keeps every request for the case to check.
 */
import assert from 'node:assert/strict'

export const RELAY_ACTION = 'GMAIL_FETCH_EMAILS'

interface RelayedRequest {
  method: string
  path: string
  query: Record<string, string>
  headers: Record<string, string>
  body: string
}

export function connectorRelay() {
  const requests: RelayedRequest[] = []
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      const { pathname, searchParams } = new URL(request.url)
      requests.push({
        method: request.method,
        path: pathname,
        query: Object.fromEntries(searchParams),
        headers: Object.fromEntries(request.headers),
        body: await request.text(),
      })
      const items = {
        '/v1/connectors/connected_accounts': [],
        '/v1/connectors/toolkits': [
          {
            slug: 'gmail',
            name: 'Gmail',
            type: 'native',
            enabled: true,
            is_no_auth: false,
            composio_managed_auth_schemes: ['OAUTH2'],
            meta: { description: 'Read and send email.', categories: [] },
          },
        ],
        '/v1/connectors/tools': [
          {
            slug: RELAY_ACTION,
            name: 'Fetch emails',
            description: 'Search and fetch Gmail messages.',
            toolkit: { slug: 'gmail' },
            input_parameters: {
              type: 'object',
              properties: { query: { type: 'string' } },
            },
            tags: ['readOnlyHint'],
          },
        ],
      }[pathname]
      // Without the delivery header the server reads this as a worker with no connector routes.
      if (!items) return new Response(null, { status: 404 })
      return Response.json(
        { items, next_cursor: null },
        { headers: { 'x-neo-delivery': 'relayed' } },
      )
    },
  })
  assert(server.port)
  return {
    port: server.port,
    requests,
    async [Symbol.asyncDispose]() {
      await server.stop(true)
    },
  }
}
