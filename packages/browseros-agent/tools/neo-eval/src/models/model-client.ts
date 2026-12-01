/**
 * The model side of the single-tool loop. Every model, paid or scripted, gets the same contract:
 * a system prompt, one user message with the task, and two tools (`run`, Neo's own, and `finish`);
 * each turn it answers with one tool call. Providers live behind `ModelClient`, so a second driver
 * (another provider, a local server, a fine-tuned checkpoint) is a new client, not a new loop.
 */

import type { Price, TokenUsage } from '../pricing'

export interface ToolSpec {
  name: string
  description: string
  parameters: Record<string, unknown>
}

export interface ToolCall {
  callId: string
  name: string
  /** The arguments as the model wrote them (JSON text); the loop parses and validates them. */
  arguments: string
}

export interface ModelTurn {
  toolCalls: ToolCall[]
  /** Any plain text the model wrote this turn. */
  text: string
  usage: TokenUsage
  /** The provider's usage object as it came, kept for the ledger and the report. */
  rawUsage: unknown
  latencyMs: number
  responseId?: string
  /** The provider stopped the turn early (e.g. it hit the output allowance). */
  incomplete?: string
  /** What the provider says it served: the exact model snapshot and the reasoning effort applied. */
  served?: { model: string; reasoningEffort: string | null }
}

/** One conversation: the loop's view of the model, turn by turn. */
export interface Conversation {
  /** An upper bound on the next request's input tokens, for the ledger's worst-case reservation. */
  estimateInputTokens(): number
  next(signal: AbortSignal): Promise<ModelTurn>
  addToolResult(callId: string, text: string): void
  addUserMessage(text: string): void
  /** The exact provider items exchanged so far: the transcript on disk. */
  items(): unknown[]
}

export interface ModelClient {
  /** `<provider>:<model>`, for manifests and reports. */
  readonly label: string
  readonly model: string
  /** Whether turns cost money (and so go through the ledger and the run cap). */
  readonly paid: boolean
  readonly maxOutputTokens: number
  readonly reasoningEffort?: string
  readonly price?: Price
  start(
    system: string,
    user: string,
    tools: ToolSpec[],
    cacheKey: string,
  ): Conversation
}

/** Characters per token used for worst-case estimates: low on purpose, so estimates run high. */
export const CHARS_PER_TOKEN_FLOOR = 3
