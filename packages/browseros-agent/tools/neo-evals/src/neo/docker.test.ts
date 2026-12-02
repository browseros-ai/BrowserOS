import { describe, expect, test } from 'bun:test'
import {
  LABELS,
  labelArgs,
  listOwned,
  OWNER_PORTS,
  ownedFilter,
  publishedPort,
  removeOwned,
  TOOL_LABEL,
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
