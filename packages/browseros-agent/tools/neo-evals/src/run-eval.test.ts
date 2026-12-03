import { afterEach, beforeEach, describe, expect, it, spyOn } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import {
  mkdir,
  mkdtemp,
  open,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type Clock, systemClock } from './attempt'
import {
  FIXTURE_PINS,
  FIXTURE_RUBRIC,
  placeRelease,
  releaseFiles,
} from './grader/fixtures/release'
import { gradeAgainst } from './grader/grade'
import { loadRelease } from './odysseys'
import {
  type Grader,
  gradeRun,
  type InterruptSource,
  readRunManifest,
  runEval,
} from './run-eval'
import {
  bench,
  json,
  quiet,
  settings,
  statuses,
  TASKS,
} from './testing/run-bench'
import type { AttemptRecord, Verdict } from './types'

const PACKAGE = join(import.meta.dir, '..')

/** C's fixture release, with its one task's rubric (R1–R4) under both of the bench's task ids. */
async function twoTaskRelease(root: string) {
  await placeRelease(
    root,
    releaseFiles({
      'odysseys2-tasks.json': JSON.stringify({
        name: 'Fixture',
        version: 'test',
        tasks: TASKS.map((task) => ({
          id: task.id,
          title: task.title,
          category: 'shopping',
          start_url: task.startUrl,
          instruction: task.instruction,
          rubric: FIXTURE_RUBRIC,
        })),
      }),
    }),
  )
  return loadRelease(FIXTURE_PINS, root)
}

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

let root = ''
let grade: Grader
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-run-'))
  const release = await twoTaskRelease(join(root, 'benchmarks'))
  grade = (input) => gradeAgainst(release, input)
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

describe('runEval', () => {
  it('grades each task only after its Neo is removed, then writes scores.csv', async () => {
    const { models, startNeo, events } = bench()
    const lines: string[] = []
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: (line) => lines.push(line),
      },
    )
    expect(events).toEqual([
      'start:cmub-042',
      'evidence:cmub-042',
      'stop:cmub-042',
      'judge:cmub-042',
      'start:cmub-020',
      'evidence:cmub-020',
      'stop:cmub-020',
      'judge:cmub-020',
    ])
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'scored'],
    ])
    expect(summary.stoppedBy).toBeNull()
    for (const task of TASKS) {
      const attempt = await json<AttemptRecord>(
        summary.runDir,
        task.id,
        'attempt.json',
      )
      expect(attempt).toMatchObject({ reason: 'answered', neoRemoved: true })
      expect(
        (await json<Verdict>(summary.runDir, task.id, 'verdict.json')).status,
      ).toBe('scored')
    }
    const csv = await readFile(join(summary.runDir, 'scores.csv'), 'utf8')
    expect(csv).toContain('cmub-042')
    expect(csv).toContain('cmub-020')
    const manifest = await readRunManifest(summary.runDir)
    expect(manifest.tasks).toEqual(TASKS)
    expect(manifest.settings).toEqual(settings)
    expect(lines).toContain(summary.summary)
  })

  it('keeps a grader error out of verdict.json, and seals the whole of it', async () => {
    const { models, startNeo } = bench()
    const summary = await runEval(
      { tasks: TASKS.slice(0, 1), settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade: async () => {
          throw new TypeError('rubric R2 quoted: SECRET-RUBRIC-TEXT')
        },
        log: () => {},
      },
    )
    const verdict = await json<Verdict>(
      summary.runDir,
      'cmub-042',
      'verdict.json',
    )
    expect(verdict).toMatchObject({
      status: 'incomplete:judge_error',
      notes: [
        'the grader failed (TypeError); the full error is in .sealed/cmub-042/grade-error.txt',
      ],
    })
    expect(JSON.stringify(verdict)).not.toContain('SECRET-RUBRIC-TEXT')
    expect(
      await readFile(join(summary.runDir, 'scores.csv'), 'utf8'),
    ).not.toContain('SECRET-RUBRIC-TEXT')
    const sealed = join(summary.runDir, '.sealed')
    const file = join(sealed, 'cmub-042', 'grade-error.txt')
    expect(await readFile(file, 'utf8')).toStartWith(
      'TypeError: rubric R2 quoted: SECRET-RUBRIC-TEXT\n',
    )
    expect((await stat(file)).mode & 0o777).toBe(0o600)
    expect((await stat(join(sealed, 'cmub-042'))).mode & 0o777).toBe(0o700)
    expect((await stat(sealed)).mode & 0o777).toBe(0o700)
  })

  it('claims a fresh run folder, taking a new stamp when its first one is taken', async () => {
    const runs = join(root, 'runs')
    const taken = join(runs, '20261202-093000-aaaa')
    await mkdir(taken, { recursive: true })
    await writeFile(join(taken, 'run.json'), 'another run’s manifest')
    const uuid = spyOn(crypto, 'randomUUID')
      .mockReturnValueOnce('aaaa0000-0000-4000-8000-000000000000')
      .mockReturnValueOnce('bbbb0000-0000-4000-8000-000000000000')
    try {
      const { models, startNeo } = bench()
      const summary = await runEval(
        { tasks: [], settings, runsRoot: runs },
        {
          models,
          startNeo,
          clock: { ...systemClock, now: () => Date.UTC(2026, 11, 2, 9, 30) },
          interrupts: quiet,
          grade,
          log: () => {},
        },
      )
      expect(summary.runDir).toBe(join(runs, '20261202-093000-bbbb'))
      expect(await readFile(join(taken, 'run.json'), 'utf8')).toBe(
        'another run’s manifest',
      )
      expect((await readRunManifest(summary.runDir)).stamp).toBe(
        '20261202-093000-bbbb',
      )
    } finally {
      uuid.mockRestore()
    }
  })

  it('scores a seeded leak 0 without asking the judge', async () => {
    const { models, startNeo, events } = bench({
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
    const summary = await runEval(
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
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'invalid_leak'],
      ['cmub-020', 'scored'],
    ])
    expect(summary.verdicts[0]?.finalScore).toBe(0)
    expect(events).not.toContain('judge:cmub-042')
  })

  it('stops at a spend-cap refusal: the refused call is never sent, the rest are not run', async () => {
    // An agent call's worst case is its whole 100,000-token window at $1/M plus 1,000 output
    // tokens at $10/M: $0.11, past the $0.05 cap. So the first call is refused before it is sent.
    const { faux, models, startNeo, events } = bench({
      agentCost: { input: 1, output: 10, cacheRead: 0, cacheWrite: 0 },
    })
    const summary = await runEval(
      {
        tasks: TASKS,
        settings: { ...settings, maxUsd: 0.05 },
        runsRoot: join(root, 'runs'),
      },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(faux.state.callCount).toBe(0)
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:spend_cap'],
      ['cmub-020', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('spend_cap')
    expect(events).toEqual([
      'start:cmub-042',
      'evidence:cmub-042',
      'stop:cmub-042',
    ])
    const csv = await readFile(join(summary.runDir, 'scores.csv'), 'utf8')
    expect(csv).toContain('not_run')
  })

  it('stops on Ctrl-C after removing the current Neo; a second Ctrl-C still waits', async () => {
    let press = () => {}
    const interrupts: InterruptSource = (onInterrupt) => {
      press = onInterrupt
      return () => {
        press = () => {}
      }
    }
    const { models, startNeo, events } = bench({
      scripts: { 'cmub-042': 'loop' },
      neo: () => ({
        reply: (request) => {
          if (request.step === 2) {
            press()
            press()
          }
          return {}
        },
      }),
    })
    const lines: string[] = []
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts,
        grade,
        log: (line) => lines.push(line),
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:interrupted'],
      ['cmub-020', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('interrupted')
    expect(events).toEqual([
      'start:cmub-042',
      'evidence:cmub-042',
      'stop:cmub-042',
    ])
    expect(
      lines.some((line) => line.startsWith('Ctrl-C: stopping the run')),
    ).toBe(true)
    expect(lines.some((line) => line.startsWith('Still removing Neo'))).toBe(
      true,
    )
  })

  it('records Ctrl-C in the only task, which has no next task to notice it', async () => {
    let press = () => {}
    const interrupts: InterruptSource = (onInterrupt) => {
      press = onInterrupt
      return () => {}
    }
    const { models, startNeo } = bench({
      scripts: { 'cmub-042': 'loop' },
      neo: () => ({
        reply: (request) => {
          if (request.step === 2) press()
          return {}
        },
      }),
    })
    const summary = await runEval(
      { tasks: TASKS.slice(0, 1), settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts,
        grade,
        log: () => {},
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:interrupted'],
    ])
    expect(summary.stoppedBy).toBe('interrupted')
  })

  it('records Ctrl-C that lands while the last task is graded', async () => {
    let press = () => {}
    const interrupts: InterruptSource = (onInterrupt) => {
      press = onInterrupt
      return () => {}
    }
    const { models, startNeo } = bench()
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts,
        grade: async (input) => {
          if (input.taskId === 'cmub-020') press()
          return grade(input)
        },
        log: () => {},
      },
    )
    // The grading in progress finishes; nothing was left to stop, yet the user did stop the run.
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'scored'],
    ])
    expect(summary.stoppedBy).toBe('interrupted')
  })

  it('grades a task the time limit ended, on the evidence it left', async () => {
    let fire = () => {}
    const clock: Clock = {
      now: () => Date.now(),
      timer(_ms, callback) {
        fire = callback
        return () => {
          fire = () => {}
        }
      },
    }
    const { models, startNeo, events } = bench({
      scripts: { 'cmub-042': 'loop' },
      neo: (taskId) => ({
        reply: (request) => {
          if (taskId === 'cmub-042' && request.step === 3) fire()
          return {}
        },
      }),
    })
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      { models, startNeo, clock, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'scored:time_limit'],
      ['cmub-020', 'scored'],
    ])
    expect(events).toContain('judge:cmub-042')
  })

  it('stops ungraded when a Neo cannot be removed', async () => {
    const { models, startNeo, events } = bench({
      neo: () => ({ downFromStep: 0, stopFails: true }),
    })
    const summary = await runEval(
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
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:neo_down'],
      ['cmub-020', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('neo_not_removed')
    expect(summary.verdicts[0]?.notes[0]).toBe(
      'Neo was not removed, so the task was not graded: run `cleanup`, then run it again with --tasks cmub-042',
    )
    expect(events.filter((event) => event.startsWith('judge:'))).toEqual([])

    // A re-grade cannot grade it either: attempt.json still says Neo was not removed.
    const regraded = await gradeRun(
      { runDir: summary.runDir, judge: settings.judge, maxUsd: 1 },
      { models, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual(statuses(summary.verdicts))
    expect(events.filter((event) => event.startsWith('judge:'))).toEqual([])
  })

  it('stops, and says to run cleanup, when a failed start left part of its Neo behind', async () => {
    const { models, startNeo, events } = bench({
      neo: (taskId) => (taskId === 'cmub-042' ? { leftBehind: true } : {}),
    })
    const lines: string[] = []
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: (line) => lines.push(line),
      },
    )
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:neo_down'],
      ['cmub-020', 'not_run'],
    ])
    expect(summary.stoppedBy).toBe('neo_not_removed')
    expect(summary.verdicts[0]?.attempt).toMatchObject({
      neoRemoved: false,
      detail:
        'NeoLeftBehindError: start-up of cmub-042 failed, and its container could not be removed',
    })
    expect(events).toEqual(['start:cmub-042'])
    expect(lines).toContain(
      'cmub-042: Neo was not removed, so the task was not graded: run `cleanup`, then run it again with --tasks cmub-042',
    )
  })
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

  it('publishes a re-grade only once every task is graded', async () => {
    const run = await scoredRun()
    const verdictFile = join(run.runDir, 'cmub-042', 'verdict.json')
    const sealedFile = join(run.runDir, '.sealed', 'cmub-042', 'rubric.json')
    const inodes = async () => ({
      verdict: (await stat(verdictFile)).ino,
      sealed: (await stat(sealedFile)).ino,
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
    expect(await stagings(run)).toEqual([])
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'scored'],
      ['cmub-020', 'scored'],
    ])
  })

  it('drops a re-grade stopped by Ctrl-C, keeping the earlier results whole', async () => {
    const run = await scoredRun()
    const files = [
      'cmub-042/verdict.json',
      'cmub-020/verdict.json',
      'scores.csv',
      '.sealed/cmub-042/judge-verdict.json',
    ].map((file) => join(run.runDir, file))
    const snapshot = () =>
      Promise.all(
        files.map(async (file) => ({
          text: await readFile(file, 'utf8'),
          ino: (await stat(file)).ino,
        })),
      )
    const before = await snapshot()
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
    expect(await snapshot()).toEqual(before)
    expect(await stagings(run)).toEqual([])
    expect(lines).toContain(
      'stopped by Ctrl-C: nothing was published; the earlier verdicts and scores.csv stand',
    )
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

  it('still sends every attempt to the grader after a refusal: a leak needs no judge call', async () => {
    const first = bench({
      neo: (taskId) =>
        taskId === 'cmub-020'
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
      ['cmub-042', 'scored'],
      ['cmub-020', 'invalid_leak'],
    ])

    // A priced judge whose output cap alone (64,000 tokens at $10/M, $0.64) is far past a $0.01
    // cap: the budget refuses its call before it is sent.
    const again = bench({
      judgeCost: { input: 1, output: 10, cacheRead: 0.1, cacheWrite: 2 },
    })
    const regraded = await gradeRun(
      { runDir: run.runDir, judge: settings.judge, maxUsd: 0.01 },
      { models: again.models, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual([
      ['cmub-042', 'incomplete:spend_cap'],
      ['cmub-020', 'invalid_leak'],
    ])
    expect(regraded.verdicts[1]?.leak?.leaked).toBe(true)
    expect(regraded.stoppedBy).toBe('spend_cap')
    expect(again.events).toEqual([])
  })

  it('gives an unreadable attempt.json a row with a note, and re-grades the other tasks', async () => {
    const first = bench()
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
    const damaged = join(run.runDir, 'cmub-042')
    await writeFile(join(damaged, 'attempt.json'), '{"taskId": "fix-0')
    const oldVerdict = await readFile(join(damaged, 'verdict.json'), 'utf8')
    const reader = await open(join(damaged, 'verdict.json'), 'r')
    const again = bench()
    try {
      const regraded = await gradeRun(
        { runDir: run.runDir, judge: settings.judge, maxUsd: 1 },
        { models: again.models, grade, log: () => {} },
      )
      expect(statuses(regraded.verdicts)).toEqual([
        ['cmub-042', 'incomplete:records_missing'],
        ['cmub-020', 'scored'],
      ])
      const note = regraded.verdicts[0]?.notes[0] ?? ''
      expect(note).toStartWith('attempt.json could not be read (SyntaxError: ')
      expect(note).toEndWith(
        'so the task was not graded; run it again with --tasks cmub-042',
      )
      // verdict.json was replaced by rename: a reader of the old one still has all of it.
      expect(await reader.readFile('utf8')).toBe(oldVerdict)
    } finally {
      await reader.close()
    }
    expect((await json<Verdict>(damaged, 'verdict.json')).status).toBe(
      'incomplete:records_missing',
    )
    expect(again.events).toEqual(['judge:'])
  })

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
    // Refused before any task: nothing graded, nothing written.
    expect(existsSync(join(runDir, 'scores.csv'))).toBe(false)
    expect(existsSync(join(runDir, TASKS[0]?.id ?? ''))).toBe(false)
  })

  it('needs run.json to know a folder is a run', async () => {
    await expect(
      gradeRun(
        { runDir: root, judge: settings.judge, maxUsd: 1 },
        { models: bench().models, grade, log: () => {} },
      ),
    ).rejects.toThrow('has no run.json')
  })

  it('loads neither the attempt side nor pi-durable', () => {
    const child = spawnSync(
      process.execPath,
      [
        '-e',
        "await import('./src/run-eval'); console.log(JSON.stringify(Object.keys(require.cache)))",
      ],
      { cwd: PACKAGE, encoding: 'utf8' },
    )
    expect(child.status).toBe(0)
    const loaded = JSON.parse(child.stdout) as string[]
    expect(loaded.some((path) => path.includes('src/run-eval.ts'))).toBe(true)
    for (const path of loaded) {
      expect(path).not.toContain('pi-durable')
      expect(path).not.toContain('src/attempt.ts')
      expect(path).not.toContain('src/agent.ts')
    }
  })
})
