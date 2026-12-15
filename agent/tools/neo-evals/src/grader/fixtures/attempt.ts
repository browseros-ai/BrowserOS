/** Builders for what an attempt leaves behind, in the file formats of `types.ts`. */

import { mkdir, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import {
  type AttemptRecord,
  DEFAULTS,
  type NeoRunLine,
  REPLIES_FILE,
  type ReplyLine,
  type TrajectoryStep,
} from '../../types'
import { FIXTURE_TASK } from './release'

export function step(
  number: number,
  overrides: Partial<TrajectoryStep> = {},
): TrajectoryStep {
  return {
    kind: 'step',
    step: number,
    turn: number,
    at: '2026-12-02T10:00:00.000Z',
    note: null,
    code: `return await page.title() // ${number}`,
    reply: `"Kettles, page ${number}"`,
    clipped: false,
    runId: `run-${number}`,
    runStatus: 'ok',
    durationMs: 1200,
    ...overrides,
  }
}

/** The line of a step whose record Neo kept, as opposed to a `missing` one. */
export type RunLine = Extract<NeoRunLine, { kind: 'run' }>

/** Neo's own record of one step's run, as its host API answers it: whole, unless `fields` say otherwise. */
export function neoRecord(
  number: number,
  fields: Record<string, unknown> = {},
) {
  return { id: `run-${number}`, status: 'ok', complete: true, ...fields }
}

/** The record Neo kept of one step: by default one page, and no screenshot or download. */
export function runLine(
  number: number,
  overrides: Partial<RunLine> = {},
): RunLine {
  return {
    kind: 'run',
    step: number,
    by: number === 0 ? 'harness' : 'model',
    runId: `run-${number}`,
    status: 'ok',
    complete: true,
    pages: [
      { url: `https://shop.example/kettles/${number}`, title: 'Kettles' },
    ],
    screenshots: [],
    downloads: [],
    missingFiles: [],
    raw: neoRecord(number),
    ...overrides,
  }
}

export function missingLine(number: number): NeoRunLine {
  return {
    kind: 'missing',
    step: number,
    by: 'model',
    runId: `run-${number}`,
    error: 'record unreadable',
  }
}

/** One reply of the model: whole, and without a call, unless `overrides` say otherwise. */
export function replyLine(
  turn: number,
  text: string | null,
  overrides: Partial<ReplyLine> = {},
): ReplyLine {
  return { turn, text: text ?? '', calls: [], cutOff: false, ...overrides }
}

export function attemptRecord(
  overrides: Partial<AttemptRecord> = {},
): AttemptRecord {
  return {
    taskId: FIXTURE_TASK,
    title: 'Compare two kettles, "fast" and quiet',
    reason: 'answered',
    detail: null,
    startedAt: '2026-12-02T10:00:00.000Z',
    endedAt: '2026-12-02T10:12:30.000Z',
    minutes: 12.5,
    turns: 3,
    steps: 2,
    agentUsd: 0.42,
    evidence: { runs: 3, missingRecords: 0, missingFiles: 0 },
    neoRemoved: true,
    toolsSeen: ['run'],
    settings: { ...DEFAULTS, image: 'neo-sdk:fixture' },
    repliesKept: true,
    replyLines: 3,
    ...overrides,
  }
}

export interface AttemptFiles {
  readonly attempt?: AttemptRecord
  readonly steps?: readonly TrajectoryStep[]
  readonly runs?: readonly NeoRunLine[]
  readonly answer?: string | null
  /** Null leaves the file out. Without an `attempt` of its own, the run is then one saved before it existed. */
  readonly replies?: readonly ReplyLine[] | null
  /** Any other file of the task folder, by its path in it. */
  readonly files?: Readonly<Record<string, string | Uint8Array>>
}

/**
 * Writes an attempt's folder as the attempt side leaves it. Two answered steps by default, with the replies
 * they and the answer came from, and `attempt.json` counts what the folder holds: a test that wants a gap
 * gives it other counts.
 */
export async function writeAttempt(
  dir: string,
  {
    steps = [step(1), step(2)],
    runs = [runLine(0), runLine(1), runLine(2)],
    answer = 'The "Rapid 3000" boils a litre in 2:10 and costs 49,95 €.',
    replies = [
      ...steps.map(({ turn, note, code }) =>
        replyLine(turn, note, { calls: [JSON.stringify({ code })] }),
      ),
      replyLine(steps.length + 1, answer),
    ],
    attempt = attemptRecord({
      turns: replies
        ? Math.max(0, ...replies.map(({ turn }) => turn))
        : steps.length + 1,
      steps: steps.length,
      evidence: {
        runs: runs.length,
        missingRecords: runs.filter(({ kind }) => kind === 'missing').length,
        missingFiles: 0,
      },
      repliesKept: replies ? true : undefined,
      replyLines: replies?.length,
    }),
    files = {},
  }: AttemptFiles = {},
): Promise<void> {
  const jsonl = (lines: readonly unknown[]) =>
    lines.map((line) => `${JSON.stringify(line)}\n`).join('')
  const all: Record<string, string | Uint8Array> = {
    'attempt.json': JSON.stringify(attempt, null, 2),
    'trajectory.jsonl': jsonl(steps),
    'neo-runs.jsonl': jsonl(runs),
    ...(answer === null ? {} : { 'answer.md': answer }),
    ...(replies === null ? {} : { [REPLIES_FILE]: jsonl(replies) }),
    ...files,
  }
  for (const [name, data] of Object.entries(all)) {
    const path = join(dir, name)
    await mkdir(dirname(path), { recursive: true })
    await writeFile(path, data)
  }
}
