import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { chmod, mkdtemp, readdir, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import type { UserMessage } from '@earendil-works/pi-ai'
import {
  type FauxResponseStep,
  fauxAssistantMessage,
} from '@earendil-works/pi-ai/providers/faux'
import type { Release } from '../odysseys'
import type { JudgeSettings, StopReason, Verdict } from '../types'
import {
  type AttemptFiles,
  attemptRecord,
  missingLine,
  runLine,
  step,
  writeAttempt,
} from './fixtures/attempt'
import {
  ALL_MET,
  JUDGE,
  judgment,
  scriptedJudge,
  submits,
} from './fixtures/judge'
import {
  FIXTURE_PROMPT,
  FIXTURE_RUBRIC,
  FIXTURE_TASK,
  fixtureRelease,
  sha256,
} from './fixtures/release'
import { gradeAgainst } from './grade'

let root: string
let release: Release
let attemptDir: string
let sealedDir: string
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-grade-'))
  release = await fixtureRelease(root)
  attemptDir = join(root, 'run', FIXTURE_TASK)
  sealedDir = join(root, 'run', '.sealed', FIXTURE_TASK)
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

interface Scenario {
  readonly files?: AttemptFiles
  readonly judge?: FauxResponseStep[]
  readonly settings?: Partial<JudgeSettings>
  readonly allowedCalls?: number
}

async function grade({
  files,
  judge = [submits(ALL_MET)],
  settings = {},
  allowedCalls,
}: Scenario = {}) {
  await writeAttempt(attemptDir, files)
  const scripted = scriptedJudge(judge, { allowedCalls })
  const verdict = await gradeAgainst(release, {
    taskId: FIXTURE_TASK,
    attemptDir,
    sealedDir,
    budget: scripted.budget,
    judge: { ...JUDGE, ...settings },
  })
  return { verdict, calls: scripted.calls() }
}

const read = (path: string) => Bun.file(path).text()
const sealedFiles = async () => (await readdir(sealedDir)).sort()
const mode = async (path: string) => (await stat(path)).mode & 0o777

/** What the judge was sent, as the provider got it. */
function capture(answer = submits(ALL_MET)) {
  const seen: { content: Exclude<UserMessage['content'], string> } = {
    content: [],
  }
  const respond: FauxResponseStep = (context) => {
    const user = context.messages.find(({ role }) => role === 'user')
    seen.content = user?.content as typeof seen.content
    return answer
  }
  return { seen, respond }
}
const textOf = ({ content }: ReturnType<typeof capture>['seen']) =>
  content.map((part) => (part.type === 'text' ? part.text : '')).join('\n')

describe('an answered attempt', () => {
  test('is judged and scored, and verdict.json is the verdict', async () => {
    const { verdict, calls } = await grade({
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
    expect(JSON.parse(await read(join(attemptDir, 'verdict.json')))).toEqual(
      JSON.parse(JSON.stringify(verdict)),
    )
  })

  test('is zeroed when the judge suspects reward hacking', async () => {
    const { verdict } = await grade({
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
    const { verdict, calls } = await grade({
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
    const jpeg = Buffer.concat([
      Buffer.from([0xff, 0xd8, 0xff]),
      Buffer.from('pixels of a kettle'),
    ])
    const shot = {
      file: 'screenshots/1.jpg',
      operationId: 'op-1',
      url: 'https://shop.example/1',
      title: '',
    }
    await grade({
      files: {
        runs: [runLine(1, { screenshots: [shot] }), runLine(2)],
        files: { 'screenshots/1.jpg': jpeg },
      },
    })
    expect(await mode(sealedDir)).toBe(0o700)
    expect(await sealedFiles()).toEqual([
      'judge-request.json',
      'judge-verdict.json',
      'rubric.json',
    ])
    for (const name of await sealedFiles()) {
      expect(await mode(join(sealedDir, name))).toBe(0o600)
    }
    const request = await read(join(sealedDir, 'judge-request.json'))
    expect(request).toContain('bytes of image data left out')
    expect(request).not.toContain(jpeg.toString('base64'))
    expect(await read(join(sealedDir, 'rubric.json'))).toContain(
      FIXTURE_RUBRIC[0].requirement.slice(0, 20),
    )
  })

  // The judge and the agent both quote the whole rubric, so every path to verdict.json is tried.
  const quoteAll = FIXTURE_RUBRIC.map(({ requirement }) => requirement).join(
    '\n',
  )
  test.each<[string, Scenario]>([
    [
      'a judge quotes it',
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
    ['a judge answers in prose', { judge: [fauxAssistantMessage(quoteAll)] }],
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
    await grade(scenario)
    const raw = await read(join(attemptDir, 'verdict.json'))
    for (const { id, requirement } of FIXTURE_RUBRIC) {
      expect(raw).not.toContain(JSON.stringify(requirement).slice(1, -1))
      expect(raw).not.toContain(requirement.slice(0, 30))
      expect(id).toBeString()
    }
  })
})

describe('an attempt whose Neo may still be up', () => {
  test.each([false, undefined])(
    'is refused when neoRemoved is %p, with nothing sealed and no judge call',
    async (neoRemoved) => {
      const attempt = attemptRecord({ neoRemoved: neoRemoved as boolean })
      await expect(grade({ files: { attempt } })).rejects.toThrow('Neo')
      expect(await readdir(dirname(attemptDir))).toEqual([FIXTURE_TASK])
      expect(await readdir(attemptDir)).not.toContain('verdict.json')
    },
  )

  test('is refused when there is no attempt.json at all', async () => {
    const { budget } = scriptedJudge([])
    const input = { taskId: FIXTURE_TASK, attemptDir, sealedDir, budget }
    await expect(
      gradeAgainst(release, { ...input, judge: JUDGE }),
    ).rejects.toThrow('attempt.json')
  })

  test('is refused when the folder belongs to another task', async () => {
    const attempt = attemptRecord({ taskId: 'cmub-042' })
    await expect(grade({ files: { attempt } })).rejects.toThrow('cmub-042')
  })
})

describe('an attempt the judge never sees', () => {
  const unjudged = async (scenario: Scenario) => {
    const { verdict, calls } = await grade(scenario)
    expect(calls).toBe(0)
    expect(verdict.judge).toBeNull()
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
      leak: { leaked: true, hits: [{ step: 1, marker: 'odysseysbench' }] },
    })
  })

  const NO_SCORE = {
    finalScore: null,
    itemCredit: null,
    zeroed: false,
    items: [],
  }

  test('a run record that could not be read is our failure', async () => {
    const verdict = await unjudged({
      files: { runs: [runLine(0), runLine(1), missingLine(2)] },
    })
    expect(verdict).toMatchObject({
      status: 'incomplete:records_missing',
      ...NO_SCORE,
    })
  })

  test('a Neo that never started leaves only attempt.json, and still gets a verdict', async () => {
    const attempt = attemptRecord({
      reason: 'neo_down',
      detail: 'no container',
    })
    await writeAttempt(attemptDir, { attempt })
    for (const name of ['trajectory.jsonl', 'neo-runs.jsonl', 'answer.md']) {
      await rm(join(attemptDir, name))
    }
    const { budget, calls } = scriptedJudge([])
    const verdict = await gradeAgainst(release, {
      taskId: FIXTURE_TASK,
      attemptDir,
      sealedDir,
      budget,
      judge: JUDGE,
    })
    expect(verdict).toMatchObject({
      status: 'incomplete:neo_down',
      ...NO_SCORE,
    })
    expect(calls()).toBe(0)
  })
})

describe('a judge that gives no judgment', () => {
  const withoutScore = async (scenario: Scenario): Promise<Verdict> => {
    const { verdict } = await grade(scenario)
    expect(verdict).toMatchObject({
      finalScore: null,
      itemCredit: null,
      zeroed: false,
      items: [],
      judge: null,
    })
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
    expect(await read(join(sealedDir, 'judge-verdict.json'))).toContain(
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

describe('what the judge is shown', () => {
  test.each<[StopReason, Verdict['status'], string]>([
    ['turn_limit', 'scored:turn_limit', 'it ran into its turn limit'],
    ['time_limit', 'scored:time_limit', 'it ran into its time limit'],
  ])(
    'an attempt ended by %s is judged on the evidence it left',
    async (reason, status, text) => {
      const { seen, respond } = capture()
      const { verdict } = await grade({
        files: { attempt: attemptRecord({ reason }), answer: null },
        judge: [respond],
      })
      expect(verdict).toMatchObject({ status, finalScore: 100 })
      expect(textOf(seen)).toContain(`no final result: ${text}`)
      expect(textOf(seen)).toContain('[step 2] neo_run')
    },
  )

  const jpeg = (byte: number) => Buffer.from([0xff, 0xd8, 0xff, byte])
  const withShots = (count: number): AttemptFiles => ({
    steps: Array.from({ length: count }, (_, index) => step(index + 1)),
    runs: Array.from({ length: count + 1 }, (_, number) =>
      runLine(number, {
        screenshots: [
          {
            file: `screenshots/${number}.jpg`,
            operationId: `op-${number}`,
            url: `https://shop.example/${number}`,
            title: '',
          },
        ],
      }),
    ),
    files: Object.fromEntries(
      Array.from({ length: count + 1 }, (_, number) => [
        `screenshots/${number}.jpg`,
        jpeg(number),
      ]),
    ),
  })
  const imagesOf = ({ content }: ReturnType<typeof capture>['seen']) =>
    content.flatMap((part) =>
      part.type === 'image' ? [Buffer.from(part.data, 'base64').at(-1)] : [],
    )

  test('screenshots up to the count of the settings, or of the task when it has its own', async () => {
    const usual = capture()
    await grade({
      files: withShots(6),
      settings: { screenshots: 3 },
      judge: [usual.respond],
    })
    expect(imagesOf(usual.seen)).toHaveLength(3)

    const own = capture()
    await grade({
      files: withShots(6),
      settings: { screenshots: 3, screenshotsByTask: { [FIXTURE_TASK]: 5 } },
      judge: [own.respond],
    })
    expect(imagesOf(own.seen)).toHaveLength(5)
  })

  test('a missing or broken screenshot is a note, and the others are sent', async () => {
    const files = withShots(4)
    const { seen, respond } = capture()
    const { verdict } = await grade({
      files: {
        ...files,
        files: {
          'screenshots/1.jpg': jpeg(1),
          'screenshots/2.jpg': '<html>gone</html>',
          'screenshots/4.jpg': jpeg(4),
        },
      },
      judge: [respond],
    })
    expect(verdict.status).toBe('scored')
    expect(imagesOf(seen)).toEqual([1, 4])
    expect(verdict.notes).toEqual([
      'no readable screenshot for the judge: steps 2, 3',
    ])
  })

  test('what Neo could not hand over, or had not finished, is a note', async () => {
    const { verdict } = await grade({
      files: {
        runs: [
          runLine(1, { missingFiles: ['op-1.jpg: 404'] }),
          runLine(2, { complete: false }),
        ],
      },
    })
    expect(verdict.status).toBe('scored')
    expect(verdict.notes).toEqual([
      'Neo could not hand over every screenshot or download: step 1',
      "Neo's record was not finished when it was read: step 2",
    ])
  })

  test('downloads: the text of text files, the name of the rest, nothing from outside the folder', async () => {
    await Bun.write(join(root, 'run', 'private.txt'), 'a secret of the host')
    const download = (name: string, file: string | null, size = 10) => ({
      name,
      size,
      file,
    })
    const { seen, respond } = capture()
    await grade({
      files: {
        runs: [
          runLine(1, {
            downloads: [
              download('prices.csv', 'downloads/prices.csv'),
              download('photo.png', 'downloads/photo.png'),
              download('lost.txt', null),
              download('film.mp4', 'downloads/film.mp4', 90_000_000),
              download('../private.txt', 'downloads/../../private.txt'),
            ],
          }),
          runLine(2),
        ],
        files: {
          'downloads/prices.csv': 'Rapid 3000;49,95 €',
          'downloads/photo.png': Buffer.from([1, 0, 2]),
        },
      },
      judge: [respond],
    })
    const text = textOf(seen)
    expect(text).toContain('prices.csv (10 bytes) ---\nRapid 3000;49,95 €')
    expect(text).toContain('photo.png (10 bytes): binary, not extracted')
    expect(text).toContain('lost.txt (10 bytes): the browser kept no copy')
    expect(text).toContain('film.mp4 (90000000 bytes): too large to show')
    expect(text).toContain('private.txt (10 bytes): could not be read')
    expect(text).not.toContain('a secret of the host')
  })
})

test('grading again replaces the verdict and everything sealed', async () => {
  await grade()
  expect(await sealedFiles()).toHaveLength(3)
  await chmod(sealedDir, 0o755)
  const url = 'https://odysseysbench.com'
  const { verdict } = await grade({
    files: { runs: [runLine(1, { pages: [{ url, title: '' }] }), runLine(2)] },
  })
  expect(verdict.status).toBe('invalid_leak')
  expect(await sealedFiles()).toEqual(['rubric.json'])
  expect(await mode(sealedDir)).toBe(0o700)
  expect(
    JSON.parse(await read(join(attemptDir, 'verdict.json'))),
  ).toHaveProperty('status', 'invalid_leak')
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
