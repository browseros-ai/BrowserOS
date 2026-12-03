/**
 * The real agent's task folder, graded by the real grader. The two meet only in those files, so these tests
 * hold what one writes against what the other reads: a scripted model, a fake Neo, the made-up release.
 */

import { expect, test } from 'bun:test'
import { existsSync, statSync } from 'node:fs'
import { appendFile, rm } from 'node:fs/promises'
import { join } from 'node:path'
import {
  type AssistantMessage,
  parseToolCallArguments,
} from '@earendil-works/pi-ai'
import {
  fauxAssistantMessage,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import {
  type AttemptDeps,
  type Clock,
  runAttempt,
  systemClock,
} from '../attempt'
import { budgetedModels } from '../budget'
import { fakeStartNeo } from '../neo/fake-neo'
import { billedFaux } from '../testing/billed-faux'
import { calls, cutOff, says } from '../testing/scripted-agent'
import { DEFAULTS, REPLIES_FILE } from '../types'
import { useGradingBench } from './fixtures/grading'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_RUBRIC,
  FIXTURE_TASK,
} from './fixtures/release'

const bench = useGradingBench()
const [R1, R2, R3] = FIXTURE_RUBRIC

/** Time runs out once the first reply is on disk. After one that broke off, pi-durable waits two seconds to ask again. */
const untilFirstReply: Clock = {
  now: () => Date.now(),
  timer(_ms, fire) {
    const file = join(bench.attemptDir, REPLIES_FILE)
    const poll = setInterval(() => {
      if (!existsSync(file) || statSync(file).size === 0) return
      clearInterval(poll)
      fire()
    }, 5)
    return () => clearInterval(poll)
  },
}

/** Runs an attempt whose model gives `replies` in order, then grades what it left. */
async function attemptAndGrade(
  replies: AssistantMessage[],
  deps: Partial<AttemptDeps> = {},
) {
  const { faux, models } = billedFaux(1, {
    provider: 'faux',
    models: [
      {
        id: 'agent',
        reasoning: true,
        cost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
        contextWindow: 100_000,
        maxTokens: 50_000,
      },
    ],
  })
  faux.setResponses(replies)
  const record = await runAttempt(
    {
      id: FIXTURE_TASK,
      title: 'Two kettles',
      startUrl: 'https://shop.example/kettles',
      instruction: FIXTURE_INSTRUCTION,
    },
    bench.attemptDir,
    {
      startNeo: fakeStartNeo(),
      budget: budgetedModels(models, 50),
      settings: {
        ...DEFAULTS,
        agent: {
          provider: 'faux',
          modelId: 'agent',
          effort: 'medium',
          maxOutputTokens: 16_000,
        },
        image: 'neo-sdk:fake',
      },
      runStamp: 'stamp-1',
      clock: systemClock,
      ...deps,
    },
  )
  const { verdict, calls: judgeCalls } = await bench.grade({ files: null })
  const hits = verdict.leak?.hits.map(({ step, where, itemId }) => [
    step,
    where,
    itemId,
  ])
  return { record, verdict, hits, judgeCalls }
}

/** Grades the attempt again, after its replies.jsonl was deleted. */
async function gradeWithoutReplies() {
  await rm(join(bench.attemptDir, REPLIES_FILE))
  return bench.grade({ files: null })
}

const script = { code: `// ${R2.requirement}` }
// pi-ai hands over a half-written call in one of these two ways, as the provider left it open or closed it.
test.each([
  ['read as far as it got', { arguments: script }],
  [
    'refused as broken JSON',
    parseToolCallArguments(JSON.stringify(script).slice(0, -4)),
  ],
])(
  'a cut-off reply leaks by its text and by its half-written script (%s), though the next reply just answers',
  async (_how, half) => {
    const { record, verdict, hits, judgeCalls } = await attemptAndGrade([
      fauxAssistantMessage(
        [
          { type: 'text', text: `| kettle | ${R1.requirement}` },
          { ...fauxToolCall('neo_run', {}), ...half },
        ],
        { stopReason: 'length' },
      ),
      says('The "Rapid 3000" is the fastest.'),
    ])
    expect(record).toMatchObject({ reason: 'answered', turns: 2, steps: 0 })
    expect(verdict).toMatchObject({ status: 'invalid_leak', finalScore: 0 })
    expect(hits).toEqual([
      [null, 'note', 'R1'],
      [null, 'script', 'R2'],
    ])
    expect(judgeCalls).toBe(0)
  },
)

test('a clean attempt has no gap in its replies, cut off, empty or whole, and is judged', async () => {
  const { record, verdict, judgeCalls } = await attemptAndGrade([
    cutOff('First half'),
    calls(['return await page.title()'], 'Once more.'),
    says(' \n'),
    says('The "Rapid 3000" is the fastest.'),
  ])
  expect(record).toMatchObject({ reason: 'answered', turns: 4, steps: 1 })
  expect(verdict).toMatchObject({ status: 'scored', notes: [] })
  expect(judgeCalls).toBe(1)
})

// The runner counts the lines and the grader reads them, each with its own code. If the two differ, a log that lost
// nothing is called incomplete.
test('a blank line in replies.jsonl is no gap: the runner does not count it, and the grader does not read it', async () => {
  const startNeo = fakeStartNeo({
    async reply() {
      await appendFile(join(bench.attemptDir, REPLIES_FILE), ' \n')
      return {}
    },
  })
  const { record, verdict } = await attemptAndGrade(
    [
      calls(['return await page.title()'], 'I look.'),
      says('The "Rapid 3000" is the fastest.'),
    ],
    { startNeo },
  )
  expect(record.replyLines).toBe(2)
  expect(verdict).toMatchObject({ status: 'scored', notes: [] })
})

test('an attempt that was scored is incomplete once its replies.jsonl is gone, and no judge is asked', async () => {
  const { verdict: whole } = await attemptAndGrade([
    calls(['return await page.title()'], 'I look.'),
    says('The "Rapid 3000" is the fastest.'),
  ])
  expect(whole.status).toBe('scored')

  const { verdict, calls: judgeCalls } = await gradeWithoutReplies()
  expect(verdict).toMatchObject({
    status: 'incomplete:records_missing',
    finalScore: null,
    notes: [
      'whole lines in replies.jsonl: 0, but attempt.json counts 2',
      'no line in replies.jsonl: turns 1, 2',
    ],
  })
  expect(judgeCalls).toBe(0)
})

test('a leak in a reply that broke off before any turn counted is not hidden by deleting replies.jsonl', async () => {
  const brokeOff = fauxAssistantMessage(`| kettle | ${R1.requirement}`, {
    stopReason: 'error',
    errorMessage:
      'OpenAI Responses stream ended before a terminal response event',
  })
  const { record, verdict: whole } = await attemptAndGrade([brokeOff], {
    clock: untilFirstReply,
  })
  expect(record).toMatchObject({ reason: 'time_limit', turns: 0, steps: 0 })
  expect(whole.status).toBe('invalid_leak')

  const { verdict, calls: judgeCalls } = await gradeWithoutReplies()
  expect(verdict).toMatchObject({
    status: 'incomplete:records_missing',
    finalScore: null,
    notes: ['whole lines in replies.jsonl: 0, but attempt.json counts 1'],
  })
  expect(judgeCalls).toBe(0)
})

test('what did reach a step or the answer is listed there, and only there', async () => {
  const { hits } = await attemptAndGrade([
    cutOff(`First half, ${R1.requirement}`),
    calls([`// ${R3.requirement}`], 'Once more.'),
    says(`The price: ${R2.requirement}`),
  ])
  expect(hits).toEqual([
    [1, 'note', 'R1'],
    [1, 'script', 'R3'],
    [1, 'reply', 'R3'], // the fake Neo's reply repeats the script
    [null, 'answer', 'R2'],
  ])
})
