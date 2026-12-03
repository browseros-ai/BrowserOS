import { describe, expect, test } from 'bun:test'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  commandDeadlineMs,
  type Docker,
  DockerTimeoutError,
  LABELS,
  labelArgs,
  listOwned,
  OWNER_PORTS,
  ownedFilter,
  publishedPort,
  removeOwned,
  spawnDocker,
  TOOL_LABEL,
  withDeadlines,
} from './docker'
import { fakeDocker } from './fake-docker'

const owner = {
  runStamp: '2026-12-02T22-00-00Z',
  taskId: 'cmub-042',
  pid: 4242,
  host: 'mac.local',
  instance: 'a1b2c3d4e5f6',
}

const noNeo = fakeDocker(async () => ({ ports: {}, stop: () => {} }))

describe('labels', () => {
  test('every object carries the tool, its run, task, owning process, host and instance', () => {
    const args = labelArgs(owner)
    const labels = args.filter((_, index) => args[index - 1] === '--label')
    expect(labels).toEqual([
      `${TOOL_LABEL}=1`,
      `${LABELS.run}=${owner.runStamp}`,
      `${LABELS.task}=cmub-042`,
      `${LABELS.pid}=4242`,
      `${LABELS.host}=mac.local`,
      `${LABELS.instance}=a1b2c3d4e5f6`,
    ])
    expect(labels.length * 2).toBe(args.length)
  })

  test('filters are label filters only, always including the tool label', () => {
    for (const selector of [
      {},
      { instance: 'x' },
      { run: 'r' },
      { instance: 'x', run: 'r' },
    ]) {
      const filter = ownedFilter(selector)
      const values = filter.filter(
        (_, index) => filter[index - 1] === '--filter',
      )
      expect(values.length * 2).toBe(filter.length)
      expect(values[0]).toBe(`label=${TOOL_LABEL}=1`)
      for (const value of values)
        expect(value).toStartWith(`label=${TOOL_LABEL}`)
      expect(filter.join(' ')).not.toMatch(/ancestor=|name=|reference=|neo-sdk/)
    }
    expect(ownedFilter({ instance: 'x' })).toContain(
      `label=${LABELS.instance}=x`,
    )
  })
})

describe('listing and removing', () => {
  test('lists and removes only objects with this tool label, never another job on the same image', async () => {
    const fake = fakeDocker(async () => ({ ports: {}, stop: () => {} }))
    fake.seed({
      kind: 'container',
      name: 'neo-grpo-train-grpo-w0',
      image: 'neo-sdk:0.53.0.1-db88a2e26-arm64',
      labels: { 'neo-grpo.worker': 'w0' },
    })
    fake.seed({
      kind: 'container',
      name: 'neo-viewer-default',
      image: 'neo-sdk:0.53.0.1-db88a2e26-arm64',
      labels: { 'com.browseros.neo-viewer': '1' },
    })
    fake.seed({ kind: 'volume', name: 'neo-grpo-data', labels: {} })
    const ours = Object.fromEntries(
      labelArgs(owner)
        .filter((_, index, args) => args[index - 1] === '--label')
        .map((label) => label.split(/=(.*)/s).slice(0, 2)),
    )
    fake.seed({
      kind: 'container',
      name: 'neo-evals-cmub-042-a1b2c3d4e5f6',
      image: 'neo-sdk:0.53.0.1-db88a2e26-arm64',
      labels: ours,
    })
    fake.seed({
      kind: 'volume',
      name: 'neo-evals-cmub-042-a1b2c3d4e5f6-data',
      labels: ours,
    })

    const owned = await listOwned(fake.docker, { instance: owner.instance })
    expect(
      owned.map(
        (object) =>
          `${object.kind} ${object.name} ${object.pid} ${object.host}`,
      ),
    ).toEqual([
      'container neo-evals-cmub-042-a1b2c3d4e5f6 4242 mac.local',
      'volume neo-evals-cmub-042-a1b2c3d4e5f6-data 4242 mac.local',
    ])
    await removeOwned(fake.docker, owned, { stopSeconds: 25 })

    expect([...fake.containers.values()].map((c) => c.name).sort()).toEqual([
      'neo-grpo-train-grpo-w0',
      'neo-viewer-default',
    ])
    expect([...fake.volumes.keys()]).toEqual(['neo-grpo-data'])
    const stop = fake.commands.find((command) => command[0] === 'stop')
    expect(stop?.slice(0, 3)).toEqual(['stop', '--time', '25'])
    for (const command of fake.commands) {
      for (const [index, arg] of command.entries()) {
        if (command[index - 1] === '--filter')
          expect(arg).toStartWith(`label=${TOOL_LABEL}`)
      }
    }
  })

  test('a Docker that does not answer is an error, never an empty list', async () => {
    const down = async () => ({
      code: 1,
      stdout: '',
      stderr: 'Cannot connect to the Docker daemon',
    })
    await expect(listOwned(down)).rejects.toThrow(
      /docker ps failed: Cannot connect/,
    )
  })

  test('the fake refuses any filter but a label, as the adapter must never use one', async () => {
    const result = await noNeo.docker([
      'ps',
      '-a',
      '--filter',
      'ancestor=neo-sdk:x',
      '--format',
      '{{.ID}}',
    ])
    expect(result.code).toBe(1)
  })
})

describe('deadlines', () => {
  test('a command that never answers is ended at its deadline and rejects with DockerTimeoutError', async () => {
    let ended: unknown = null
    const stalled: Docker = (_args, signal) =>
      new Promise(() => {
        signal?.addEventListener('abort', () => {
          ended = signal.reason
        })
      })
    const docker = withDeadlines(stalled, () => 50)
    const error = await docker(['inspect', 'abc']).catch((caught) => caught)
    expect(error).toBeInstanceOf(DockerTimeoutError)
    expect((error as Error).message).toBe(
      'docker inspect did not finish within 0.05 s and was killed',
    )
    expect(ended).toBe(error)
  })

  test('a command that answers in time comes back as it answered, and is never ended after', async () => {
    let signal: AbortSignal | undefined
    const docker = withDeadlines(
      async (_args, given) => {
        signal = given
        return { code: 3, stdout: 'out', stderr: 'err' }
      },
      () => 50,
    )
    expect(await docker(['ps'])).toEqual({
      code: 3,
      stdout: 'out',
      stderr: 'err',
    })
    await Bun.sleep(100)
    expect(signal?.aborted).toBe(false)
  })

  test('a stalled docker process is killed at the deadline, not left running', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'docker-stall-'))
    try {
      const pidFile = join(dir, 'pid')
      const cli = join(dir, 'docker')
      await writeFile(
        cli,
        `#!/bin/sh\necho $$ > '${pidFile}'\nexec sleep 600\n`,
        { mode: 0o755 },
      )
      const started = performance.now()
      const error = await withDeadlines(
        spawnDocker(cli),
        () => 500,
      )(['rm', '-f', 'abc']).catch((caught) => caught)
      expect(error).toBeInstanceOf(DockerTimeoutError)
      expect(performance.now() - started).toBeLessThan(5_000)
      const pid = Number(await readFile(pidFile, 'utf8'))
      expect(await exits(pid, 3_000)).toBe(true)
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  })

  test('stop waits out its grace period first; a change gets longer than a read', () => {
    const change = commandDeadlineMs(['rm', '-f', 'abc'])
    expect(commandDeadlineMs(['stop', '--time', '25', 'abc'])).toBe(
      change + 25_000,
    )
    for (const args of [
      ['run', '-d', 'neo-sdk:x'],
      ['volume', 'create', 'v'],
      ['volume', 'rm', 'v'],
    ])
      expect(commandDeadlineMs(args)).toBe(change)
    for (const args of [
      ['inspect', 'abc'],
      ['port', 'abc', '9010/tcp'],
      ['logs', '--tail', '30', 'abc'],
      ['ps', '-a'],
      ['volume', 'ls'],
      ['image', 'inspect', 'neo-sdk:x'],
    ])
      expect(commandDeadlineMs(args)).toBeLessThan(change)
  })

  test('a timed-out create may still make its object; a timed-out read or removal makes none', () => {
    const creates = (args: string[]) => new DockerTimeoutError(args, 1).creates
    expect(creates(['run', '-d', 'neo-sdk:x'])).toBe(true)
    expect(creates(['volume', 'create', 'v'])).toBe(true)
    expect(creates(['volume', 'rm', 'v'])).toBe(false)
    expect(creates(['rm', '-f', 'abc'])).toBe(false)
    expect(creates(['inspect', 'abc'])).toBe(false)
  })
})

/** Whether `pid` is gone within `ms`: a killed process the runtime has reaped. */
async function exits(pid: number, ms: number): Promise<boolean> {
  const until = performance.now() + ms
  while (performance.now() < until) {
    try {
      process.kill(pid, 0)
    } catch {
      return true
    }
    await Bun.sleep(20)
  }
  return false
}

describe('publishedPort', () => {
  test('reads the loopback port Docker picked', () => {
    expect(publishedPort('127.0.0.1:55012\n', 9010)).toBe(55012)
  })

  test('never takes the owner Neo ports 9010 and 9200', () => {
    expect([...OWNER_PORTS].sort()).toEqual([9010, 9200])
    expect(() => publishedPort('127.0.0.1:9010\n', 9010)).toThrow(
      /owner's own Neo/,
    )
    expect(() => publishedPort('127.0.0.1:9200\n', 9300)).toThrow(
      /owner's own Neo/,
    )
  })

  test('refuses a port published beyond loopback, or none at all', () => {
    expect(() => publishedPort('0.0.0.0:55012\n', 9010)).toThrow(
      /beyond 127.0.0.1/,
    )
    expect(() => publishedPort('127.0.0.1:55012\n[::]:55012\n', 9010)).toThrow(
      /beyond 127.0.0.1/,
    )
    expect(() => publishedPort('', 9010)).toThrow(/not published/)
  })
})
