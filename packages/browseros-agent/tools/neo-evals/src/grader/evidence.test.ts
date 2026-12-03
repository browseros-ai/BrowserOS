import { describe, expect, test } from 'bun:test'
import { mkdir, rm, symlink, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import type { DownloadedFile, StopReason, Verdict } from '../types'
import { readAttempt } from './evidence'
import {
  type AttemptFiles,
  attemptRecord,
  type RunLine,
  runLine,
  step,
  writeAttempt,
} from './fixtures/attempt'
import { capture, useGradingBench } from './fixtures/grading'
import { jpeg } from './fixtures/jpeg'
import { FIXTURE_TASK } from './fixtures/release'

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

describe('the address of a download', () => {
  const KEY = 'https://codeload.example/odysseys2-benchmark/zip/main'
  const SHOP = ['https://shop.example/red', 'https://shop.example/blue']

  /** A download as Neo's own record lists it. The page names it, so names repeat. */
  const recorded = (url: string, index = 0) => ({
    index,
    url,
    suggestedFilename: 'export.zip',
    state: 'failed',
  })
  /** The runner's entry for it, as it was saved before entries had a `url`. */
  const old = { name: 'export.zip', size: 0, file: null } as DownloadedFile

  const gradeRun = async (overrides: Partial<RunLine>) => {
    const runs = [runLine(0), runLine(1, overrides), runLine(2)]
    return (await bench.grade({ files: { runs } })).verdict
  }
  const readRun = async (overrides: Partial<RunLine>) => {
    const run = runLine(1, overrides)
    await writeAttempt(bench.attemptDir, { runs: [run] })
    const { runs } = await readAttempt(bench.attemptDir)
    return { written: run, read: runs[0] }
  }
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
    const raw = { downloads: [recorded(KEY)] }
    expect(await gradeRun({ downloads: [old], raw })).toMatchObject(LEAK)
  })

  test('goes to the entry at the same place, because names repeat', async () => {
    const raw = { downloads: SHOP.map(recorded) }
    const { read } = await readRun({ downloads: [old, old], raw })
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
      const run = { downloads, raw: { downloads: [recorded(KEY)] } }
      expect((await readRun(run)).read).toHaveProperty('downloads', [
        ...downloads,
        { ...old, url: KEY },
      ])
      expect(await gradeRun(run)).toMatchObject(LEAK)
    },
  )

  test('is left alone in a run that has it, and leaks once', async () => {
    const urls = [...SHOP, KEY]
    const run = {
      downloads: urls.map((url) => ({ ...old, url })),
      raw: { downloads: urls.map(recorded) },
    }
    const { written, read } = await readRun(run)
    expect(read).toEqual(written)
    expect(await gradeRun(run)).toMatchObject(LEAK)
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
