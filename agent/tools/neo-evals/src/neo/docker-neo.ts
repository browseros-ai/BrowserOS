/**
 * The real `NeoInstance` adapter: one disposable Docker Neo per task.
 *
 *   startNeo ─▶ files: 0700 dir with the host token (0600) and Neo's settings (0644)
 *            ─▶ docker volume create      a fresh /data: no logins, cards or CAPTCHA keys
 *            ─▶ docker run --pull never   labels, random 127.0.0.1 ports, only the mounts below
 *            ─▶ healthy ─▶ settings in force as written ─▶ MCP initialize ─▶ tools: exactly `run`
 *            ─▶ Jev on: the run description offers the Jev helpers (off: offers none)
 *   run      ─▶ one MCP `tools/call` of `run`; one Neo task id for the instance, so every run
 *               shares the task's tabs; a fresh request id per call
 *   collectEvidence ─▶ evidence.ts, before stop: the evidence dies with the container
 *   stop     ─▶ docker stop --time 25, rm, volume rm, each found by this instance's label
 *
 * The container mounts its volume, the settings file, the token and, with Jev on, the Jev key:
 * never a run folder or the benchmark checkout. A start that fails or is aborted removes what it
 * made before it throws; when that removal is not confirmed it throws `NeoLeftBehindError`, and
 * the run stops. What a killed process leaves behind carries its pid; `cleanupStale` removes it
 * once that process is gone.
 */

import { randomBytes, randomUUID } from 'node:crypto'
import { mkdir, readdir, rm, writeFile } from 'node:fs/promises'
import { hostname } from 'node:os'
import { join } from 'node:path'
import { evalsHome } from '../paths'
import {
  NeoDownError,
  type NeoInstance,
  NeoLeftBehindError,
  type NeoTool,
  type RunReply,
  type RunRequest,
  type StartNeo,
  type StartNeoOptions,
} from '../types'
import {
  type Docker,
  DockerTimeoutError,
  describeOwned,
  dockerCli,
  labelArgs,
  listOwned,
  must,
  type Owner,
  publishedPort,
  removeOwned,
} from './docker'
import { collectEvidence, type LoggedRun } from './evidence'
import { HostApi, HostUnreachableError } from './host-api'
import {
  defaultJevKeyFile,
  jevContainerArgs,
  jevProblem,
  usableJevKeyFile,
} from './jev'
import {
  errorText,
  McpRpcError,
  McpUnreachableError,
  NeoMcp,
  onlyRunTool,
} from './mcp-client'

/** Ports inside the container: the image's MCP port, and the host API's TCP bind. */
const MCP_PORT = 9010
const HOST_API_PORT = 9300
const TOKEN_MOUNT = '/run/neo-evals/host-token'
/** The image's startup settings file. */
const SETTINGS_MOUNT = '/etc/neo/settings.json'
/** Neo quits the browser through CDP on SIGTERM; the image asks for 20 s at least. */
const STOP_SECONDS = 25
const READY_TIMEOUT_MS = 180_000
/** After Neo's own run timeout it still cancels the script and replies; past this, it is gone. */
const REPLY_GRACE_MS = 60_000
/** Neo answers initialize and tools/list at once; one that has not after this did not start. */
const START_REQUEST_TIMEOUT_MS = 30_000
/** Neo's accepted range for `tabs.idleCloseSeconds`. */
const IDLE_CLOSE_RANGE = { min: 60, max: 86_400 } as const

export interface DockerNeoConfig {
  readonly docker: Docker
  /** Holds each instance's token and settings, one `<pid>-<instance>` folder each. */
  readonly filesRoot: string
  readonly jevKeyFile: string
  readonly readyTimeoutMs: number
  /** How long past a run's own timeout to wait for Neo's reply before calling Neo gone. */
  readonly replyGraceMs: number
  /**
   * How long Neo may take to answer each start-up MCP request. The task's time limit has not
   * begun yet, so this deadline is all that ends a start whose Neo froze: Neo did not start.
   */
  readonly startRequestTimeoutMs: number
  /** The owner every object is labelled with: this process on this host. */
  readonly pid: number
  readonly host: string
}

export interface DockerNeo extends NeoInstance {
  readonly containerId: string
  readonly instanceId: string
  /** Neo's settings in force and how its startup file loaded (`GET /v1/settings`). */
  readSettings(): Promise<Record<string, unknown>>
}

export function dockerStartNeo(
  overrides: Partial<DockerNeoConfig> = {},
): (options: StartNeoOptions) => Promise<DockerNeo> {
  return (options) => start(options, { ...defaultConfig(), ...overrides })
}

/** Starts one disposable Docker Neo for one task. See `NeoInstance`. */
export const startNeo = ((options: StartNeoOptions): Promise<DockerNeo> =>
  dockerStartNeo()(options)) satisfies StartNeo

/**
 * Neo's startup settings for an eval container: its own screenshot after each write and of each
 * touched tab at run end (the judge's pictures), trace values kept whole up to Neo's limit,
 * records kept for a week (far past any task), runs bound to their task's tabs, and the caller's
 * tab idle close, which must outlast the task's time limit or its tab can vanish mid-run.
 */
function neoSettings(idleCloseSeconds: number) {
  return {
    tabs: { scope: 'task', idleCloseSeconds },
    trace: {
      screenshots: 'perOperation',
      valueBytes: 262_144,
      retentionSeconds: 604_800,
    },
  } as const
}

/** The `docker run` arguments: everything the container gets, and nothing more. */
function containerArgs(input: {
  readonly owner: Owner
  readonly name: string
  readonly volume: string
  readonly image: string
  readonly tokenFile: string
  readonly settingsFile: string
  readonly jevKeyFile: string | null
}): string[] {
  return [
    'run',
    '-d',
    '--pull',
    'never',
    '--name',
    input.name,
    ...labelArgs(input.owner),
    '--shm-size=1g',
    '--stop-timeout',
    String(STOP_SECONDS),
    ...linuxOwnerIds(),
    // Publishing 9010 needs NEO_MCP_REMOTE; the host API rides TCP since macOS cannot reach the
    // socket inside Docker Desktop's VM. Bound to 0.0.0.0 inside, published on loopback only.
    '-e',
    'NEO_MCP_REMOTE=true',
    '-e',
    `CLAW_HOST_TCP=0.0.0.0:${HOST_API_PORT}`,
    '-e',
    `CLAW_HOST_TOKEN_FILE=${TOKEN_MOUNT}`,
    // No phone viewer, and no paid CAPTCHA solving: an empty key variable turns a provider off.
    '-e',
    'NEO_SLIMVIEWER=0',
    '-e',
    'BROWSEROS_CAPSOLVER_API_KEY_FILE=',
    '-e',
    'BROWSEROS_2CAPTCHA_API_KEY_FILE=',
    ...jevContainerArgs(input.jevKeyFile),
    '-v',
    `${input.volume}:/data`,
    '-v',
    `${input.settingsFile}:${SETTINGS_MOUNT}:ro`,
    '-v',
    `${input.tokenFile}:${TOKEN_MOUNT}:ro`,
    // An empty host port: Docker picks a free one; publishedPort() refuses 9010 and 9200.
    '-p',
    `127.0.0.1::${MCP_PORT}`,
    '-p',
    `127.0.0.1::${HOST_API_PORT}`,
    input.image,
  ]
}

async function start(
  options: StartNeoOptions,
  config: DockerNeoConfig,
): Promise<DockerNeo> {
  checkOptions(options)
  options.signal?.throwIfAborted()
  const jevKeyFile = options.jev
    ? await usableJevKeyFile(config.jevKeyFile)
    : null
  const instance = randomBytes(6).toString('hex')
  const owner: Owner = {
    runStamp: options.runStamp,
    taskId: options.taskId,
    pid: config.pid,
    host: config.host,
    instance,
  }
  const name = `neo-evals-${dockerName(options.taskId)}-${instance}`
  const files = join(config.filesRoot, `${config.pid}-${instance}`)
  const settings = neoSettings(options.idleCloseSeconds)
  const token = randomBytes(32).toString('hex')
  try {
    await mkdir(files, { recursive: true, mode: 0o700 })
    await writeFile(join(files, 'host-token'), `${token}\n`, { mode: 0o600 })
    await writeFile(
      join(files, 'settings.json'),
      `${JSON.stringify(settings, null, 2)}\n`,
      { mode: 0o644 },
    )
    // Every Docker command runs to its end: an object is never made after an abort, and one made
    // before it is found by its label below.
    options.signal?.throwIfAborted()
    await must(
      config.docker,
      ['volume', 'create', ...labelArgs(owner), `${name}-data`],
      'volume create',
    )
    options.signal?.throwIfAborted()
    const args = containerArgs({
      owner,
      name,
      volume: `${name}-data`,
      image: options.image,
      tokenFile: join(files, 'host-token'),
      settingsFile: join(files, 'settings.json'),
      jevKeyFile,
    })
    const containerId = (await must(config.docker, args, 'run')).trim()
    await waitHealthy(config, containerId, options.signal)
    const port = async (inside: number) =>
      publishedPort(
        await must(
          config.docker,
          ['port', containerId, `${inside}/tcp`],
          'port',
        ),
        inside,
      )
    const host = new HostApi(
      new URL(`http://127.0.0.1:${await port(HOST_API_PORT)}`),
      token,
    )
    const mcp = new NeoMcp(
      new URL(`http://127.0.0.1:${await port(MCP_PORT)}/mcp`),
      config.startRequestTimeoutMs,
    )
    checkSettings(await firstSettings(host, options.signal), settings)
    await mcp.initialize(options.signal)
    const tools = await mcp.listTools(options.signal)
    const tool = onlyRunTool(tools)
    const jev = jevProblem(options.jev, tool.description)
    if (jev) throw new Error(jev)
    return instanceOf({
      config,
      options,
      instance,
      containerId,
      files,
      host,
      mcp,
      tool,
      toolsSeen: tools.map((entry) => entry.name),
    })
  } catch (error) {
    throw await failedStart(error, config, instance, files, options.signal)
  }
}

/**
 * What a start that failed or was aborted throws, once it has removed what it made. When that
 * removal is not confirmed, part of this Neo may still be up, and the caller holds no instance to
 * stop: `NeoLeftBehindError`, so the attempt never claims its Neo removed. That includes a create
 * killed at its deadline, whose object Docker may still make after the removal has looked.
 */
async function failedStart(
  error: unknown,
  config: DockerNeoConfig,
  instance: string,
  files: string,
  signal: AbortSignal | undefined,
): Promise<unknown> {
  const unremoved = await removeInstance(config.docker, instance, files).then(
    () =>
      error instanceof DockerTimeoutError && error.creates
        ? 'Docker may still make what that command asked for'
        : null,
    (failure: unknown) => errorText(failure),
  )
  const why = signal?.aborted
    ? `it was stopped: ${String(signal.reason)}`
    : errorText(error)
  if (unremoved !== null) {
    return new NeoLeftBehindError(
      `Neo did not start (${why}), and removing what it had made was not confirmed (${unremoved}), so part of it may still be up. Run \`cleanup\` once this run has ended.`,
      { cause: error },
    )
  }
  if (signal?.aborted) return signal.reason
  const message = `Neo did not start: ${why}`
  return isDown(error)
    ? new NeoDownError(message, { cause: error })
    : new Error(message, { cause: error })
}

function instanceOf(ctx: {
  readonly config: DockerNeoConfig
  readonly options: StartNeoOptions
  readonly instance: string
  readonly containerId: string
  readonly files: string
  readonly host: HostApi
  readonly mcp: NeoMcp
  readonly tool: NeoTool
  readonly toolsSeen: readonly string[]
}): DockerNeo {
  const log: LoggedRun[] = []
  // Neo binds every run that carries this task id to the same tabs, as one task's runs should be.
  const neoTaskId = ctx.options.taskId
  let stopped = false
  let stopping: Promise<void> | null = null

  async function run(request: RunRequest): Promise<RunReply> {
    if (stopped) throw new NeoDownError('Neo was stopped')
    request.signal?.throwIfAborted()
    // Logged before it is sent: a run whose reply never comes may still have run in the browser.
    const entry: LoggedRun = {
      step: request.step,
      by: request.by,
      requestId: randomUUID(),
      runId: null,
    }
    log.push(entry)
    const waitMs = request.timeoutMs + ctx.config.replyGraceMs
    const deadline = AbortSignal.timeout(waitMs)
    try {
      const reply = await ctx.mcp.run(
        { code: request.code, timeout: request.timeoutMs },
        {
          requestId: entry.requestId,
          taskId: neoTaskId,
          hostData: { by: request.by, step: request.step },
        },
        request.signal ? AbortSignal.any([request.signal, deadline]) : deadline,
      )
      entry.runId = reply.runId
      return reply
    } catch (error) {
      if (request.signal?.aborted) throw request.signal.reason
      if (error instanceof McpRpcError) {
        return {
          text: `Neo refused the call: ${error.message}`,
          isError: true,
          runId: null,
          status: 'error',
        }
      }
      if (error instanceof McpUnreachableError || deadline.aborted) {
        const why = deadline.aborted
          ? `Neo sent no reply within ${Math.round(waitMs / 1_000)} s`
          : errorText(error)
        throw new NeoDownError(await containerNote(ctx, why), { cause: error })
      }
      throw error
    }
  }

  return {
    image: ctx.options.image,
    tool: ctx.tool,
    toolsSeen: ctx.toolsSeen,
    containerId: ctx.containerId,
    instanceId: ctx.instance,
    readSettings: () => ctx.host.settings(),
    run,
    async collectEvidence(dir) {
      if (stopped) {
        throw new NeoDownError('Neo was stopped before its evidence was read')
      }
      return collectEvidence(ctx.host, log, dir, neoTaskId)
    },
    // Shared while in flight (an attempt's `finally` and a Ctrl-C may both call it); a stop that
    // failed leaves the next call free to try again.
    stop() {
      stopped = true
      if (!stopping) {
        const attempt = removeInstance(
          ctx.config.docker,
          ctx.instance,
          ctx.files,
        )
        stopping = attempt
        attempt.catch(() => {
          if (stopping === attempt) stopping = null
        })
      }
      return stopping
    },
  }
}

/**
 * Removes one instance's container (after a graceful stop) and volume, found by its label, then
 * its files. Throws while anything labelled with it is left, and when a Docker command was killed
 * at its deadline, so `neoRemoved` is never claimed unconfirmed.
 */
async function removeInstance(
  docker: Docker,
  instance: string,
  files: string,
): Promise<void> {
  await removeOwned(docker, await listOwned(docker, { instance }), {
    stopSeconds: STOP_SECONDS,
  })
  const left = await listOwned(docker, { instance })
  if (left.length > 0) {
    throw new Error(`could not remove ${left.map(describeOwned).join(', ')}`)
  }
  await rm(files, { recursive: true, force: true })
}

/**
 * Removes Docker objects this tool left behind (a crash, a kill -9), found by this tool's label
 * only, and only those whose owning process on this host is gone; then such processes' files.
 * Never touches another tool's containers, such as neo-grpo's or neo-viewer's.
 */
export async function cleanupStale(
  overrides: Partial<DockerNeoConfig> = {},
): Promise<{ removed: string[] }> {
  const config = { ...defaultConfig(), ...overrides }
  const stale = (await listOwned(config.docker)).filter(
    (object) =>
      object.host === config.host &&
      object.pid !== null &&
      object.pid !== config.pid &&
      !processAlive(object.pid),
  )
  // An orphan's evidence is already lost, so there is no graceful stop to wait for.
  await removeOwned(config.docker, stale)
  const left = new Set(
    (await listOwned(config.docker)).map(
      (object) => `${object.kind}:${object.ref}`,
    ),
  )
  const kept = stale.filter((object) =>
    left.has(`${object.kind}:${object.ref}`),
  )
  const removed = [
    ...stale
      .filter((object) => !left.has(`${object.kind}:${object.ref}`))
      .map(describeOwned),
    ...(await removeStaleFiles(config)),
  ]
  if (kept.length > 0) {
    throw new Error(
      `cleanup removed ${removed.length} objects but could not remove ${kept.map(describeOwned).join(', ')}`,
    )
  }
  return { removed }
}

async function removeStaleFiles(config: DockerNeoConfig): Promise<string[]> {
  const entries = await readdir(config.filesRoot).catch(() => [])
  const removed: string[] = []
  for (const entry of entries) {
    const pid = Number(/^(\d+)-[0-9a-f]+$/.exec(entry)?.[1])
    if (!pid || pid === config.pid || processAlive(pid)) continue
    await rm(join(config.filesRoot, entry), { recursive: true, force: true })
    removed.push(`files ${entry}`)
  }
  return removed
}

/** A pid that exists, ours or not. A reused pid reads as alive: the safe way to be wrong. */
function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM'
  }
}

function checkOptions(options: StartNeoOptions): void {
  const { idleCloseSeconds } = options
  if (
    !Number.isInteger(idleCloseSeconds) ||
    idleCloseSeconds < IDLE_CLOSE_RANGE.min ||
    idleCloseSeconds > IDLE_CLOSE_RANGE.max
  ) {
    throw new RangeError(
      `idleCloseSeconds must be a whole number from ${IDLE_CLOSE_RANGE.min} to ${IDLE_CLOSE_RANGE.max}, Neo's range; got ${idleCloseSeconds}`,
    )
  }
  if (!options.taskId || Buffer.byteLength(options.taskId) > 128) {
    throw new RangeError(
      'taskId must be 1 to 128 bytes, as Neo takes a task id',
    )
  }
  if (!options.runStamp) throw new RangeError('runStamp must not be empty')
  if (!options.image) throw new RangeError('image must not be empty')
}

/** Waits for the image's HEALTHCHECK: the entrypoint finished and MCP answers. */
async function waitHealthy(
  config: DockerNeoConfig,
  containerId: string,
  signal?: AbortSignal,
): Promise<void> {
  const deadline = Date.now() + config.readyTimeoutMs
  for (;;) {
    signal?.throwIfAborted()
    const state = await config.docker([
      'inspect',
      '--format',
      '{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}',
      containerId,
    ])
    const [status = 'gone', health = ''] = state.stdout.trim().split(' ')
    if (state.code === 0 && health === 'healthy') return
    const late = Date.now() > deadline
    if (
      state.code !== 0 ||
      status !== 'running' ||
      health === 'unhealthy' ||
      late
    ) {
      // The logs only explain; a `logs` that times out must not hide the state found above.
      const logs = await config
        .docker(['logs', '--tail', '30', containerId])
        .catch((failure: unknown) => ({
          stdout: '',
          stderr: `(no log lines: ${errorText(failure)})`,
        }))
      throw new NeoDownError(
        `the container is ${state.code === 0 ? status : 'gone'}${health ? ` (${health})` : ''}${late ? ` after ${config.readyTimeoutMs / 1_000} s` : ''}; its last log lines:\n${logs.stdout}${logs.stderr}`.trim(),
      )
    }
    await sleep(1_000, signal)
  }
}

/** The settings read, retried briefly: the host listener can open just after the health check. */
async function firstSettings(
  host: HostApi,
  signal?: AbortSignal,
): Promise<Record<string, unknown>> {
  for (let attempt = 1; ; attempt++) {
    try {
      return await host.settings(signal)
    } catch (error) {
      if (!(error instanceof HostUnreachableError) || attempt >= 15) throw error
      await sleep(1_000, signal)
    }
  }
}

/** Neo must report the startup file applied and every setting written in force. */
function checkSettings(
  state: Record<string, unknown>,
  written: ReturnType<typeof neoSettings>,
): void {
  const file = state.file as { state?: unknown } | undefined
  const inForce = (state.settings ?? {}) as Record<
    string,
    Record<string, unknown>
  >
  const problems: string[] = []
  if (file?.state !== 'applied') {
    problems.push(
      `its settings file was ${String(file?.state ?? 'not loaded')}`,
    )
  }
  for (const [group, values] of Object.entries(written)) {
    for (const [key, value] of Object.entries(values)) {
      const actual = inForce[group]?.[key]
      if (actual !== value)
        problems.push(`${group}.${key} is ${String(actual)}, not ${value}`)
    }
  }
  if (problems.length > 0) {
    throw new Error(`Neo's settings are not the eval's: ${problems.join('; ')}`)
  }
}

/** Unreachable Neo, as opposed to a setup that is wrong: the first is `NeoDownError`. */
function isDown(error: unknown): boolean {
  return (
    error instanceof NeoDownError ||
    error instanceof McpUnreachableError ||
    error instanceof HostUnreachableError
  )
}

/**
 * `why`, with the container's state when it is no longer running. Never throws: the caller is
 * already reporting Neo down, and a Docker that does not answer must not turn that into another
 * error.
 */
async function containerNote(
  ctx: { readonly config: DockerNeoConfig; readonly containerId: string },
  why: string,
): Promise<string> {
  const state = await ctx.config
    .docker([
      'inspect',
      '--format',
      '{{.State.Status}} {{.State.ExitCode}}',
      ctx.containerId,
    ])
    .catch((failure: unknown) => errorText(failure))
  if (typeof state === 'string')
    return `${why}; Docker did not report the container's state (${state})`
  if (state.code !== 0) return `${why}; the container is gone`
  const [status, exitCode] = state.stdout.trim().split(' ')
  return status === 'running'
    ? why
    : `${why}; the container is ${status} (exit code ${exitCode})`
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason)
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }, ms)
    const onAbort = () => {
      clearTimeout(timer)
      reject(signal?.reason)
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })
}

/** A task id as a Docker name part: Docker names take letters, digits, `_`, `.` and `-`. */
function dockerName(taskId: string): string {
  const name = taskId
    .toLowerCase()
    .replace(/[^a-z0-9_.-]+/g, '-')
    .replace(/^[^a-z0-9]+/, '')
    .slice(0, 40)
  return name || 'task'
}

/** On Linux a bind-mounted file keeps its host owner, so Neo runs as this user to read the token. */
function linuxOwnerIds(): string[] {
  if (process.platform !== 'linux' || !process.getuid || !process.getgid)
    return []
  return ['-e', `PUID=${process.getuid()}`, '-e', `PGID=${process.getgid()}`]
}

function defaultConfig(): DockerNeoConfig {
  return {
    docker: dockerCli,
    filesRoot: join(evalsHome(), 'neo'),
    jevKeyFile: defaultJevKeyFile(),
    readyTimeoutMs: READY_TIMEOUT_MS,
    replyGraceMs: REPLY_GRACE_MS,
    startRequestTimeoutMs: START_REQUEST_TIMEOUT_MS,
    pid: process.pid,
    host: hostname(),
  }
}
