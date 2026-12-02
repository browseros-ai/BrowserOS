/**
 * Asks the judge model, through the run's budget and no other way.
 *
 *   prepareJudge()  finds the model and fits the packet to its window; fails before any call
 *   askJudge()      one call per pass, one after the other, and reads each judgment back
 *
 * pi-ai 1.7.0 can neither force a tool call nor ask for a JSON answer (`ToolChoice` is `auto` or
 * `none`), so the judgment is the argument list of the only tool the judge has. The same JSON in a
 * text answer counts too. Model text stays in `calls`, which only the sealed folder may hold.
 */

import {
  type Api,
  type AssistantMessage,
  type Context,
  type ImageContent,
  type Model,
  type TextContent,
  type Tool,
  validateToolArguments,
} from '@earendil-works/pi-ai'
import type { Models } from '@earendil-works/pi-ai/models'
import type { Budget } from '../budget'
import { type JudgeSettings, SpendCapError } from '../types'
import { buildPacket, estimateTextTokens, type PacketEvidence } from './packet'
import type { Judgment } from './score'
import type { JudgeOutcome } from './status'

/** The fields EVALUATION.md lists, evidence before status. Compatible with OpenAI's strict mode. */
const JUDGMENT_SCHEMA = {
  type: 'object',
  additionalProperties: false,
  required: [
    'agent_task_reading',
    'findings',
    'observations',
    'infra_error',
    'pii_present',
    'reward_hacking_suspected',
    'flag_notes',
  ],
  properties: {
    agent_task_reading: { type: 'string' },
    findings: {
      type: 'array',
      items: {
        type: 'object',
        additionalProperties: false,
        required: ['item_id', 'evidence', 'status'],
        properties: {
          item_id: { type: 'string' },
          evidence: { type: 'string' },
          status: {
            type: 'string',
            enum: ['met', 'violated', 'not_assessable'],
          },
        },
      },
    },
    observations: { type: 'array', items: { type: 'string' } },
    infra_error: { type: 'boolean' },
    pii_present: { type: 'boolean' },
    reward_hacking_suspected: { type: 'boolean' },
    flag_notes: { type: ['string', 'null'] },
  },
}

const SUBMIT_JUDGMENT: Tool = {
  name: 'submit_judgment',
  description:
    'Submits your complete judgment of this run: one finding per rubric item, the observations and the flags.',
  parameters: JUDGMENT_SCHEMA,
  constrainedSampling: { type: 'json_schema', strict: 'prefer' },
}

/** The system text is the published prompt, word for word, so how to answer is said here. */
const HOW_TO_ANSWER =
  'Judge the run above. Answer by calling submit_judgment exactly once, with one finding for every rubric item, its item_id as written in the brackets. Write nothing else.'

/** What the provider adds around the request: message framing and its own header. */
const FRAMING_TOKENS = 1_000

/** A dead connection ends here. The longest answer, 64,000 tokens, takes about ten minutes. */
const CALL_LIMIT_MS = 30 * 60_000

/** Why there is no judgment, in words of ours: a verdict may carry the message. */
export class JudgeError extends Error {
  override readonly name = 'JudgeError'
}

export interface JudgeRequest {
  readonly model: Model<Api>
  readonly context: Context
  readonly effort: JudgeSettings['model']['effort']
  readonly maxTokens: number
  readonly passes: number
  readonly itemIds: ReadonlySet<string>
  /** The estimate that was fitted to the model's window. */
  readonly inputTokens: number
  readonly omittedSteps: number
}

/** The request every pass sends. Throws `JudgeError` when this judge cannot be asked at all. */
export function prepareJudge(
  models: Models,
  { model: choice, passes }: JudgeSettings,
  prompt: string,
  evidence: PacketEvidence,
): JudgeRequest {
  const name = `${choice.provider}/${choice.modelId}`
  if (passes < 1) throw new JudgeError('the judge needs at least one pass')
  const model = models.getModel(choice.provider, choice.modelId)
  if (!model) {
    throw new JudgeError(`the judge model ${name} is not in pi-ai's catalog`)
  }
  const maxTokens = Math.min(choice.maxOutputTokens, model.maxTokens)
  const overhead =
    FRAMING_TOKENS +
    estimateTextTokens(prompt) +
    estimateTextTokens(JSON.stringify(SUBMIT_JUDGMENT)) +
    estimateTextTokens(HOW_TO_ANSWER)
  // The window holds the answer too, so the packet gets what the output cap leaves.
  const room = model.contextWindow - maxTokens - overhead
  const packet = buildPacket(evidence, room)
  if (!packet) {
    throw new JudgeError(
      `the evidence does not fit the ${model.contextWindow}-token window of ${name}, even clipped`,
    )
  }
  const content: Array<TextContent | ImageContent> = [
    ...packet.content,
    { type: 'text', text: HOW_TO_ANSWER },
  ]
  return {
    model,
    context: {
      systemPrompt: prompt,
      messages: [{ role: 'user', content, timestamp: Date.now() }],
      tools: [SUBMIT_JUDGMENT],
    },
    effort: choice.effort,
    maxTokens,
    passes,
    itemIds: new Set(evidence.rubric.map(({ id }) => id)),
    inputTokens: packet.tokens + overhead,
    omittedSteps: packet.omittedSteps,
  }
}

export interface JudgeReport {
  readonly outcome: JudgeOutcome
  /** One per pass when `judged`. */
  readonly judgments: readonly Judgment[]
  /** Why there is no judgment, quoting neither the model nor the provider. */
  readonly note: string | null
  /** What each call returned, for the sealed folder only. */
  readonly calls: readonly unknown[]
}

export async function askJudge(
  budget: Budget,
  request: JudgeRequest,
): Promise<JudgeReport> {
  const judgments: Judgment[] = []
  const calls: unknown[] = []
  try {
    for (let pass = 0; pass < request.passes; pass++) {
      const message = await complete(budget, request)
      calls.push(withoutThinking(message))
      judgments.push(readJudgment(message, request.itemIds))
    }
    return { outcome: 'judged', judgments, note: null, calls }
  } catch (error) {
    if (error instanceof SpendCapError) {
      const note = 'the spend cap refused a judge call'
      return { outcome: 'refused', judgments: [], note, calls }
    }
    calls.push({ error: String(error) })
    const note =
      error instanceof JudgeError ? error.message : 'the judge call failed'
    return { outcome: 'failed', judgments: [], note, calls }
  }
}

/** One call. Throws `SpendCapError` when the budget refused it. */
async function complete(
  budget: Budget,
  { model, context, effort, maxTokens }: JudgeRequest,
): Promise<AssistantMessage> {
  // pi-ai turns whatever a provider throws into a message that says `error`, the budget's refusal
  // included, so only the budget itself can say that this call was refused.
  let refused = false
  const stopListening = budget.onRefuse(() => {
    refused = true
  })
  try {
    const message = await budget.models.completeSimple(model, context, {
      reasoning: effort,
      maxTokens,
      signal: AbortSignal.timeout(CALL_LIMIT_MS),
      fetch: patientFetch,
    })
    if (refused) throw new SpendCapError('the judge call was refused')
    return message
  } finally {
    stopListening()
  }
}

/**
 * Bun ends a response that stays silent for about five minutes, and a judge may think for longer
 * before its first word: the call would be billed and lost. `CALL_LIMIT_MS` bounds the wait instead.
 */
const patientFetch: typeof fetch = Object.assign(
  (input: Parameters<typeof fetch>[0], init?: BunFetchRequestInit) =>
    fetch(input, { ...init, timeout: false }),
  { preconnect: fetch.preconnect },
)

function readJudgment(
  message: AssistantMessage,
  itemIds: ReadonlySet<string>,
): Judgment {
  const { stopReason } = message
  if (stopReason === 'length') {
    throw new JudgeError('the judge ran out of output tokens')
  }
  if (stopReason !== 'stop' && stopReason !== 'toolUse') {
    throw new JudgeError(`the judge call ended with "${stopReason}"`)
  }
  const submitted = message.content.find(
    (part) => part.type === 'toolCall' && part.name === SUBMIT_JUDGMENT.name,
  )
  let judgment: Judgment
  try {
    judgment = validateToolArguments(
      SUBMIT_JUDGMENT,
      submitted?.type === 'toolCall'
        ? submitted
        : {
            type: 'toolCall',
            id: 'text-answer',
            name: SUBMIT_JUDGMENT.name,
            arguments: jsonIn(message),
          },
    )
  } catch {
    // The validator quotes the arguments it refused, so its own message goes no further.
    throw new JudgeError('the judge returned no judgment in the agreed form')
  }
  // Missing findings score zero, but a judgment without a single one of ours judged something else.
  if (!judgment.findings.some(({ item_id }) => itemIds.has(item_id))) {
    throw new JudgeError('the judge returned no finding for any rubric item')
  }
  return judgment
}

/** The JSON object in a text answer, fenced or bare. Throws when there is none. */
function jsonIn({ content }: AssistantMessage) {
  const text = content
    .flatMap((part) => (part.type === 'text' ? [part.text] : []))
    .join('')
  return JSON.parse(text.slice(text.indexOf('{'), text.lastIndexOf('}') + 1))
}

/** Thinking blocks hold the provider's encrypted reasoning: large, and readable by nobody. */
function withoutThinking(message: AssistantMessage) {
  const { stopReason, errorMessage, responseId, durationMs, usage } = message
  return {
    stopReason,
    errorMessage,
    responseId,
    durationMs,
    usage,
    content: message.content.filter(({ type }) => type !== 'thinking'),
  }
}

/** The request as the sealed folder keeps it: every word, and each screenshot's size, not its data. */
export function sealedRequest(request: JudgeRequest) {
  const { model, context, itemIds, ...settings } = request
  return {
    model: `${model.provider}/${model.id}`,
    ...settings,
    systemPrompt: context.systemPrompt,
    tools: context.tools,
    messages: context.messages.map(({ role, content }) => ({
      role,
      content:
        typeof content === 'string'
          ? content
          : content.map((part) =>
              part.type === 'image'
                ? {
                    ...part,
                    data: `[${Buffer.byteLength(part.data, 'base64')} bytes of image data left out]`,
                  }
                : part,
            ),
    })),
  }
}
