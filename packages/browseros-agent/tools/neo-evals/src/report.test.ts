import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { mkdtemp, open, readdir, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { writeScores } from './report'
import { DEFAULTS, type RunSettings, type Verdict } from './types'

const SETTINGS: RunSettings = { ...DEFAULTS, image: 'neo-sdk:fixture' }

let runDir: string
beforeEach(async () => {
  runDir = await mkdtemp(join(tmpdir(), 'neo-evals-report-'))
})
afterEach(async () => {
  await rm(runDir, { recursive: true, force: true })
})

const JUDGED: Verdict['judge'] = {
  model: 'gpt-6.2-sol',
  effort: 'xhigh',
  passes: 1,
  promptSha256: 'fc10',
  infraError: false,
  piiPresent: false,
  rewardHackingSuspected: false,
}

function verdict(taskId: string, overrides: Partial<Verdict> = {}): Verdict {
  return {
    taskId,
    title: `Task ${taskId}`,
    status: 'scored',
    finalScore: 80,
    itemCredit: 80,
    zeroed: false,
    items: [],
    leak: { leaked: false, hits: [] },
    judge: JUDGED,
    usd: { agent: 1, judge: 0.5 },
    minutes: 12.3456,
    attempt: null,
    notes: [],
    ...overrides,
  }
}

const NO_SCORE = { finalScore: null, itemCredit: null, judge: null }
const NOT_RUN = verdict('cmub-051', {
  ...NO_SCORE,
  status: 'not_run',
  minutes: null,
  usd: { agent: 0, judge: 0 },
})
const LEAKED = verdict('cmub-020', {
  status: 'invalid_leak',
  finalScore: 0,
  itemCredit: 0,
  zeroed: true,
  judge: null,
  usd: { agent: 1, judge: 0 },
  notes: ['without the leak this would be incomplete:interrupted'],
})
const JUDGE_FAILED = verdict('cmub-088', {
  ...NO_SCORE,
  status: 'incomplete:judge_error',
  notes: ['the judge ran out of output tokens'],
})

async function report(...verdicts: Verdict[]) {
  const summary = await writeScores(runDir, verdicts, SETTINGS)
  const csv = await Bun.file(join(runDir, 'scores.csv')).text()
  return { summary, csv }
}

describe('scores.csv', () => {
  test('has the agreed header and one row per task, in order, with empty cells where there is no score', async () => {
    const { csv } = await report(
      verdict('cmub-042', { finalScore: 100 / 3, itemCredit: 100 / 3 }),
      LEAKED,
      JUDGE_FAILED,
      NOT_RUN,
    )
    expect(csv).toBe(
      [
        'task_id,title,model,final_score,item_credit,zeroed,minutes,status',
        'cmub-042,Task cmub-042,gpt-6.2-sol,33.3,33.3,0,12.35,scored',
        'cmub-020,Task cmub-020,gpt-6.2-sol,0.0,0.0,1,12.35,invalid_leak',
        'cmub-088,Task cmub-088,gpt-6.2-sol,,,,12.35,incomplete:judge_error',
        'cmub-051,Task cmub-051,gpt-6.2-sol,,,,,not_run',
        '',
      ].join('\n'),
    )
  })

  test('quotes a title that would break a row', async () => {
    const { csv } = await report(
      verdict('a', { title: 'Compare "fast", quiet\nkettles' }),
      verdict('b', { title: 'one\rreturn' }),
    )
    expect(csv).toContain('\na,"Compare ""fast"", quiet\nkettles",gpt-6.2-sol,')
    expect(csv).toContain('\nb,"one\rreturn",gpt-6.2-sol,')
  })

  test('is replaced whole: who opened the old one still reads all of it', async () => {
    const { csv: before } = await report(verdict('cmub-042'))
    const reader = await open(join(runDir, 'scores.csv'))
    try {
      const { csv } = await report(NOT_RUN)
      expect(csv).toContain('cmub-051')
      expect(await reader.readFile('utf8')).toBe(before)
    } finally {
      await reader.close()
    }
    expect(await readdir(runDir)).toEqual(['scores.csv'])
  })
})

describe('the summary', () => {
  test('takes the mean over scored and leaked tasks, and no others', async () => {
    const { summary } = await report(
      verdict('cmub-042', { finalScore: 100 }),
      verdict('cmub-022', { finalScore: 50, status: 'scored:turn_limit' }),
      LEAKED,
      JUDGE_FAILED,
      NOT_RUN,
    )
    expect(summary).toContain('Mean score 50.0 over 3 of 5 tasks')
  })

  test('names each task that is not plainly scored, with its status and why', async () => {
    const { summary } = await report(
      verdict('cmub-042'),
      verdict('cmub-022', { finalScore: 50, status: 'scored:turn_limit' }),
      LEAKED,
      JUDGE_FAILED,
      NOT_RUN,
    )
    const line = (task: string) =>
      summary.split('\n').find((each) => each.includes(task))
    expect(line('cmub-042')).toBeUndefined()
    expect(line('cmub-022')).toContain('scored:turn_limit')
    expect(line('cmub-022')).toContain('50.0')
    expect(line('cmub-020')).toContain('invalid_leak')
    expect(line('cmub-020')).toContain('would be incomplete:interrupted')
    expect(line('cmub-088')).toContain('incomplete:judge_error')
    expect(line('cmub-088')).toContain('the judge ran out of output tokens')
    expect(line('cmub-051')).toContain('not_run')
  })

  test('names a scored task the judge zeroed or blames on the infrastructure', async () => {
    const { summary } = await report(
      verdict('cmub-066', { finalScore: 0, zeroed: true }),
      verdict('cmub-056', { judge: { ...JUDGED, infraError: true } }),
    )
    expect(summary).toMatch(/cmub-066.*reward hacking/)
    expect(summary).toMatch(/cmub-056.*infrastructure/)
  })

  test('says so when no task has a score', async () => {
    const { summary } = await report(JUDGE_FAILED, NOT_RUN)
    expect(summary).toContain('No task has a score')
    expect(summary).not.toContain('NaN')
  })

  test('holds against the cap what this invocation spent, not what the run has on record', async () => {
    const verdicts = [
      verdict('cmub-042'),
      verdict('cmub-020', { usd: { agent: 2.25, judge: 0.75 } }),
      NOT_RUN,
    ]
    const record = 'Recorded in the run: agent $3.25, judge $1.25.'

    // A re-grade pays the judge again. An earlier invocation paid the agent.
    const regraded = await writeScores(runDir, verdicts, SETTINGS, 1.25)
    expect(regraded).toContain(
      `Spent by this invocation: $1.25 of its $50.00 cap.\n${record}`,
    )

    const { summary } = await report(...verdicts)
    expect(summary).toContain(record)
    expect(summary).not.toContain('Spent')
  })
})
