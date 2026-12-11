/**
 * `runAgent` over a scripted model and a fake Neo. `agentOver(replies)` gives one task's agent and what a
 * test asks about afterwards: what the model was sent, what Neo was asked and what is in the task folder.
 */

import { afterAll } from 'bun:test'
import { mkdtempSync, rmSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { AssistantMessage, Message } from '@earendil-works/pi-ai'
import {
  type FauxContentBlock,
  fauxAssistantMessage,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { runAgent } from '../agent'
import { budgetedModels } from '../budget'
import { type FakeNeoOptions, fakeNeo } from '../neo/fake-neo'
import type {
  AbortReason,
  AgentLimits,
  PublicTask,
  ReplyLine,
  TrajectoryStep,
} from '../types'
import { billedFaux } from './billed-faux'

export const TASK: PublicTask = {
  id: 'cmub-999',
  title: 'Kettle prices',
  startUrl: 'https://shop.example/',
  instruction: 'Find the cheapest kettle and name two rivals.',
}
/** The first message, spelled out here: a test must not ask the code what the code should send. */
export const FIRST_MESSAGE = `${TASK.instruction}\n\nStart URL: ${TASK.startUrl} (already open in your tab)`

const LIMITS: AgentLimits = {
  maxTurns: 10,
  minutes: 45,
  runTimeoutMs: 90_000,
  replyChars: 30_000,
}

export const USD_PER_CALL = 0.25
/** Worst case of one turn at these prices: 100k input at $2 + 16k output at $10 = $0.36. */
const MODEL = {
  id: 'scripted',
  reasoning: true,
  cost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
  contextWindow: 100_000,
  maxTokens: 50_000,
}
export const HOLD_USD = 0.36

type Reply = AssistantMessage | ((messages: Message[]) => AssistantMessage)

/** A reply that calls `neo_run` once per script, after `text` when there is one. */
export function calls(codes: string[], text = ''): AssistantMessage {
  const note: FauxContentBlock[] = text ? [{ type: 'text', text }] : []
  const scripts = codes.map((code) => fauxToolCall('neo_run', { code }))
  return fauxAssistantMessage([...note, ...scripts], { stopReason: 'toolUse' })
}

export const says = (text: string) => fauxAssistantMessage(text)
export const cutOff = (content: string | FauxContentBlock) =>
  fauxAssistantMessage(content, { stopReason: 'length' })

interface Setup extends FakeNeoOptions {
  readonly limits?: Partial<AgentLimits>
  readonly capUsd?: number
  readonly tokensPerSecond?: number
  readonly contextWindow?: number
}

/** Call once at the top of a test file: the task folders go when that file's tests are done. */
export function scriptedAgents() {
  const scratch = mkdtempSync(join(tmpdir(), 'neo-evals-agent-'))
  afterAll(() => rmSync(scratch, { recursive: true, force: true }))

  /** An agent over a model that gives `replies` in order, and a fake Neo, in a task folder of its own. */
  return function agentOver(replies: Reply[], setup: Setup = {}) {
    const { limits, capUsd = 1_000, tokensPerSecond, contextWindow } = setup
    const dir = mkdtempSync(join(scratch, 'task-'))
    const { faux, models } = billedFaux(USD_PER_CALL, {
      tokensPerSecond,
      models: [
        { ...MODEL, contextWindow: contextWindow ?? MODEL.contextWindow },
      ],
    })
    /** What the model was sent, one entry per call that reached it. */
    const requests: Array<{
      messages: Message[]
      maxTokens?: number
      reasoning?: string
    }> = []
    faux.setResponses(
      replies.map((reply) => ({ messages }, options) => {
        const { maxTokens, reasoning } = options ?? {}
        requests.push({ messages, maxTokens, reasoning })
        return typeof reply === 'function' ? reply(messages) : reply
      }),
    )
    const budget = budgetedModels(models, capUsd)
    const neo = fakeNeo(setup)
    const controller = new AbortController()
    return {
      dir,
      neo,
      budget,
      requests,
      modelCalls: () => faux.state.callCount,
      abort: (reason: AbortReason) => controller.abort(reason),
      run: (runNeo: Parameters<typeof runAgent>[0]['neo'] = neo) =>
        runAgent({
          task: TASK,
          startNote: null,
          dir,
          model: {
            provider: faux.getModel().provider,
            modelId: MODEL.id,
            effort: 'medium',
            maxOutputTokens: 16_000,
          },
          models: budget.models,
          neo: runNeo,
          limits: { ...LIMITS, ...limits },
          signal: controller.signal,
        }),
      steps: () => readLines<TrajectoryStep>(join(dir, 'trajectory.jsonl')),
      replies: () => readLines<ReplyLine>(join(dir, 'replies.jsonl')),
    }
  }
}

async function readLines<T>(file: string): Promise<T[]> {
  const text = await readFile(file, 'utf8')
  return text
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line))
}

export const withoutSystem = (messages: Message[] = []) =>
  messages.filter(({ role }) => role !== 'system')
