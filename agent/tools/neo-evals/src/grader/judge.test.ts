import { describe, expect, test } from 'bun:test'
import type { Context, SimpleStreamOptions } from '@earendil-works/pi-ai'
import {
  type FauxResponseStep,
  fauxAssistantMessage,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import type { JudgeSettings } from '../types'
import { step } from './fixtures/attempt'
import { jpeg } from './fixtures/jpeg'
import {
  ALL_MET,
  JUDGE,
  judgment,
  scriptedJudge,
  submits,
} from './fixtures/judge'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_PROMPT,
  FIXTURE_RUBRIC,
} from './fixtures/release'
import { askJudge, prepareJudge, sealedRequest } from './judge'
import type { PacketEvidence } from './packet'

const PICTURE = jpeg('a kettle')
const EVIDENCE: PacketEvidence = {
  task: {
    id: 'fix-001',
    title: 'Compare two kettles',
    startUrl: 'https://shop.example/kettles',
    instruction: FIXTURE_INSTRUCTION,
  },
  rubric: FIXTURE_RUBRIC,
  steps: [step(1)],
  finalResult: 'The "Rapid 3000".',
  files: [],
  screenshots: [
    { step: 1, url: 'https://shop.example/1', title: '', jpeg: PICTURE },
  ],
}

async function ask(
  responses: FauxResponseStep[],
  {
    settings = {},
    allowedCalls,
  }: { settings?: Partial<JudgeSettings>; allowedCalls?: number } = {},
) {
  const judge = scriptedJudge(responses, { allowedCalls })
  const request = prepareJudge(
    judge.budget.models,
    { ...JUDGE, ...settings },
    FIXTURE_PROMPT,
    EVIDENCE,
  )
  const report = await askJudge(judge.budget, request)
  return { report, calls: judge.calls() }
}

describe('the request', () => {
  test('is the published prompt, the packet, and one tool to answer with', async () => {
    let sent: { context: Context; options?: SimpleStreamOptions } | undefined
    const { report } = await ask([
      (context, options) => {
        sent = { context: context as unknown as Context, options }
        return submits(ALL_MET)
      },
    ])
    expect(report.outcome).toBe('judged')
    // pi-ai folds the system prompt and the tools into a leading system message.
    const [system, user, ...rest] = JSON.parse(
      JSON.stringify(sent?.context.messages),
    )
    expect(rest).toEqual([])
    expect(JSON.stringify(system)).toContain(
      JSON.stringify(FIXTURE_PROMPT).slice(1, -1),
    )
    expect(
      system.toolsAdded.map((tool: { name: string }) => tool.name),
    ).toEqual(['submit_judgment'])
    expect(user.content.at(0).text).toStartWith('<task>')
    expect(user.content.at(-1).text).toContain('submit_judgment exactly once')
    expect(sent?.options).toMatchObject({
      reasoning: 'xhigh',
      maxTokens: 64_000,
    })
  })

  test('is sealed without its image data', () => {
    const { budget } = scriptedJudge([])
    const request = prepareJudge(budget.models, JUDGE, FIXTURE_PROMPT, EVIDENCE)
    const sealed = JSON.stringify(sealedRequest(request))
    expect(sealed).toContain('faux/judge')
    expect(sealed).toContain('<final_result>')
    expect(sealed).toContain(`${PICTURE.length} bytes of image data left out`)
    expect(sealed).not.toContain(PICTURE.toString('base64'))
  })

  test('never asks for more output than the model gives', () => {
    const { budget } = scriptedJudge([])
    const model = { ...JUDGE.model, maxOutputTokens: 500_000 }
    expect(
      prepareJudge(budget.models, { ...JUDGE, model }, FIXTURE_PROMPT, {
        ...EVIDENCE,
        screenshots: [],
      }).maxTokens,
    ).toBe(128_000)
  })
})

describe('a judge that cannot be asked fails before any call', () => {
  test('a model pi-ai does not know is named', () => {
    const { budget } = scriptedJudge([])
    const model = { ...JUDGE.model, modelId: 'made-up-judge' }
    expect(() =>
      prepareJudge(
        budget.models,
        { ...JUDGE, model },
        FIXTURE_PROMPT,
        EVIDENCE,
      ),
    ).toThrow('faux/made-up-judge')
  })

  test('evidence that cannot fit the window is not sent', () => {
    const { budget, calls } = scriptedJudge([submits(ALL_MET)])
    expect(() =>
      prepareJudge(budget.models, JUDGE, FIXTURE_PROMPT, {
        ...EVIDENCE,
        finalResult: 'a'.repeat(600_000),
      }),
    ).toThrow('does not fit')
    expect(calls()).toBe(0)
  })

  test('no passes is no judge', () => {
    const { budget } = scriptedJudge([])
    expect(() =>
      prepareJudge(
        budget.models,
        { ...JUDGE, passes: 0 },
        FIXTURE_PROMPT,
        EVIDENCE,
      ),
    ).toThrow('at least one pass')
  })
})

describe('the answer', () => {
  test('is the tool call’s arguments', async () => {
    const { report } = await ask([submits(ALL_MET)])
    expect(report).toMatchObject({
      outcome: 'judged',
      judgments: [ALL_MET],
      note: null,
    })
  })

  test.each([
    ['bare', JSON.stringify(ALL_MET)],
    ['fenced', `Here it is:\n\`\`\`json\n${JSON.stringify(ALL_MET)}\n\`\`\``],
  ])('may be %s JSON in text instead', async (_form, text) => {
    const { report } = await ask([fauxAssistantMessage(text)])
    expect(report).toMatchObject({ outcome: 'judged', judgments: [ALL_MET] })
  })

  const PRIVATE = 'the answer is the Rapid 3000'
  test.each<[string, FauxResponseStep]>([
    ['prose', fauxAssistantMessage(PRIVATE)],
    [
      'arguments of the wrong shape',
      fauxAssistantMessage(
        [fauxToolCall('submit_judgment', { findings: PRIVATE })],
        { stopReason: 'toolUse' },
      ),
    ],
    [
      'a judgment of no item of this rubric',
      submits(judgment({ R77: 'met' }, { flag_notes: PRIVATE })),
    ],
    [
      'an answer cut off at the output cap',
      fauxAssistantMessage([fauxToolCall('submit_judgment', { ...ALL_MET })], {
        stopReason: 'length',
      }),
    ],
    [
      'a provider error',
      fauxAssistantMessage('', { stopReason: 'error', errorMessage: PRIVATE }),
    ],
  ])('%s is a failure whose note quotes nobody', async (_name, response) => {
    const { report } = await ask([response])
    expect(report.outcome).toBe('failed')
    expect(report.note).toBeString()
    expect(report.note).not.toContain(PRIVATE)
    expect(report.judgments).toEqual([])
    // What was said is kept for the sealed folder.
    expect(report.calls).not.toEqual([])
  })
})

test('an answer cut off at the output cap says so, since the cap can be raised', async () => {
  const cut = fauxAssistantMessage('{', { stopReason: 'length' })
  const { report } = await ask([cut])
  expect(report.note).toBe('the judge ran out of output tokens')
})

describe('several passes', () => {
  test('are separate calls, all kept', async () => {
    const second = judgment({ R1: 'violated' })
    const { report, calls } = await ask([submits(ALL_MET), submits(second)], {
      settings: { passes: 2 },
    })
    expect(calls).toBe(2)
    expect(report.judgments).toEqual([ALL_MET, second])
  })

  test('fail as a whole when one fails', async () => {
    const { report } = await ask(
      [submits(ALL_MET), fauxAssistantMessage('no idea'), submits(ALL_MET)],
      { settings: { passes: 3 } },
    )
    expect(report.outcome).toBe('failed')
  })
})

test('a call the budget refuses is a refusal, not a failure, and never reaches the provider', async () => {
  const first = await ask([submits(ALL_MET)], { allowedCalls: 0 })
  expect(first.report.outcome).toBe('refused')
  expect(first.calls).toBe(0)

  const second = await ask([submits(ALL_MET), submits(ALL_MET)], {
    settings: { passes: 2 },
    allowedCalls: 1,
  })
  expect(second.report.outcome).toBe('refused')
  expect(second.calls).toBe(1)
})
