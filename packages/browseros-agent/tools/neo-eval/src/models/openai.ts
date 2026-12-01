/**
 * OpenAI models through the Responses API, used statelessly (`store: false`): the harness keeps the
 * whole conversation as Responses input items and sends it every turn, the model's reasoning items
 * included (`include: ["reasoning.encrypted_content"]`), so a turn needs no server-side state and
 * the transcript on disk is exactly what the model was given. Prompt caching works on the growing
 * prefix (`prompt_cache_key` = the attempt), and the API's own usage fields are what the ledger
 * charges.
 *
 * The API key is read from a file when the client is made, kept in this object only, and sent only
 * in the Authorization header. Error text is scrubbed before it can reach a log.
 */

import type { TokenUsage } from '../pricing'
import { readKeyFile, type Scrubber } from '../scrub'
import type { ModelSpec } from '../spec'
import {
  CHARS_PER_TOKEN_FLOOR,
  type Conversation,
  type ModelClient,
  type ModelTurn,
  type ToolCall,
  type ToolSpec,
} from './model-client'

const API = 'https://api.openai.com/v1'
const RETRIES = 3

export class OpenAIError extends Error {
  override readonly name = 'OpenAIError'

  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
  }
}

/** The raw API: one authenticated client for the model and the judge. */
export class OpenAIApi {
  private constructor(
    private readonly key: string,
    private readonly scrubber: Scrubber,
  ) {}

  static async fromKeyFile(
    path: string,
    scrubber: Scrubber,
  ): Promise<OpenAIApi> {
    const key = await readKeyFile(path, 'OpenAI')
    scrubber.register('openai-key', key)
    return new OpenAIApi(key, scrubber)
  }

  /**
   * `POST /v1/responses`. Rate limits and server errors are retried with backoff inside the one
   * call (no usage is billed for a failed request); other errors throw at once.
   */
  async responses(
    body: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<{ response: Record<string, unknown>; latencyMs: number }> {
    let lastError: OpenAIError | null = null
    for (let attempt = 0; attempt < RETRIES; attempt++) {
      if (attempt > 0) await Bun.sleep(2_000 * 2 ** (attempt - 1))
      const started = performance.now()
      const response = await fetch(`${API}/responses`, {
        method: 'POST',
        headers: {
          authorization: `Bearer ${this.key}`,
          'content-type': 'application/json',
        },
        body: JSON.stringify(body),
        signal,
      })
      const text = await response.text()
      const latencyMs = Math.round(performance.now() - started)
      if (response.ok) {
        return {
          response: JSON.parse(text) as Record<string, unknown>,
          latencyMs,
        }
      }
      lastError = new OpenAIError(
        `OpenAI responses HTTP ${response.status}: ${this.scrubber.scrub(text.slice(0, 800))}`,
        response.status,
      )
      if (response.status !== 429 && response.status < 500) throw lastError
    }
    throw lastError ?? new OpenAIError('OpenAI responses failed', 0)
  }
}

/**
 * The API's usage object as token counts. Cache writes are read when the response reports them
 * under any of the names OpenAI has used; when none is present the cost model charges every
 * uncached token at the write rate (pricing.ts), so a missing field can only make the ledger high.
 */
export function parseUsage(raw: unknown): TokenUsage {
  const usage = (raw ?? {}) as {
    input_tokens?: number
    output_tokens?: number
    cache_creation_input_tokens?: number
    input_tokens_details?: {
      cached_tokens?: number
      cache_write_tokens?: number
      cache_creation_tokens?: number
      cache_creation_input_tokens?: number
    }
    output_tokens_details?: { reasoning_tokens?: number }
  }
  const details = usage.input_tokens_details ?? {}
  const written = [
    details.cache_write_tokens,
    details.cache_creation_tokens,
    details.cache_creation_input_tokens,
    usage.cache_creation_input_tokens,
  ].find((value) => typeof value === 'number')
  return {
    inputTokens: usage.input_tokens ?? 0,
    cachedInputTokens: details.cached_tokens ?? 0,
    ...(written !== undefined ? { cacheWriteTokens: written } : {}),
    outputTokens: usage.output_tokens ?? 0,
    reasoningTokens: usage.output_tokens_details?.reasoning_tokens ?? 0,
  }
}

/** The exact model snapshot and reasoning effort a response says it was served with. */
export function servedBy(response: Record<string, unknown>): {
  model: string
  reasoningEffort: string | null
} {
  const reasoning = response.reasoning as { effort?: unknown } | undefined
  return {
    model: typeof response.model === 'string' ? response.model : '?',
    reasoningEffort:
      typeof reasoning?.effort === 'string' ? reasoning.effort : null,
  }
}

/** The agent model: a `ModelClient` over the Responses API. */
export class OpenAIModelClient implements ModelClient {
  readonly label: string
  readonly paid = true
  readonly model: string
  readonly maxOutputTokens: number
  readonly reasoningEffort?: string
  readonly price: ModelSpec['price']

  constructor(
    private readonly api: OpenAIApi,
    spec: ModelSpec,
  ) {
    this.model = spec.model
    this.label = `openai:${spec.model}`
    this.maxOutputTokens = spec.maxOutputTokens
    this.price = spec.price
    if (spec.reasoningEffort) this.reasoningEffort = spec.reasoningEffort
  }

  start(
    system: string,
    user: string,
    tools: ToolSpec[],
    cacheKey: string,
  ): Conversation {
    return new OpenAIConversation(
      this.api,
      {
        model: this.model,
        system,
        tools,
        maxOutputTokens: this.maxOutputTokens,
        cacheKey,
        ...(this.reasoningEffort
          ? { reasoningEffort: this.reasoningEffort }
          : {}),
      },
      user,
    )
  }
}

interface ConversationConfig {
  model: string
  system: string
  tools: ToolSpec[]
  maxOutputTokens: number
  reasoningEffort?: string
  cacheKey: string
}

/** Builds the request body for one turn; exported for tests of the request shape. */
export function turnRequest(
  config: ConversationConfig,
  input: unknown[],
): Record<string, unknown> {
  return {
    model: config.model,
    instructions: config.system,
    input,
    tools: config.tools.map((tool) => ({
      type: 'function',
      name: tool.name,
      description: tool.description,
      parameters: tool.parameters,
      strict: false,
    })),
    // One tool call per turn: the loop is single-tool, and `finish` is the only way out.
    tool_choice: 'required',
    parallel_tool_calls: false,
    ...(config.reasoningEffort
      ? { reasoning: { effort: config.reasoningEffort } }
      : {}),
    store: false,
    include: ['reasoning.encrypted_content'],
    max_output_tokens: config.maxOutputTokens,
    prompt_cache_key: config.cacheKey,
  }
}

class OpenAIConversation implements Conversation {
  private readonly input: unknown[] = []
  private readonly fixedChars: number

  constructor(
    private readonly api: OpenAIApi,
    private readonly config: ConversationConfig,
    user: string,
  ) {
    this.addUserMessage(user)
    this.fixedChars = config.system.length + JSON.stringify(config.tools).length
  }

  estimateInputTokens(): number {
    return Math.ceil(
      (this.fixedChars + JSON.stringify(this.input).length) /
        CHARS_PER_TOKEN_FLOOR,
    )
  }

  async next(signal: AbortSignal): Promise<ModelTurn> {
    const { response, latencyMs } = await this.api.responses(
      turnRequest(this.config, this.input),
      signal,
    )
    const output = Array.isArray(response.output)
      ? (response.output as Array<Record<string, unknown>>)
      : []
    const toolCalls: ToolCall[] = []
    const text: string[] = []
    for (const item of output) {
      this.input.push(item)
      if (item.type === 'function_call') {
        toolCalls.push({
          callId: String(item.call_id),
          name: String(item.name),
          arguments: String(item.arguments ?? ''),
        })
      } else if (item.type === 'message' && Array.isArray(item.content)) {
        for (const part of item.content as Array<{
          type?: string
          text?: string
        }>) {
          if (part.type === 'output_text' && part.text) text.push(part.text)
        }
      }
    }
    const incomplete =
      response.status === 'incomplete'
        ? String(
            (response.incomplete_details as { reason?: string } | undefined)
              ?.reason ?? 'incomplete',
          )
        : undefined
    return {
      toolCalls,
      text: text.join('\n'),
      usage: parseUsage(response.usage),
      rawUsage: response.usage ?? null,
      latencyMs,
      ...(typeof response.id === 'string' ? { responseId: response.id } : {}),
      ...(incomplete ? { incomplete } : {}),
      served: servedBy(response),
    }
  }

  addToolResult(callId: string, text: string): void {
    this.input.push({
      type: 'function_call_output',
      call_id: callId,
      output: text,
    })
  }

  addUserMessage(text: string): void {
    this.input.push({ role: 'user', content: [{ type: 'input_text', text }] })
  }

  items(): unknown[] {
    return this.input
  }
}
