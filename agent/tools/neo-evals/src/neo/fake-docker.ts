/**
 * An in-memory `docker` CLI for unit tests of the Docker Neo adapter. It understands the commands
 * the adapter issues (volume create, run, inspect, port, logs, ps, volume ls, stop, rm, volume rm,
 * kill), keeps containers and volumes with their labels, and on `run` boots a stand-in for Neo
 * (`fake-neo-http.ts`) whose ports `docker port` reports. Every command is recorded, so a test can
 * assert what was listed, filtered and removed. A `--filter` other than `label=` is refused, the
 * way the adapter must never filter.
 */

import type { Docker, DockerResult } from './docker'

export interface FakeContainer {
  readonly id: string
  readonly name: string
  readonly image: string
  readonly labels: Record<string, string>
  readonly env: Record<string, string>
  /** `source → target`, as `-v source:target[:ro]` gave them. */
  readonly mounts: Record<string, string>
  readonly args: readonly string[]
  status: 'running' | 'exited'
  health: 'starting' | 'healthy' | 'unhealthy'
  exitCode: number
  ports: Record<number, number>
  stopNeo: () => void
}

export interface FakeVolume {
  readonly name: string
  readonly labels: Record<string, string>
}

/** Starts the stand-in Neo for a container; returns its published ports and how to stop it. */
export type BootNeo = (container: FakeContainer) => Promise<{
  readonly ports: Record<number, number>
  readonly health?: FakeContainer['health']
  readonly stop: () => void
}>

export interface FakeDocker {
  readonly docker: Docker
  readonly commands: string[][]
  readonly containers: Map<string, FakeContainer>
  readonly volumes: Map<string, FakeVolume>
  /** Adds an object another tool made (or one a dead process of ours left), for cleanup tests. */
  seed(object: {
    kind: 'container' | 'volume'
    name: string
    labels: Record<string, string>
    image?: string
  }): void
}

export function fakeDocker(boot: BootNeo): FakeDocker {
  const commands: string[][] = []
  const containers = new Map<string, FakeContainer>()
  const volumes = new Map<string, FakeVolume>()
  let next = 0

  const ok = (stdout = ''): DockerResult => ({ code: 0, stdout, stderr: '' })
  const fail = (stderr: string): DockerResult => ({
    code: 1,
    stdout: '',
    stderr,
  })
  const find = (ref: string) =>
    containers.get(ref) ?? [...containers.values()].find((c) => c.name === ref)

  const docker: Docker = async (input) => {
    const args = [...input]
    commands.push(args)
    const [command = '', ...rest] = args
    switch (command) {
      case 'run':
        return run(rest)
      case 'volume':
        return volume(rest)
      case 'inspect':
        return inspect(rest)
      case 'port':
        return port(rest)
      case 'logs':
        return ok('neo: fake log line\n')
      case 'ps':
        return list([...containers.values()], rest, (c) => ({
          ID: c.id,
          Names: c.name,
        }))
      case 'stop':
      case 'kill':
      case 'rm':
        return halt(command, rest)
      default:
        return fail(`fake docker: unknown command ${command}`)
    }
  }

  /** `inspect --format <format> <ref>`: the two formats the adapter reads. */
  function inspect(rest: string[]): DockerResult {
    const container = find(rest[2] ?? '')
    if (!container) return fail(`Error: No such object: ${rest[2]}`)
    return ok(
      (rest[1] ?? '').includes('ExitCode')
        ? `${container.status} ${container.exitCode}\n`
        : `${container.status} ${container.health}\n`,
    )
  }

  /** `port <ref> <port>/tcp`: nothing once the container stopped, as Docker answers. */
  function port(rest: string[]): DockerResult {
    const container = find(rest[0] ?? '')
    const inside = Number(rest[1]?.split('/')[0])
    const published =
      container?.status === 'running' ? container.ports[inside] : undefined
    return ok(published ? `127.0.0.1:${published}\n` : '')
  }

  /** `stop` and `kill` end a container's Neo; `rm` also forgets the container. */
  function halt(command: string, rest: string[]): DockerResult {
    const refs = rest.filter(
      (arg) => !arg.startsWith('-') && !/^\d+$/.test(arg),
    )
    for (const container of refs.map(find)) {
      if (!container) continue
      container.stopNeo()
      if (command === 'rm') containers.delete(container.id)
      else {
        container.status = 'exited'
        container.exitCode = command === 'kill' ? 137 : 0
      }
    }
    return ok()
  }

  async function run(rest: string[]): Promise<DockerResult> {
    const labels: Record<string, string> = {}
    const env: Record<string, string> = {}
    const mounts: Record<string, string> = {}
    let name = ''
    let image = ''
    for (let i = 0; i < rest.length; i++) {
      const arg = rest[i] ?? ''
      const value = rest[i + 1] ?? ''
      if (arg === '--name') name = value
      else if (arg === '--label') pair(value, labels)
      else if (arg === '-e') pair(value, env)
      else if (arg === '-v') {
        const [source = '', target = ''] = value.split(':')
        mounts[source] = target
      } else if (['--pull', '--stop-timeout', '-p'].includes(arg)) {
        // Takes a value: skip it.
      } else if (!arg.startsWith('-')) {
        image = arg
        continue
      } else continue
      i++
    }
    for (const [source, target] of Object.entries(mounts)) {
      if (target === '/data' && !volumes.has(source)) {
        return fail(`fake docker: volume ${source} does not exist`)
      }
    }
    const container: FakeContainer = {
      id: `fake${String(++next).padStart(60, '0')}`,
      name,
      image,
      labels,
      env,
      mounts,
      args: ['run', ...rest],
      status: 'running',
      health: 'healthy',
      exitCode: 0,
      ports: {},
      stopNeo: () => {},
    }
    containers.set(container.id, container)
    const neo = await boot(container)
    container.ports = { ...neo.ports }
    container.health = neo.health ?? 'healthy'
    container.stopNeo = neo.stop
    if (container.health === 'unhealthy') container.status = 'exited'
    return ok(`${container.id}\n`)
  }

  function volume(rest: string[]): Promise<DockerResult> | DockerResult {
    const [sub, ...args] = rest
    if (sub === 'create') {
      const labels: Record<string, string> = {}
      for (let i = 0; i < args.length; i++) {
        if (args[i] === '--label') pair(args[++i] ?? '', labels)
      }
      const name = args.at(-1) ?? ''
      volumes.set(name, { name, labels })
      return ok(`${name}\n`)
    }
    if (sub === 'ls')
      return list([...volumes.values()], args, (v) => ({ Name: v.name }))
    if (sub === 'rm') {
      for (const name of args) {
        const used = [...containers.values()].some(
          (c) => c.mounts[name] === '/data',
        )
        if (used) return fail(`Error: volume is in use - [${name}]`)
        volumes.delete(name)
      }
      return ok()
    }
    return fail(`fake docker: unknown volume command ${sub}`)
  }

  /** `ps` and `volume ls`: label filters ANDed, then the Go template, one object per line. */
  function list<T extends { labels: Record<string, string> }>(
    objects: T[],
    args: string[],
    fields: (object: T) => Record<string, string>,
  ): DockerResult {
    const filters: string[] = []
    let format = ''
    for (let i = 0; i < args.length; i++) {
      if (args[i] === '--filter') filters.push(args[++i] ?? '')
      else if (args[i] === '--format') format = args[++i] ?? ''
    }
    const refused = filters.find((filter) => !filter.startsWith('label='))
    if (refused)
      return fail(`fake docker: refusing a non-label filter, ${refused}`)
    const matches = objects.filter((object) =>
      filters.every((filter) => {
        const [key = '', value] = filter.slice('label='.length).split(/=(.*)/s)
        return value === undefined
          ? key in object.labels
          : object.labels[key] === value
      }),
    )
    const lines = matches.map((object) =>
      format
        .replace(
          /\{\{\.Label "([^"]+)"\}\}/g,
          (_, key: string) => object.labels[key] ?? '',
        )
        .replace(
          /\{\{\.(\w+)\}\}/g,
          (_, field: string) => fields(object)[field] ?? '',
        ),
    )
    return ok(lines.map((line) => `${line}\n`).join(''))
  }

  return {
    docker,
    commands,
    containers,
    volumes,
    seed(object) {
      if (object.kind === 'volume') {
        volumes.set(object.name, { name: object.name, labels: object.labels })
        return
      }
      const id = `seed${String(++next).padStart(60, '0')}`
      containers.set(id, {
        id,
        name: object.name,
        image: object.image ?? 'neo-sdk:seeded',
        labels: object.labels,
        env: {},
        mounts: {},
        args: [],
        status: 'running',
        health: 'healthy',
        exitCode: 0,
        ports: {},
        stopNeo: () => {},
      })
    },
  }
}

function pair(text: string, into: Record<string, string>): void {
  const at = text.indexOf('=')
  if (at > 0) into[text.slice(0, at)] = text.slice(at + 1)
}
