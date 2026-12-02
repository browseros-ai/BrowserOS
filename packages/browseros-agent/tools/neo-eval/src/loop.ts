/**
 * The single-tool loop: the model writes a script, Neo runs it, the reply goes back, until the model
 * calls `finish` or a budget ends the attempt.
 *
 *   each turn: ledger.reserve(worst case) ─▶ model turn ─▶ ledger.charge(API usage)
 *              ─▶ finish → end | run → Neo (attempt task, fresh request id) → reply (cut above a size cap)
 *
 * Budgets checked before every turn: turns, wall time (the loop stops before the judge's reserve) and
 * dollars (the ledger refuses a turn whose worst case would cross the cap). Every tool call gets an
 * answer, extra calls included, so the conversation stays valid for the provider.
 */

import type { AttemptEnd, Step } from './benchmarks/benchmark'
import { BudgetExceeded, type Ledger, type Reservation } from './ledger'
import { addUsage, type UsageTotal } from './metrics'
import type {
  Conversation,
  ModelClient,
  ModelTurn,
  ToolCall,
} from './models/model-client'
import { OpenAIError } from './models/openai'
import type { NeoInstance } from './neo/docker-neo'
import { costUsd, worstCaseUsd } from './pricing'
import type { Scrubber } from './scrub'
import type { Budgets } from './spec'

export interface LoopContext {
  execId: string
  neoTask: string
  runDir: string
  budgets: Budgets
  loopDeadline: number
  model: ModelClient
  conversation: Conversation
  neo: NeoInstance
  ledger: Ledger | null
  scrubber: Scrubber
  watch: boolean
  log: (line: string) => void
}

/** What the loop leaves behind for evidence and metrics. */
export interface LoopRecord {
  steps: Step[]
  stepLog: unknown[]
  turnLog: unknown[]
  latencies: number[]
  usage: Map<string, UsageTotal>
  startedAt: number
}

/** A reply longer than `limit` is cut in the middle, the cut marked: a cost guard, not a context policy. */
export function clipReply(text: string, limit: number): string {
  if (text.length <= limit) return text
  const head = Math.floor(limit * 0.6)
  const tail = limit - head
  return `${text.slice(0, head)}\n[… ${text.length - head - tail} characters of this reply cut by the harness …]\n${text.slice(text.length - tail)}`
}

function parseArgs(text: string): Record<string, unknown> | null {
  try {
    const value = JSON.parse(text) as unknown
    return value && typeof value === 'object' && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null
  } catch {
    return null
  }
}

export function firstLine(text: string, max: number): string {
  const line = text.replace(/\s+/g, ' ').trim()
  return line.length > max ? `${line.slice(0, max - 1)}…` : line
}

export async function runLoop(
  ctx: LoopContext,
  record: LoopRecord,
): Promise<AttemptEnd> {
  let turn = 0
  let deliveryFailures = 0
  for (;;) {
    if (turn >= ctx.budgets.maxTurns) return { kind: 'turn_budget' }
    const remaining = ctx.loopDeadline - Date.now()
    if (remaining <= 5_000) return { kind: 'wall_budget' }
    turn += 1
    const outcome = await modelTurn(ctx, record, turn, remaining)
    if ('kind' in outcome) return outcome
    const reply = outcome.reply
    const [call, ...extra] = reply.toolCalls
    if (!call) {
      ctx.conversation.addUserMessage(
        reply.incomplete
          ? 'Your last turn was cut off before a tool call. Call `run` to act, or `finish` to answer.'
          : 'Call `run` to act in the browser, or `finish` to answer.',
      )
      continue
    }
    const end = await handleCall(ctx, record, turn, reply, call)
    for (const other of extra) {
      ctx.conversation.addToolResult(
        other.callId,
        'Not run: make one tool call per turn.',
      )
    }
    if (end === 'delivery-failed') {
      deliveryFailures += 1
      if (deliveryFailures >= 3) {
        return {
          kind: 'harness_error',
          stage: 'run',
          detail: 'three runs in a row could not be delivered to Neo',
        }
      }
      continue
    }
    deliveryFailures = 0
    if (end) return end
  }
}

/** One model turn through the ledger, or the end it ran into. */
async function modelTurn(
  ctx: LoopContext,
  record: LoopRecord,
  turn: number,
  remaining: number,
): Promise<{ reply: ModelTurn } | AttemptEnd> {
  const { model, ledger } = ctx
  let reservation: Reservation | null = null
  if (model.paid && ledger && model.price) {
    try {
      reservation = await ledger.reserve(
        worstCaseUsd(
          model.price,
          ctx.conversation.estimateInputTokens(),
          model.maxOutputTokens,
        ),
        {
          model: model.model,
          purpose: `agent turn ${turn}`,
          runDir: ctx.runDir,
        },
      )
    } catch (error) {
      if (error instanceof BudgetExceeded) {
        return { kind: 'usd_budget', detail: error.message }
      }
      throw error
    }
  }
  let reply: ModelTurn
  try {
    reply = await ctx.conversation.next(AbortSignal.timeout(remaining))
  } catch (error) {
    const name = (error as Error).name
    // A request that failed with an HTTP error was not billed; one cut off mid-flight may have
    // been, so its reservation stays counted at its worst case.
    if (reservation && error instanceof OpenAIError) {
      await ledger?.release(reservation, `HTTP ${error.status}`)
    }
    if (name === 'TimeoutError' || name === 'AbortError') {
      return { kind: 'wall_budget' }
    }
    return {
      kind: 'model_error',
      detail: ctx.scrubber
        .scrub(String((error as Error).message))
        .slice(0, 600),
    }
  }
  if (reservation && model.price) {
    await ledger?.charge(reservation, {
      provider: 'openai',
      usage: reply.usage,
      usd: costUsd(model.price, reply.usage),
      latencyMs: reply.latencyMs,
      execId: ctx.execId,
      runDir: ctx.runDir,
      ...(reply.responseId ? { responseId: reply.responseId } : {}),
    })
  }
  addUsage(record.usage, model.model, reply.usage, model.price)
  record.latencies.push(reply.latencyMs)
  record.turnLog.push({
    turn,
    at: new Date().toISOString(),
    latencyMs: reply.latencyMs,
    usage: reply.usage,
    rawUsage: reply.rawUsage,
    toolCalls: reply.toolCalls.map((call) => call.name),
    text: reply.text || undefined,
    incomplete: reply.incomplete,
    served: reply.served,
  })
  return { reply }
}

function stamp(record: LoopRecord, turn: number): string {
  const spent = [...record.usage.values()].reduce(
    (sum, total) => sum + total.usd,
    0,
  )
  return `[t${turn} ${((Date.now() - record.startedAt) / 1000).toFixed(0)}s $${spent.toFixed(2)}]`
}

/** Answers one tool call: `finish` ends the attempt, `run` goes to Neo, anything else is refused. */
async function handleCall(
  ctx: LoopContext,
  record: LoopRecord,
  turn: number,
  reply: ModelTurn,
  call: ToolCall,
): Promise<AttemptEnd | 'delivery-failed' | null> {
  const args = parseArgs(call.arguments)
  if (call.name === 'finish') {
    const answer = typeof args?.answer === 'string' ? args.answer : null
    if (answer === null) {
      ctx.conversation.addToolResult(
        call.callId,
        '`finish` needs {"answer": "…"}.',
      )
      return null
    }
    ctx.conversation.addToolResult(call.callId, 'Recorded.')
    if (ctx.watch)
      ctx.log(`${stamp(record, turn)} finish: ${firstLine(answer, 160)}`)
    return { kind: 'finished', answer }
  }
  if (call.name !== 'run') {
    ctx.conversation.addToolResult(
      call.callId,
      `There is no tool \`${call.name}\`. Use \`run\` or \`finish\`.`,
    )
    return null
  }
  const code = typeof args?.code === 'string' ? args.code : null
  if (!code) {
    ctx.conversation.addToolResult(call.callId, '`run` needs {"code": "…"}.')
    return null
  }
  const asked =
    typeof args?.timeout === 'number' ? args.timeout : ctx.budgets.runTimeoutMs
  const timeout = Math.max(
    1_000,
    Math.min(asked, ctx.budgets.runTimeoutMs, ctx.loopDeadline - Date.now()),
  )
  return executeRun(ctx, record, turn, reply, call, code, timeout)
}

/** Sends one model-written script to Neo and records the step. */
async function executeRun(
  ctx: LoopContext,
  record: LoopRecord,
  turn: number,
  reply: ModelTurn,
  call: ToolCall,
  code: string,
  timeout: number,
): Promise<'delivery-failed' | null> {
  const index = record.steps.length + 1
  const startedAt = Date.now()
  try {
    const result = await ctx.neo.mcp.run(
      { code, timeout },
      {
        requestId: crypto.randomUUID(),
        taskId: ctx.neoTask,
        hostData: { by: 'model', execId: ctx.execId, step: index, turn },
      },
      AbortSignal.timeout(timeout + 30_000),
    )
    const shown = clipReply(
      ctx.scrubber.scrub(result.text),
      ctx.budgets.replyChars,
    )
    ctx.conversation.addToolResult(call.callId, shown)
    const step: Step = {
      index,
      turn,
      code,
      ...(reply.text ? { note: reply.text } : {}),
      shownToModel: shown,
      runId: result.runId,
      status: result.status,
      startedAt,
      endedAt: Date.now(),
    }
    record.steps.push(step)
    record.stepLog.push({
      ...step,
      effects: result.effects,
      isError: result.isError,
      replyChars: result.text.length,
    })
    if (ctx.watch) {
      ctx.log(`${stamp(record, turn)} run #${index} ${firstLine(code, 90)}`)
      ctx.log(
        `         → ${result.status}${result.effects ? `/${result.effects}` : ''}: ${firstLine(result.text, 140)}`,
      )
    }
    return null
  } catch (error) {
    const detail = ctx.scrubber
      .scrub(String((error as Error).message))
      .slice(0, 300)
    ctx.conversation.addToolResult(
      call.callId,
      `The harness could not deliver this run to the browser: ${detail}`,
    )
    if (ctx.watch)
      ctx.log(`${stamp(record, turn)} run #${index} not delivered: ${detail}`)
    return 'delivery-failed'
  }
}
