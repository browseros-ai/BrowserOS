import { afterEach, describe, expect, test } from 'bun:test'
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  NeoDownError,
  NeoLeftBehindError,
  type NeoRunLine,
  type StartNeoOptions,
} from '../types'
import {
  type Docker,
  DockerTimeoutError,
  LABELS,
  TOOL_LABEL,
  withDeadlines,
} from './docker'
import {
  cleanupStale,
  type DockerNeo,
  type DockerNeoConfig,
  dockerStartNeo,
} from './docker-neo'
import { type FakeDocker, fakeDocker } from './fake-docker'
import {
  FAKE_RUN_DESCRIPTION,
  type FakeNeoHttp,
  type FakeNeoHttpOptions,
  fakeNeoHttp,
} from './fake-neo-http'
import { JEV_HELPERS, JEV_KEY_MOUNT } from './jev'

const OPTIONS: StartNeoOptions = {
  taskId: 'cmub-042',
  runStamp: 'stamp-1',
  image: 'neo-sdk:0.53.0.1-db88a2e26-arm64',
  jev: false,
  idleCloseSeconds: 6_000,
}
const JEV_DESCRIPTION = `${FAKE_RUN_DESCRIPTION}\nJev helpers: ${JEV_HELPERS.map((helper) => `\`${helper}(page, …)\``).join(', ')}`
const OLD_JEV_DESCRIPTION = `${FAKE_RUN_DESCRIPTION}\nJev helpers: \`neo.find(page, …)\`, \`neo.findAll(page, …)\`, \`neo.check(page, …)\`, \`neo.choose(page, …)\`, \`neo.stop(page, …)\``

const temps: string[] = []
const started: DockerNeo[] = []
afterEach(async () => {
  for (const neo of started.splice(0)) await neo.stop().catch(() => null)
  for (const dir of temps.splice(0))
    await rm(dir, { recursive: true, force: true })
})

async function temp(prefix: string): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), prefix))
  temps.push(dir)
  return dir
}

interface Rig {
  readonly fake: FakeDocker
  readonly neoHttp: FakeNeoHttp
  readonly config: Partial<DockerNeoConfig>
  start(options?: Partial<StartNeoOptions>): Promise<DockerNeo>
}

async function rig(
  neo: FakeNeoHttpOptions = {},
  config: Partial<DockerNeoConfig> = {},
): Promise<Rig> {
  const keys = await temp('neo-keys-')
  await writeFile(join(keys, 'jev-api-key'), 'test-key\n', { mode: 0o600 })
  const neoHttp = fakeNeoHttp(neo)
  const fake = fakeDocker(neoHttp.boot)
  const full: Partial<DockerNeoConfig> = {
    docker: fake.docker,
    filesRoot: await temp('neo-files-'),
    jevKeyFile: join(keys, 'jev-api-key'),
    readyTimeoutMs: 2_000,
    replyGraceMs: 300,
    host: 'test-host',
    ...config,
  }
  return {
    fake,
    neoHttp,
    config: full,
    async start(options = {}) {
      const neo = await dockerStartNeo(full)({ ...OPTIONS, ...options })
      started.push(neo)
      return neo
    },
  }
}

function filterValues(commands: string[][]): string[] {
  return commands.flatMap((command) =>
    command.filter((_, index) => command[index - 1] === '--filter'),
  )
}

async function nothingLeft(r: Rig): Promise<void> {
  expect(r.fake.containers.size).toBe(0)
  expect(r.fake.volumes.size).toBe(0)
  expect(await readdir(r.config.filesRoot as string)).toEqual([])
}

/**
 * The rig's Docker behind deadlines, where the first command starting with `prefix` never answers,
 * as a stalled Docker Desktop: only its deadline ends it. `ended` lists the commands so ended.
 */
function stallOnce(
  r: Rig,
  prefix: readonly string[],
): { docker: Docker; ended: string[][] } {
  const ended: string[][] = []
  const matches = (args: readonly string[]) =>
    prefix.every((part, index) => args[index] === part)
  let stalled = false
  const docker: Docker = (args, signal) => {
    if (stalled || !matches(args)) return r.fake.docker(args, signal)
    stalled = true
    return new Promise(() => {
      signal?.addEventListener('abort', () => ended.push([...args]))
    })
  }
  return {
    docker: withDeadlines(docker, (args) => (matches(args) ? 100 : 10_000)),
    ended,
  }
}

/** The rig's Docker, with every `rm` refused the way a stuck removal answers. */
function refusingRm(r: Rig): Docker {
  return async (args) =>
    args[0] === 'rm'
      ? { code: 1, stdout: '', stderr: 'Error: removal in progress' }
      : r.fake.docker(args)
}

describe('startNeo', () => {
  test('mounts only its volume, settings and token; empty CAPTCHA keys; loopback ports; labelled', async () => {
    const r = await rig()
    const neo = await r.start()
    const [container] = [...r.fake.containers.values()]
    if (!container) throw new Error('no container')
    const filesRoot = r.config.filesRoot as string

    expect(
      Object.entries(container.mounts).sort(([, a], [, b]) =>
        a.localeCompare(b),
      ),
    ).toEqual([
      [`${container.name}-data`, '/data'],
      [
        join(filesRoot, `${process.pid}-${neo.instanceId}`, 'settings.json'),
        '/etc/neo/settings.json',
      ],
      [
        join(filesRoot, `${process.pid}-${neo.instanceId}`, 'host-token'),
        '/run/neo-evals/host-token',
      ],
    ])
    expect(container.env.BROWSEROS_CAPSOLVER_API_KEY_FILE).toBe('')
    expect(container.env.BROWSEROS_2CAPTCHA_API_KEY_FILE).toBe('')
    expect(container.env.NEO_JEV_ENABLED).toBe('0')
    expect(container.args.join(' ')).toContain('--pull never')
    expect(container.args.join(' ')).toContain(
      '-p 127.0.0.1::9010 -p 127.0.0.1::9300',
    )
    expect(container.image).toBe(OPTIONS.image)
    const labels = {
      [TOOL_LABEL]: '1',
      [LABELS.run]: 'stamp-1',
      [LABELS.task]: 'cmub-042',
      [LABELS.pid]: String(process.pid),
      [LABELS.host]: 'test-host',
      [LABELS.instance]: neo.instanceId,
    }
    expect(container.labels).toEqual(labels)
    expect(r.fake.volumes.get(`${container.name}-data`)?.labels).toEqual(labels)

    const files = join(filesRoot, `${process.pid}-${neo.instanceId}`)
    expect((await stat(files)).mode & 0o777).toBe(0o700)
    expect((await stat(join(files, 'host-token'))).mode & 0o777).toBe(0o600)

    expect(neo.tool).toEqual({
      name: 'run',
      description: FAKE_RUN_DESCRIPTION,
      inputSchema: expect.any(Object),
    })
    expect(neo.toolsSeen).toEqual(['run'])
    expect(neo.image).toBe(OPTIONS.image)
  })

  test("the settings Neo gets carry the caller's tab idle close", async () => {
    const r = await rig()
    const neo = await r.start({ idleCloseSeconds: 6_000 })
    expect(r.neoHttp.settingsRead).toEqual([
      {
        tabs: { scope: 'task', idleCloseSeconds: 6_000 },
        trace: {
          screenshots: 'perOperation',
          valueBytes: 262_144,
          retentionSeconds: 604_800,
        },
      },
    ])
    const state = (await neo.readSettings()) as {
      settings: { tabs: { idleCloseSeconds: number } }
    }
    expect(state.settings.tabs.idleCloseSeconds).toBe(6_000)
  })

  test('refuses a tab idle close outside Neo’s 60 to 86,400 before any Docker command', async () => {
    const r = await rig()
    for (const idleCloseSeconds of [59, 86_401, 90.5, Number.NaN]) {
      await expect(r.start({ idleCloseSeconds })).rejects.toBeInstanceOf(
        RangeError,
      )
    }
    expect(r.fake.commands).toEqual([])
    await expect(r.start({ idleCloseSeconds: 86_400 })).resolves.toBeDefined()
  })

  test('a tool list that is not exactly run stops the container and throws', async () => {
    const r = await rig({
      tools: [
        { name: 'run', description: 'd' },
        { name: 'evaluate', description: 'e' },
      ],
    })
    const error = await r.start().catch((caught) => caught)
    expect(error).toBeInstanceOf(Error)
    expect(error).not.toBeInstanceOf(NeoDownError)
    expect((error as Error).message).toMatch(
      /Neo did not start: Neo must offer exactly one MCP tool, run; it offers run, evaluate/,
    )
    await nothingLeft(r)
  })

  test('settings Neo did not apply as written are refused', async () => {
    const r = await rig({ fileState: 'partial' })
    await expect(r.start()).rejects.toThrow(
      /settings are not the eval's: its settings file was partial/,
    )
    await nothingLeft(r)
  })

  test('a container that dies at start is NeoDownError, and leaves nothing', async () => {
    const r = await rig({ health: 'unhealthy' })
    await expect(r.start()).rejects.toBeInstanceOf(NeoDownError)
    await nothingLeft(r)
  })

  test('a Neo that never answers a start-up MCP request did not start: NeoDownError at the deadline, and nothing is left', async () => {
    for (const method of [
      'initialize',
      'notifications/initialized',
      'tools/list',
    ]) {
      const r = await rig({ freezeOn: method }, { startRequestTimeoutMs: 100 })
      const error = await r.start().catch((caught) => caught)
      expect(error).toBeInstanceOf(NeoDownError)
      expect((error as Error).message).toMatch(
        new RegExp(
          `^Neo did not start: http://127\\.0\\.0\\.1:\\d+/mcp: no answer to ${method} within 0\\.1 s$`,
        ),
      )
      await nothingLeft(r)
    }
  })

  test('an abort while Neo is frozen at start still ends the start as the abort, and removes what it made', async () => {
    const r = await rig(
      { freezeOn: 'initialize' },
      { startRequestTimeoutMs: 10_000 },
    )
    const controller = new AbortController()
    setTimeout(() => controller.abort('interrupted'), 200)
    await expect(r.start({ signal: controller.signal })).rejects.toBe(
      'interrupted',
    )
    await nothingLeft(r)
  })

  test('an aborted start removes what it made and throws the abort reason', async () => {
    const controller = new AbortController()
    const r = await rig()
    const docker: Docker = async (args) => {
      const result = await r.fake.docker(args)
      if (args[0] === 'run') controller.abort('interrupted')
      return result
    }
    const start = dockerStartNeo({ ...r.config, docker })
    await expect(start({ ...OPTIONS, signal: controller.signal })).rejects.toBe(
      'interrupted',
    )
    await nothingLeft(r)
  })

  test('a failed start that cannot remove what it made is NeoLeftBehindError, naming both and cleanup', async () => {
    const r = await rig({ tools: [{ name: 'evaluate', description: 'e' }] })
    const error = await dockerStartNeo({ ...r.config, docker: refusingRm(r) })(
      OPTIONS,
    ).catch((caught) => caught)
    expect(error).toBeInstanceOf(NeoLeftBehindError)
    expect((error as Error).message).toMatch(
      /^Neo did not start \(Neo must offer exactly one MCP tool, run; it offers evaluate\), and removing what it had made was not confirmed \(could not remove container neo-evals-cmub-042-\w+, volume neo-evals-cmub-042-\w+-data\), so part of it may still be up\. Run `cleanup` once this run has ended\.$/,
    )
    expect(r.fake.containers.size).toBe(1)
  })

  test('an aborted start that cannot remove what it made is NeoLeftBehindError, not the abort', async () => {
    const controller = new AbortController()
    const r = await rig()
    const refusing = refusingRm(r)
    const docker: Docker = async (args) => {
      const result = await refusing(args)
      if (args[0] === 'run') controller.abort('interrupted')
      return result
    }
    const error = await dockerStartNeo({ ...r.config, docker })({
      ...OPTIONS,
      signal: controller.signal,
    }).catch((caught) => caught)
    expect(error).toBeInstanceOf(NeoLeftBehindError)
    expect((error as Error).message).toMatch(
      /^Neo did not start \(it was stopped: interrupted\), and removing what it had made was not confirmed \(could not remove container/,
    )
  })

  test('a Docker that stalls in the readiness loop fails the start at its deadline, and the start removes what it made', async () => {
    const r = await rig()
    const { docker, ended } = stallOnce(r, ['inspect'])
    const error = await dockerStartNeo({ ...r.config, docker })(OPTIONS).catch(
      (caught) => caught,
    )
    expect(error).not.toBeInstanceOf(NeoLeftBehindError)
    expect((error as Error).message).toBe(
      'Neo did not start: docker inspect did not finish within 0.1 s and was killed',
    )
    expect(ended.map((args) => args[0])).toEqual(['inspect'])
    await nothingLeft(r)
  })

  test('a create killed at its deadline is NeoLeftBehindError: Docker may still make the container', async () => {
    const r = await rig()
    const { docker } = stallOnce(r, ['run'])
    const error = await dockerStartNeo({ ...r.config, docker })(OPTIONS).catch(
      (caught) => caught,
    )
    expect(error).toBeInstanceOf(NeoLeftBehindError)
    expect((error as Error).message).toMatch(
      /^Neo did not start \(docker run did not finish within 0\.1 s and was killed\), and removing what it had made was not confirmed \(Docker may still make what that command asked for\)/,
    )
    expect(r.fake.volumes.size).toBe(0)
  })

  test('a removal that stalls after a failed start is NeoLeftBehindError', async () => {
    const r = await rig({ fileState: 'partial' })
    const { docker } = stallOnce(r, ['rm'])
    const error = await dockerStartNeo({ ...r.config, docker })(OPTIONS).catch(
      (caught) => caught,
    )
    expect(error).toBeInstanceOf(NeoLeftBehindError)
    expect((error as Error).message).toMatch(
      /was not confirmed \(docker rm did not finish within 0\.1 s and was killed\)/,
    )
  })
})

describe('Jev', () => {
  test('on: the key is mounted read-only and the helpers must be offered', async () => {
    const r = await rig({
      tools: [{ name: 'run', description: JEV_DESCRIPTION }],
    })
    await r.start({ jev: true })
    const [container] = [...r.fake.containers.values()]
    expect(container?.mounts[r.config.jevKeyFile as string]).toBe(JEV_KEY_MOUNT)
    expect(container?.args).toContain(
      `${r.config.jevKeyFile}:${JEV_KEY_MOUNT}:ro`,
    )
    expect(container?.env).toMatchObject({
      NEO_JEV_ENABLED: '1',
      NEO_JEV_KEY_FILE: JEV_KEY_MOUNT,
    })
  })

  test('on, without the helpers in the description: refused and removed', async () => {
    const r = await rig()
    await expect(r.start({ jev: true })).rejects.toThrow(
      /Jev is on, but Neo's run description does not offer/,
    )
    await nothingLeft(r)
  })

  test('on, without a usable key: refused before any Docker command', async () => {
    const r = await rig({}, { jevKeyFile: '/nonexistent/jev-api-key' })
    await expect(r.start({ jev: true })).rejects.toThrow(
      /Jev key file \/nonexistent\/jev-api-key is not readable/,
    )
    expect(r.fake.commands).toEqual([])
  })

  test('on: refuses an old-only Jev description and removes the container', async () => {
    const r = await rig({
      tools: [{ name: 'run', description: OLD_JEV_DESCRIPTION }],
    })
    await expect(r.start({ jev: true })).rejects.toThrow(
      /Jev is on, but Neo's run description offers obsolete neo\.find, neo\.findAll, neo\.check, neo\.choose and does not offer neo\.jevFind, neo\.jevFindAll, neo\.jevCheck, neo\.jevChoose/,
    )
    await nothingLeft(r)
  })

  test('on: refuses a description that adds an obsolete alias alongside the current helpers', async () => {
    const r = await rig({
      tools: [
        {
          name: 'run',
          description: `${JEV_DESCRIPTION}\nLegacy alias: \`neo.choose(page, …)\``,
        },
      ],
    })
    await expect(r.start({ jev: true })).rejects.toThrow(
      /Jev is on, but Neo's run description offers obsolete neo\.choose/,
    )
    await nothingLeft(r)
  })

  test('off, with the helpers offered: refused', async () => {
    const r = await rig({
      tools: [{ name: 'run', description: JEV_DESCRIPTION }],
    })
    await expect(r.start({ jev: false })).rejects.toThrow(/Jev is off, but/)
    await nothingLeft(r)
  })

  test('off, with an obsolete helper offered alone: refused and removed', async () => {
    const r = await rig({
      tools: [
        {
          name: 'run',
          description: `${FAKE_RUN_DESCRIPTION}\nUse \`neo.find(page, …)\``,
        },
      ],
    })
    await expect(r.start({ jev: false })).rejects.toThrow(
      /Jev is off, but Neo's run description offers neo\.find/,
    )
    await nothingLeft(r)
  })
})

describe('run', () => {
  test('one tools/call per request: one Neo task id, fresh request ids, host data, Neo timeout', async () => {
    const r = await rig({ run: (args) => ({ sse: args.code.includes('sse') }) })
    const neo = await r.start()
    const first = await neo.run({
      code: 'await page.goto(start)',
      step: 0,
      by: 'harness',
      timeoutMs: 120_000,
    })
    const second = await neo.run({
      code: 'return "sse"',
      step: 1,
      by: 'model',
      timeoutMs: 5_000,
    })

    expect(first).toEqual({
      text: 'ran: await page.goto(start)',
      isError: false,
      runId: 'run-0001',
      status: 'ok',
    })
    expect(second).toEqual({
      text: 'ran: return "sse"',
      isError: false,
      runId: 'run-0002',
      status: 'ok',
    })
    const [a, b] = r.neoHttp.calls
    expect(a?.args).toEqual({
      code: 'await page.goto(start)',
      timeout: 120_000,
    })
    expect(b?.args).toEqual({ code: 'return "sse"', timeout: 5_000 })
    expect(a?.meta.taskId).toBe('cmub-042')
    expect(b?.meta.taskId).toBe('cmub-042')
    expect(a?.meta.requestId).not.toBe(b?.meta.requestId)
    expect(String(a?.meta.requestId)).toMatch(/^[0-9a-f-]{36}$/)
    expect(a?.meta.hostData).toEqual({ by: 'harness', step: 0 })
    expect(b?.meta.hostData).toEqual({ by: 'model', step: 1 })
    expect(Object.keys(a?.meta ?? {}).sort()).toEqual([
      'hostData',
      'requestId',
      'taskId',
    ])
  })

  test('a script error or a Neo timeout resolves as a reply', async () => {
    const r = await rig({
      run: (args) => ({
        status: args.code,
        isError: true,
        text: `${args.code}!`,
      }),
    })
    const neo = await r.start()
    for (const status of ['error', 'timeout']) {
      expect(
        await neo.run({ code: status, step: 1, by: 'model', timeoutMs: 1_000 }),
      ).toEqual({
        text: `${status}!`,
        isError: true,
        runId: expect.any(String),
        status,
      })
    }
  })

  test('a JSON-RPC refusal resolves as an error reply the model can read', async () => {
    const r = await rig({
      run: () => ({ rpcError: { code: -32602, message: 'invalid params' } }),
    })
    const neo = await r.start()
    expect(
      await neo.run({ code: 'x', step: 1, by: 'model', timeoutMs: 1_000 }),
    ).toEqual({
      text: 'Neo refused the call: tools/call: invalid params',
      isError: true,
      runId: null,
      status: 'error',
    })
  })

  test('Neo gone mid-task: the next run throws NeoDownError, and stop still removes everything', async () => {
    const r = await rig()
    const neo = await r.start()
    await neo.run({ code: 'ok', step: 1, by: 'model', timeoutMs: 1_000 })
    await r.fake.docker(['kill', neo.containerId])
    const error = await neo
      .run({ code: 'again', step: 2, by: 'model', timeoutMs: 1_000 })
      .catch((caught) => caught)
    expect(error).toBeInstanceOf(NeoDownError)
    expect((error as Error).message).toMatch(
      /the container is exited \(exit code 137\)/,
    )
    await neo.stop()
    await nothingLeft(r)
  })

  test('Neo gone while Docker cannot say why is still NeoDownError', async () => {
    const r = await rig()
    let stall = false
    const docker: Docker = (args, signal) =>
      stall && args[0] === 'inspect'
        ? new Promise(() => {})
        : r.fake.docker(args, signal)
    const neo = await dockerStartNeo({
      ...r.config,
      docker: withDeadlines(docker, (args) =>
        args[0] === 'inspect' ? 100 : 10_000,
      ),
    })(OPTIONS)
    started.push(neo)
    await r.fake.docker(['kill', neo.containerId])
    stall = true
    const error = await neo
      .run({ code: 'again', step: 1, by: 'model', timeoutMs: 1_000 })
      .catch((caught) => caught)
    expect(error).toBeInstanceOf(NeoDownError)
    expect((error as Error).message).toMatch(
      /; Docker did not report the container's state \(docker inspect did not finish within 0\.1 s and was killed\)$/,
    )
  })

  test('a run Neo never answers is NeoDownError once the reply grace has passed', async () => {
    const r = await rig({ run: () => ({ hang: true }) })
    const neo = await r.start()
    await expect(
      neo.run({ code: 'while(1){}', step: 1, by: 'model', timeoutMs: 50 }),
    ).rejects.toThrow(/Neo sent no reply within 0 s/)
  })

  test('an aborted run rejects with the abort reason; its record is still collected', async () => {
    const r = await rig({
      run: () => ({
        hang: true,
        pages: [{ url: 'https://late.test/', title: 'Late' }],
      }),
    })
    const neo = await r.start()
    const controller = new AbortController()
    setTimeout(() => controller.abort('time_limit'), 30)
    await expect(
      neo.run({
        code: 'slow',
        step: 3,
        by: 'model',
        timeoutMs: 60_000,
        signal: controller.signal,
      }),
    ).rejects.toBe('time_limit')
    const dir = await temp('neo-task-')
    expect(await neo.collectEvidence(dir)).toEqual({
      runs: 1,
      missingRecords: 0,
      missingFiles: 0,
    })
    const [line] = (await readFile(join(dir, 'neo-runs.jsonl'), 'utf8'))
      .trim()
      .split('\n')
      .map((text) => JSON.parse(text) as NeoRunLine)
    expect(line).toMatchObject({
      kind: 'run',
      step: 3,
      runId: 'run-0001',
      pages: [{ url: 'https://late.test/', title: 'Late' }],
    })
  })
})

describe('collectEvidence and stop', () => {
  test('evidence in step order, then everything removed by its label; a second stop is a no-op', async () => {
    const r = await rig({
      run: (args) => ({
        pages: [
          {
            url: `http://host.docker.internal:8000/${args.code}`,
            title: args.code,
          },
        ],
        downloads:
          args.code === 'two'
            ? [{ name: 'quote.pdf', bytes: new Uint8Array([37, 80, 68, 70]) }]
            : [],
      }),
    })
    const neo = await r.start()
    await neo.run({ code: 'one', step: 0, by: 'harness', timeoutMs: 1_000 })
    await neo.run({ code: 'two', step: 1, by: 'model', timeoutMs: 1_000 })
    const dir = await temp('neo-task-')
    expect(await neo.collectEvidence(dir)).toEqual({
      runs: 2,
      missingRecords: 0,
      missingFiles: 0,
    })
    const lines = (await readFile(join(dir, 'neo-runs.jsonl'), 'utf8'))
      .trim()
      .split('\n')
      .map((text) => JSON.parse(text) as NeoRunLine)
    expect(lines.map((line) => [line.step, line.by, line.kind])).toEqual([
      [0, 'harness', 'run'],
      [1, 'model', 'run'],
    ])
    const second = lines[1]
    if (second?.kind !== 'run') throw new Error('expected a run line')
    expect(second.pages).toEqual([
      { url: 'http://host.docker.internal:8000/two', title: 'two' },
    ])
    expect(second.screenshots).toEqual([
      {
        file: 'screenshots/001-01-run-0002.1.jpg',
        operationId: 'run-0002.1',
        url: 'http://host.docker.internal:8000/two',
        title: 'two',
      },
    ])
    expect(
      await Bun.file(join(dir, second.screenshots[0]?.file ?? '')).exists(),
    ).toBe(true)
    expect(second.downloads).toEqual([
      {
        name: 'quote.pdf',
        url: 'https://example.test/file',
        size: 4,
        file: 'downloads/001-0-quote.pdf',
      },
    ])

    const before = r.fake.commands.length
    const [a, b] = [neo.stop(), neo.stop()]
    expect(a).toBe(b)
    await a
    await neo.stop()
    await nothingLeft(r)
    const stopCommands = r.fake.commands.slice(before)
    expect(stopCommands.filter((command) => command[0] === 'stop')).toEqual([
      ['stop', '--time', '25', neo.containerId],
    ])
    for (const value of filterValues(stopCommands))
      expect(value).toStartWith(`label=${TOOL_LABEL}`)
    expect(filterValues(stopCommands)).toContain(
      `label=${LABELS.instance}=${neo.instanceId}`,
    )

    await expect(
      neo.run({ code: 'late', step: 2, by: 'model', timeoutMs: 1_000 }),
    ).rejects.toBeInstanceOf(NeoDownError)
    await expect(neo.collectEvidence(dir)).rejects.toBeInstanceOf(NeoDownError)
  })

  test('stop removes only its own instance, never another one or another job on the same image', async () => {
    const r = await rig()
    r.fake.seed({
      kind: 'container',
      name: 'neo-grpo-train-grpo-w0-b86eea',
      image: OPTIONS.image,
      labels: {},
    })
    const mine = await r.start()
    const other = await r.start()
    await mine.stop()
    const left = [...r.fake.containers.values()]
      .map((container) => container.name)
      .sort()
    expect(left).toEqual(
      [
        'neo-grpo-train-grpo-w0-b86eea',
        `neo-evals-cmub-042-${other.instanceId}`,
      ].sort(),
    )
    expect([...r.fake.volumes.keys()]).toEqual([
      `neo-evals-cmub-042-${other.instanceId}-data`,
    ])
    const removals = r.fake.commands.filter(
      (command) => command[0] === 'rm' || command[0] === 'stop',
    )
    for (const command of removals)
      expect(command.at(-1)).toBe(mine.containerId)
  })

  test('a stop that left objects behind fails, and the next stop tries again', async () => {
    const r = await rig()
    let refuse = true
    const docker: Docker = async (args) => {
      if (args[0] === 'rm' && refuse) {
        refuse = false
        return { code: 1, stdout: '', stderr: 'Error: removal in progress' }
      }
      return r.fake.docker(args)
    }
    const neo = await dockerStartNeo({ ...r.config, docker })(OPTIONS)
    started.push(neo)
    await expect(neo.stop()).rejects.toThrow(
      /could not remove container neo-evals-cmub-042-.*, volume/,
    )
    await neo.stop()
    await nothingLeft(r)
  })

  test('a removal that stalls fails stop at its deadline, unconfirmed; the next stop removes everything', async () => {
    for (const prefix of [['rm'], ['volume', 'rm']]) {
      const r = await rig()
      const { docker, ended } = stallOnce(r, prefix)
      const neo = await dockerStartNeo({ ...r.config, docker })(OPTIONS)
      started.push(neo)
      const error = await neo.stop().catch((caught) => caught)
      expect(error).toBeInstanceOf(DockerTimeoutError)
      expect((error as Error).message).toBe(
        `docker ${prefix.join(' ')} did not finish within 0.1 s and was killed`,
      )
      expect(ended).toEqual([expect.arrayContaining(prefix)])
      expect(r.fake.volumes.size).toBe(1)
      await neo.stop()
      await nothingLeft(r)
    }
  })
})

describe('cleanupStale', () => {
  test('removes only objects of this tool whose owning process on this host is gone', async () => {
    const r = await rig()
    const dead = Bun.spawn(['true'])
    await dead.exited
    const labels = (pid: string, host: string, instance: string) => ({
      [TOOL_LABEL]: '1',
      [LABELS.run]: 'old-run',
      [LABELS.task]: 'cmub-020',
      [LABELS.pid]: pid,
      [LABELS.host]: host,
      [LABELS.instance]: instance,
    })
    r.fake.seed({
      kind: 'container',
      name: 'neo-evals-dead',
      labels: labels(String(dead.pid), 'test-host', 'aaaa'),
    })
    r.fake.seed({
      kind: 'volume',
      name: 'neo-evals-dead-data',
      labels: labels(String(dead.pid), 'test-host', 'aaaa'),
    })
    r.fake.seed({
      kind: 'container',
      name: 'neo-evals-live',
      labels: labels(String(process.ppid), 'test-host', 'bbbb'),
    })
    r.fake.seed({
      kind: 'container',
      name: 'neo-evals-elsewhere',
      labels: labels(String(dead.pid), 'other-host', 'cccc'),
    })
    r.fake.seed({
      kind: 'container',
      name: 'neo-evals-no-pid',
      labels: labels('', 'test-host', 'dddd'),
    })
    r.fake.seed({
      kind: 'container',
      name: 'neo-grpo-train-grpo-w3',
      image: OPTIONS.image,
      labels: { [LABELS.pid]: String(dead.pid) },
    })
    r.fake.seed({ kind: 'volume', name: 'neo-grpo-data', labels: {} })
    const filesRoot = r.config.filesRoot as string
    for (const dir of [`${dead.pid}-abc123`, `${process.ppid}-def456`, 'notes'])
      await mkdir(join(filesRoot, dir))

    const { removed } = await cleanupStale({
      docker: r.fake.docker,
      filesRoot,
      host: 'test-host',
      pid: process.pid,
    })

    expect(removed.sort()).toEqual([
      'container neo-evals-dead',
      `files ${dead.pid}-abc123`,
      'volume neo-evals-dead-data',
    ])
    expect(
      [...r.fake.containers.values()].map((container) => container.name).sort(),
    ).toEqual([
      'neo-evals-elsewhere',
      'neo-evals-live',
      'neo-evals-no-pid',
      'neo-grpo-train-grpo-w3',
    ])
    expect([...r.fake.volumes.keys()]).toEqual(['neo-grpo-data'])
    expect((await readdir(filesRoot)).sort()).toEqual([
      `${process.ppid}-def456`,
      'notes',
    ])
    for (const value of filterValues(r.fake.commands))
      expect(value).toStartWith(`label=${TOOL_LABEL}`)
  })
})
