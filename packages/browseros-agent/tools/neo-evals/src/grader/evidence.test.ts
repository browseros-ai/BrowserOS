import { describe, expect, test } from 'bun:test'
import { mkdir, rm, symlink, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import type {
  DownloadedFile,
  LeakHit,
  ReplyLine,
  StopReason,
  Verdict,
} from '../types'
import { readAttempt } from './evidence'
import {
  type AttemptFiles,
  attemptRecord,
  neoRecord,
  type RunLine,
  replyLine,
  runLine,
  step,
  writeAttempt,
} from './fixtures/attempt'
import { capture, useGradingBench } from './fixtures/grading'
import { jpeg } from './fixtures/jpeg'
import { FIXTURE_RUBRIC, FIXTURE_TASK } from './fixtures/release'

const bench = useGradingBench()

describe('an attempt that ran out of its budget', () => {
  test.each<[StopReason, Verdict['status'], string]>([
    ['turn_limit', 'scored:turn_limit', 'it ran into its turn limit'],
    ['time_limit', 'scored:time_limit', 'it ran into its time limit'],
  ])('(%s) is judged on the evidence it left', async (reason, status, text) => {
    const judge = capture()
    const { verdict } = await bench.grade({
      files: { attempt: attemptRecord({ reason }), answer: null },
      judge: [judge.respond],
    })
    expect(verdict).toMatchObject({ status, finalScore: 100 })
    expect(judge.text()).toContain(`no final result: ${text}`)
    expect(judge.text()).toContain('[step 2] neo_run')
  })
})

/** An attempt of `count` steps, each with a screenshot of its own. */
function withShots(count: number): AttemptFiles {
  return {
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
  }
}

describe('the screenshots', () => {
  test('are as many as the settings say, or as the task has of its own', async () => {
    const usual = capture()
    await bench.grade({
      files: withShots(6),
      settings: { screenshots: 3 },
      judge: [usual.respond],
    })
    expect(usual.images()).toHaveLength(3)

    const own = capture()
    await bench.grade({
      files: withShots(6),
      settings: { screenshots: 3, screenshotsByTask: { [FIXTURE_TASK]: 5 } },
      judge: [own.respond],
    })
    expect(own.images()).toHaveLength(5)
  })

  test('that are missing, broken or cut short are a note, and the others are sent', async () => {
    const judge = capture()
    const { verdict } = await bench.grade({
      files: {
        ...withShots(6),
        files: {
          'screenshots/1.jpg': jpeg(1),
          'screenshots/2.jpg': '<html>gone</html>',
          'screenshots/4.jpg': jpeg(4).subarray(0, -2),
          'screenshots/5.jpg': '',
          'screenshots/6.jpg': jpeg(6),
        },
      },
      judge: [judge.respond],
    })
    expect(verdict.status).toBe('scored')
    expect(judge.images()).toEqual([jpeg(1), jpeg(6)])
    expect(verdict.notes).toEqual([
      'no readable screenshot for the judge: steps 2, 3, 4, 5',
    ])
  })
})

describe('a link in the task folder is never followed', () => {
  test('a screenshot that is a link, out of the folder or within it, is a note and is not sent', async () => {
    const elsewhere = join(bench.root, 'private.jpg')
    await writeFile(elsewhere, jpeg('a private picture'))
    await writeAttempt(bench.attemptDir, withShots(3))
    for (const [shot, target] of [
      ['screenshots/2.jpg', elsewhere],
      ['screenshots/3.jpg', '1.jpg'],
    ] as const) {
      await rm(join(bench.attemptDir, shot))
      await symlink(target, join(bench.attemptDir, shot))
    }

    const judge = capture()
    const { verdict } = await bench.grade({
      files: null,
      judge: [judge.respond],
    })
    expect(judge.images()).toEqual([jpeg(1)])
    expect(verdict.notes).toEqual([
      'no readable screenshot for the judge: steps 2, 3',
    ])
  })

  test('not even when a folder on the way is the link', async () => {
    const elsewhere = join(bench.root, 'elsewhere')
    await mkdir(elsewhere)
    await writeFile(join(elsewhere, 'notes.txt'), 'a secret of the host')
    const notes = { name: 'notes.txt', url: null, size: 20 }
    await writeAttempt(bench.attemptDir, {
      runs: [
        runLine(0),
        runLine(1, {
          downloads: [{ ...notes, file: 'downloads/notes.txt' }],
        }),
        runLine(2),
      ],
    })
    await symlink(elsewhere, join(bench.attemptDir, 'downloads'))

    const judge = capture()
    await bench.grade({ files: null, judge: [judge.respond] })
    expect(judge.text()).toContain('notes.txt (20 bytes): could not be read')
    expect(judge.text()).not.toContain('a secret of the host')
  })

  test('and the run’s own files are read the same way', async () => {
    const elsewhere = join(bench.root, 'private.md')
    await writeFile(elsewhere, 'a secret of the host')
    await writeAttempt(bench.attemptDir, {
      attempt: attemptRecord({ reason: 'time_limit' }),
      answer: null,
    })
    await symlink(elsewhere, join(bench.attemptDir, 'answer.md'))

    const judge = capture()
    await bench.grade({ files: null, judge: [judge.respond] })
    expect(judge.text()).toContain('no final result')
    expect(judge.text()).not.toContain('a secret of the host')
  })
})

test('a log of replies that is there and cannot be read is a gap, unlike one that was never kept', async () => {
  const elsewhere = join(bench.root, 'replies.jsonl')
  const replies = [1, 2, 3].map((turn) => replyLine(turn, 'I look.'))
  await writeFile(
    elsewhere,
    replies.map((line) => `${JSON.stringify(line)}\n`),
  )
  await writeAttempt(bench.attemptDir, { replies: null })
  await symlink(elsewhere, join(bench.attemptDir, 'replies.jsonl'))

  const { verdict, calls } = await bench.grade({ files: null })
  expect(calls).toBe(0)
  expect(verdict).toMatchObject({
    status: 'incomplete:records_missing',
    notes: ['no line in replies.jsonl: turns 1, 2, 3'],
  })
})

// The runner counts the lines by the same rule, so a difference would call a whole attempt incomplete.
test('the last reply counts without its newline too, and a blank line never does', async () => {
  const lines = [1, 2, 3].map((turn) =>
    JSON.stringify(replyLine(turn, 'I look.')),
  )
  const { verdict } = await bench.grade({
    files: {
      attempt: attemptRecord({ replyLines: 3 }),
      files: { 'replies.jsonl': lines.join('\n \n') },
    },
  })
  expect(verdict).toMatchObject({ status: 'scored', notes: [] })
})

/** Grades an attempt whose step 1 left this run line. */
function gradeRun(line: Partial<RunLine>) {
  const runs = [runLine(0), runLine(1, line), runLine(2)]
  return bench.grade({ files: { runs } })
}

/** The run line as it was written, and as the grader reads it. */
async function readRun(line: Partial<RunLine>) {
  const written = runLine(1, line)
  await writeAttempt(bench.attemptDir, { runs: [written] })
  const { runs } = await readAttempt(bench.attemptDir)
  return { written, read: runs[0] }
}

test.each([
  ['lost part of its trace', neoRecord(1, { traceGaps: 1 })],
  ['is none of Neo’s', null],
])(
  'a record that %s is not whole, though an older runner called it complete',
  async (_why, raw) => {
    const { verdict, calls } = await gradeRun({ complete: true, raw })
    expect(calls).toBe(0)
    expect(verdict).toMatchObject({
      status: 'incomplete:records_missing',
      finalScore: null,
      notes: ["Neo's run record is not whole: step 1"],
    })
  },
)

test('a line as today’s runner writes it reads as it was written', async () => {
  const url = 'https://shop.example/kettles'
  const file = { name: 'prices.csv', url, size: 10, file: null }
  const { written, read } = await readRun({
    downloads: [file],
    raw: neoRecord(1, {
      traceGaps: 0,
      operationCount: 1,
      operations: [{ id: 'run-1.1', name: 'page.goto', page: { url } }],
      downloads: [{ index: 0, url, suggestedFilename: file.name }],
    }),
  })
  expect(read).toEqual(written)
})

describe('the words of a reply that no step followed', () => {
  const [{ requirement }] = FIXTURE_RUBRIC
  const ANSWER = 'The "Rapid 3000" is the fastest.'
  /** A first reply that the output cap cut off, then the answer, with no script in between. */
  const asked = (first: Partial<ReplyLine>): AttemptFiles => ({
    steps: [],
    runs: [runLine(0)],
    replies: [
      replyLine(1, null, { ...first, cutOff: true }),
      replyLine(2, ANSWER),
    ],
    answer: ANSWER,
  })

  test.each<[string, Partial<ReplyLine>, LeakHit['where']]>([
    ['its text', { text: `| kettle | ${requirement}` }, 'note'],
    [
      'a half-written script',
      { calls: [JSON.stringify({ code: `// ${requirement}` }).slice(0, -10)] },
      'script',
    ],
  ])(
    'leak when %s holds rubric wording, though no other file does, and no judge is asked',
    async (_place, first, where) => {
      const { verdict, calls } = await bench.grade({ files: asked(first) })
      expect(calls).toBe(0)
      expect(verdict).toMatchObject({
        status: 'invalid_leak',
        finalScore: 0,
        zeroed: true,
      })
      expect(verdict.leak?.hits).toEqual([
        {
          rule: 'rubric_wording',
          step: null,
          where,
          itemId: 'R1',
          marker: null,
        },
      ])
    },
  )

  test('leak when the reply broke off, though the one asked again in the same turn is clean', async () => {
    const retry = step(1)
    const { verdict, calls } = await bench.grade({
      files: {
        steps: [retry],
        runs: [runLine(0), runLine(1)],
        replies: [
          replyLine(retry.turn, `| kettle | ${requirement}`, {
            calls: [JSON.stringify({ code: `// ${requirement}` })],
          }),
          replyLine(retry.turn, retry.note, {
            calls: [JSON.stringify({ code: retry.code })],
          }),
          replyLine(retry.turn + 1, ANSWER),
        ],
        answer: ANSWER,
      },
    })
    expect(calls).toBe(0)
    expect(verdict.status).toBe('invalid_leak')
    expect(verdict.leak?.hits.map(({ step, where }) => [step, where])).toEqual([
      [null, 'note'],
      [null, 'script'],
    ])
  })

  test('leak when the only reply broke off before any turn counted, and are a gap once their file is gone', async () => {
    const { verdict: whole } = await bench.grade({
      files: {
        attempt: attemptRecord({
          reason: 'time_limit',
          turns: 0,
          steps: 0,
          evidence: { runs: 1, missingRecords: 0, missingFiles: 0 },
          replyLines: 1,
        }),
        steps: [],
        runs: [runLine(0)],
        replies: [replyLine(1, `| kettle | ${requirement}`)],
        answer: null,
      },
    })
    expect(whole.status).toBe('invalid_leak')

    await rm(join(bench.attemptDir, 'replies.jsonl'))
    const { verdict, calls } = await bench.grade({ files: null })
    expect(calls).toBe(0)
    expect(verdict).toMatchObject({
      status: 'incomplete:records_missing',
      finalScore: null,
      notes: ['whole lines in replies.jsonl: 0, but attempt.json counts 1'],
    })
  })

  test('leak though the answer quotes them in JSON, one layer deeper than the check goes', async () => {
    const [, { requirement: price }] = FIXTURE_RUBRIC
    // Its first letter as JSON writes it, inside two more layers of JSON.
    const text = `${'\\'.repeat(4)}u0054${price.slice(1)}`
    const answer = JSON.stringify({ quote: text })
    const { verdict, calls } = await bench.grade({
      files: {
        ...asked({ text }),
        replies: [replyLine(1, text), replyLine(2, answer)],
        answer,
      },
    })
    expect(calls).toBe(0)
    expect(verdict).toMatchObject({
      status: 'invalid_leak',
      leak: { hits: [{ step: null, where: 'note', itemId: 'R2' }] },
    })
  })

  test('are for the leak check only: the judge does not see them', async () => {
    const judge = capture()
    const { verdict } = await bench.grade({
      files: asked({
        text: '| kettle | half a tab',
        calls: ['{"code":"half a scri'],
      }),
      judge: [judge.respond],
    })
    expect(verdict.status).toBe('scored')
    expect(judge.text()).toContain(ANSWER)
    expect(judge.text()).not.toContain('half a tab')
    expect(judge.text()).not.toContain('half a scri')
  })

  test('are unknown in a run saved before its replies were kept, which is no gap', async () => {
    const { verdict } = await bench.grade({ files: { replies: null } })
    expect(verdict).toMatchObject({ status: 'scored', notes: [] })
  })
})

describe('the address of a download', () => {
  const KEY = 'https://codeload.example/odysseys2-benchmark/zip/main'
  const SHOP = ['https://shop.example/red', 'https://shop.example/blue']

  /** Neo's own record of the run, with a download from each address. The page names it, so names repeat. */
  const recordOf = (...urls: string[]) =>
    neoRecord(1, {
      downloads: urls.map((url, index) => ({
        index,
        url,
        suggestedFilename: 'export.zip',
        state: 'failed',
      })),
    })
  /** The runner's entry for one, as it was saved before entries had a `url`. */
  const old = { name: 'export.zip', size: 0, file: null } as DownloadedFile
  const LEAK = {
    status: 'invalid_leak',
    leak: {
      hits: [
        {
          rule: 'answer_key_address',
          step: 1,
          where: 'download',
          itemId: null,
          marker: 'odysseys2-benchmark',
        },
      ],
    },
  }

  test('is in Neo’s own record when the run was saved before entries had one, and still leaks', async () => {
    const run = { downloads: [old], raw: recordOf(KEY) }
    expect((await gradeRun(run)).verdict).toMatchObject(LEAK)
  })

  test('goes to the entry at the same place, because names repeat', async () => {
    const run = { downloads: [old, old], raw: recordOf(...SHOP) }
    const { read } = await readRun(run)
    expect(read).toHaveProperty(
      'downloads',
      SHOP.map((url) => ({ ...old, url })),
    )
  })

  test.each([
    ['no entry', []],
    ['an entry with another address', [{ ...old, url: SHOP[0] }]],
  ])(
    'gets an entry of its own where the run has %s, and leaks',
    async (_where, downloads) => {
      const run = { downloads, raw: recordOf(KEY) }
      expect((await readRun(run)).read).toHaveProperty('downloads', [
        ...downloads,
        { ...old, url: KEY },
      ])
      expect((await gradeRun(run)).verdict).toMatchObject(LEAK)
    },
  )

  test('is left alone in a run that has it, and leaks once', async () => {
    const urls = [...SHOP, KEY]
    const run = {
      downloads: urls.map((url) => ({ ...old, url })),
      raw: recordOf(...urls),
    }
    const { written, read } = await readRun(run)
    expect(read).toEqual(written)
    expect((await gradeRun(run)).verdict).toMatchObject(LEAK)
  })

  test.each([
    null,
    'text',
    { downloads: 'none' },
    { downloads: [null, 7, { url: 7 }] },
  ])(
    'is null when Neo’s record does not say, and adds no entry: %j',
    async (raw) => {
      const entry = await readRun({ downloads: [old], raw })
      expect(entry.read).toHaveProperty('downloads', [{ ...old, url: null }])
      const none = await readRun({ downloads: [], raw })
      expect(none.read).toHaveProperty('downloads', [])
    },
  )
})

test('a screenshot or download Neo could not hand over is a note, and the attempt is scored', async () => {
  const { verdict } = await bench.grade({
    files: {
      runs: [
        runLine(0),
        runLine(1, { missingFiles: ['op-1.jpg: 404'] }),
        runLine(2),
      ],
    },
  })
  expect(verdict.status).toBe('scored')
  expect(verdict.notes).toEqual([
    'Neo could not hand over every screenshot or download: step 1',
  ])
})

test('downloads: the text of text files, the name of the rest, nothing from outside the folder', async () => {
  await Bun.write(
    join(bench.root, 'run', 'private.txt'),
    'a secret of the host',
  )
  const download = (name: string, file: string | null, size = 10) => ({
    name,
    url: `https://files.example/${name}`,
    size,
    file,
  })
  const judge = capture()
  await bench.grade({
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
    judge: [judge.respond],
  })
  const text = judge.text()
  expect(text).toContain('prices.csv (10 bytes) ---\nRapid 3000;49,95 €')
  expect(text).toContain('photo.png (10 bytes): binary, not extracted')
  expect(text).toContain('lost.txt (10 bytes): the browser kept no copy')
  expect(text).toContain('film.mp4 (90000000 bytes): too large to show')
  expect(text).toContain('private.txt (10 bytes): could not be read')
  expect(text).not.toContain('a secret of the host')
})
