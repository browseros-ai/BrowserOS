/**
 * A model that replays a fixed script: the $0 probe's driver. It goes through the same loop,
 * tools and transcript as a paid model, so the probe proves the loop itself, not a shortcut around
 * it. Each step may read the previous tool result (to finish with what a run returned).
 */

import type {
  Conversation,
  ModelClient,
  ModelTurn,
  ToolSpec,
} from './model-client'

export type ScriptStep = (lastToolResult: string) => {
  name: string
  args: Record<string, unknown>
}

export class ScriptedClient implements ModelClient {
  readonly label: string
  readonly paid = false
  readonly maxOutputTokens = 0

  constructor(
    readonly model: string,
    private readonly steps: ScriptStep[],
  ) {
    this.label = `scripted:${model}`
  }

  start(
    system: string,
    user: string,
    tools: ToolSpec[],
    _cacheKey: string,
  ): Conversation {
    return new ScriptedConversation(this.steps, system, user, tools)
  }
}

class ScriptedConversation implements Conversation {
  private readonly log: unknown[] = []
  private step = 0
  private lastToolResult = ''

  constructor(
    private readonly steps: ScriptStep[],
    system: string,
    user: string,
    tools: ToolSpec[],
  ) {
    this.log.push(
      { role: 'system', text: system },
      { role: 'tools', names: tools.map((tool) => tool.name) },
      { role: 'user', text: user },
    )
  }

  estimateInputTokens(): number {
    return 0
  }

  async next(_signal: AbortSignal): Promise<ModelTurn> {
    const make = this.steps[this.step]
    if (!make) throw new Error('scripted model: the script has no more steps')
    const { name, args } = make(this.lastToolResult)
    const callId = `scripted-${++this.step}`
    const call = { callId, name, arguments: JSON.stringify(args) }
    this.log.push({ role: 'assistant', toolCall: call })
    return {
      toolCalls: [call],
      text: '',
      usage: {
        inputTokens: 0,
        cachedInputTokens: 0,
        outputTokens: 0,
        reasoningTokens: 0,
      },
      rawUsage: null,
      latencyMs: 0,
    }
  }

  addToolResult(callId: string, text: string): void {
    this.lastToolResult = text
    this.log.push({ role: 'tool', callId, text })
  }

  addUserMessage(text: string): void {
    this.log.push({ role: 'user', text })
  }

  items(): unknown[] {
    return this.log
  }
}
