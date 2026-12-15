import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import {
  chmod,
  rename as fsRename,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fauxAssistantMessage } from '@earendil-works/pi-ai/providers/faux'
import { systemClock } from './attempt'
import { exitCode } from './cli'
import { type GradeRunDeps, gradeRun } from './grade-run'
import { ALL_MET, submits } from './grader/fixtures/judge'
import { FIXTURE_PINS } from './grader/fixtures/release'
import { gradeAgainst } from './grader/grade'
import type { InterruptSource, RunSummary } from './invocation'
import { loadRelease } from './odysseys'
import { runEval } from './run-eval'
import type { Grader } from './task-verdict'
import {
  bench,
  json,
  placeBenchRelease,
  quiet,
  settings,
  statuses,
  TASKS,
} from './testing/run-bench'
import type { Verdict } from './types'

const PACKAGE = join(import.meta.dir, '..')

/**
 * A judge priced per million tokens. Its hold is a full 272,000-token window at the dearest input
 * price ($2) plus its 64,000 output tokens at $10: $1.18.
 */
const PRICED_JUDGE = { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 }

/** A run in which both tasks were scored, each with its sealed folder. */
async function scoredRun() {
  const { models, startNeo } = bench()
  return runEval(
    { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
    {
      models,
      startNeo,
      clock: systemClock,
      interrupts: quiet,
      grade,
      log: () => {},
    },
  )
}

/** The re-grade staging folders inside a run. */
async function stagings(run: { runDir: string }): Promise<string[]> {
  return (await readdir(run.runDir)).filter((name) =>
    name.startsWith('.regrade-'),
  )
}

/**
 * A run's result under `dir`, by path: each verdict.json, every sealed file and scores.csv, with its
 * text and inode. A file put back by rename keeps its inode; a new file has another.
 */
async function result(dir: string) {
  const sealed = await readdir(join(dir, '.sealed'), { recursive: true })
  const files = [
    ...TASKS.map((task) => join(task.id, 'verdict.json')),
    ...sealed.map((file) => join('.sealed', file)),
    'scores.csv',
  ]
  const entries = await Promise.all(
    files.map(async (file) => {
      const info = await stat(join(dir, file))
      if (!info.isFile()) return []
      const text = await readFile(join(dir, file), 'utf8')
      return [[file, { text, ino: info.ino }] as const]
    }),
  )
  return Object.fromEntries(entries.flat())
}

/** What a full disk or a lost mount raises. */
function ioError(from: string, to: string): Error {
  return Object.assign(
    new Error(`EIO: i/o error, rename '${from}' -> '${to}'`),
    { code: 'EIO' },
  )
}

/** node's rename, except that the first move onto `target` throws. */
function failingOnto(target: string): NonNullable<GradeRunDeps['rename']> {
  let failed = false
  return async (from, to) => {
    if (!failed && to === target) {
      failed = true
      throw ioError(from, to)
    }
    await fsRename(from, to)
  }
}

/** The names in a run folder that start with `.lock`: the lock, and anything beside it. */
async function lockFiles(run: { runDir: string }): Promise<string[]> {
  return (await readdir(run.runDir)).filter((name) => name.startsWith('.lock'))
}

/** A lock's text, as `run` or `grade` writes it. */
function lockText(pid: number, command: 'run' | 'grade'): string {
  return `${JSON.stringify({ pid, command, since: '2026-12-02T09:30:00.000Z' })}\n`
}

/** The PID of a process that was alive a moment ago and has exited since. */
function deadPid(): number {
  return spawnSync(process.execPath, ['-e', '']).pid
}

/** A folder that the lock takes for a run: it has run.json, and nothing else. */
async function bareRun(): Promise<string> {
  const runDir = join(root, 'runs', 'bare')
  await mkdir(runDir, { recursive: true })
  await writeFile(join(runDir, 'run.json'), '{}')
  return runDir
}

/**
 * One process of `race`: at `startAt` it takes the lock of `runDir` for a `grade`. An owner prints
 * its PID and holds the lock until the file `letGo` appears; any other prints its refusal and ends.
 */
const RACER = `
const [runDir, startAt, letGo] = process.argv.slice(-3)
const { lockRunDir } = await import('./src/grade-run')
await Bun.sleep(Math.max(0, Number(startAt) - Date.now()))
let lock
try {
  lock = await lockRunDir(runDir, 'grade')
} catch (error) {
  console.log(error.name + ': ' + error.message)
  process.exit(0)
}
console.log('owner ' + process.pid)
while (!(await Bun.file(letGo).exists())) await Bun.sleep(10)
await lock.release()
`
/** How long the racers get to start before they all go at once. */
const RACE_START_MS = 1000
/** How long to wait for the refused racers to end, should more than one own the lock. */
const RACE_PATIENCE_MS = 5000
const RACE_TIMEOUT_MS = RACE_START_MS + RACE_PATIENCE_MS + 10_000

/**
 * Starts `count` separate processes that try for the lock of `runDir` at the same moment, and
 * returns what each printed, in start order. An owner holds the lock until every other racer has
 * ended, so none of them can find it free after the owner let go.
 */
async function race(runDir: string, count: number): Promise<string[]> {
  const letGo = join(root, `let-go-${crypto.randomUUID()}`)
  const startAt = String(Date.now() + RACE_START_MS)
  const racers = Array.from({ length: count }, () =>
    Bun.spawn([process.execPath, '-e', RACER, runDir, startAt, letGo], {
      cwd: PACKAGE,
      stdout: 'pipe',
      stderr: 'inherit',
    }),
  )
  let ended = 0
  const othersEnded = new Promise<void>((resolve) => {
    for (const racer of racers)
      void racer.exited.then(() => {
        ended += 1
        if (ended >= count - 1) resolve()
      })
  })
  await Promise.race([othersEnded, Bun.sleep(RACE_START_MS + RACE_PATIENCE_MS)])
  await writeFile(letGo, '')
  return Promise.all(
    racers.map(async (racer) =>
      (await new Response(racer.stdout).text()).trim(),
    ),
  )
}

type Settled<T> =
  | { readonly value: T; readonly error?: undefined }
  | { readonly value?: undefined; readonly error: unknown }

/** A promise's outcome as a value, so two can be raced and both still looked at. */
function settle<T>(promise: Promise<T>): Promise<Settled<T>> {
  return promise.then(
    (value) => ({ value }),
    (error: unknown) => ({ error }),
  )
}

let root = ''
let grade: Grader
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-regrade-'))
  const benchmarks = join(root, 'benchmarks')
  await placeBenchRelease(benchmarks)
  const release = await loadRelease(FIXTURE_PINS, benchmarks)
  grade = (input) => gradeAgainst(release, input)
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

describe('gradeRun', () => {
  it('re-grades a finished run from its files, keeping tasks that never ran as not_run', async () => {
    const first = bench({
      neo: (taskId) => (taskId === 'cmub-042' ? { downFromStep: 1 } : {}),
    })
    const run = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models: first.models,
        startNeo: first.startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(statuses(run.verdicts)).toEqual([
      ['cmub-042', 'incomplete:neo_down'],
      ['cmub-020', 'scored'],
    ])

    const again = bench()
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      { models: again.models, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual(statuses(run.verdicts))
    expect(again.events).toEqual(['judge:'])
    expect(existsSync(join(run.runDir, 'scores.csv'))).toBe(true)
  })

  it('reports what this invocation spent, which a re-grade does not inherit from the run', async () => {
    // Two tasks, each two agent calls and one judge call, each call settling $0.25.
    const first = bench({ usdPerCall: 0.25 })
    const run = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models: first.models,
        startNeo: first.startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(run.summary).toContain(
      'Spent by this invocation: $1.50 of its $5.00 cap.',
    )
    // A free judge: the re-grade spent nothing, though its verdicts still record the agent's cost.
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      { models: bench().models, interrupts: quiet, grade, log: () => {} },
    )
    expect(regraded.summary).toContain(
      'Spent by this invocation: $0.00 of its $1.00 cap.',
    )
    expect(regraded.verdicts[0]?.usd.agent).toBeCloseTo(0.5)
  })

  it('publishes a re-grade only once every task is graded, replacing every verdict, the sealed folder and scores.csv', async () => {
    const run = await scoredRun()
    const verdictFile = join(run.runDir, 'cmub-042', 'verdict.json')
    const sealedFile = join(run.runDir, '.sealed', 'cmub-042', 'rubric.json')
    const scoresFile = join(run.runDir, 'scores.csv')
    const inodes = async () => ({
      verdict: (await stat(verdictFile)).ino,
      sealed: (await stat(sealedFile)).ino,
      scores: (await stat(scoresFile)).ino,
    })
    const before = await inodes()
    let duringSecond: unknown = null
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      {
        models: bench().models,
        interrupts: quiet,
        log: () => {},
        grade: async (input) => {
          if (input.taskId === 'cmub-020')
            duringSecond = { ...(await inodes()), staging: await stagings(run) }
          return grade(input)
        },
      },
    )
    // While the second task was graded, the first one's new results were still staged.
    expect(duringSecond).toEqual({
      ...before,
      staging: [expect.stringMatching(/^\.regrade-/)],
    })
    const after = await inodes()
    expect(after.verdict).not.toBe(before.verdict)
    expect(after.sealed).not.toBe(before.sealed)
    expect(after.scores).not.toBe(before.scores)
    expect(await stagings(run)).toEqual([])
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'scored'],
    ])
  })

  it('drops a re-grade stopped by Ctrl-C, keeping the earlier results whole', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    let press = () => {}
    const interrupts: InterruptSource = (onInterrupt) => {
      press = onInterrupt
      return () => {}
    }
    const lines: string[] = []
    const regraded = await gradeRun(
      // Three passes, so a published re-grade would differ from the run's own verdicts.
      {
        runDir: run.runDir,
        judge: { ...settings.judge, passes: 3 },
        maxUsd: 1,
      },
      {
        models: bench().models,
        interrupts,
        log: (line) => lines.push(line),
        grade: async (input) => {
          press()
          return grade(input)
        },
      },
    )
    expect(regraded.stoppedBy).toBe('interrupted')
    // The task being graded finished; the next one never started.
    expect(statuses(regraded.verdicts)).toEqual([['cmub-042', 'scored']])
    expect(await result(run.runDir)).toEqual(before)
    expect(await stagings(run)).toEqual([])
    expect(lines).toContain(
      'stopped by Ctrl-C: nothing was published; the earlier verdicts and scores.csv stand',
    )
  })

  it('stops at a judge call the cap refuses mid-way, and publishes nothing', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    // Each judge call holds $1.18 and settles $1, so a $2 cap takes the first and refuses the second.
    const again = bench({ judgeCost: PRICED_JUDGE, usdPerCall: 1 })
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 2 },
      { models: again.models, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'incomplete:spend_cap'],
    ])
    // The refused call was never sent.
    expect(again.events).toEqual(['judge:'])
    expect(regraded.stoppedBy).toBe('spend_cap')
    expect(regraded.summary).toBe(
      'cmub-020 failed to re-grade (the spend cap refused its judge call), so the re-grade stopped there: nothing was published; the earlier verdicts and scores.csv stand',
    )
    expect(await result(run.runDir)).toEqual(before)
    expect(await stagings(run)).toEqual([])
  })

  it('stops at a judge pass the cap refuses after an earlier pass came back, and keeps that paid reply', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    // Two passes, each holding $1.18 and settling $1: a $2 cap sends the first task's first pass and
    // refuses its second.
    const again = bench({ judgeCost: PRICED_JUDGE, usdPerCall: 1 })
    const regraded = await gradeRun(
      {
        runDir: run.runDir,
        judge: { ...settings.judge, passes: 2 },
        maxUsd: 2,
      },
      { models: again.models, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'incomplete:spend_cap'],
    ])
    expect(again.events).toEqual(['judge:'])
    expect(regraded.stoppedBy).toBe('spend_cap')
    expect(await result(run.runDir)).toEqual(before)
    // No published file holds the reply that came back, so the staging folder that seals it stays.
    const kept = await stagings(run)
    expect(kept).toHaveLength(1)
    const staging = join(run.runDir, kept[0] ?? '')
    const sealed = join(staging, '.sealed', 'cmub-042')
    expect(regraded.summary).toBe(
      `cmub-042 failed to re-grade (the spend cap refused its judge call), so the re-grade stopped there: nothing was published; the earlier verdicts and scores.csv stand. What its judge was asked, and the replies it paid for before that refusal, are sealed in ${sealed}; remove ${staging} once read`,
    )
    const report = JSON.parse(
      await readFile(join(sealed, 'judge-verdict.json'), 'utf8'),
    ) as { outcome: string; calls: unknown[] }
    expect(report.outcome).toBe('refused')
    expect(report.calls).toHaveLength(1)
    expect(existsSync(join(sealed, 'judge-request.json'))).toBe(true)
  })

  it('settles a leak for free, then stops at the next judge call the cap refuses', async () => {
    const first = bench({
      neo: (taskId) =>
        taskId === 'cmub-042'
          ? {
              reply: (request) => ({
                pages:
                  request.step === 1
                    ? [
                        {
                          url: 'https://odysseysbench.example/answers',
                          title: 'Answers',
                        },
                      ]
                    : [],
              }),
            }
          : {},
    })
    const run = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models: first.models,
        startNeo: first.startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(statuses(run.verdicts)).toEqual([
      ['cmub-042', 'invalid_leak'],
      ['cmub-020', 'scored'],
    ])
    const before = await result(run.runDir)

    // The judge's output cap alone (64,000 tokens at $10/M, $0.64) is far past a $0.01 cap.
    const again = bench({ judgeCost: PRICED_JUDGE })
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 0.01 },
      { models: again.models, grade, log: () => {} },
    )
    // The leak is the attempt's own result and needs no judge call, so it is no failure.
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'invalid_leak'],
      ['cmub-020', 'incomplete:spend_cap'],
    ])
    expect(regraded.verdicts[0]?.leak?.leaked).toBe(true)
    expect(regraded.stoppedBy).toBe('spend_cap')
    expect(again.events).toEqual([])
    expect(await result(run.runDir)).toEqual(before)
  })

  it('stops at a judge call that fails, publishes nothing, and keeps the one copy of its reply', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    const again = bench()
    // The first task's judge answers; the second's is cut off by its output limit.
    const cutOff = '{"judgments": [{"itemId": "R1", "verdict": "me'
    again.faux.setResponses([
      () => submits(ALL_MET),
      () => fauxAssistantMessage(cutOff, { stopReason: 'length' }),
    ])
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      { models: again.models, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'incomplete:judge_error'],
    ])
    expect(await result(run.runDir)).toEqual(before)
    // No published file holds the cut-off reply, so the staging folder that seals it stays, named.
    const kept = await stagings(run)
    expect(kept).toHaveLength(1)
    const staging = join(run.runDir, kept[0] ?? '')
    const sealed = join(staging, '.sealed', 'cmub-020')
    expect(regraded.summary).toBe(
      `cmub-020 failed to re-grade (its judge call failed; the judge ran out of output tokens), so the re-grade stopped there: nothing was published; the earlier verdicts and scores.csv stand. What its judge was asked and sent back is sealed in ${sealed}; remove ${staging} once read`,
    )
    const report = JSON.parse(
      await readFile(join(sealed, 'judge-verdict.json'), 'utf8'),
    ) as { outcome: string; calls: unknown[] }
    expect(report.outcome).toBe('failed')
    expect(JSON.stringify(report.calls)).toContain(JSON.stringify(cutOff))
    expect(existsSync(join(sealed, 'judge-request.json'))).toBe(true)
  })

  it('keeps, and names, the staging folder when a grading throws and recording that fails too', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    const lines: string[] = []
    await expect(
      gradeRun(
        { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
        {
          models: bench().models,
          interrupts: quiet,
          log: (line) => lines.push(line),
          grade: async (input) => {
            if (input.taskId === 'cmub-042') return grade(input)
            // A file where the task's row goes, so writing the row after this throw fails as well.
            await writeFile(input.verdictDir ?? input.attemptDir, 'in the way')
            throw new TypeError('the rubric says: SECRET')
          },
        },
      ),
    ).rejects.toThrow('EEXIST')
    expect(await result(run.runDir)).toEqual(before)
    const kept = await stagings(run)
    expect(kept).toHaveLength(1)
    const staging = join(run.runDir, kept[0] ?? '')
    const sealed = join(staging, '.sealed', 'cmub-020')
    expect(await readFile(join(sealed, 'grade-error.txt'), 'utf8')).toStartWith(
      'TypeError: the rubric says: SECRET\n',
    )
    const last = lines.at(-1) ?? ''
    expect(last).toStartWith(
      'cmub-020: its grading threw TypeError, and recording that failed too (Error: EEXIST: ',
    )
    expect(last).toEndWith(
      `Nothing was published; the earlier verdicts and scores.csv stand. What was sealed of it is in ${sealed}; remove ${staging} once read`,
    )
    expect(lines.join('\n')).not.toContain('SECRET')
  })

  it('stops at a grading that throws, and keeps the staging folder that holds its sealed error', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      {
        models: bench().models,
        interrupts: quiet,
        log: () => {},
        grade: async (input) => {
          if (input.taskId === 'cmub-020')
            throw new TypeError('the rubric says: SECRET')
          return grade(input)
        },
      },
    )
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'incomplete:judge_error'],
    ])
    expect(await result(run.runDir)).toEqual(before)
    const [staging = ''] = await stagings(run)
    const sealedError = join(
      run.runDir,
      staging,
      '.sealed',
      'cmub-020',
      'grade-error.txt',
    )
    expect(regraded.summary).toContain(
      'cmub-020 failed to re-grade (the grader threw TypeError)',
    )
    expect(regraded.summary).toContain(sealedError)
    expect(regraded.summary).not.toContain('SECRET')
    expect(await readFile(sealedError, 'utf8')).toStartWith(
      'TypeError: the rubric says: SECRET\n',
    )
  })

  for (const [point, target] of [
    ['a verdict rename', join('cmub-020', 'verdict.json')],
    ['the sealed swap', '.sealed'],
    ['the scores.csv rename', 'scores.csv'],
  ] as const) {
    it(`undoes a publish that fails at ${point}, leaving every earlier file as it was`, async () => {
      const run = await scoredRun()
      const before = await result(run.runDir)
      const lines: string[] = []
      await expect(
        gradeRun(
          // Three passes, so every new verdict differs from the run's own.
          {
            runDir: run.runDir,
            judge: { ...settings.judge, passes: 3 },
            maxUsd: 1,
          },
          {
            models: bench().models,
            interrupts: quiet,
            grade,
            log: (line) => lines.push(line),
            rename: failingOnto(join(run.runDir, target)),
          },
        ),
      ).rejects.toThrow('EIO: i/o error')
      expect(await result(run.runDir)).toEqual(before)
      expect(await stagings(run)).toEqual([])
      expect(lines.at(-1)).toEndWith(
        'every step was undone, so the earlier verdicts and scores.csv stand',
      )
    })
  }

  it('keeps the staging folder, and names it, when a failed publish cannot be undone', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    const lines: string[] = []
    // The new scores.csv cannot be moved in, and from then on no rename works, the undo's included.
    let broken = false
    const rename: GradeRunDeps['rename'] = async (from, to) => {
      broken ||= to === join(run.runDir, 'scores.csv')
      if (broken) throw ioError(from, to)
      await fsRename(from, to)
    }
    await expect(
      gradeRun(
        { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
        {
          models: bench().models,
          interrupts: quiet,
          grade,
          log: (line) => lines.push(line),
          rename,
        },
      ),
    ).rejects.toThrow('and so did undoing it')
    const [staging = ''] = await stagings(run)
    expect(lines.at(-1)).toContain(join(run.runDir, staging))
    // Nothing is lost: the whole earlier result is in backup/, the very same files, and the new
    // scores.csv is still staged.
    expect(await result(join(run.runDir, staging, 'backup'))).toEqual(before)
    expect(existsSync(join(run.runDir, staging, 'scores.csv'))).toBe(true)
  })

  it('swaps the sealed folder whole, so no file of an earlier grading stays', async () => {
    const first = bench()
    const run = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models: first.models,
        startNeo: first.startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade: async (input) => {
          if (input.taskId === 'cmub-042') throw new TypeError('boom')
          return grade(input)
        },
        log: () => {},
      },
    )
    const sealed = join(run.runDir, '.sealed', 'cmub-042')
    expect(existsSync(join(sealed, 'grade-error.txt'))).toBe(true)

    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
      { models: bench().models, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)[0]).toEqual(['cmub-042', 'scored'])
    expect(existsSync(join(sealed, 'grade-error.txt'))).toBe(false)
    expect(existsSync(join(sealed, 'judge-verdict.json'))).toBe(true)
    expect((await stat(join(run.runDir, '.sealed'))).mode & 0o777).toBe(0o700)
    expect(
      (await json<Verdict>(run.runDir, 'cmub-042', 'verdict.json')).status,
    ).toBe('scored')
  })

  // The run graded each task from its attempt.json, so one the re-grade cannot use now is the
  // re-grade failing: the scored verdict it would otherwise replace stands.
  for (const [what, damage, says] of [
    [
      'cannot read',
      (file: string) => chmod(file, 0o000),
      "its attempt.json could not be read: Error: EACCES: permission denied, open '",
    ],
    [
      'cannot parse',
      (file: string) => writeFile(file, '{"taskId": "fix-0'),
      'its attempt.json could not be parsed: SyntaxError: ',
    ],
  ] as const) {
    // Root reads a file whatever its mode, so a chmod makes nothing unreadable there.
    it.skipIf(what === 'cannot read' && process.getuid?.() === 0)(
      `stops at an attempt.json it ${what}, and publishes nothing`,
      async () => {
        const run = await scoredRun()
        const before = await result(run.runDir)
        const file = join(run.runDir, 'cmub-042', 'attempt.json')
        const { mode } = await stat(file)
        await damage(file)
        const again = bench()
        let regraded: RunSummary | undefined
        try {
          regraded = await gradeRun(
            { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
            { models: again.models, interrupts: quiet, grade, log: () => {} },
          )
        } finally {
          await chmod(file, mode & 0o777)
        }
        expect(regraded.summary).toStartWith(
          `cmub-042 failed to re-grade (${says}`,
        )
        expect(regraded.summary).toEndWith(
          '), so the re-grade stopped there: nothing was published; the earlier verdicts and scores.csv stand',
        )
        // It stopped there: the next task was never graded, and the exit code says it failed.
        expect(again.events).toEqual([])
        expect(statuses(regraded.verdicts)).toEqual([
          ['cmub-042', 'incomplete:records_missing'],
        ])
        expect(exitCode(regraded)).toBe(1)
        expect(await result(run.runDir)).toEqual(before)
        expect(await stagings(run)).toEqual([])
      },
    )
  }

  it('refuses a run.json listing a task outside the approved tasks and backups', async () => {
    const runDir = join(root, 'runs', 'hand-made')
    await mkdir(runDir, { recursive: true })
    for (const id of ['../../escape', 'cmub-001', null]) {
      await writeFile(
        join(runDir, 'run.json'),
        JSON.stringify({
          stamp: 'hand-made',
          startedAt: new Date(0).toISOString(),
          tasks: [TASKS[0], { ...TASKS[1], id }],
          settings,
        }),
      )
      await expect(
        gradeRun(
          { runDir, judge: settings.judge, maxUsd: 1 },
          { models: bench().models, grade, log: () => {} },
        ),
      ).rejects.toThrow(
        `${join(runDir, 'run.json')} lists task ${JSON.stringify(id)}, which is not an approved task or backup; grade reads only those`,
      )
    }
    // Refused before any task: nothing graded, nothing written, and the lock released.
    expect(existsSync(join(runDir, 'scores.csv'))).toBe(false)
    expect(existsSync(join(runDir, TASKS[0]?.id ?? ''))).toBe(false)
    expect(await lockFiles({ runDir })).toEqual([])
  })

  it('needs run.json to know a folder is a run, and puts no lock in one that is not', async () => {
    await expect(
      gradeRun(
        { runDir: root, judge: settings.judge, maxUsd: 1 },
        { models: bench().models, grade, log: () => {} },
      ),
    ).rejects.toThrow('has no run.json')
    expect(await lockFiles({ runDir: root })).toEqual([])
  })

  it('loads neither the attempt side nor pi-durable', () => {
    const child = spawnSync(
      process.execPath,
      [
        '-e',
        "await import('./src/grade-run'); console.log(JSON.stringify(Object.keys(require.cache)))",
      ],
      { cwd: PACKAGE, encoding: 'utf8' },
    )
    expect(child.status).toBe(0)
    const loaded = JSON.parse(child.stdout) as string[]
    expect(loaded.some((path) => path.includes('src/grade-run.ts'))).toBe(true)
    for (const path of loaded) {
      expect(path).not.toContain('pi-durable')
      expect(path).not.toContain('src/attempt.ts')
      expect(path).not.toContain('src/agent.ts')
    }
  })
})

describe('the run folder’s lock', () => {
  it('lets one re-grade own a run at a time: others, started beside it or while it publishes, refuse before any paid call, and it publishes whole', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    // A re-grade that gets to publishing waits at its first rename until the gate opens.
    let openGate = () => {}
    const gate = new Promise<void>((resolve) => {
      openGate = resolve
    })
    let firstWaiting = () => {}
    const publishing = new Promise<void>((resolve) => {
      firstWaiting = resolve
    })
    let bothWaiting = () => {}
    const both = new Promise<'both re-grades got to publishing'>((resolve) => {
      bothWaiting = () => resolve('both re-grades got to publishing')
    })
    const waiting: number[] = []
    const graded = [0, 0, 0]
    const regrade = (index: number) =>
      gradeRun(
        // Three passes, so a published re-grade differs from the run's own verdicts.
        {
          runDir: run.runDir,
          judge: { ...settings.judge, passes: 3 },
          maxUsd: 1,
        },
        {
          models: bench().models,
          interrupts: quiet,
          log: () => {},
          grade: async (input) => {
            graded[index] = (graded[index] ?? 0) + 1
            return grade(input)
          },
          rename: async (from, to) => {
            if (!waiting.includes(index)) {
              waiting.push(index)
              if (waiting.length === 1) firstWaiting()
              if (waiting.length === 2) bothWaiting()
              await gate
            }
            await fsRename(from, to)
          },
        },
      )
    const inUse = {
      error: {
        name: 'RunLocked',
        message: expect.stringContaining(
          `${run.runDir} is in use by a \`grade\` (PID ${process.pid}, since `,
        ),
      },
    }
    const outcomes = [settle(regrade(0)), settle(regrade(1))]
    try {
      // With the gate shut, the first to settle can only be one that never got to publishing.
      const first = await Promise.race([
        ...outcomes.map((outcome, index) =>
          outcome.then((settled) => ({ index, ...settled })),
        ),
        both,
      ])
      expect(first).toMatchObject(inUse)
      const refused = typeof first === 'string' ? -1 : first.index
      const owner = 1 - refused
      // Refused before it read anything: it graded nothing, so it asked no judge.
      expect(graded[refused]).toBe(0)
      // The owner, paused inside its publish, still holds the run: a third re-grade refuses too.
      await publishing
      expect(waiting).toEqual([owner])
      expect(await settle(regrade(2))).toMatchObject(inUse)
      expect(graded[2]).toBe(0)
      openGate()
      expect(await outcomes[owner]).toMatchObject({
        value: { stoppedBy: null },
      })
    } finally {
      openGate()
      await Promise.all(outcomes)
    }
    // Published whole: every verdict, every sealed file and scores.csv is the owner's, three passes.
    const after = await result(run.runDir)
    expect(Object.keys(after).sort()).toEqual(Object.keys(before).sort())
    for (const [file, { ino }] of Object.entries(after))
      expect([file, ino]).not.toEqual([file, before[file]?.ino])
    for (const task of TASKS)
      expect(
        (await json<Verdict>(run.runDir, task.id, 'verdict.json')).judge
          ?.passes,
      ).toBe(3)
    expect(await stagings(run)).toEqual([])
    expect(await lockFiles(run)).toEqual([])
  })

  it('refuses a lock whose process is gone, naming the file and who left it, and leaves it until the user removes it', async () => {
    const run = await scoredRun()
    const before = await result(run.runDir)
    const lockFile = join(run.runDir, '.lock')
    const gone = deadPid()
    const left = lockText(gone, 'run')
    await writeFile(lockFile, left)
    const graded: string[] = []
    const regrade = () =>
      gradeRun(
        { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
        {
          models: bench().models,
          interrupts: quiet,
          log: () => {},
          grade: async (input) => {
            graded.push(input.taskId)
            return grade(input)
          },
        },
      )
    await expect(regrade()).rejects.toMatchObject({
      name: 'RunLocked',
      message: `${lockFile} was left by a \`run\` (PID ${gone}, since 2026-12-02T09:30:00.000Z) that is no longer running. If no \`run\` or \`grade\` is using ${run.runDir}, remove ${lockFile} and try again.`,
    })
    // Refused before any paid call; the lock is just as it was, and nothing else changed.
    expect(graded).toEqual([])
    expect(await readFile(lockFile, 'utf8')).toBe(left)
    expect(await lockFiles(run)).toEqual(['.lock'])
    expect(await stagings(run)).toEqual([])
    expect(await result(run.runDir)).toEqual(before)
    // Removed by hand, as the message says: the next re-grade owns the run, and lets it go at the end.
    await rm(lockFile)
    expect((await regrade()).stoppedBy).toBeNull()
    expect(graded).toEqual(['cmub-042', 'cmub-020'])
    expect(await lockFiles(run)).toEqual([])
  })

  it(
    'lets one of six processes racing for a free lock own the run folder, and refuses the other five',
    async () => {
      const runDir = await bareRun()
      const lines = await race(runDir, 6)
      const owners = lines.filter((line) => line.startsWith('owner '))
      expect(owners).toHaveLength(1)
      const pid = owners[0]?.slice('owner '.length)
      const refused = lines.filter((line) => !line.startsWith('owner '))
      expect(refused).toHaveLength(5)
      for (const line of refused)
        expect(line).toStartWith(
          `RunLocked: ${runDir} is in use by a \`grade\` (PID ${pid}, since `,
        )
      expect(await lockFiles({ runDir })).toEqual([])
    },
    RACE_TIMEOUT_MS,
  )

  it(
    'refuses all six processes racing for a lock whose process is gone, and leaves that lock as it was',
    async () => {
      const runDir = await bareRun()
      const lockFile = join(runDir, '.lock')
      const gone = deadPid()
      const left = lockText(gone, 'grade')
      await writeFile(lockFile, left)
      const lines = await race(runDir, 6)
      expect(lines).toEqual(
        Array(6).fill(
          `RunLocked: ${lockFile} was left by a \`grade\` (PID ${gone}, since 2026-12-02T09:30:00.000Z) that is no longer running. If no \`run\` or \`grade\` is using ${runDir}, remove ${lockFile} and try again.`,
        ),
      )
      expect(await readFile(lockFile, 'utf8')).toBe(left)
      expect(await lockFiles({ runDir })).toEqual(['.lock'])
    },
    RACE_TIMEOUT_MS,
  )

  it('refuses a lock a live process holds, another user’s included, or one naming no process, and leaves it as it was', async () => {
    const run = await scoredRun()
    const lockFile = join(run.runDir, '.lock')
    for (const [text, says] of [
      // PID 1 is alive, and not this user's: probing it is refused with EPERM.
      [
        lockText(1, 'run'),
        `${run.runDir} is in use by a \`run\` (PID 1, since 2026-12-02T09:30:00.000Z)`,
      ],
      ['', `${lockFile} holds no PID`],
    ] as const) {
      await writeFile(lockFile, text)
      const graded: string[] = []
      await expect(
        gradeRun(
          { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
          {
            models: bench().models,
            interrupts: quiet,
            log: () => {},
            grade: async (input) => {
              graded.push(input.taskId)
              return grade(input)
            },
          },
        ),
      ).rejects.toThrow(says)
      expect(graded).toEqual([])
      expect(await readFile(lockFile, 'utf8')).toBe(text)
      expect(await stagings(run)).toEqual([])
    }
  })
})
