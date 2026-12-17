import { createServer, type Server } from 'node:net'

export interface TestEnvironmentConfig {
  cdpPort: number
  serverPort: number
  extensionPort: number
}

export interface TestRuntimePlan {
  ports: TestEnvironmentConfig
  binaryPath: string
  headless: boolean
  extraArgs: string[]
}

function requestedPort(name: string, option?: number): number | undefined {
  const key = `BROWSEROS_TEST_${name}_PORT`
  const fallback =
    process.env.BROWSEROS_TEST_USE_ENV_PORTS === 'true'
      ? process.env[`BROWSEROS_${name}_PORT`]
      : undefined
  const raw = option ?? (process.env[key] || fallback)
  if (raw === undefined || raw === '') return undefined
  const port = Number(raw)
  if (!/^\d+$/.test(String(raw)) || port < 1 || port > 65535) {
    throw new Error(`Invalid ${key} value: ${raw}`)
  }
  return port
}

function listen(probe: Server, host: string, port: number): Promise<number> {
  return new Promise((resolve, reject) => {
    probe.once('error', (error: NodeJS.ErrnoException) => {
      reject(
        error.code === 'EADDRINUSE'
          ? new Error(`Port ${port} is already in use`, { cause: error })
          : error,
      )
    })
    probe.listen({ host, port, exclusive: true }, () => {
      const address = probe.address()
      if (!address || typeof address === 'string') {
        reject(new Error('Missing TCP address for test port'))
        return
      }
      resolve(address.port)
    })
  })
}

// macOS permits a loopback bind alongside an existing wildcard listener.
// Probe in turn since Linux treats the two binds as conflicting.
async function reservePort(probe: Server, port: number): Promise<number> {
  if (port !== 0) {
    for (const host of ['0.0.0.0', '::', '::1']) {
      const check = createServer()
      try {
        await listen(check, host, port)
      } catch (error) {
        const unavailable =
          error.code === 'EAFNOSUPPORT' || error.code === 'EADDRNOTAVAIL'
        if (!host.includes(':') || !unavailable) throw error
      } finally {
        if (check.listening) check.close()
      }
    }
  }
  return listen(probe, '127.0.0.1', port)
}

export async function checkPort(port: number): Promise<void> {
  const probe = createServer()
  try {
    await reservePort(probe, port)
  } finally {
    if (probe.listening) probe.close()
  }
}

/** Hold fixed ports first so the OS cannot assign one to another fixture endpoint. */
export async function resolveRuntimePorts(
  options: Partial<TestEnvironmentConfig> = {},
): Promise<TestEnvironmentConfig> {
  const requested = {
    cdpPort: requestedPort('CDP', options.cdpPort),
    serverPort: requestedPort('SERVER', options.serverPort),
    extensionPort: requestedPort('EXTENSION', options.extensionPort),
  }
  const ports = { cdpPort: 0, serverPort: 0, extensionPort: 0 }
  const probes: Server[] = []
  try {
    const keys = ['cdpPort', 'serverPort', 'extensionPort'] as const
    for (const key of [...keys].sort(
      (a, b) => (requested[b] ?? 0) - (requested[a] ?? 0),
    )) {
      const probe = createServer()
      probes.push(probe)
      ports[key] = await reservePort(probe, requested[key] ?? 0)
    }
    return ports
  } finally {
    for (const probe of probes) {
      if (probe.listening) probe.close()
    }
  }
}

export async function createTestRuntimePlan(
  options?: Partial<TestEnvironmentConfig>,
): Promise<TestRuntimePlan> {
  const extraArgs =
    process.env.BROWSEROS_TEST_EXTRA_ARGS?.split(/\s+/).filter(Boolean) ?? []
  if (
    extraArgs.some(
      (arg) =>
        /^--(user-data-dir|remote-debugging-port)(=|$)/.test(arg) ||
        arg === '--',
    )
  ) {
    throw new Error(
      'Browser arguments cannot override the test profile or CDP port',
    )
  }
  return {
    ports: await resolveRuntimePorts(options),
    binaryPath:
      process.env.BROWSEROS_BINARY ??
      '/Applications/BrowserOS.app/Contents/MacOS/BrowserOS',
    headless: process.env.BROWSEROS_TEST_HEADLESS !== 'false',
    extraArgs,
  }
}
