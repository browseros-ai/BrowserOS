import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Ledger } from './ledger'
import { clipReply, type LoopContext, type LoopRecord, runLoop } from './loop'
import type {
  Conversation,
  ModelClient,
  ModelTurn,
  ToolCall,
} from './models/model-client'
import type { NeoInstance } from './neo/docker-neo'
import type { RunMeta } from './neo/mcp-client'
import { Scrubber } from './scrub'
import type { Budgets } from './spec'

const budgets: Budgets = {
  maxTurns: 6,
  attemptMinutes: 30,
  gradeReserveMinutes: 5,
  runTimeoutMs: 60_000,
  replyChars: 2_000,
  usd: 1,
  maxRuns: 1,
}

const usage = {
  inputTokens: 1_000,
  cachedInputTokens: 0,
  outputTokens: 100,
  reasoningTokens: 0,
}

/** A conversation that replays fixed tool calls and records what the loop answers. */
class FakeConversation implements Conversation {
  readonly results: Array<{ callId: string; text: string }> = []
  readonly userMessages: string[] = []
  private turn = 0

  constructor(private readonly turns: ToolCall[][]) {}

  estimateInputTokens(): number {
    return 1_000
  }

  async next(): Promise<ModelTurn> {
    const toolCalls = this.turns[this.turn] ?? []
    this.turn += 1
    return { toolCalls, text: '', usage, rawUsage: null, latencyMs: 5 }
  }

  addToolResult(callId: string, text: string): void {
    this.results.push({ callId, text })
  }

  addUserMessage(text: string): void {
    this.userMessages.push(text)
  }

  items(): unknown[] {
    return []
  }
}

function call(
  name: string,
  args: Record<string, unknown>,
  id: string = crypto.randomUUID(),
): ToolCall {
  return { callId: id, name, arguments: JSON.stringify(args) }
}

function fakeNeo(
  runs: Array<{ code: string; meta: RunMeta }>,
  reply = '{"heading":"ok"}',
): NeoInstance {
  return {
    mcp: {
      run: async (args: { code: string }, meta: RunMeta) => {
        runs.push({ code: args.code, meta })
        return {
          text: reply,
          structured: null,
          isError: false,
          runId: `run-${runs.length}`,
          status: 'ok',
          effects: 'none',
          error: null,
        }
      },
    },
  } as unknown as NeoInstance
}

function model(paid: boolean): ModelClient {
  return {
    label: paid ? 'openai:test' : 'scripted:test',
    model: 'test-model',
    paid,
    maxOutputTokens: 1_000,
    ...(paid
      ? {
          price: {
            inputPerM: 8,
            cachedInputPerM: 0.4,
            outputPerM: 40,
            asOf: 'x',
            source: 'y',
          },
        }
      : {}),
    start: () => {
      throw new Error('not used')
    },
  }
}

function record(): LoopRecord {
  return {
    steps: [],
    stepLog: [],
    turnLog: [],
    latencies: [],
    usage: new Map(),
    startedAt: Date.now(),
  }
}

function context(
  conversation: Conversation,
  neo: NeoInstance,
  extra: Partial<LoopContext> = {},
): LoopContext {
  return {
    execId: 'exec-1',
    neoTask: 'task-1',
    runDir: '/tmp/run',
    budgets,
    loopDeadline: Date.now() + 60_000,
    model: model(false),
    conversation,
    neo,
    ledger: null,
    scrubber: new Scrubber(),
    watch: false,
    log: () => {},
    ...extra,
  }
}

let dir = ''
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'neo-eval-loop-'))
})
afterEach(async () => {
  await rm(dir, { recursive: true, force: true })
})

describe('runLoop', () => {
  test('runs model scripts in the attempt task with fresh request ids, then finishes', async () => {
    const runs: Array<{ code: string; meta: RunMeta }> = []
    const conversation = new FakeConversation([
      [call('run', { code: 'return 1' })],
      [call('run', { code: 'return 2', timeout: 999_999 })],
      [call('finish', { answer: 'cats' })],
    ])
    const rec = record()
    const end = await runLoop(context(conversation, fakeNeo(runs)), rec)
    expect(end).toEqual({ kind: 'finished', answer: 'cats' })
    expect(runs.map((run) => run.code)).toEqual(['return 1', 'return 2'])
    expect(runs.every((run) => run.meta.taskId === 'task-1')).toBe(true)
    expect(new Set(runs.map((run) => run.meta.requestId)).size).toBe(2)
    expect(runs[0]?.meta.hostData).toMatchObject({ by: 'model', step: 1 })
    expect(rec.steps.map((step) => step.runId)).toEqual(['run-1', 'run-2'])
    expect(conversation.results.at(-1)?.text).toBe('Recorded.')
  })

  test('answers every extra tool call so the conversation stays valid, running only the first', async () => {
    const runs: Array<{ code: string; meta: RunMeta }> = []
    const conversation = new FakeConversation([
      [
        call('run', { code: 'return 1' }, 'a'),
        call('run', { code: 'return 2' }, 'b'),
      ],
      [call('finish', { answer: 'done' })],
    ])
    await runLoop(context(conversation, fakeNeo(runs)), record())
    expect(runs).toHaveLength(1)
    expect(
      conversation.results.find((result) => result.callId === 'b')?.text,
    ).toMatch(/one tool call per turn/)
  })

  test('refuses unknown tools and malformed arguments without running anything', async () => {
    const runs: Array<{ code: string; meta: RunMeta }> = []
    const conversation = new FakeConversation([
      [call('shell', { cmd: 'ls' })],
      [{ callId: 'x', name: 'run', arguments: '{not json' }],
      [call('finish', {})],
      [call('finish', { answer: 'ok' })],
    ])
    const end = await runLoop(context(conversation, fakeNeo(runs)), record())
    expect(end.kind).toBe('finished')
    expect(runs).toHaveLength(0)
    expect(
      conversation.results.map((result) => result.text).slice(0, 3),
    ).toEqual([
      'There is no tool `shell`. Use `run` or `finish`.',
      '`run` needs {"code": "…"}.',
      '`finish` needs {"answer": "…"}.',
    ])
  })

  test('stops at the turn budget', async () => {
    const turns = Array.from({ length: 10 }, () => [
      call('run', { code: 'return 1' }),
    ])
    const end = await runLoop(
      context(new FakeConversation(turns), fakeNeo([])),
      record(),
    )
    expect(end).toEqual({ kind: 'turn_budget' })
  })

  test('stops at the wall budget', async () => {
    const end = await runLoop(
      context(
        new FakeConversation([[call('run', { code: 'return 1' })]]),
        fakeNeo([]),
        { loopDeadline: Date.now() + 1_000 },
      ),
      record(),
    )
    expect(end).toEqual({ kind: 'wall_budget' })
  })

  test('a paid model stops when the ledger refuses the next turn, never crossing the cap', async () => {
    const ledger = await Ledger.open(join(dir, 'ledger.jsonl'), {
      capUsd: 0.1,
      maxRuns: 1,
    })
    const turns = Array.from({ length: 6 }, () => [
      call('run', { code: 'return 1' }),
    ])
    const end = await runLoop(
      context(new FakeConversation(turns), fakeNeo([]), {
        model: model(true),
        ledger,
      }),
      record(),
    )
    expect(end.kind).toBe('usd_budget')
    expect(ledger.spentUsd()).toBeLessThanOrEqual(0.1)
  })

  test('cuts an oversized reply in the middle before the model sees it', async () => {
    const conversation = new FakeConversation([
      [call('run', { code: 'return big' })],
      [call('finish', { answer: 'x' })],
    ])
    await runLoop(
      context(conversation, fakeNeo([], 'x'.repeat(10_000))),
      record(),
    )
    expect(conversation.results[0]?.text.length).toBeLessThan(2_200)
    expect(conversation.results[0]?.text).toContain('cut by the harness')
  })
})

describe('clipReply', () => {
  test('leaves a short reply whole', () => {
    expect(clipReply('short', 100)).toBe('short')
  })
})
