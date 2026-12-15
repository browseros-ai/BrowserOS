/**
 * The Docker CLI seam and this tool's labels. Every container and volume the runner makes carries
 * `browseros.neo-evals=1` plus its run, task, owning process, host and instance, and every listing
 * that leads to a removal filters by those labels and by nothing else. Other jobs run the same
 * `neo-sdk` image on this machine right now (neo-grpo, neo-viewer, the owner's own Neo), so a
 * filter by image, name or ancestor could reach their objects; a label filter cannot.
 *
 * Every command has a deadline (`commandDeadlineMs`). A Docker Desktop that stalls would otherwise
 * hold the readiness loop or a teardown forever, with the container and the score report pending.
 */

export interface DockerResult {
  readonly code: number
  readonly stdout: string
  readonly stderr: string
}

/**
 * Runs one `docker` command. Aborting `signal` ends it: the real one kills the CLI process. Unit
 * tests pass an in-memory fake.
 */
export type Docker = (
  args: readonly string[],
  signal?: AbortSignal,
) => Promise<DockerResult>

/**
 * A command killed at its deadline. The daemon may still finish what it was asked after its CLI
 * is gone, so nothing such a command did is taken as done: a removal is unconfirmed, and an object
 * it was making may still appear.
 */
export class DockerTimeoutError extends Error {
  override readonly name = 'DockerTimeoutError'

  constructor(
    readonly args: readonly string[],
    readonly ms: number,
  ) {
    super(
      `docker ${commandName(args)} did not finish within ${ms / 1_000} s and was killed`,
    )
  }

  /** It asked Docker to make a container or a volume. */
  get creates(): boolean {
    const [command, sub] = this.args
    return command === 'run' || (command === 'volume' && sub === 'create')
  }
}

/** Reads answer in moments; a change may wait on the disk of a busy Docker Desktop VM. */
const READ_DEADLINE_MS = 30_000
const CHANGE_DEADLINE_MS = 120_000

/**
 * How long one command may run before it is killed. `stop --time N` first waits up to N seconds
 * for the container to quit, so it gets those seconds on top of a change's deadline.
 */
export function commandDeadlineMs(args: readonly string[]): number {
  const [command = '', sub = ''] = args
  if (command === 'stop') {
    const grace = Number(args[args.indexOf('--time') + 1])
    // Without --time, Docker waits the container's own stop timeout, unknown here.
    return (Number.isFinite(grace) ? grace : 60) * 1_000 + CHANGE_DEADLINE_MS
  }
  const changes =
    command === 'run' ||
    command === 'rm' ||
    (command === 'volume' && (sub === 'create' || sub === 'rm'))
  return changes ? CHANGE_DEADLINE_MS : READ_DEADLINE_MS
}

/**
 * `docker` with a deadline on each command: past it, the command's signal is aborted (the real CLI
 * is killed) and the call rejects with `DockerTimeoutError` at once, whether or not the command
 * ever ends.
 */
export function withDeadlines(
  docker: Docker,
  deadlineMs: (args: readonly string[]) => number = commandDeadlineMs,
): Docker {
  return (args, signal) =>
    new Promise((resolve, reject) => {
      const ms = deadlineMs(args)
      const deadline = new AbortController()
      const timer = setTimeout(() => {
        const error = new DockerTimeoutError(args, ms)
        deadline.abort(error)
        reject(error)
      }, ms)
      docker(
        args,
        signal ? AbortSignal.any([signal, deadline.signal]) : deadline.signal,
      ).then(
        (result) => {
          clearTimeout(timer)
          resolve(result)
        },
        (error: unknown) => {
          clearTimeout(timer)
          reject(error)
        },
      )
    })
}

/** The CLI at `binary`, one process per command; aborting a command's signal SIGKILLs it. */
export function spawnDocker(binary: string): Docker {
  return async (args, signal) => {
    const child = Bun.spawn([binary, ...args], {
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'pipe',
      signal,
      killSignal: 'SIGKILL',
    })
    const [stdout, stderr, code] = await Promise.all([
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
      child.exited,
    ])
    return { code, stdout, stderr }
  }
}

/** The `docker` CLI, every command bounded by `commandDeadlineMs`. */
export const dockerCli: Docker = withDeadlines(spawnDocker('docker'))

/** The stdout of a command that must succeed; otherwise an error naming the step. */
export async function must(
  docker: Docker,
  args: readonly string[],
  what: string,
): Promise<string> {
  const result = await docker(args)
  if (result.code !== 0) {
    throw new Error(`docker ${what} failed: ${firstLine(result.stderr)}`)
  }
  return result.stdout
}

export const TOOL_LABEL = 'browseros.neo-evals'

export const LABELS = {
  run: `${TOOL_LABEL}.run`,
  task: `${TOOL_LABEL}.task`,
  /** The process that made the object; cleanupStale removes an object only once it is gone. */
  pid: `${TOOL_LABEL}.pid`,
  /** That process's host, so a shared Docker engine never has another machine's pids judged here. */
  host: `${TOOL_LABEL}.host`,
  /** One container and its volume: what `stop()` removes, and nothing else. */
  instance: `${TOOL_LABEL}.instance`,
} as const

export interface Owner {
  readonly runStamp: string
  readonly taskId: string
  readonly pid: number
  readonly host: string
  readonly instance: string
}

/** The `--label` arguments for `docker run` and `docker volume create`. */
export function labelArgs(owner: Owner): string[] {
  return [
    `${TOOL_LABEL}=1`,
    `${LABELS.run}=${owner.runStamp}`,
    `${LABELS.task}=${owner.taskId}`,
    `${LABELS.pid}=${owner.pid}`,
    `${LABELS.host}=${owner.host}`,
    `${LABELS.instance}=${owner.instance}`,
  ].flatMap((label) => ['--label', label])
}

/** Narrows a listing to one instance or one run; with neither, every object this tool made. */
export interface Selector {
  readonly instance?: string
  readonly run?: string
}

/**
 * The only filters this tool lists objects by: its own labels. Docker ANDs them, and the tool
 * label is always one, so an object without it never matches, whatever its image or name.
 */
export function ownedFilter(selector: Selector = {}): string[] {
  const labels = [`${TOOL_LABEL}=1`]
  if (selector.instance) labels.push(`${LABELS.instance}=${selector.instance}`)
  if (selector.run) labels.push(`${LABELS.run}=${selector.run}`)
  return labels.flatMap((label) => ['--filter', `label=${label}`])
}

export interface OwnedObject {
  readonly kind: 'container' | 'volume'
  /** What a removal names: a container's id, a volume's name. */
  readonly ref: string
  readonly name: string
  /** Null when the label is missing or not a pid: such an object is never judged stale. */
  readonly pid: number | null
  readonly host: string
  readonly instance: string
}

const OWNER_FORMAT = [LABELS.pid, LABELS.host, LABELS.instance]
  .map((label) => `{{.Label "${label}"}}`)
  .join('\t')

/**
 * This tool's containers (running or not) and volumes matching `selector`. A Docker that does not
 * answer throws: an empty answer would let a caller believe its objects were gone.
 */
export async function listOwned(
  docker: Docker,
  selector: Selector = {},
): Promise<OwnedObject[]> {
  const filter = ownedFilter(selector)
  const containers = await must(
    docker,
    [
      'ps',
      '-a',
      '--no-trunc',
      ...filter,
      '--format',
      `{{.ID}}\t{{.Names}}\t${OWNER_FORMAT}`,
    ],
    'ps',
  )
  const volumes = await must(
    docker,
    [
      'volume',
      'ls',
      ...filter,
      '--format',
      `{{.Name}}\t{{.Name}}\t${OWNER_FORMAT}`,
    ],
    'volume ls',
  )
  return [
    ...parseOwned('container', containers),
    ...parseOwned('volume', volumes),
  ]
}

function parseOwned(kind: OwnedObject['kind'], stdout: string): OwnedObject[] {
  return stdout
    .split('\n')
    .filter((line) => line.trim() !== '')
    .map((line) => {
      const [ref = '', name = '', pid = '', host = '', instance = ''] =
        line.split('\t')
      const parsed = Number(pid)
      return {
        kind,
        ref: ref.trim(),
        name: name.trim(),
        pid: Number.isInteger(parsed) && parsed > 0 ? parsed : null,
        host: host.trim(),
        instance: instance.trim(),
      }
    })
}

/**
 * Removes the given objects, which must come from `listOwned`: containers first (after a graceful
 * stop when `stopSeconds` is set, so the browser quits cleanly), then the volumes they held. An
 * object that vanished in between is not an error; the caller re-lists to see what is left. A
 * command killed at its deadline throws (`DockerTimeoutError`): Docker is not answering, so the
 * rest would stall too, and what it removed is unconfirmed.
 */
export async function removeOwned(
  docker: Docker,
  objects: readonly OwnedObject[],
  options: { readonly stopSeconds?: number } = {},
): Promise<void> {
  const containers = objects
    .filter((object) => object.kind === 'container')
    .map((object) => object.ref)
  const volumes = objects
    .filter((object) => object.kind === 'volume')
    .map((object) => object.ref)
  if (containers.length > 0) {
    if (options.stopSeconds !== undefined) {
      await docker([
        'stop',
        '--time',
        String(options.stopSeconds),
        ...containers,
      ])
    }
    await docker(['rm', '-f', ...containers])
  }
  if (volumes.length > 0) await docker(['volume', 'rm', ...volumes])
}

export function describeOwned(object: OwnedObject): string {
  return `${object.kind} ${object.name}`
}

/**
 * The host port Docker published for a container port, from `docker port <id> <port>/tcp`. Docker
 * picks a free one on 127.0.0.1; anything else is refused: a port published beyond loopback, or
 * 9010 or 9200, which the owner's own Neo on this machine listens on.
 */
export function publishedPort(stdout: string, containerPort: number): number {
  const lines = stdout
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
  if (lines.length === 0) {
    throw new Error(`container port ${containerPort} is not published`)
  }
  const beyond = lines.find((line) => !line.startsWith('127.0.0.1:'))
  if (beyond) {
    throw new Error(
      `container port ${containerPort} is published beyond 127.0.0.1 (${beyond}); refusing`,
    )
  }
  const port = Number(lines[0]?.slice('127.0.0.1:'.length))
  if (!Number.isInteger(port) || port <= 0 || port > 65_535) {
    throw new Error(`docker port printed no port: ${lines[0]}`)
  }
  if (OWNER_PORTS.has(port)) {
    throw new Error(
      `Docker published port ${port}, which the owner's own Neo uses; refusing`,
    )
  }
  return port
}

/** The owner's own BrowserOS Neo listens on these; no published port of ours may be one. */
export const OWNER_PORTS: ReadonlySet<number> = new Set([9010, 9200])

export function firstLine(text: string): string {
  return text.trim().split('\n')[0] ?? ''
}

/** `rm`, `volume rm`: what a person would call the command. */
function commandName(args: readonly string[]): string {
  const [command = '', sub] = args
  return command === 'volume' || command === 'image'
    ? `${command} ${sub ?? ''}`.trim()
    : command
}
