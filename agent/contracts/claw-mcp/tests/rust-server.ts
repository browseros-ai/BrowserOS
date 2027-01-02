/**
 * Boots the production Rust server against the harness browser's CDP port via
 * a temporary sidecar. The sandboxed user and BrowserClaw directories keep
 * audit state, downloads, and spill files isolated from the developer's data.
 */

import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { type BrowserProtocol, browserProtocol, findFreePort } from './browser'

const MONOREPO_ROOT = resolve(import.meta.dir, '../../..')
const HEALTH_ATTEMPTS = 150
const HEALTH_INTERVAL_MS = 200
const STOP_GRACE_MS = 6_000
const LOG_TAIL_LINES = 40

export interface ContractServer {
  logTail(): string
  baseUrl: string
  /** Sandboxed home — downloads and other per-user paths live under it. */
  homeDir: string
  stop(): Promise<void>
}

interface SpawnedServer {
  child: Bun.Subprocess<'ignore', 'pipe', 'pipe'>
  logTail(): string
}

function watchLogs(
  child: Bun.Subprocess<'ignore', 'pipe', 'pipe'>,
): () => string {
  const lines: string[] = []
  const consume = async (stream: ReadableStream<Uint8Array>) => {
    const decoder = new TextDecoder()
    let pending = ''
    try {
      for await (const chunk of stream) {
        pending += decoder.decode(chunk, { stream: true })
        const parts = pending.split('\n')
        pending = parts.pop() ?? ''
        lines.push(...parts)
        if (lines.length > LOG_TAIL_LINES) {
          lines.splice(0, lines.length - LOG_TAIL_LINES)
        }
      }
      if (pending) lines.push(pending)
    } catch {
      // The stream errors when the process is force-killed mid-read;
      // the log tail is best-effort, so swallow it rather than surface
      // an unhandledRejection.
    }
  }
  void consume(child.stdout)
  void consume(child.stderr)
  return () => lines.join('\n')
}

export async function sandboxEnv(
  root: string,
): Promise<Record<string, string>> {
  const home = join(root, 'home')
  await mkdir(join(home, '.config'), { recursive: true })
  return {
    ...process.env,
    HOME: home,
    USERPROFILE: home,
    XDG_CONFIG_HOME: join(home, '.config'),
    CLAUDE_CONFIG_DIR: home,
    APPDATA: join(home, 'AppData', 'Roaming'),
    LOCALAPPDATA: join(home, 'AppData', 'Local'),
    BROWSERCLAW_DIR: join(root, 'browserclaw'),
    BROWSEROS_DIR: join(root, 'browseros'),
    BROWSEROS_OUTPUT_DIR: join(root, 'browseros', 'tool-output'),
    CLAW_ANALYTICS_ENABLED: 'false',
  }
}

export async function writeSidecar(
  root: string,
  serverPort: number,
  cdpPort: number,
): Promise<string> {
  const resources = join(root, 'resources')
  await mkdir(resources, { recursive: true })
  const path = join(root, 'sidecar.json')
  await writeFile(
    path,
    JSON.stringify({
      ports: { server: serverPort, cdp: cdpPort },
      directories: { resources },
      flags: { devMode: false },
    }),
  )
  return path
}

async function waitUntilHealthy(
  baseUrl: string,
  spawned: SpawnedServer,
  label: string,
): Promise<void> {
  for (let attempt = 0; attempt < HEALTH_ATTEMPTS; attempt += 1) {
    if (spawned.child.exitCode !== null) {
      throw new Error(
        `${label} exited with ${spawned.child.exitCode} before becoming healthy:\n${spawned.logTail()}`,
      )
    }
    try {
      const response = await fetch(`${baseUrl}/system/health`, {
        signal: AbortSignal.timeout(1_000),
      })
      if (response.ok) return
    } catch {}
    await Bun.sleep(HEALTH_INTERVAL_MS)
  }
  spawned.child.kill(9)
  throw new Error(`${label} never became healthy:\n${spawned.logTail()}`)
}

async function stopServer(spawned: SpawnedServer, root: string): Promise<void> {
  const { child } = spawned
  if (child.exitCode === null) {
    child.kill()
    const forceKill = setTimeout(() => child.kill(9), STOP_GRACE_MS)
    await child.exited
    clearTimeout(forceKill)
  }
  await rm(root, { recursive: true, force: true })
}

async function startServer(
  cmd: string[],
  cdpPort: number,
  tmpPrefix: string,
  env: NodeJS.ProcessEnv = {},
  savedFiles: Record<string, string> = {},
): Promise<ContractServer> {
  const root = await mkdtemp(join(tmpdir(), tmpPrefix))
  for (const [name, contents] of Object.entries(savedFiles)) {
    await mkdir(join(root, 'browserclaw'), { recursive: true })
    await writeFile(join(root, 'browserclaw', name), contents)
  }
  const serverPort = await findFreePort()
  const sidecar = await writeSidecar(root, serverPort, cdpPort)
  const serverEnv = { ...(await sandboxEnv(root)), ...env }
  const child = Bun.spawn({
    cmd: [...cmd, '--config', sidecar],
    cwd: MONOREPO_ROOT,
    env: serverEnv,
    stdout: 'pipe',
    stderr: 'pipe',
  }) as Bun.Subprocess<'ignore', 'pipe', 'pipe'>
  const spawned: SpawnedServer = { child, logTail: watchLogs(child) }
  const baseUrl = `http://127.0.0.1:${serverPort}`
  try {
    await waitUntilHealthy(baseUrl, spawned, 'Rust claw server')
  } catch (error) {
    await stopServer(spawned, root)
    throw error
  }
  return {
    baseUrl,
    logTail: spawned.logTail,
    homeDir: join(root, 'home'),
    stop: () => stopServer(spawned, root),
  }
}

const DEBUG_DIR = resolve(
  MONOREPO_ROOT,
  process.env.CARGO_TARGET_DIR ?? 'target',
  'debug',
)
export const RUST_BINARY = resolve(
  MONOREPO_ROOT,
  process.env.CLAW_SERVER_BINARY ?? join(DEBUG_DIR, 'browseros-claw-server-rs'),
)

const PURSUE_BINARY = join(DEBUG_DIR, 'examples/contract_pursue')

/**
 * `run.ts` pre-builds the debug binary so test timeouts never absorb a cold
 * Cargo build.
 */
export function buildRustServer(): void {
  const build = Bun.spawnSync({
    cmd: [
      'cargo',
      'build',
      '--locked',
      '-p',
      'claw-server',
      '--bin',
      'browseros-claw-server-rs',
      '--example',
      'contract_pursue',
    ],
    cwd: MONOREPO_ROOT,
    stdout: 'inherit',
    stderr: 'inherit',
  })
  if (build.exitCode !== 0) {
    throw new Error(`cargo build -p claw-server failed (${build.exitCode})`)
  }
}

/** The contract executable fixes the host to 127.0.0.1. Never accept a URL. */
export function decisionsPort(env: NodeJS.ProcessEnv): number | undefined {
  const port = env.CLAW_MCP_DECISIONS_PORT
  if (port === undefined) return undefined
  if (!/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535)
    throw new Error('CLAW_MCP_DECISIONS_PORT must be a port from 1 to 65535')
  return Number(port)
}

// The sidecar has no version. Pursue must resolve profile IDs on newer browsers,
// while older ones need the single-profile path to open a page at all.
export function pursueNativeVersion(protocol: BrowserProtocol) {
  const browser = protocol.domains.find(({ domain }) => domain === 'Browser')
  return browser?.commands?.some(({ name }) => name === 'getProfiles')
    ? '0.51.1.3'
    : undefined
}

/**
 * The private server with a signed test plan. Its licence gateway is a fake inside the
 * executable, so the plan routes end and restart the plan for real without an account.
 */
export async function startPursueServer(
  cdpPort: number,
  workerPort: number,
  env: NodeJS.ProcessEnv = {},
) {
  if (!(await Bun.file(PURSUE_BINARY).exists())) buildRustServer()
  const protocol = await browserProtocol(cdpPort)
  return startServer(
    [PURSUE_BINARY, '--worker-port', String(workerPort)],
    cdpPort,
    'claw-mcp-pursue-',
    {
      CLAW_NATIVE_BROWSEROS_VERSION: pursueNativeVersion(protocol),
      // The plan turns connectors on, and they take their worker from the build. Point them at
      // the same loopback worker, or a connector call would go to the release one.
      CLAW_DECISIONS_URL: `http://127.0.0.1:${workerPort}/`,
      ...env,
    },
  )
}

export async function startRustServer(
  cdpPort: number,
  options: {
    env?: NodeJS.ProcessEnv
    /** Files an earlier version left in the BrowserClaw directory, by name. */
    savedFiles?: Record<string, string>
  } = {},
): Promise<ContractServer> {
  if (!(await Bun.file(RUST_BINARY).exists())) {
    buildRustServer()
  }
  return await startServer(
    [RUST_BINARY],
    cdpPort,
    'claw-mcp-rust-',
    options.env,
    options.savedFiles,
  )
}
