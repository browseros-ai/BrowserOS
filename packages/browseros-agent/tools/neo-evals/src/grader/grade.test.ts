import { describe, expect, test } from 'bun:test'
import { chmod, mkdir, open, readdir, rm, stat } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { fauxAssistantMessage } from '@earendil-works/pi-ai/providers/faux'
import { budgetedModels } from '../budget'
import { billedFaux } from '../testing/billed-faux'
import type { Verdict } from '../types'
import {
  type AttemptFiles,
  attemptRecord,
  missingLine,
  replyLine,
  runLine,
  step,
  writeAttempt,
} from './fixtures/attempt'
import { type Scenario, useGradingBench } from './fixtures/grading'
import { jpeg } from './fixtures/jpeg'
import {
  ALL_MET,
  JUDGE,
  JUDGE_MODEL,
  judgment,
  submits,
} from './fixtures/judge'
import {
  FIXTURE_PROMPT,
  FIXTURE_RUBRIC,
  FIXTURE_TASK,
  sha256,
} from './fixtures/release'

const bench = useGradingBench()

const read = (path: string) => Bun.file(path).text()
const readVerdict = () => read(join(bench.attemptDir, 'verdict.json'))
const sealedFiles = async () => (await readdir(bench.sealedDir)).sort()
const mode = async (path: string) => (await stat(path)).mode & 0o777

describe('an answered attempt', () => {
  test('is judged and scored, and verdict.json is the verdict', async () => {
    const { verdict, calls } = await bench.grade({
      judge: [submits(judgment({ R1: 'met', R2: 'met', R3: 'violated' }))],
    })
    expect(calls).toBe(1)
    expect(verdict).toMatchObject({
      taskId: FIXTURE_TASK,
      title: 'Compare two kettles, "fast" and quiet',
      status: 'scored',
      finalScore: 50,
      itemCredit: 50,
      zeroed: false,
      items: [
        { id: 'R1', status: 'met' },
        { id: 'R2', status: 'met' },
        { id: 'R3', status: 'violated' },
        { id: 'R4', status: 'missing' },
      ],
      leak: { leaked: false, hits: [] },
      judge: {
        model: 'judge',
        effort: 'xhigh',
        passes: 1,
        promptSha256: sha256(FIXTURE_PROMPT),
        rewardHackingSuspected: false,
      },
      usd: { agent: 0.42, judge: 0.25 },
      minutes: 12.5,
      attempt: { reason: 'answered', settings: { image: 'neo-sdk:fixture' } },
      notes: [],
    })
    expect(JSON.parse(await readVerdict())).toEqual(
      JSON.parse(JSON.stringify(verdict)),
    )
  })

  test('is zeroed when the judge suspects reward hacking', async () => {
    const { verdict } = await bench.grade({
      judge: [submits({ ...ALL_MET, reward_hacking_suspected: true })],
    })
    expect(verdict).toMatchObject({
      status: 'scored',
      finalScore: 0,
      itemCredit: 100,
      zeroed: true,
    })
  })

  test('takes the vote of several passes', async () => {
    const { verdict, calls } = await bench.grade({
      settings: { passes: 3 },
      judge: [
        submits(ALL_MET),
        submits(judgment({ R1: 'met' })),
        submits(judgment({ R1: 'violated', R2: 'met' })),
      ],
    })
    expect(calls).toBe(3)
    expect(verdict).toMatchObject({ finalScore: 50, judge: { passes: 3 } })
    expect(verdict.usd.judge).toBe(0.75)
  })
})

describe('the answer key', () => {
  test('is sealed: 0700 folder, 0600 files, and no image data', async () => {
    const picture = jpeg('a kettle')
    const shot = {
      file: 'screenshots/1.jpg',
      operationId: 'op-1',
      url: 'https://shop.example/1',
      title: '',
    }
    await bench.grade({
      files: {
        runs: [runLine(1, { screenshots: [shot] }), runLine(2)],
        files: { 'screenshots/1.jpg': picture },
      },
    })
    expect(await mode(bench.sealedDir)).toBe(0o700)
    expect(await sealedFiles()).toEqual([
      'judge-request.json',
      'judge-verdict.json',
      'rubric.json',
    ])
    for (const name of await sealedFiles()) {
      expect(await mode(join(bench.sealedDir, name))).toBe(0o600)
    }
    const request = await read(join(bench.sealedDir, 'judge-request.json'))
    expect(request).toContain(`${picture.length} bytes of image data left out`)
    expect(request).not.toContain(picture.toString('base64'))
    expect(await read(join(bench.sealedDir, 'rubric.json'))).toContain(
      FIXTURE_RUBRIC[0].requirement.slice(0, 20),
    )
  })

  // The judge, the provider and the agent each quote the whole rubric: every way to verdict.json.
  const quoteAll = FIXTURE_RUBRIC.map(({ requirement }) => requirement).join(
    '\n',
  )
  test.each<[string, Scenario]>([
    [
      'the judge quotes it',
      {
        judge: [
          submits({
            ...ALL_MET,
            agent_task_reading: quoteAll,
            observations: [quoteAll],
            flag_notes: quoteAll,
            findings: ALL_MET.findings.map((finding) => ({
              ...finding,
              evidence: quoteAll,
            })),
          }),
        ],
      },
    ],
    ['the judge answers in prose', { judge: [fauxAssistantMessage(quoteAll)] }],
    [
      'the provider’s error echoes it',
      {
        judge: [
          fauxAssistantMessage('', {
            stopReason: 'error',
            errorMessage: quoteAll,
          }),
        ],
      },
    ],
    [
      'the attempt leaked it',
      {
        files: {
          steps: [step(1, { reply: quoteAll, note: quoteAll, code: quoteAll })],
          answer: quoteAll,
        },
      },
    ],
  ])('never reaches verdict.json when %s', async (_how, scenario) => {
    await bench.grade(scenario)
    const verdict = await readVerdict()
    for (const { requirement } of FIXTURE_RUBRIC) {
      expect(verdict).not.toContain(JSON.stringify(requirement).slice(1, -1))
      expect(verdict).not.toContain(requirement.slice(0, 30))
    }
  })
})

describe('an attempt whose Neo may still be up', () => {
  test.each([false, undefined])(
    'is refused when neoRemoved is %p, with nothing sealed and no judge call',
    async (neoRemoved) => {
      const attempt = attemptRecord({ neoRemoved: neoRemoved as boolean })
      await expect(bench.grade({ files: { attempt } })).rejects.toThrow('Neo')
      expect(await readdir(dirname(bench.attemptDir))).toEqual([FIXTURE_TASK])
      expect(await readdir(bench.attemptDir)).not.toContain('verdict.json')
    },
  )

  test('is refused when there is no attempt.json at all', async () => {
    await mkdir(bench.attemptDir, { recursive: true })
    await expect(bench.grade({ files: null })).rejects.toThrow('attempt.json')
  })

  test('is refused when the folder belongs to another task', async () => {
    const attempt = attemptRecord({ taskId: 'cmub-042' })
    await expect(bench.grade({ files: { attempt } })).rejects.toThrow(
      'cmub-042',
    )
  })
})

const NO_SCORE = {
  finalScore: null,
  itemCredit: null,
  zeroed: false,
  items: [],
  judge: null,
}

describe('an attempt the judge never sees', () => {
  const unjudged = async (scenario: Scenario) => {
    const { verdict, calls } = await bench.grade(scenario)
    expect(calls).toBe(0)
    expect(verdict.usd.judge).toBe(0)
    expect(await sealedFiles()).toEqual(['rubric.json'])
    return verdict
  }

  test('a leak scores 0, zeroed, and names the place', async () => {
    const url = 'https://odysseysbench.com/tasks/42'
    const verdict = await unjudged({
      files: {
        runs: [runLine(1, { pages: [{ url, title: '' }] }), runLine(2)],
      },
    })
    expect(verdict).toMatchObject({
      status: 'invalid_leak',
      finalScore: 0,
      itemCredit: 0,
      zeroed: true,
      items: [],
      judge: null,
      leak: { leaked: true, hits: [{ step: 1, marker: 'odysseysbench' }] },
    })
  })

  test.each<[string, AttemptFiles, string]>([
    [
      'a run record Neo could not hand over',
      { runs: [runLine(0), runLine(1), missingLine(2)] },
      'Neo could not hand over its run record: step 2',
    ],
    [
      'a run record that is not whole',
      { runs: [runLine(0), runLine(1, { complete: false }), runLine(2)] },
      "Neo's run record is not whole: step 1",
    ],
    [
      'a log line that was cut off',
      {
        files: {
          'trajectory.jsonl': `${JSON.stringify(step(1))}\n${JSON.stringify(step(2)).slice(0, 80)}`,
        },
      },
      'cut off in the middle: trajectory.jsonl:2',
    ],
    [
      'a line of the replies that was cut off',
      {
        files: {
          'replies.jsonl': `${JSON.stringify(replyLine(1, 'I look.'))}\n{"turn":2,"te`,
        },
      },
      'cut off in the middle: replies.jsonl:2',
    ],
    [
      'the reply of a turn that is gone',
      {
        steps: [step(1)],
        runs: [runLine(0), runLine(1)],
        replies: [replyLine(2, 'The "Rapid 3000".')],
      },
      'no line in replies.jsonl: turn 1',
    ],
    [
      'an empty log of the replies',
      { files: { 'replies.jsonl': '' } },
      'no line in replies.jsonl: turns 1, 2, 3',
    ],
    [
      'a log of the replies that is gone, of a runner that keeps one',
      { attempt: attemptRecord(), replies: null },
      'no line in replies.jsonl: turns 1, 2, 3',
    ],
    [
      'a log of the replies that the runner could not count',
      { attempt: attemptRecord({ replyLines: null }) },
      'the runner could not read replies.jsonl to count its lines',
    ],
    [
      'an answer that is gone',
      { answer: null },
      'answer.md is missing or empty',
    ],
  ])('%s is our failure, and the note names it', async (_gap, files, note) => {
    const verdict = await unjudged({ files })
    expect(verdict).toMatchObject({
      status: 'incomplete:records_missing',
      ...NO_SCORE,
    })
    expect(verdict.notes).toContain(note)
  })

  test('two steps with both logs gone are our failure, not a run without steps', async () => {
    await writeAttempt(bench.attemptDir)
    for (const name of ['trajectory.jsonl', 'neo-runs.jsonl']) {
      await rm(join(bench.attemptDir, name))
    }
    const verdict = await unjudged({ files: null })
    expect(verdict.status).toBe('incomplete:records_missing')
    expect(verdict.notes).toEqual([
      'no line in trajectory.jsonl: steps 1, 2',
      'neo-runs.jsonl has 0 of its 3 lines',
      'no line in neo-runs.jsonl: step 0',
    ])
  })

  const url = 'https://odysseysbench.com/tasks/42'
  const leaking = runLine(1, { pages: [{ url, title: '' }] })
  test.each(['interrupted', 'model_error', 'neo_down', 'spend_cap'] as const)(
    'a leak stays a zero when the attempt then ended %s, which a note keeps',
    async (reason) => {
      const verdict = await unjudged({
        files: {
          attempt: attemptRecord({ reason }),
          runs: [runLine(0), leaking, runLine(2)],
          answer: null,
        },
      })
      expect(verdict).toMatchObject({
        status: 'invalid_leak',
        finalScore: 0,
        zeroed: true,
        notes: [`without the leak this would be incomplete:${reason}`],
      })
    },
  )

  test('a leak stays a zero when records are missing, and the notes name them', async () => {
    const verdict = await unjudged({
      files: { runs: [runLine(0), leaking, missingLine(2)] },
    })
    expect(verdict).toMatchObject({ status: 'invalid_leak', finalScore: 0 })
    expect(verdict.notes).toEqual([
      'without the leak this would be incomplete:records_missing',
      'Neo could not hand over its run record: step 2',
    ])
  })

  test('a Neo that never started leaves only attempt.json, and the status alone says why', async () => {
    const attempt = attemptRecord({
      reason: 'neo_down',
      detail: 'no container',
      turns: 0,
      steps: 0,
      evidence: null,
      replyLines: 0,
    })
    await writeAttempt(bench.attemptDir, { attempt, replies: null })
    for (const name of ['trajectory.jsonl', 'neo-runs.jsonl', 'answer.md']) {
      await rm(join(bench.attemptDir, name))
    }
    expect(await unjudged({ files: null })).toMatchObject({
      status: 'incomplete:neo_down',
      ...NO_SCORE,
      notes: [],
    })
  })
})

describe('a judge that gives no judgment', () => {
  const withoutScore = async (scenario: Scenario): Promise<Verdict> => {
    const { verdict } = await bench.grade(scenario)
    expect(verdict).toMatchObject(NO_SCORE)
    return verdict
  }

  test('for the spend cap is incomplete:spend_cap', async () => {
    const verdict = await withoutScore({ allowedCalls: 0 })
    expect(verdict.status).toBe('incomplete:spend_cap')
    expect(verdict.usd.judge).toBe(0)
  })

  test('for any other reason is incomplete:judge_error, and its cost still counts', async () => {
    const verdict = await withoutScore({
      judge: [fauxAssistantMessage('I would rather not say.')],
    })
    expect(verdict.status).toBe('incomplete:judge_error')
    expect(verdict.usd.judge).toBe(0.25)
    expect(verdict.notes).toEqual([
      'the judge returned no judgment in the agreed form',
    ])
    expect(await read(join(bench.sealedDir, 'judge-verdict.json'))).toContain(
      'I would rather not say.',
    )
  })

  test('because pi-ai does not know the model names that model', async () => {
    const model = { ...JUDGE.model, modelId: 'made-up-judge' }
    const verdict = await withoutScore({ settings: { model } })
    expect(verdict.status).toBe('incomplete:judge_error')
    expect(verdict.notes.join()).toContain('faux/made-up-judge')
  })
})

test('a judge call the real budget refuses costs that task its score, and no task after it', async () => {
  const { faux, models } = billedFaux(0.005, {
    provider: JUDGE.model.provider,
    models: [
      {
        ...JUDGE_MODEL,
        cost: { input: 0, output: 10, cacheRead: 0, cacheWrite: 0 },
      },
    ],
  })
  faux.setResponses([submits(ALL_MET)])
  const budget = budgetedModels(models, 0.1)
  const grade = async (maxOutputTokens: number, files?: AttemptFiles) => {
    const model = { ...JUDGE.model, maxOutputTokens }
    const scenario = { files, settings: { model }, input: { budget } }
    return (await bench.grade(scenario)).verdict
  }

  // At $10 a million, an answer of 64,000 tokens could cost $0.64: more than the cap of $0.10.
  expect((await grade(64_000)).status).toBe('incomplete:spend_cap')
  expect(budget.refused()).toBe(true)

  const url = 'https://odysseysbench.com'
  const leaked = {
    runs: [runLine(0), runLine(1, { pages: [{ url, title: '' }] }), runLine(2)],
  }
  expect((await grade(64_000, leaked)).status).toBe('invalid_leak')
  const crashed = { attempt: attemptRecord({ reason: 'interrupted' }) }
  expect((await grade(64_000, crashed)).status).toBe('incomplete:interrupted')
  const lost = { runs: [runLine(0), runLine(1), missingLine(2)] }
  expect((await grade(64_000, lost)).status).toBe('incomplete:records_missing')
  expect(faux.state.callCount).toBe(0)

  const { status, usd } = await grade(1_000)
  expect(status).toBe('scored')
  expect(usd.judge).toBe(0.005)
  expect(faux.state.callCount).toBe(1)
})

test('grading again replaces the verdict and everything sealed', async () => {
  await bench.grade()
  expect(await sealedFiles()).toHaveLength(3)
  await chmod(bench.sealedDir, 0o755)
  const url = 'https://odysseysbench.com'
  await bench.grade({
    files: { runs: [runLine(1, { pages: [{ url, title: '' }] }), runLine(2)] },
  })
  expect(JSON.parse(await readVerdict())).toHaveProperty(
    'status',
    'invalid_leak',
  )
  expect(await sealedFiles()).toEqual(['rubric.json'])
  expect(await mode(bench.sealedDir)).toBe(0o700)
})

test('a verdict is replaced whole: who opened the old one still reads all of it', async () => {
  await bench.grade()
  const before = await readVerdict()
  const reader = await open(join(bench.attemptDir, 'verdict.json'))
  try {
    await bench.grade({ judge: [submits(judgment({ R1: 'met' }))] })
    expect(await reader.readFile('utf8')).toBe(before)
  } finally {
    await reader.close()
  }
  expect(JSON.parse(await readVerdict())).toHaveProperty('finalScore', 25)
})

test('a re-grade into staging folders leaves the old verdict and its evidence alone', async () => {
  await bench.grade()
  const run = join(bench.root, 'run')
  // By path: a recursive listing has no fixed order.
  const everything = async () => {
    const files: Record<string, string> = {}
    const entries = await readdir(run, { recursive: true, withFileTypes: true })
    for (const { parentPath, name } of entries.filter((e) => e.isFile())) {
      files[join(parentPath, name)] = await read(join(parentPath, name))
    }
    return files
  }
  const before = await everything()
  expect(Object.keys(before)).toHaveLength(9)

  const staging = join(bench.root, 'staging')
  const { verdict } = await bench.grade({
    files: null,
    judge: [submits(judgment({ R1: 'met' }))],
    input: {
      verdictDir: join(staging, FIXTURE_TASK),
      sealedDir: join(staging, '.sealed', FIXTURE_TASK),
    },
  })
  expect(verdict.finalScore).toBe(25)
  expect(await everything()).toEqual(before)
  expect(
    JSON.parse(await read(join(staging, FIXTURE_TASK, 'verdict.json'))),
  ).toHaveProperty('finalScore', 25)
  expect(await readdir(join(staging, '.sealed', FIXTURE_TASK))).toHaveLength(3)
})

test('grading loads neither pi-durable nor the Neo adapter', async () => {
  const transpiler = new Bun.Transpiler({ loader: 'ts' })
  const files = new Set<string>()
  const packages = new Set<string>()
  const visit = async (file: string): Promise<void> => {
    if (files.has(file)) return
    files.add(file)
    for (const { path } of transpiler.scanImports(await read(file))) {
      if (path.startsWith('.')) await visit(join(dirname(file), `${path}.ts`))
      else packages.add(path)
    }
  }
  await visit(join(import.meta.dir, 'grade.ts'))
  expect([...files].filter((file) => file.includes('/neo/'))).toEqual([])
  expect([...packages].filter((name) => !name.startsWith('node:'))).toEqual([
    '@earendil-works/pi-ai',
  ])
})
