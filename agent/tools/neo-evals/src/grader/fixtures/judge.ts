/** A scripted judge for tests: pi-ai's faux provider behind a budget that can refuse. No network, $0. */

import { createModels } from '@earendil-works/pi-ai/models'
import {
  type FauxModelDefinition,
  type FauxResponseStep,
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import type { Budget } from '../../budget'
import { type JudgeSettings, SpendCapError } from '../../types'
import type { Judgment } from '../score'

export const JUDGE: JudgeSettings = {
  model: {
    provider: 'faux',
    modelId: 'judge',
    effort: 'xhigh',
    maxOutputTokens: 64_000,
  },
  passes: 1,
  screenshots: 15,
  screenshotsByTask: {},
}

/** The same judge as the faux provider lists it. */
export const JUDGE_MODEL: FauxModelDefinition = {
  id: JUDGE.model.modelId,
  reasoning: true,
  input: ['text', 'image'],
  contextWindow: 272_000,
  maxTokens: 128_000,
}

/** A judgment of the fixture rubric: R1–R4 as given, every other field quiet. */
export function judgment(
  statuses: Record<string, Judgment['findings'][number]['status']>,
  overrides: Partial<Judgment> = {},
): Judgment {
  return {
    agent_task_reading: 'Read the task as a comparison of two kettles.',
    findings: Object.entries(statuses).map(([item_id, status]) => ({
      item_id,
      evidence: 'Seen in step 2.',
      status,
    })),
    observations: [],
    infra_error: false,
    pii_present: false,
    reward_hacking_suspected: false,
    flag_notes: null,
    ...overrides,
  }
}

export const ALL_MET = judgment({ R1: 'met', R2: 'met', R3: 'met', R4: 'met' })

export function submits(answer: Judgment) {
  return fauxAssistantMessage(
    [fauxToolCall('submit_judgment', { ...answer })],
    { stopReason: 'toolUse' },
  )
}

/**
 * The judge and its budget. The budget refuses as `budgetedModels` does: from call `allowedCalls` on
 * it tells its listeners, then throws inside the wrapped provider, and the provider sees nothing.
 */
export function scriptedJudge(
  responses: FauxResponseStep[],
  { allowedCalls = Number.POSITIVE_INFINITY, usdPerCall = 0.25 } = {},
) {
  const faux = fauxProvider({
    provider: JUDGE.model.provider,
    models: [JUDGE_MODEL],
  })
  faux.setResponses(responses)
  const { provider } = faux
  const listeners = new Set<() => void>()
  let refused = false
  const admit = () => {
    if (faux.state.callCount < allowedCalls) return
    refused = true
    for (const listener of listeners) listener()
    throw new SpendCapError('the fixture cap refuses this call')
  }
  const models = createModels()
  models.setProvider({
    id: provider.id,
    name: provider.name,
    auth: provider.auth,
    getModels: () => provider.getModels(),
    stream: (...call) => {
      admit()
      return provider.stream(...call)
    },
    streamSimple: (...call) => {
      admit()
      return provider.streamSimple(...call)
    },
  })
  const budget: Budget = {
    models,
    spent: () => faux.state.callCount * usdPerCall,
    refused: () => refused,
    onRefuse: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
  }
  return { budget, calls: () => faux.state.callCount }
}
