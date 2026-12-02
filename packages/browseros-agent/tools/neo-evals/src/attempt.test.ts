import { afterEach, describe, expect, it } from 'bun:test'
import { existsSync } from 'node:fs'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createModels } from '@earendil-works/pi-ai/models'
import { idleCloseSeconds, runAttempt, systemClock } from './attempt'
import type { Budget } from './budget'
import { type FakeNeoOptions, fakeNeo, fakeStartNeo } from './neo/fake-neo'
import {
  type AttemptRecord,
  DEFAULTS,
  NeoDownError,
  type NeoInstance,
  type PublicTask,
  type RunSettings,
  type StartNeo,
  type StartNeoOptions,
} from './types'

const settings: RunSettings = { ...DEFAULTS, image: 'neo-sdk:fake' }
const task: PublicTask = {
  id: 'cmub-042',
  title: 'A public task',
  startUrl: 'https://example.com/start',
  instruction: 'Find the thing.',
}

/** A budget that is never reached: these attempts stop before the agent's first model call. */
const idleBudget: Budget = {
  models: createModels(),
  spent: () => 0,
  refused: () => false,
  onRefuse: () => () => {},
}

const folders: string[] = []
afterEach(async () => {
  await Promise.all(
    folders.splice(0).map((dir) => rm(dir, { recursive: true, force: true })),
  )
})

async function taskDir(): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), 'neo-evals-attempt-'))
  folders.push(root)
  return join(root, task.id)
}

/**
 * A fake Neo whose lifecycle calls land in `events` in order, so a test can assert that evidence
 * is read before Neo is removed, and that nothing touches Neo after it.
 */
function recordingStart(
  options: FakeNeoOptions & {
    stopFailures?: number
    onStep0?: () => void
  } = {},
) {
  const events: string[] = []
  const starts: StartNeoOptions[] = []
  const instances: NeoInstance[] = []
  let stopFailures = options.stopFailures ?? 0
  const start: StartNeo = async (startOptions) => {
    starts.push(startOptions)
    events.push('start')
    const inner = fakeNeo(options)
    const neo: NeoInstance = {
      image: inner.image,
      tool: inner.tool,
      toolsSeen: inner.toolsSeen,
      async run(request) {
        events.push(`run:${request.by}:${request.step}`)
        if (request.step === 0) options.onStep0?.()
        return inner.run(request)
      },
      async collectEvidence(dir) {
        events.push('evidence')
        return inner.collectEvidence(dir)
      },
      async stop() {
        events.push('stop')
        if (stopFailures > 0) {
          stopFailures--
          throw new Error('docker stop was interrupted')
        }
        return inner.stop()
      },
    }
    instances.push(neo)
    return neo
  }
  return { start, events, starts, instances }
}

async function attemptJson(dir: string): Promise<AttemptRecord> {
  return JSON.parse(await readFile(join(dir, 'attempt.json'), 'utf8'))
}

describe('runAttempt before the agent', () => {
  it('records neo_down when Neo cannot start, and still writes attempt.json and instruction.md', async () => {
    const dir = await taskDir()
    const start: StartNeo = async () => {
      throw new NeoDownError('health check failed after 60 s')
    }
    const record = await runAttempt(task, dir, {
      startNeo: start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-1',
      clock: systemClock,
    })
    expect(record).toMatchObject({
      taskId: 'cmub-042',
      title: 'A public task',
      reason: 'neo_down',
      detail: 'NeoDownError: health check failed after 60 s',
      turns: 0,
      steps: 0,
      agentUsd: 0,
      evidence: null,
      neoRemoved: true,
      toolsSeen: [],
      settings,
    })
    expect(await attemptJson(dir)).toEqual(record)
    expect(await readFile(join(dir, 'instruction.md'), 'utf8')).toBe(
      'Find the thing.\n\nStart URL: https://example.com/start\n',
    )
  })

  it('treats any failed start as neo_down', async () => {
    const dir = await taskDir()
    const record = await runAttempt(task, dir, {
      startNeo: async () => {
        throw new Error('port allocation failed')
      },
      budget: idleBudget,
      settings,
      runStamp: 'stamp-1',
      clock: systemClock,
    })
    expect(record.reason).toBe('neo_down')
    expect(record.detail).toContain('port allocation failed')
  })

  it('opens the start URL as harness step 0, labels Neo with the run, and sets the idle timeout past the time limit', async () => {
    const dir = await taskDir()
    const neo = recordingStart({ downFromStep: 0 })
    await runAttempt(task, dir, {
      startNeo: neo.start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-2',
      clock: systemClock,
    })
    expect(neo.starts).toHaveLength(1)
    expect(neo.starts[0]).toMatchObject({
      taskId: 'cmub-042',
      runStamp: 'stamp-2',
      image: 'neo-sdk:fake',
      jev: false,
      idleCloseSeconds: 90 * 60 + 600,
    })
    expect(neo.events).toContain('run:harness:0')
  })

  it('ends neo_down when Neo dies at step 0: no evidence to read, Neo still removed', async () => {
    const dir = await taskDir()
    const neo = recordingStart({ downFromStep: 0 })
    const record = await runAttempt(task, dir, {
      startNeo: neo.start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-3',
      clock: systemClock,
    })
    expect(neo.events).toEqual(['start', 'run:harness:0', 'stop'])
    expect(record).toMatchObject({
      reason: 'neo_down',
      detail: 'NeoDownError: fake Neo is down from step 0',
      evidence: null,
      neoRemoved: true,
      toolsSeen: ['run'],
    })
    expect(await attemptJson(dir)).toEqual(record)
  })

  it('on a thrown error, still reads the evidence, then removes Neo, then writes attempt.json', async () => {
    const dir = await taskDir()
    const neo = recordingStart({
      onStep0: () => {
        throw new TypeError('cannot read properties of undefined')
      },
    })
    const record = await runAttempt(task, dir, {
      startNeo: neo.start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-4',
      clock: systemClock,
    })
    expect(neo.events).toEqual(['start', 'run:harness:0', 'evidence', 'stop'])
    expect(record).toMatchObject({
      reason: 'model_error',
      detail: 'step 0: TypeError: cannot read properties of undefined',
      evidence: { runs: 0, missingRecords: 0, missingFiles: 0 },
      neoRemoved: true,
    })
    expect(existsSync(join(dir, 'neo-runs.jsonl'))).toBe(true)
  })

  it('does not start Neo once Ctrl-C has already come', async () => {
    const dir = await taskDir()
    const neo = fakeStartNeo()
    const interrupt = new AbortController()
    interrupt.abort('interrupted')
    const record = await runAttempt(task, dir, {
      startNeo: neo,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-5',
      clock: systemClock,
      interrupt: interrupt.signal,
    })
    expect(neo.started).toHaveLength(0)
    expect(record).toMatchObject({
      reason: 'interrupted',
      detail: null,
      neoRemoved: true,
    })
  })

  it('ends interrupted, not neo_down, when Ctrl-C cuts Neo short during start-up', async () => {
    const dir = await taskDir()
    const interrupt = new AbortController()
    const start: StartNeo = async ({ signal }) => {
      interrupt.abort('interrupted')
      signal?.throwIfAborted()
      throw new Error('unreachable')
    }
    const record = await runAttempt(task, dir, {
      startNeo: start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-6',
      clock: systemClock,
      interrupt: interrupt.signal,
    })
    expect(record.reason).toBe('interrupted')
  })

  it('retries a failed stop once, and says so when Neo could still not be removed', async () => {
    const lines: string[] = []
    const once = recordingStart({ downFromStep: 0, stopFailures: 1 })
    const first = await runAttempt(task, await taskDir(), {
      startNeo: once.start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-7',
      clock: systemClock,
      log: (line) => lines.push(line),
    })
    expect(once.events.filter((event) => event === 'stop')).toHaveLength(2)
    expect(first.neoRemoved).toBe(true)
    expect(lines[0]).toContain('removing Neo failed (try 1 of 2)')

    const twice = recordingStart({ downFromStep: 0, stopFailures: 2 })
    const dir = await taskDir()
    const second = await runAttempt(task, dir, {
      startNeo: twice.start,
      budget: idleBudget,
      settings,
      runStamp: 'stamp-7',
      clock: systemClock,
    })
    expect(second.neoRemoved).toBe(false)
    expect(second.detail).toContain(
      'Neo was not removed: Error: docker stop was interrupted',
    )
    expect((await attemptJson(dir)).neoRemoved).toBe(false)
  })
})

describe('idleCloseSeconds', () => {
  it('outlasts the time limit by ten minutes, within the 86,400 s Neo accepts', () => {
    expect(idleCloseSeconds(90)).toBe(6_000)
    expect(idleCloseSeconds(0.5)).toBe(630)
    expect(idleCloseSeconds(24 * 60)).toBe(86_400)
  })
})
