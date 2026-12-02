/**
 * The gateway container's one process: the only way in to, and out of, an eval's Neo.
 *
 *   this Mac 127.0.0.1:<ports Docker picks> ─▶ gateway :9010 / :9300 ─▶ neo:9010 (MCP) / neo:9300 (host API)
 *   Neo's browser and server ─▶ egress:3128 (this proxy) ─▶ policy.ts ─▶ the public internet only
 *
 * Neo is attached only to an internal Docker network, which cannot publish ports and has no route
 * out, so it reaches the world solely through this proxy (Chrome's `--proxy-server` and the
 * server's `HTTPS_PROXY`). The proxy resolves each name itself, checks every resolved address,
 * and dials exactly the address it checked. A refusal answers `403` with the header
 * `x-neo-eval-egress: refused`, which the launch check looks for as proof the block held.
 * Every request is one JSON line on stdout (host, port, address, decision, bytes): the harness
 * saves them as the attempt's record of the hosts it reached.
 *
 * Mounted read-only into a pinned `oven/bun` image and run as `bun /app/gateway.ts`; it imports
 * only Node builtins and policy.ts, which sits beside it.
 */

import { lookup } from 'node:dns/promises'
import { connect, createServer, type Server, type Socket } from 'node:net'
import {
  checkHost,
  DEFAULT_POLICY,
  type EgressPolicy,
  pickAddress,
} from './policy'

export const REFUSED_HEADER = 'x-neo-eval-egress'
/** A name only this proxy answers: a browser that loads it is provably using the proxy. */
export const HEALTH_HOST = 'egress.neo-eval.invalid'
export const HEALTH_BODY = 'neo-eval egress ok'
export const REFUSED_BODY = 'neo-eval egress refused'

const MAX_HEAD_BYTES = 64 * 1024
const DIAL_TIMEOUT_MS = 10_000
const IDLE_TIMEOUT_MS = 180_000

export interface EgressEvent {
  t: string
  kind: 'connect' | 'http' | 'health' | 'bad'
  host: string
  port: number
  ip?: string
  decision: 'allowed' | 'refused' | 'failed'
  reason?: string
  up?: number
  down?: number
  ms?: number
}

export interface ProxyDeps {
  policy: EgressPolicy
  resolve(host: string): Promise<Array<{ address: string; family: number }>>
  dial(address: string, port: number): Socket
  log(event: EgressEvent): void
}

/** The production dependencies: the system resolver and plain TCP. */
export function systemDeps(
  policy: EgressPolicy,
  log: (event: EgressEvent) => void,
): ProxyDeps {
  return {
    policy,
    resolve: (host) => lookup(host, { all: true, verbatim: true }),
    dial: (address, port) =>
      connect({ host: address, port, allowHalfOpen: true }),
    log,
  }
}

interface Head {
  method: string
  target: string
  headers: Array<[string, string]>
  rest: Buffer
}

function parseHead(buffer: Buffer): Head | 'incomplete' | 'bad' {
  const end = buffer.indexOf('\r\n\r\n')
  if (end < 0) return buffer.length > MAX_HEAD_BYTES ? 'bad' : 'incomplete'
  const lines = buffer.subarray(0, end).toString('latin1').split('\r\n')
  const [method, target, version] = (lines[0] ?? '').split(' ')
  if (!method || !target || !version?.startsWith('HTTP/')) return 'bad'
  const headers: Array<[string, string]> = []
  for (const line of lines.slice(1)) {
    const colon = line.indexOf(':')
    if (colon <= 0) return 'bad'
    headers.push([line.slice(0, colon).trim(), line.slice(colon + 1).trim()])
  }
  return { method, target, headers, rest: buffer.subarray(end + 4) }
}

/** `host:port` of a CONNECT target; brackets around an IPv6 literal are removed. */
export function splitAuthority(
  authority: string,
): { host: string; port: number } | null {
  const colon = authority.lastIndexOf(':')
  if (colon <= 0) return null
  let host = authority.slice(0, colon)
  const port = Number(authority.slice(colon + 1))
  if (host.startsWith('[') && host.endsWith(']')) host = host.slice(1, -1)
  if (!host || !Number.isInteger(port) || port < 1 || port > 65_535) return null
  return { host, port }
}

function reply(
  socket: Socket,
  status: string,
  headers: Record<string, string>,
  body: string,
): void {
  const lines = [`HTTP/1.1 ${status}`]
  for (const [name, value] of Object.entries(headers))
    lines.push(`${name}: ${value}`)
  lines.push(
    `content-length: ${Buffer.byteLength(body)}`,
    'connection: close',
    '',
    body,
  )
  socket.end(lines.join('\r\n'))
  // handle() pauses client before deciding; resume so peer EOF closes the half-open socket.
  socket.resume()
}

function refuse(socket: Socket, reason: string): void {
  reply(
    socket,
    '403 Forbidden',
    {
      [REFUSED_HEADER]: 'refused',
      'content-type': 'text/plain; charset=utf-8',
    },
    `${REFUSED_BODY}: ${reason}\n`,
  )
}

/** Name check, then the proxy's own resolution and address check: the address to dial, or a refusal. */
async function decide(
  host: string,
  port: number,
  deps: ProxyDeps,
): Promise<{ address: string } | { reason: string }> {
  const byName = checkHost(host, port, deps.policy)
  if (byName) return byName
  let addresses: Array<{ address: string; family: number }>
  try {
    addresses = await deps.resolve(host)
  } catch {
    return { reason: 'name did not resolve' }
  }
  return pickAddress(addresses, deps.policy)
}

/**
 * Half-closes `socket`'s writable side once queued writes drain. On Node, `socket.end()` already
 * half-closes when `allowHalfOpen` is true; on Bun, `Socket.prototype.end()` closes the readable
 * side too, so while the peer may still send we call `_handle.shutdown()` after draining and only
 * finish `socket.end()` once reading has also ended.
 */
function halfClose(socket: Socket): void {
  if (socket.destroyed || socket.writableEnded) return
  const handle = (socket as Socket & { _handle?: { shutdown?: () => void } })
    ._handle
  if (typeof Bun !== 'undefined' && !socket.readableEnded && handle?.shutdown) {
    const shutdown = () => {
      if (socket.destroyed || socket.writableEnded) return
      if (socket.readableEnded) {
        socket.end()
        return
      }
      handle.shutdown?.()
      socket.once('end', () => {
        if (!socket.destroyed && !socket.writableEnded) socket.end()
      })
    }
    if (socket.writableLength > 0) {
      // Queues behind every pending write whether or not writableNeedDrain is set.
      socket.write(Buffer.alloc(0), (error) => {
        if (!error) shutdown()
      })
    } else {
      shutdown()
    }
    return
  }
  socket.end()
}

/**
 * Pipes two sockets with backpressure and independent half-close so queued bytes drain before
 * either side closes, then reports the bytes each way once both sides are done.
 */
function splice(
  client: Socket,
  upstream: Socket,
  done: (up: number, down: number) => void,
): void {
  let up = 0
  let down = 0
  let closed = 0
  let reported = false
  const ended = new WeakSet<Socket>()
  const report = () => {
    if (reported) return
    reported = true
    done(up, down)
  }
  const abort = () => {
    client.destroy()
    upstream.destroy()
    report()
  }
  const closeWrite = (socket: Socket) => {
    if (ended.has(socket)) return
    ended.add(socket)
    halfClose(socket)
  }
  const forward = (
    from: Socket,
    to: Socket,
    count: (bytes: number) => void,
  ) => {
    from.on('data', (chunk: Buffer) => {
      count(chunk.length)
      if (to.destroyed || to.writableEnded || ended.has(to)) return
      if (!to.write(chunk)) from.pause()
    })
    to.on('drain', () => {
      if (!from.destroyed) from.resume()
    })
    from.on('end', () => closeWrite(to))
    if (from.readableEnded) closeWrite(to)
  }
  client.allowHalfOpen = true
  upstream.allowHalfOpen = true
  client.removeAllListeners('timeout')
  forward(client, upstream, (bytes) => {
    up += bytes
  })
  forward(upstream, client, (bytes) => {
    down += bytes
  })
  for (const socket of [client, upstream]) {
    socket.setTimeout(IDLE_TIMEOUT_MS, abort)
    socket.on('error', abort)
    socket.on('close', (hadError) => {
      if (hadError) return abort()
      const other = socket === client ? upstream : client
      closeWrite(other)
      closed += 1
      if (closed >= 2) report()
    })
  }
}

/** Opens `address:port`, failing after the dial timeout. */
function dial(deps: ProxyDeps, address: string, port: number): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = deps.dial(address, port)
    const timer = setTimeout(() => {
      socket.destroy()
      reject(new Error('dial timeout'))
    }, DIAL_TIMEOUT_MS)
    socket.once('connect', () => {
      clearTimeout(timer)
      resolve(socket)
    })
    socket.once('error', (error) => {
      clearTimeout(timer)
      reject(error)
    })
  })
}

async function handle(
  client: Socket,
  head: Head,
  deps: ProxyDeps,
): Promise<void> {
  const started = Date.now()
  const log = (event: Omit<EgressEvent, 't'>) =>
    deps.log({ t: new Date().toISOString(), ...event })
  client.pause()

  if (head.method === 'CONNECT') {
    const authority = splitAuthority(head.target)
    if (!authority) {
      log({
        kind: 'bad',
        host: head.target.slice(0, 200),
        port: 0,
        decision: 'refused',
        reason: 'bad CONNECT target',
      })
      return refuse(client, 'bad CONNECT target')
    }
    const decision = await decide(authority.host, authority.port, deps)
    if ('reason' in decision) {
      log({
        kind: 'connect',
        ...authority,
        decision: 'refused',
        reason: decision.reason,
      })
      return refuse(client, decision.reason)
    }
    let upstream: Socket
    try {
      upstream = await dial(deps, decision.address, authority.port)
    } catch (error) {
      log({
        kind: 'connect',
        ...authority,
        ip: decision.address,
        decision: 'failed',
        reason: String((error as Error).message),
      })
      return reply(
        client,
        '502 Bad Gateway',
        { [REFUSED_HEADER]: 'failed' },
        'neo-eval egress could not connect\n',
      )
    }
    client.write('HTTP/1.1 200 Connection Established\r\n\r\n')
    if (head.rest.length > 0) upstream.write(head.rest)
    splice(client, upstream, (up, down) =>
      log({
        kind: 'connect',
        ...authority,
        ip: decision.address,
        decision: 'allowed',
        up,
        down,
        ms: Date.now() - started,
      }),
    )
    client.resume()
    return
  }

  let url: URL
  try {
    url = new URL(head.target)
  } catch {
    log({
      kind: 'bad',
      host: head.target.slice(0, 200),
      port: 0,
      decision: 'refused',
      reason: 'not an absolute http URL',
    })
    return refuse(client, 'not an absolute http URL')
  }
  const host = url.hostname.replace(/^\[|\]$/g, '')
  const port = url.port ? Number(url.port) : 80
  if (url.protocol !== 'http:') {
    log({
      kind: 'bad',
      host,
      port,
      decision: 'refused',
      reason: `scheme ${url.protocol}`,
    })
    return refuse(client, `scheme ${url.protocol} (use CONNECT for https)`)
  }
  if (host.toLowerCase() === HEALTH_HOST) {
    log({ kind: 'health', host, port, decision: 'allowed' })
    return reply(
      client,
      '200 OK',
      { 'content-type': 'text/plain; charset=utf-8' },
      `${HEALTH_BODY}\n`,
    )
  }
  const decision = await decide(host, port, deps)
  if ('reason' in decision) {
    log({
      kind: 'http',
      host,
      port,
      decision: 'refused',
      reason: decision.reason,
    })
    return refuse(client, decision.reason)
  }
  let upstream: Socket
  try {
    upstream = await dial(deps, decision.address, port)
  } catch (error) {
    log({
      kind: 'http',
      host,
      port,
      ip: decision.address,
      decision: 'failed',
      reason: String((error as Error).message),
    })
    return reply(
      client,
      '502 Bad Gateway',
      { [REFUSED_HEADER]: 'failed' },
      'neo-eval egress could not connect\n',
    )
  }
  // Origin-form request line, hop-by-hop and proxy headers dropped, and one request per connection:
  // the upstream closes after its answer, so a reused client connection can never reach another host.
  const hopByHop = new Set([
    'proxy-connection',
    'proxy-authorization',
    'connection',
    'keep-alive',
  ])
  const lines = [`${head.method} ${url.pathname}${url.search} HTTP/1.1`]
  for (const [name, value] of head.headers) {
    if (!hopByHop.has(name.toLowerCase())) lines.push(`${name}: ${value}`)
  }
  lines.push('connection: close', '', '')
  upstream.write(lines.join('\r\n'))
  if (head.rest.length > 0) upstream.write(head.rest)
  splice(client, upstream, (up, down) =>
    log({
      kind: 'http',
      host,
      port,
      ip: decision.address,
      decision: 'allowed',
      up,
      down,
      ms: Date.now() - started,
    }),
  )
  client.resume()
}

/** Starts the egress proxy on `port`. */
export function startEgressProxy(
  port: number,
  deps: ProxyDeps,
  hostname = '0.0.0.0',
): Promise<Server> {
  const server = createServer({ allowHalfOpen: true }, (client) => {
    client.allowHalfOpen = true
    let buffer = Buffer.alloc(0)
    const onPreHeadEnd = () => {
      if (!client.writableEnded) client.end()
    }
    const onData = (chunk: Buffer) => {
      buffer = Buffer.concat([buffer, chunk])
      const head = parseHead(buffer)
      if (head === 'incomplete') return
      client.off('data', onData)
      client.off('end', onPreHeadEnd)
      if (head === 'bad') {
        deps.log({
          t: new Date().toISOString(),
          kind: 'bad',
          host: '',
          port: 0,
          decision: 'refused',
          reason: 'malformed request',
        })
        return refuse(client, 'malformed request')
      }
      handle(client, head, deps).catch(() => client.destroy())
    }
    client.on('data', onData)
    client.on('end', onPreHeadEnd)
    client.on('error', () => client.destroy())
    client.setTimeout(IDLE_TIMEOUT_MS, () => client.destroy())
  })
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(port, hostname, () => resolve(server))
  })
}

/** Plain TCP forwards (`listen=host:port`), the harness's way in to Neo's MCP and host API. */
export function startForwards(spec: string): Server[] {
  return spec
    .split(',')
    .map((entry) => entry.trim())
    .filter(Boolean)
    .map((entry) => {
      const [listen, target] = entry.split('=')
      const to = target ? splitAuthority(target) : null
      if (!listen || !to) throw new Error(`gateway: bad forward ${entry}`)
      const server = createServer({ allowHalfOpen: true }, (client) => {
        client.allowHalfOpen = true
        const upstream = connect({
          host: to.host,
          port: to.port,
          allowHalfOpen: true,
        })
        upstream.allowHalfOpen = true
        client.pipe(upstream)
        upstream.pipe(client)
        const close = () => {
          client.destroy()
          upstream.destroy()
        }
        client.on('error', close)
        upstream.on('error', close)
        client.on('close', (hadError) => {
          if (hadError) close()
          else halfClose(upstream)
        })
        upstream.on('close', (hadError) => {
          if (hadError) close()
          else halfClose(client)
        })
      })
      server.listen(Number(listen), '0.0.0.0')
      return server
    })
}

if (import.meta.main) {
  const list = (value: string | undefined) =>
    (value ?? '')
      .split(',')
      .map((item) => item.trim())
      .filter(Boolean)
  const policy: EgressPolicy = {
    ...DEFAULT_POLICY,
    deniedHosts: [
      ...DEFAULT_POLICY.deniedHosts,
      ...list(process.env.EGRESS_DENY_HOSTS),
    ],
    deniedIps: list(process.env.EGRESS_DENY_IPS),
  }
  const write = (event: EgressEvent) =>
    process.stdout.write(`${JSON.stringify(event)}\n`)
  startForwards(process.env.EGRESS_FORWARDS ?? '')
  await startEgressProxy(
    Number(process.env.EGRESS_PORT ?? 3128),
    systemDeps(policy, write),
  )
  process.stdout.write(
    `${JSON.stringify({ t: new Date().toISOString(), kind: 'ready', deniedIps: policy.deniedIps })}\n`,
  )
}
