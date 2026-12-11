/**
 * Test helpers for `runAttempt`: a fake Neo that logs its lifecycle in order, and task folders that
 * are removed after each test. The order is the point: evidence is read before Neo is removed, and
 * nothing touches Neo after it.
 */

import { afterEach } from 'bun:test'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type FakeNeoOptions, fakeNeo } from '../neo/fake-neo'
import type {
  AttemptRecord,
  NeoInstance,
  RunRequest,
  StartNeo,
  StartNeoOptions,
} from '../types'

export interface RecordingOptions extends FakeNeoOptions {
  /** `stop()` throws this many times before it works. */
  readonly stopFailures?: number
  /** Called as each step reaches Neo, before the fake answers it: a test aborts or throws here. */
  readonly onRun?: (request: RunRequest) => void
}

/** `events` holds `start`, `run:<by>:<step>`, `evidence` and `stop`, in the order they happened. */
export function recordingStart(options: RecordingOptions = {}) {
  const events: string[] = []
  const starts: StartNeoOptions[] = []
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
        options.onRun?.(request)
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
    return neo
  }
  return { start, events, starts }
}

/** Call once at the top of a test file. Each call of the result is a new, empty folder's path. */
export function useTaskDirs(taskId: string): () => Promise<string> {
  const roots: string[] = []
  afterEach(async () => {
    await Promise.all(
      roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
    )
  })
  return async () => {
    const root = await mkdtemp(join(tmpdir(), 'neo-evals-attempt-'))
    roots.push(root)
    return join(root, taskId)
  }
}

export async function attemptJson(dir: string): Promise<AttemptRecord> {
  return JSON.parse(await readFile(join(dir, 'attempt.json'), 'utf8'))
}
