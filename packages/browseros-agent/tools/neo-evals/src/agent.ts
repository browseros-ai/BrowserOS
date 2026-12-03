/**
 * The agent: one model, one tool, one task. pi-durable runs the loop and journals it; outside the
 * storage tests, only this file imports pi-durable.
 *
 *   first message ─▶ model ─▶ neo_run(code) ─▶ Neo ─▶ clipped reply ─▶ model ─▶ … ─▶ final reply
 *                      │           └─▶ a line in trajectory.jsonl                      └─▶ answer.md
 *                      └─▶ a line in replies.jsonl, for each of the model's replies
 *
 * The grader reads those three files, never the journal (`trajectory.sqlite`), which is for debugging.
 * The leak check needs the model's words and scripts, used or not. So each `neo_run` call gets its line,
 * whether or not Neo answered, and each reply of the model gets its line, whether or not a step or the
 * answer came of it.
 */

import { appendFileSync } from 'node:fs'
import { rm, stat, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import {
  awaitWithContext,
  BACKGROUND_CONTEXT,
  type Context,
  withAbortSignal,
} from '@earendil-works/chord/context'
import type { AssistantMessage, Message } from '@earendil-works/pi-ai'
import type { Models } from '@earendil-works/pi-ai/models'
import { withClientIdentity } from '@earendil-works/pi-ai/utils/identity'
import { contentText } from '@earendil-works/pi-ai/utils/text'
import {
  type Conversation,
  createRegistry,
  defineExtension,
  defineTool,
  GenerationTask,
  Harness,
  hook,
  type Submission,
  type SubmissionRecord,
} from '@earendil-works/pi-durable'
import { openNodeSqliteStorage } from '@earendil-works/pi-durable/storage/sqlite/node'
import { obj, str } from '@earendil-works/pi-schema'
import {
  firstMessage,
  systemPrompt,
  unfinishedReplyMessage,
} from './system-prompt'
import {
  type AgentLimits,
  type AgentOutcome,
  type ModelChoice,
  type NeoInstance,
  type PublicTask,
  REPLIES_FILE,
  type ReplyLine,
  type RunReply,
  type TrajectoryStep,
} from './types'

export interface AgentInput {
  readonly task: PublicTask
  /**
   * Why step 0 could not open the start page, already clipped; null when it opened. The first
   * message says which, so the model is never told the page is open when it is not.
   */
  readonly startNote: string | null
  /** The task folder, for trajectory.sqlite, trajectory.jsonl, replies.jsonl and answer.md. */
  readonly dir: string
  readonly model: ModelChoice
  /** The budgeted collection: every call this agent and its compaction make goes through it. */
  readonly models: Models
  readonly neo: Pick<NeoInstance, 'tool' | 'run'>
  readonly limits: AgentLimits
  /** Aborted by attempt.ts with an `AbortReason`. The agent ends at once and reports `aborted`. */
  readonly signal: AbortSignal
}

/** What the hooks and the tool note down while pi-durable runs the loop. */
interface Progress {
  /** Model replies so far. One that broke off with an error is not counted: pi-durable may ask for it again. */
  turns: number
  steps: number
  /** The text of the replies since the last step, until the next step takes it as its note. */
  note: string | null
  reply: AssistantMessage | null
}

/**
 * Runs the task to its end. Rejects only for what no tool result may hide: an unreachable Neo
 * (`NeoDownError`, the same one), or a failure of our own, such as a step or a reply that could not be
 * written down.
 */
export async function runAgent(input: AgentInput): Promise<AgentOutcome> {
  const { dir, limits, model, signal, task } = input
  const progress: Progress = { turns: 0, steps: 0, note: null, reply: null }
  const outcome = (
    ended: AgentOutcome['ended'],
    { answer = null, detail = null }: Partial<AgentOutcome> = {},
  ): AgentOutcome => {
    const { turns, steps } = progress
    return { ended, answer, turns, steps, detail }
  }

  // Fires for either way a run is cut short: the caller's abort, or a failure inside a tool call or a hook.
  const failed = new AbortController()
  const stopping = AbortSignal.any([signal, failed.signal])
  // Ends the run, and holds the call that failed until pi-durable's abort reaches it. Returning or throwing
  // would let the next script, or the next, paid, model call, start before the abort lands.
  const fail = (error: unknown, context: Context): Promise<never> => {
    // An error that follows an abort is its echo, such as Neo's cut-off request.
    if (!stopping.aborted) failed.abort(error)
    return awaitWithContext(new Promise<never>(() => {}), context)
  }

  const taskText = firstMessage(task, input.startNote)
  const registry = createRegistry()
  registry.install(
    defineExtension({
      name: 'neo-evals',
      tools: [neoRunTool(input, progress, stopping, fail)],
      hooks: [
        hook(GenerationTask, {
          beforeRequest: ({ messages }) => ({
            messages: withTask(messages, taskText),
          }),
          afterResponse: async (message, _api, context) => {
            if (message.stopReason === 'aborted') return
            const line = replyLine(message, progress.turns + 1)
            if (message.stopReason === 'error') {
              // The call failed, and pi-durable may ask for the same turn again, so this is no progress. The leak
              // check still needs what the model had written. A call the budget refused, for one, had no reply.
              if (!line.text && line.calls.length === 0) return
            } else {
              progress.turns++
              progress.reply = message
              // Added, not replaced: a reply that was asked again has no step of its own, so the next step's
              // note carries its words.
              const texts = [progress.note, replyText(message)].filter(Boolean)
              progress.note = texts.join('\n\n') || null
            }
            try {
              appendFileSync(
                join(dir, REPLIES_FILE),
                `${JSON.stringify(line)}\n`,
              )
            } catch (error) {
              // pi-durable only reports a hook that throws, and goes on: the leak check would miss this reply.
              await fail(error, context)
            }
          },
        }),
      ],
    }),
  )

  // A run without a step, or without a reply, still leaves the files the grader reads.
  await writeFile(join(dir, 'trajectory.jsonl'), '')
  await writeFile(join(dir, REPLIES_FILE), '')
  const journal = join(dir, 'trajectory.sqlite')
  const reports: string[] = []
  const harness = await Harness.open(
    await openNodeSqliteStorage(journal),
    {
      models: withOutputCap(input.models, model.maxOutputTokens),
      registry,
      onReport: ({ kind, error }) => reports.push(`${kind}: ${error}`),
    },
    BACKGROUND_CONTEXT,
  )
  try {
    const root = await harness.root(BACKGROUND_CONTEXT, {
      agent: {
        model: { provider: model.provider, modelId: model.modelId },
        thinkingLevel: model.effort,
        maxTurns: limits.maxTurns,
        instructions: systemPrompt(limits, model.maxOutputTokens),
      },
    })
    let content = taskText
    while (!signal.aborted) {
      const run = await root.submit(
        { type: 'input', content },
        BACKGROUND_CONTEXT,
      )
      const end = await settle(root, run, stopping)
      if (failed.signal.aborted) throw failed.signal.reason
      if (end.status === 'done') {
        const answer = finalAnswer(progress.reply)
        if (answer !== null) {
          await writeFile(join(dir, 'answer.md'), answer)
          return outcome('answered', { answer })
        }
        // pi-durable takes a reply that the output cap cut off, or an empty one, for the end. It is no
        // answer. Ask again with the turns that are left: pi-durable counts each submission from 0.
        const turnsLeft = limits.maxTurns - progress.turns
        if (turnsLeft <= 0) return outcome('turn_limit')
        await root.configure({ maxTurns: turnsLeft }, BACKGROUND_CONTEXT)
        content = unfinishedReplyMessage(model.maxOutputTokens)
      } else if (end.reason === 'turn_limit') {
        return outcome('turn_limit')
      } else if (!signal.aborted) {
        const reason = end.reason === 'model_error' ? null : end.reason
        const detail = [reason, end.detail, ...reports].filter(Boolean)
        return outcome('model_error', { detail: detail.join('; ') })
      }
    }
    return outcome('aborted')
  } finally {
    await closeJournal(harness, journal)
  }
}

/** The model's one tool: a script for Neo's `run`, under Neo's own description of it. */
function neoRunTool(
  { dir, limits, neo }: AgentInput,
  progress: Progress,
  stopping: AbortSignal,
  fail: (error: unknown, context: Context) => Promise<never>,
) {
  async function runStep(code: string, context: Context) {
    const step = ++progress.steps
    const note = progress.note
    progress.note = null
    const startedAt = Date.now()
    let reply: RunReply | null = null
    let shown = { text: '', clipped: false }
    try {
      const running = neo.run({
        code,
        step,
        by: 'model',
        timeoutMs: limits.runTimeoutMs,
        signal: context.abortSignal,
      })
      // An abort must not wait for a Neo that does not answer.
      reply = await awaitWithContext(running, context)
      shown = clipMiddle(reply.text, limits.replyChars)
    } finally {
      const line: TrajectoryStep = {
        kind: 'step',
        step,
        turn: progress.turns,
        at: new Date(startedAt).toISOString(),
        note,
        code,
        reply: shown.text,
        clipped: shown.clipped,
        runId: reply?.runId ?? null,
        runStatus: reply?.status ?? 'no_reply',
        durationMs: Date.now() - startedAt,
      }
      // Written before the model sees the result, in one piece, so a crash leaves whole lines.
      appendFileSync(join(dir, 'trajectory.jsonl'), `${JSON.stringify(line)}\n`)
    }
    return {
      output: [{ type: 'text' as const, text: shown.text }],
      isError: reply.isError,
    }
  }

  return defineTool({
    name: 'neo_run',
    description: neo.tool.description,
    parameters: obj({ code: str() }),
    // A task's runs share its tabs, so two scripts at once would act on the same page.
    executionMode: 'sequential',
    // `clipMiddle` is the only cut. pi-durable's own would drop the end, where Neo puts its notes.
    outputLimits: {
      maxBytes: Number.MAX_SAFE_INTEGER,
      maxLines: Number.MAX_SAFE_INTEGER,
    },
    async execute({ code }, _api, context) {
      try {
        return await runStep(code, withAbortSignal(stopping, context))
      } catch (error) {
        return fail(error, context)
      }
    },
  })
}

/** Waits for the submission's run to end. On `stopping` it ends the run at once, model call included. */
async function settle(
  root: Conversation,
  run: Submission,
  stopping: AbortSignal,
): Promise<SubmissionRecord> {
  try {
    return await run.wait(withAbortSignal(stopping, BACKGROUND_CONTEXT))
  } catch (error) {
    if (!stopping.aborted) throw error
    await root.abort(BACKGROUND_CONTEXT)
    // The run may have ended by itself in the same moment; its stored record says how.
    return run.status(BACKGROUND_CONTEXT)
  }
}

/**
 * Keeps the task's own words in front of the model. A compaction folds the oldest messages, the first
 * one too, into a summary, and a summary loses the wording the answer is judged on.
 */
function withTask(
  messages: readonly Message[],
  taskText: string,
): readonly Message[] {
  const start = messages.findIndex(({ role }) => role !== 'system')
  const first = messages[start]
  if (first?.role === 'user' && contentText(first.content) === taskText)
    return messages
  return [
    ...messages.slice(0, start),
    { role: 'user', content: taskText, timestamp: 0 },
    ...messages.slice(start),
  ]
}

/**
 * pi-durable sends a turn without an output cap, so the spend cap would hold the model's catalog
 * maximum for it. The copy is pi-ai's own delegate, whose every member calls `models`.
 */
function withOutputCap(models: Models, maxTokens: number): Models {
  return {
    ...withClientIdentity(models, {}),
    streamSimple: (model, context, options) =>
      models.streamSimple(model, context, {
        ...options,
        maxTokens: options?.maxTokens ?? maxTokens,
      }),
  }
}

/** The reply's text without its reasoning; null when there is none. */
function replyText(reply: AssistantMessage): string | null {
  const text = contentText(reply.content, '\n\n')
  return text.trim() ? text : null
}

/** A reply's line in replies.jsonl. */
function replyLine(reply: AssistantMessage, turn: number): ReplyLine {
  return {
    turn,
    text: replyText(reply) ?? '',
    // A script that the output cap cut off is in `arguments`, as far as it got. But when the provider still
    // closes the call, pi-ai takes it for whole: half a JSON object leaves `arguments` empty, and only
    // `argumentsError` quotes it.
    calls: reply.content
      .filter((block) => block.type === 'toolCall')
      .map(({ arguments: parsed, argumentsError }) =>
        [JSON.stringify(parsed), argumentsError].filter(Boolean).join('\n'),
      ),
    cutOff: reply.stopReason === 'length',
  }
}

/** The deliverable in a reply without a tool call; null when the output cap cut the reply off. */
function finalAnswer(reply: AssistantMessage | null): string | null {
  return reply && reply.stopReason !== 'length' ? replyText(reply) : null
}

/**
 * At most `limit` characters of `text`, the marker for the cut included. Both ends stay: the value starts a
 * reply, Neo's notes end it.
 */
function clipMiddle(
  text: string,
  limit: number,
): { text: string; clipped: boolean } {
  if (text.length <= limit) return { text, clipped: false }
  const marker = (cut: number) =>
    `\n[… ${cut} characters of this reply were cut here …]\n`
  // Room for the longest marker this reply can need.
  const kept = Math.max(0, limit - marker(text.length).length)
  const head = text.slice(0, Math.ceil(kept * 0.6))
  const tail = text.slice(text.length - (kept - head.length))
  const clipped = head + marker(text.length - kept) + tail
  return { text: clipped, clipped: true }
}

/**
 * Closing folds SQLite's write-ahead log into the journal, so the one file is whole. Bun's driver leaves
 * an empty `-wal` and a `-shm` behind. A `-wal` with bytes in it still belongs to the journal, so then
 * both stay. Nothing here may cost the run its outcome: the journal is only for debugging.
 */
async function closeJournal(harness: Harness, journal: string): Promise<void> {
  await harness.close(BACKGROUND_CONTEXT).catch(() => {})
  const wal = await stat(`${journal}-wal`).catch(() => null)
  if (wal !== null && wal.size > 0) return
  for (const leftover of [`${journal}-wal`, `${journal}-shm`])
    await rm(leftover, { force: true }).catch(() => {})
}
