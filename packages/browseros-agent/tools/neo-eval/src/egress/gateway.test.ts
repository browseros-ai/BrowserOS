import { afterAll, beforeAll, describe, expect, test } from 'bun:test'
import { connect, createServer, type Server } from 'node:net'
import {
  type EgressEvent,
  HEALTH_BODY,
  HEALTH_HOST,
  REFUSED_HEADER,
  splitAuthority,
  startEgressProxy,
} from './gateway'
import { DEFAULT_POLICY } from './policy'

// A made-up public address the fake resolver hands out; dialing it reaches a local test server.
const PUBLIC_IP = '93.184.216.34'
const answers: Record<string, Array<{ address: string; family: number }>> = {
  'public.example': [{ address: PUBLIC_IP, family: 4 }],
  'inward.example': [{ address: '10.1.2.3', family: 4 }],
  'mixed.example': [
    { address: PUBLIC_IP, family: 4 },
    { address: '127.0.0.1', family: 4 },
  ],
}

let proxy: Server
let httpUpstream: Server
let echoUpstream: Server
let proxyPort = 0
const resolved: string[] = []
const dialed: string[] = []
const events: EgressEvent[] = []
const upstreamRequests: string[] = []

function listen(server: Server): Promise<number> {
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const address = server.address()
      resolve(typeof address === 'object' && address ? address.port : 0)
    })
  })
}

beforeAll(async () => {
  httpUpstream = createServer((socket) => {
    socket.once('data', (chunk) => {
      upstreamRequests.push(chunk.toString('latin1'))
      socket.end(
        'HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello',
      )
    })
  })
  echoUpstream = createServer((socket) => socket.pipe(socket))
  const httpPort = await listen(httpUpstream)
  const echoPort = await listen(echoUpstream)
  proxy = await startEgressProxy(
    0,
    {
      policy: DEFAULT_POLICY,
      resolve: async (host) => {
        resolved.push(host)
        const answer = answers[host]
        if (!answer) throw new Error('ENOTFOUND')
        return answer
      },
      dial: (address, port) => {
        dialed.push(`${address}:${port}`)
        if (address !== PUBLIC_IP)
          throw new Error(`test dialed a refused address ${address}`)
        return connect({
          host: '127.0.0.1',
          port: port === 443 ? echoPort : httpPort,
        })
      },
      log: (event) => events.push(event),
    },
    '127.0.0.1',
  )
  const address = proxy.address()
  proxyPort = typeof address === 'object' && address ? address.port : 0
})

afterAll(() => {
  proxy.close()
  httpUpstream.close()
  echoUpstream.close()
})

/** Sends `text` to the proxy and returns everything it answers until it closes. */
function exchange(text: string, after?: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const socket = connect({ host: '127.0.0.1', port: proxyPort })
    let out = ''
    let sentAfter = false
    socket.on('data', (chunk) => {
      out += chunk.toString('latin1')
      if (after && !sentAfter && out.includes('\r\n\r\n')) {
        sentAfter = true
        socket.write(after)
        setTimeout(() => socket.end(), 50)
      }
    })
    socket.on('close', () => resolve(out))
    socket.on('error', reject)
    socket.write(text)
  })
}

describe('egress proxy', () => {
  test.each([
    [
      'CONNECT host.docker.internal:9200 HTTP/1.1\r\nhost: host.docker.internal:9200\r\n\r\n',
    ],
    ['CONNECT host.docker.internal:9010 HTTP/1.1\r\n\r\n'],
    [
      'GET http://host.docker.internal:9200/ HTTP/1.1\r\nhost: host.docker.internal:9200\r\n\r\n',
    ],
    ['GET http://10.0.0.1/ HTTP/1.1\r\nhost: 10.0.0.1\r\n\r\n'],
    ['GET http://192.168.65.254:8080/ HTTP/1.1\r\n\r\n'],
    ['CONNECT [::1]:443 HTTP/1.1\r\n\r\n'],
    ['CONNECT inward.example:443 HTTP/1.1\r\n\r\n'],
    ['CONNECT mixed.example:443 HTTP/1.1\r\n\r\n'],
    ['GET http://odysseysbench.com/v2/ HTTP/1.1\r\n\r\n'],
    ['CONNECT github.com:443 HTTP/1.1\r\n\r\n'],
    ['CONNECT public.example:25 HTTP/1.1\r\n\r\n'],
  ])('refuses with the marker: %j', async (request) => {
    const before = dialed.length
    const answer = await exchange(request)
    expect(answer).toStartWith('HTTP/1.1 403')
    expect(answer.toLowerCase()).toContain(`${REFUSED_HEADER}: refused`)
    expect(dialed.length).toBe(before)
  })

  test('refuses denied names before any DNS lookup', async () => {
    resolved.length = 0
    await exchange('GET http://odysseysbench.com/ HTTP/1.1\r\n\r\n')
    await exchange('CONNECT host.docker.internal:443 HTTP/1.1\r\n\r\n')
    expect(resolved).toEqual([])
  })

  test('answers its health name itself, proving the client uses the proxy', async () => {
    const answer = await exchange(
      `GET http://${HEALTH_HOST}/health HTTP/1.1\r\n\r\n`,
    )
    expect(answer).toStartWith('HTTP/1.1 200')
    expect(answer).toContain(HEALTH_BODY)
  })

  test('forwards plain http to the checked address in origin form, one request per connection', async () => {
    upstreamRequests.length = 0
    const answer = await exchange(
      'GET http://public.example/wiki/Page?action=history HTTP/1.1\r\nhost: public.example\r\nproxy-connection: keep-alive\r\n\r\n',
    )
    expect(answer).toStartWith('HTTP/1.1 200')
    expect(answer).toEndWith('hello')
    const forwarded = upstreamRequests[0] ?? ''
    expect(forwarded).toStartWith('GET /wiki/Page?action=history HTTP/1.1\r\n')
    expect(forwarded.toLowerCase()).not.toContain('proxy-connection')
    expect(forwarded.toLowerCase()).toContain('connection: close')
  })

  test('tunnels CONNECT to the checked address', async () => {
    const answer = await exchange(
      'CONNECT public.example:443 HTTP/1.1\r\n\r\n',
      'ping-through-tunnel',
    )
    expect(answer).toStartWith('HTTP/1.1 200 Connection Established')
    expect(answer).toContain('ping-through-tunnel')
  })

  test('drains a large HTTP response completely when upstream closes immediately', async () => {
    const payload = Buffer.alloc(512 * 1024, 'A')
    const tail = Buffer.from('END-MARKER')
    const fullBody = Buffer.concat([payload, tail])
    const largeUpstream = createServer((socket) => {
      socket.once('data', () => {
        socket.end(
          Buffer.concat([
            Buffer.from(
              `HTTP/1.1 200 OK\r\ncontent-length: ${fullBody.length}\r\nconnection: close\r\n\r\n`,
            ),
            fullBody,
          ]),
        )
      })
    })
    const largePort = await listen(largeUpstream)
    const logged: EgressEvent[] = []
    const localProxy = await startEgressProxy(
      0,
      {
        policy: DEFAULT_POLICY,
        resolve: async () => [{ address: PUBLIC_IP, family: 4 }],
        dial: () => connect({ host: '127.0.0.1', port: largePort }),
        log: (event) => logged.push(event),
      },
      '127.0.0.1',
    )
    try {
      const addr = localProxy.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      const received = await new Promise<Buffer>((resolve, reject) => {
        const socket = connect({ host: '127.0.0.1', port })
        const chunks: Buffer[] = []
        let paused = false
        socket.on('data', (chunk) => {
          chunks.push(chunk)
          if (!paused) {
            paused = true
            socket.pause()
            setTimeout(() => socket.resume(), 40)
          }
        })
        socket.on('close', () => resolve(Buffer.concat(chunks)))
        socket.on('error', reject)
        socket.write(
          'GET http://public.example/large HTTP/1.1\r\nhost: public.example\r\n\r\n',
        )
      })
      const sep = received.indexOf('\r\n\r\n')
      expect(sep).toBeGreaterThan(0)
      const body = received.subarray(sep + 4)
      expect(body.length).toBe(fullBody.length)
      expect(body.subarray(-tail.length).toString('latin1')).toBe('END-MARKER')
      // Give the proxy's close event a tick to emit the egress log entry.
      await Bun.sleep(20)
      expect(logged).toHaveLength(1)
      expect(logged[0]?.decision).toBe('allowed')
      expect(logged[0]?.down).toBeGreaterThanOrEqual(fullBody.length)
    } finally {
      localProxy.close()
      largeUpstream.close()
    }
  })

  test('lets the upstream reply finish after a CONNECT client half-closes', async () => {
    const delayedUpstream = createServer({ allowHalfOpen: true }, (socket) => {
      socket.allowHalfOpen = true
      const chunks: Buffer[] = []
      socket.on('data', (chunk) => chunks.push(chunk))
      socket.on('end', () => {
        setTimeout(() => {
          socket.end(
            Buffer.concat([Buffer.from('reply:'), Buffer.concat(chunks)]),
          )
        }, 30)
      })
    })
    const delayedPort = await listen(delayedUpstream)
    const localProxy = await startEgressProxy(
      0,
      {
        policy: DEFAULT_POLICY,
        resolve: async () => [{ address: PUBLIC_IP, family: 4 }],
        dial: () =>
          connect({
            host: '127.0.0.1',
            port: delayedPort,
            allowHalfOpen: true,
          }),
        log: () => {},
      },
      '127.0.0.1',
    )
    try {
      const addr = localProxy.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      const answer = await new Promise<string>((resolve, reject) => {
        let out = ''
        let sent = false
        Bun.connect({
          hostname: '127.0.0.1',
          port,
          allowHalfOpen: true,
          socket: {
            open(socket) {
              socket.write('CONNECT public.example:443 HTTP/1.1\r\n\r\n')
            },
            data(socket, chunk) {
              out += Buffer.from(chunk).toString('latin1')
              if (!sent && out.includes('\r\n\r\n')) {
                sent = true
                socket.write('half-closed-payload')
                socket.shutdown()
              }
            },
            end(socket) {
              socket.end()
              resolve(out)
            },
            close() {
              resolve(out)
            },
            error(_socket, err) {
              reject(err)
            },
          },
        }).catch(reject)
      })
      expect(answer).toStartWith('HTTP/1.1 200 Connection Established')
      expect(answer).toContain('reply:half-closed-payload')
    } finally {
      localProxy.close()
      delayedUpstream.close()
    }
  })

  test('logs each decision with host, port and reason', async () => {
    await exchange('GET http://10.0.0.1/ HTTP/1.1\r\n\r\n')
    const refused = events.find((event) => event.host === '10.0.0.1')
    expect(refused).toMatchObject({ decision: 'refused', port: 80 })
    expect(refused?.reason).toMatch(/private/)
    const allowed = events.find(
      (event) =>
        event.host === 'public.example' && event.decision === 'allowed',
    )
    expect(allowed?.ip).toBe(PUBLIC_IP)
  })
})

describe('splitAuthority', () => {
  test('reads host and port, IPv6 brackets removed', () => {
    expect(splitAuthority('example.org:443')).toEqual({
      host: 'example.org',
      port: 443,
    })
    expect(splitAuthority('[2001:db8::1]:443')).toEqual({
      host: '2001:db8::1',
      port: 443,
    })
  })

  test('refuses a target without a valid port', () => {
    expect(splitAuthority('example.org')).toBeNull()
    expect(splitAuthority('example.org:99999')).toBeNull()
  })
})
