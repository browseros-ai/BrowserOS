import { afterEach, beforeEach, describe, expect, it, spyOn } from 'bun:test'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { type Clock, systemClock } from './attempt'
import { gradeRun, readRunManifest } from './grade-run'
import { FIXTURE_PINS } from './grader/fixtures/release'
import { gradeAgainst } from './grader/grade'
import type { InterruptSource } from './invocation'
import { loadRelease } from './odysseys'
import { JEV_REFUSED } from './preflight'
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
import type { AttemptRecord, StartNeo, Verdict } from './types'

let root = ''
let grade: Grader
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-run-'))
  const benchmarks = join(root, 'benchmarks')
  await placeBenchRelease(benchmarks)
  const release = await loadRelease(FIXTURE_PINS, benchmarks)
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
      expect(attempt).toMatchObject({
        reason: 'answered',
        neoRemoved: true,
        repliesKept: true,
      })
      // The record holds the count of the replies.jsonl beside it, as the grader reads the file.
      const replies = await readFile(
        join(summary.runDir, task.id, 'replies.jsonl'),
        'utf8',
      )
      expect(attempt.replyLines).toBe(
        replies.split('\n').filter((line) => line.trim() !== '').length,
      )
      expect(attempt.replyLines).toBeGreaterThan(0)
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

  it('goes on past a task whose replies.jsonl cannot be read: no count for it, the next task runs, and scores.csv is written', async () => {
    const { models, startNeo, events } = bench()
    // Once the first task's Neo is gone, a folder takes its replies.jsonl's place: reading it fails
    // with EISDIR, as root too, just before attempt.json counts it.
    const breaking: StartNeo = async (options) => {
      const neo = await startNeo(options)
      if (options.taskId !== 'cmub-042') return neo
      let taskDir = ''
      return {
        ...neo,
        async collectEvidence(dir) {
          taskDir = dir
          return neo.collectEvidence(dir)
        },
        async stop() {
          await neo.stop()
          if (taskDir === '')
            throw new Error('Neo stopped before its evidence was read')
          await rm(join(taskDir, 'replies.jsonl'))
          await mkdir(join(taskDir, 'replies.jsonl'))
        },
      }
    }
    const summary = await runEval(
      { tasks: TASKS, settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo: breaking,
        clock: systemClock,
        interrupts: quiet,
        grade,
        log: () => {},
      },
    )
    expect(
      await json<AttemptRecord>(summary.runDir, 'cmub-042', 'attempt.json'),
    ).toMatchObject({
      reason: 'answered',
      neoRemoved: true,
      repliesKept: true,
      replyLines: null,
    })
    // Records with no count are incomplete, settled without a judge call; the next task is scored.
    expect(statuses(summary.verdicts)).toEqual([
      ['cmub-042', 'incomplete:records_missing'],
      ['cmub-020', 'scored'],
    ])
    expect(events).not.toContain('judge:cmub-042')
    expect(summary.stoppedBy).toBeNull()
    expect(existsSync(join(summary.runDir, 'scores.csv'))).toBe(true)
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

  it('holds its run folder until it ends: a grade pointed at the run meanwhile refuses', async () => {
    const { models, startNeo } = bench()
    let meanwhile: unknown = 'never tried'
    const summary = await runEval(
      { tasks: TASKS.slice(0, 1), settings, runsRoot: join(root, 'runs') },
      {
        models,
        startNeo,
        clock: systemClock,
        interrupts: quiet,
        log: () => {},
        grade: async (input) => {
          meanwhile = await gradeRun(
            {
              runDir: dirname(input.attemptDir),
              judge: settings.judge,
              maxUsd: 1,
            },
            { models: bench().models, interrupts: quiet, grade, log: () => {} },
          ).catch((error: unknown) => error)
          return grade(input)
        },
      },
    )
    expect(meanwhile).toMatchObject({
      name: 'RunLocked',
      message: expect.stringContaining(
        `${summary.runDir} is in use by a \`run\` (PID ${process.pid}, since `,
      ),
    })
    expect(statuses(summary.verdicts)).toEqual([['cmub-042', 'scored']])
    // Released with the run's end, so a grade now goes ahead.
    expect(existsSync(join(summary.runDir, '.lock'))).toBe(false)
    const regraded = await gradeRun(
      { runDir: summary.runDir, judge: settings.judge, maxUsd: 1 },
      { models: bench().models, interrupts: quiet, grade, log: () => {} },
    )
    expect(statuses(regraded.verdicts)).toEqual([['cmub-042', 'scored']])
  })

  it('refuses Jev with preflight’s message before it makes the run folder, starts a Neo or calls a model', async () => {
    const { faux, models, startNeo, events } = bench()
    const runs = join(root, 'runs')
    await expect(
      runEval(
        { tasks: TASKS, settings: { ...settings, jev: true }, runsRoot: runs },
        {
          models,
          startNeo,
          clock: systemClock,
          interrupts: quiet,
          grade,
          log: () => {},
        },
      ),
    ).rejects.toThrow(JEV_REFUSED)
    expect(events).toEqual([])
    expect(faux.state.callCount).toBe(0)
    expect(existsSync(runs)).toBe(false)
  })
})
