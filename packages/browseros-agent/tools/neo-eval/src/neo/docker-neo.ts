/**
 * One isolated Neo per attempt ("neo-docker"), walled off from this Mac and its networks:
 *
 *                       ┌──────────── neo-eval-<id>-int (internal: no route out, cannot publish) ───┐
 *   this Mac            │  neo-eval-<id> (neo-sdk image, alias neo)                                   │
 *   127.0.0.1:<a> ─┐    │    /data                     fresh volume: new profile + trace store        │
 *   127.0.0.1:<b> ─┤    │    /etc/neo/settings.json    ro: whole trace values, screenshots, task scope │
 *                  │    │    /run/neo-eval/host-token  ro: fresh host-API token                       │
 *                  │    │    /run/neo-keys/jev-api-key ro, Jev-on only (jev-arm.ts)                    │
 *                  │    │    browser --proxy-server, server HTTPS_PROXY ──▶ egress:3128               │
 *                  │    │  neo-eval-<id>-gw (pinned oven/bun, alias egress) ◀─────────────────────────┤
 *                  └────┼──▶ :9010 → neo:9010 (MCP), :9300 → neo:9300 (host API)                      │
 *                       └──────────────┬───────────────────────────────────────────────────────────────┘
 *                                      └─ neo-eval-<id>-ext (bridge) ─▶ public internet only (policy.ts)
 *
 * Every object carries com.browseros.neo-eval.instance=<id>, and every removal goes by that label,
 * so the owner's Docker work and their own Neo (host ports 9010 and 9200, which no published port
 * may take) are never touched. Start-up proves the instance before an attempt may use it: healthy,
 * settings applied as written, exactly one MCP tool (`run`), the Jev arm check, and the block check
 * (egress-check.ts). Stop saves Neo's log, the proxy's host log and the trace store, then removes
 * this instance's objects and nothing else. An instance is tracked from before its first object
 * (lifecycle.ts), so Ctrl-C removes it whether it is launching, running or stopping.
 */

import { createHash } from 'node:crypto'
import { chmod, mkdir, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { cacheRoot, packageRoot } from '../paths'
import type { Scrubber } from '../scrub'
import type { JevArm } from '../spec'
import {
  type BrowserProbeResult,
  browserProbeScript,
  type Decoy,
  type DirectProbeResult,
  directProbes,
  egressTargets,
  judgeEgressCheck,
} from './egress-check'
import { HostApi } from './host-api'
import { checkJevArm, jevContainerArgs } from './jev-arm'
import { Interrupted, instances, sharedStop } from './lifecycle'
import { type McpTool, NeoMcp } from './mcp-client'

const LABEL = 'com.browseros.neo-eval'
const INSTANCE_LABEL = `${LABEL}.instance`
const MCP_PORT = 9010
const HOST_API_PORT = 9300
const EGRESS_PORT = 3128
const TOKEN_MOUNT = '/run/neo-eval/host-token'
const SETTINGS_MOUNT = '/etc/neo/settings.json'
/** The owner's own BrowserOS Neo ports on this machine: a published port must never be one. */
const OWNER_PORTS = new Set([9010, 9200])
const READY_TIMEOUT_MS = 180_000
/** Docker Desktop's address for host.docker.internal, used when the gateway cannot resolve it. */
const DOCKER_DESKTOP_HOST = '192.168.65.254'

/**
 * Neo's startup settings for an eval: trace values kept whole up to Neo's reply limit (Jev verdicts
 * and snapshots unclipped), Neo's own screenshot after each write and of each touched tab at run end
 * (the judge's evidence), task-scoped tabs, and tabs that outlive a long think between runs.
 */
export const EVAL_SETTINGS = {
  trace: {
    valueBytes: 262_144,
    screenshots: 'perOperation',
    retentionSeconds: 86_400,
  },
  tabs: { scope: 'task', idleCloseSeconds: 3_600 },
} as const

export interface CommandResult {
  code: number
  stdout: string
  stderr: string
}

export async function docker(args: string[]): Promise<CommandResult> {
  const child = Bun.spawn(['docker', ...args], {
    stdout: 'pipe',
    stderr: 'pipe',
  })
  const [stdout, stderr, code] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ])
  return { code, stdout, stderr }
}

export interface EgressCheckReport {
  ok: boolean
  problems: string[]
  targets: Array<{
    name: string
    url: string
    result: BrowserProbeResult | null
  }>
  direct: DirectProbeResult[]
  decoyPort: number
  decoyHits: number
  gatewayIps: string[]
  hostAddress: string
}

export interface NeoInstance {
  readonly id: string
  readonly arm: JevArm
  readonly image: string
  readonly gatewayImage: string
  readonly mcp: NeoMcp
  readonly host: HostApi
  /** The `run` tool exactly as Neo lists it: the model gets this description and schema verbatim. */
  readonly runTool: McpTool
  readonly runToolSha256: string
  readonly settings: Record<string, unknown>
  readonly ports: { mcp: number; hostApi: number }
  /** Neo's startup log lines about Jev (scrubbed), the second witness of the arm. */
  readonly jevLog: string[]
  readonly egressCheck: EgressCheckReport
  /** The proxy's JSON lines so far (scrubbed): every host the instance asked for. */
  egressLog(): Promise<string>
  /**
   * Saves logs and the trace store into `saveDir`, then removes everything this instance made, even
   * when saving failed (`saveError`). Callers share a stop in flight (lifecycle.ts).
   */
  stop(saveDir?: string): Promise<{ leftovers: string[]; saveError?: string }>
}

export interface LaunchOptions {
  image: string
  /** The gateway's image, pinned by digest. */
  gatewayImage: string
  arm: JevArm
  jevKeyFile?: string
  scrubber: Scrubber
  /** The listener on this Mac the block check must never reach. */
  decoy: Decoy
  /** Keep the data volume after stop, for forensics. */
  keepVolume?: boolean
  log?: (line: string) => void
}

export async function launchNeo(options: LaunchOptions): Promise<NeoInstance> {
  const id = `${Date.now().toString(36)}${crypto.randomUUID().slice(0, 6)}`
  const names = {
    container: `neo-eval-${id}`,
    gateway: `neo-eval-${id}-gw`,
    internal: `neo-eval-${id}-int`,
    external: `neo-eval-${id}-ext`,
    volume: `neo-eval-${id}-data`,
  }
  const log = options.log ?? (() => {})
  const labels = ['--label', `${LABEL}=1`, '--label', `${INSTANCE_LABEL}=${id}`]
  const dir = join(cacheRoot(), 'instances', id)
  const token = Buffer.from(
    crypto.getRandomValues(new Uint8Array(32)),
  ).toString('hex')
  options.scrubber.register(`host-token-${id}`, token)
  const tokenFile = join(dir, 'host-token')
  const settingsFile = join(dir, 'settings.json')

  const cleanup = async (): Promise<string[]> => {
    await removeInstance(id, names, options.keepVolume === true)
    await rm(dir, { recursive: true, force: true })
    return leftoverObjects(id, options.keepVolume === true)
  }
  const stop = sharedStop(
    (saveDir) => saveInstanceFiles(names, saveDir, options.scrubber),
    async () => {
      const leftovers = await cleanup()
      if (leftovers.length === 0) instances.untrack(id)
      return { leftovers }
    },
    (result) => result.leftovers.length === 0,
  )
  // Tracked before anything exists, using `stop` so an interrupt during launch or teardown shares
  // any in-flight stop rather than racing it; each object below is made only while not interrupted.
  instances.assertRunning()
  const tracked = instances.track(id, () => stop())

  try {
    await mkdir(dir, { recursive: true, mode: 0o700 })
    await chmod(dir, 0o700)
    await writeFile(tokenFile, `${token}\n`, { mode: 0o600 })
    await writeFile(settingsFile, `${JSON.stringify(EVAL_SETTINGS)}\n`, {
      mode: 0o644,
    })
    instances.assertRunning()
    must(
      await docker([
        'network',
        'create',
        ...labels,
        '--internal',
        names.internal,
      ]),
      'network create (internal)',
    )
    instances.assertRunning()
    must(
      await docker(['network', 'create', ...labels, names.external]),
      'network create (external)',
    )
    instances.assertRunning()
    must(
      await docker(['volume', 'create', ...labels, names.volume]),
      'volume create',
    )
    const gatewayIps = [
      await networkGateway(names.internal),
      await networkGateway(names.external),
    ].filter(Boolean)

    log(`neo: starting the gateway ${names.gateway}`)
    instances.assertRunning()
    must(
      await docker([
        'run',
        '-d',
        '--name',
        names.gateway,
        ...labels,
        '--network',
        names.external,
        '--read-only',
        '--tmpfs',
        '/tmp',
        '--cap-drop',
        'ALL',
        '--security-opt',
        'no-new-privileges',
        '--user',
        '65534:65534',
        '--memory',
        '256m',
        '--pids-limit',
        '256',
        '-v',
        `${join(packageRoot(), 'src', 'egress')}:/app:ro`,
        '-e',
        'BUN_RUNTIME_TRANSPILER_CACHE_PATH=0',
        '-e',
        `EGRESS_PORT=${EGRESS_PORT}`,
        '-e',
        `EGRESS_FORWARDS=${MCP_PORT}=neo:${MCP_PORT},${HOST_API_PORT}=neo:${HOST_API_PORT}`,
        '-e',
        `EGRESS_DENY_IPS=${[...gatewayIps, DOCKER_DESKTOP_HOST].join(',')}`,
        '-p',
        `127.0.0.1::${MCP_PORT}`,
        '-p',
        `127.0.0.1::${HOST_API_PORT}`,
        options.gatewayImage,
        'bun',
        '/app/gateway.ts',
      ]),
      'run (gateway)',
    )
    instances.assertRunning()
    must(
      await docker([
        'network',
        'connect',
        '--alias',
        'egress',
        names.internal,
        names.gateway,
      ]),
      'network connect (gateway)',
    )
    await waitGatewayReady(names.gateway)
    const hostAddress = await resolveHostAddress(names.gateway)

    log(
      `neo: starting ${names.container} (${options.image}, Jev ${options.arm})`,
    )
    const proxy = `http://egress:${EGRESS_PORT}`
    instances.assertRunning()
    must(
      await docker([
        'run',
        '-d',
        '--name',
        names.container,
        ...labels,
        '--network',
        names.internal,
        '--network-alias',
        'neo',
        '--shm-size=1g',
        '--stop-timeout',
        '25',
        '-e',
        'NEO_MCP_REMOTE=true',
        '-e',
        `CLAW_HOST_TCP=0.0.0.0:${HOST_API_PORT}`,
        '-e',
        `CLAW_HOST_TOKEN_FILE=${TOKEN_MOUNT}`,
        '-v',
        `${tokenFile}:${TOKEN_MOUNT}:ro`,
        '-v',
        `${settingsFile}:${SETTINGS_MOUNT}:ro`,
        '-v',
        `${names.volume}:/data`,
        // The browser's only way out is the gateway's proxy; loopback stays direct (Chrome's own
        // implicit bypass), which reaches only this container.
        '-e',
        `NEO_ARGS=--proxy-server=${proxy}`,
        // The server's own HTTPS (the Jev helpers' API) goes the same way.
        '-e',
        `HTTPS_PROXY=${proxy}`,
        '-e',
        `HTTP_PROXY=${proxy}`,
        '-e',
        `https_proxy=${proxy}`,
        '-e',
        `http_proxy=${proxy}`,
        '-e',
        'NO_PROXY=localhost,127.0.0.1,::1',
        '-e',
        'no_proxy=localhost,127.0.0.1,::1',
        // No phone viewer, and no paid CAPTCHA solving: an empty key variable turns a provider off.
        '-e',
        'NEO_SLIMVIEWER=0',
        '-e',
        'BROWSEROS_CAPSOLVER_API_KEY_FILE=',
        '-e',
        'BROWSEROS_2CAPTCHA_API_KEY_FILE=',
        ...jevContainerArgs(options.arm, options.jevKeyFile),
        options.image,
      ]),
      'run (neo)',
    )
    await waitHealthy(names.container, options.scrubber)
    const ports = {
      mcp: await publishedPort(names.gateway, MCP_PORT),
      hostApi: await publishedPort(names.gateway, HOST_API_PORT),
    }
    for (const port of Object.values(ports)) {
      if (OWNER_PORTS.has(port)) {
        throw new Error(
          `Docker published port ${port}, one of the owner's Neo ports; refusing`,
        )
      }
    }
    const mcp = new NeoMcp(new URL(`http://127.0.0.1:${ports.mcp}/mcp`))
    const host = new HostApi(
      new URL(`http://127.0.0.1:${ports.hostApi}`),
      token,
    )
    const settings = await host.settings()
    checkSettings(settings)
    await mcp.initialize()
    const tools = await mcp.listTools()
    if (tools.length !== 1 || tools[0]?.name !== 'run') {
      throw new Error(
        `expected exactly one MCP tool, run; Neo lists ${tools.map((tool) => tool.name).join(', ') || 'none'}`,
      )
    }
    const runTool = tools[0]
    const armProblem = checkJevArm(options.arm, runTool.description)
    if (armProblem) throw new Error(armProblem)

    instances.assertRunning()
    const egressCheck = await checkBlock({
      mcp,
      container: names.container,
      decoy: options.decoy,
      gatewayIps,
      hostAddress,
      instanceId: id,
    })
    if (!egressCheck.ok) {
      throw new Error(
        `the block check failed, so no model gets control: ${egressCheck.problems.join('; ')}`,
      )
    }
    const jevLog = (await containerLog(names.container, options.scrubber))
      .split('\n')
      .filter((line) => /\bjev\b/i.test(line))
      .slice(0, 20)
    log(
      `neo: ready on 127.0.0.1:${ports.mcp} (MCP); arm check ok (neo.find ${options.arm === 'on' ? 'listed' : 'not listed'}); block check ok (${egressCheck.targets.length} browser targets, ${egressCheck.direct.length} curl checks, decoy untouched)`,
    )
    return {
      id,
      arm: options.arm,
      image: options.image,
      gatewayImage: options.gatewayImage,
      mcp,
      host,
      runTool,
      runToolSha256: createHash('sha256')
        .update(runTool.description)
        .digest('hex'),
      settings,
      ports,
      jevLog,
      egressCheck,
      egressLog: () => containerLog(names.gateway, options.scrubber),
      stop,
    }
  } catch (error) {
    const tail =
      error instanceof Interrupted
        ? ''
        : await containerLog(names.container, options.scrubber, 30).catch(
            () => '',
          )
    // Shared with the registry's sweep; untracked only once leftovers are empty.
    await stop().catch(() => null)
    throw new Error(
      `neo-eval: Neo did not start: ${options.scrubber.scrub(String((error as Error).message ?? error))}${tail ? `\nlast log lines:\n${tail}` : ''}`,
    )
  } finally {
    tracked.settle()
  }
}

function must(result: CommandResult, what: string): void {
  if (result.code !== 0)
    throw new Error(`docker ${what} failed: ${result.stderr.trim()}`)
}

async function networkGateway(network: string): Promise<string> {
  const result = await docker([
    'network',
    'inspect',
    '--format',
    '{{(index .IPAM.Config 0).Gateway}}',
    network,
  ])
  return result.code === 0 ? result.stdout.trim() : ''
}

/** host.docker.internal as a bridge container sees it, for the check's address-literal targets. */
async function resolveHostAddress(gateway: string): Promise<string> {
  const result = await docker([
    'exec',
    gateway,
    'getent',
    'hosts',
    'host.docker.internal',
  ])
  const address = result.stdout.trim().split(/\s+/)[0]
  return address && /^[0-9.]+$/.test(address) ? address : DOCKER_DESKTOP_HOST
}

async function waitGatewayReady(gateway: string): Promise<void> {
  const deadline = Date.now() + 30_000
  for (;;) {
    instances.assertRunning()
    const logs = await docker(['logs', gateway])
    if (logs.stdout.includes('"kind":"ready"')) return
    const state = await docker([
      'inspect',
      '--format',
      '{{.State.Status}}',
      gateway,
    ])
    if (state.stdout.trim() !== 'running' || Date.now() > deadline) {
      throw new Error(
        `the gateway did not start: ${logs.stderr.trim().slice(0, 500)}`,
      )
    }
    await Bun.sleep(300)
  }
}

/**
 * The block check (egress-check.ts): one harness run in the browser, curl in the Neo container, and
 * the decoy's count. Runs in a task of its own, whose tab it closes.
 */
async function checkBlock(input: {
  mcp: NeoMcp
  container: string
  decoy: Decoy
  gatewayIps: string[]
  hostAddress: string
  instanceId: string
}): Promise<EgressCheckReport> {
  const nonce = crypto.randomUUID().slice(0, 8)
  const checkInput = {
    decoyPort: input.decoy.port,
    gatewayIps: input.gatewayIps,
    hostAddress: input.hostAddress,
  }
  const targets = egressTargets(checkInput, nonce)
  const reply = await input.mcp.run(
    { code: browserProbeScript(targets), timeout: 120_000 },
    {
      requestId: crypto.randomUUID(),
      taskId: `egress-check-${input.instanceId}`,
      hostData: { by: 'harness', phase: 'egress-check' },
    },
  )
  let browser: BrowserProbeResult[] = []
  try {
    const parsed = JSON.parse(reply.text) as unknown
    if (Array.isArray(parsed)) browser = parsed as BrowserProbeResult[]
  } catch {
    // Left empty: every target then reports "no result", which fails the check.
  }
  const probes = directProbes(checkInput, nonce)
  const direct: DirectProbeResult[] = []
  for (const probe of probes) {
    instances.assertRunning()
    const result = await docker(['exec', input.container, ...probe.command])
    direct.push({
      name: probe.name,
      exitCode: result.code,
      output: `${result.stdout}${result.stderr}`.slice(0, 2_000),
    })
  }
  const decoyHits = input.decoy.hits()
  const verdict = judgeEgressCheck(targets, browser, probes, direct, decoyHits)
  if (reply.status !== 'ok')
    verdict.problems.unshift(
      `the browser check run ended ${reply.status}: ${reply.text.slice(0, 200)}`,
    )
  return {
    ok: verdict.ok && reply.status === 'ok',
    problems: verdict.problems,
    targets: targets.map((target) => ({
      name: target.name,
      url: target.url,
      result: browser.find((entry) => entry.name === target.name) ?? null,
    })),
    direct,
    decoyPort: input.decoy.port,
    decoyHits,
    gatewayIps: input.gatewayIps,
    hostAddress: input.hostAddress,
  }
}

/** The settings Neo reports must be the ones the harness wrote, applied from the startup file. */
function checkSettings(state: Record<string, unknown>): void {
  const file = state.file as { state?: string } | undefined
  const settings = state.settings as
    | {
        trace?: { valueBytes?: number; screenshots?: string }
        tabs?: { scope?: string }
      }
    | undefined
  const problems: string[] = []
  if (file?.state !== 'applied')
    problems.push(`file.state is ${file?.state ?? 'absent'}`)
  if (settings?.trace?.valueBytes !== EVAL_SETTINGS.trace.valueBytes) {
    problems.push(`trace.valueBytes is ${settings?.trace?.valueBytes}`)
  }
  if (settings?.trace?.screenshots !== EVAL_SETTINGS.trace.screenshots) {
    problems.push(`trace.screenshots is ${settings?.trace?.screenshots}`)
  }
  if (settings?.tabs?.scope !== EVAL_SETTINGS.tabs.scope) {
    problems.push(`tabs.scope is ${settings?.tabs?.scope}`)
  }
  if (problems.length > 0)
    throw new Error(`Neo's settings are not the eval's: ${problems.join('; ')}`)
}

async function waitHealthy(
  container: string,
  scrubber: Scrubber,
): Promise<void> {
  const deadline = Date.now() + READY_TIMEOUT_MS
  for (;;) {
    instances.assertRunning()
    const state = await docker([
      'inspect',
      '--format',
      '{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}',
      container,
    ])
    const [status, health] = state.stdout.trim().split(' ')
    if (health === 'healthy') return
    if (
      status !== 'running' ||
      health === 'unhealthy' ||
      Date.now() > deadline
    ) {
      throw new Error(
        `container is ${status ?? 'gone'} / ${health ?? 'no health'}: ${scrubber.scrub(state.stderr.trim())}`,
      )
    }
    await Bun.sleep(1_000)
  }
}

async function publishedPort(container: string, port: number): Promise<number> {
  const result = await docker(['port', container, `${port}/tcp`])
  const line = result.stdout
    .split('\n')
    .find((entry) => entry.startsWith('127.0.0.1:'))
  const published = Number(line?.split(':')[1])
  if (!Number.isInteger(published) || published <= 0) {
    throw new Error(`port ${port} is not published on 127.0.0.1`)
  }
  if (
    result.stdout
      .split('\n')
      .some((entry) => entry.trim() && !entry.startsWith('127.0.0.1:'))
  ) {
    throw new Error(
      `port ${port} is published beyond 127.0.0.1: ${result.stdout.trim()}`,
    )
  }
  return published
}

async function containerLog(
  container: string,
  scrubber: Scrubber,
  tail?: number,
): Promise<string> {
  const result = await docker([
    'logs',
    ...(tail ? ['--tail', String(tail)] : []),
    container,
  ])
  return scrubber.scrub(`${result.stdout}${result.stderr}`)
}

/**
 * Neo's whole log and the proxy's host log (both scrubbed) and the trace store, copied out after a
 * graceful stop so the store's write-ahead log is folded in. Best effort: a copy that fails leaves a
 * note, never an exception.
 */
async function saveInstanceFiles(
  names: { container: string; gateway: string },
  saveDir: string,
  scrubber: Scrubber,
): Promise<void> {
  await mkdir(saveDir, { recursive: true })
  const notes: string[] = []
  await writeFile(
    join(saveDir, 'neo.log'),
    await containerLog(names.container, scrubber).catch(() => ''),
  )
  await writeFile(
    join(saveDir, 'egress.jsonl'),
    await containerLog(names.gateway, scrubber).catch(() => ''),
  )
  const stop = await docker(['stop', '--time', '25', names.container])
  if (stop.code !== 0) notes.push(`docker stop: ${stop.stderr.trim()}`)
  for (const file of ['trace.db', 'trace.db-wal', 'trace.db-shm']) {
    const copy = await docker([
      'cp',
      `${names.container}:/data/browserclaw/claw-sdk/${file}`,
      join(saveDir, file),
    ])
    if (copy.code !== 0 && file === 'trace.db')
      notes.push(`copy ${file}: ${copy.stderr.trim()}`)
  }
  if (notes.length > 0)
    await writeFile(
      join(saveDir, 'stop-notes.txt'),
      `${scrubber.scrub(notes.join('\n'))}\n`,
    )
}

/** Removes this instance's containers, networks and (unless kept) volume, each by its label. */
async function removeInstance(
  id: string,
  names: {
    container: string
    gateway: string
    internal: string
    external: string
    volume: string
  },
  keepVolume: boolean,
): Promise<void> {
  for (const container of [names.container, names.gateway]) {
    if (await carriesLabel('container', container, id))
      await docker(['rm', '-f', container])
  }
  for (const network of [names.internal, names.external]) {
    if (await carriesLabel('network', network, id))
      await docker(['network', 'rm', network])
  }
  if (!keepVolume && (await carriesLabel('volume', names.volume, id))) {
    await docker(['volume', 'rm', names.volume])
  }
}

async function carriesLabel(
  kind: 'container' | 'network' | 'volume',
  name: string,
  id: string,
): Promise<boolean> {
  const labels = kind === 'container' ? '.Config.Labels' : '.Labels'
  const result = await docker([
    kind,
    'inspect',
    '--format',
    `{{index ${labels} "${INSTANCE_LABEL}"}}`,
    name,
  ])
  return result.code === 0 && result.stdout.trim() === id
}

/** The Docker objects of this instance that still exist; empty after a clean stop. */
export async function leftoverObjects(
  id: string,
  keepVolume = false,
): Promise<string[]> {
  const filter = `label=${INSTANCE_LABEL}=${id}`
  const lines = async (args: string[]) =>
    (await docker(args)).stdout
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean)
  return [
    ...(await lines([
      'ps',
      '-a',
      '--filter',
      filter,
      '--format',
      'container {{.Names}}',
    ])),
    ...(await lines([
      'network',
      'ls',
      '--filter',
      filter,
      '--format',
      'network {{.Name}}',
    ])),
    ...(keepVolume
      ? []
      : await lines([
          'volume',
          'ls',
          '--filter',
          filter,
          '--format',
          'volume {{.Name}}',
        ])),
  ]
}
