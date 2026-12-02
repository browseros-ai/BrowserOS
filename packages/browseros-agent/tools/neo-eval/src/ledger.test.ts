import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { BudgetExceeded, Ledger } from './ledger'

const usage = {
  inputTokens: 1000,
  cachedInputTokens: 0,
  outputTokens: 100,
  reasoningTokens: 0,
}
let dir = ''
let path = ''

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'neo-eval-ledger-'))
  path = join(dir, 'ledger.jsonl')
})

afterEach(async () => {
  await rm(dir, { recursive: true, force: true })
})

describe('Ledger', () => {
  test('a charge replaces its reservation with the actual cost', async () => {
    const ledger = await Ledger.open(path, { capUsd: 10, maxRuns: 2 })
    const reservation = await ledger.reserve(4, { model: 'm', purpose: 'turn' })
    expect(ledger.spentUsd()).toBe(4)
    await ledger.charge(reservation, {
      provider: 'openai',
      usage,
      usd: 0.25,
      latencyMs: 10,
    })
    expect(ledger.spentUsd()).toBeCloseTo(0.25)
  })

  test('refuses a call whose worst case would cross the cap, before it starts', async () => {
    const ledger = await Ledger.open(path, { capUsd: 1, maxRuns: 2 })
    const first = await ledger.reserve(0.6, { model: 'm', purpose: 'turn' })
    await ledger.charge(first, {
      provider: 'openai',
      usage,
      usd: 0.6,
      latencyMs: 1,
    })
    await expect(
      ledger.reserve(0.5, { model: 'm', purpose: 'turn' }),
    ).rejects.toBeInstanceOf(BudgetExceeded)
    // Exactly reaching the cap is allowed.
    await ledger.reserve(0.4, { model: 'm', purpose: 'turn' })
    expect(ledger.spentUsd()).toBeCloseTo(1)
  })

  test('a reservation never settled (a crash mid-call) stays counted at its worst case', async () => {
    const first = await Ledger.open(path, { capUsd: 5, maxRuns: 2 })
    await first.reserve(3, { model: 'm', purpose: 'turn' })
    const reopened = await Ledger.open(path, { capUsd: 5, maxRuns: 2 })
    expect(reopened.spentUsd()).toBe(3)
    await expect(
      reopened.reserve(2.5, { model: 'm', purpose: 'turn' }),
    ).rejects.toBeInstanceOf(BudgetExceeded)
  })

  test('a released reservation costs nothing', async () => {
    const ledger = await Ledger.open(path, { capUsd: 5, maxRuns: 2 })
    const reservation = await ledger.reserve(3, { model: 'm', purpose: 'turn' })
    await ledger.release(reservation, 'HTTP 400')
    expect(ledger.spentUsd()).toBe(0)
  })

  test('sees spending by another invocation sharing the file', async () => {
    const a = await Ledger.open(path, { capUsd: 2, maxRuns: 5 })
    const b = await Ledger.open(path, { capUsd: 2, maxRuns: 5 })
    const reservation = await a.reserve(1.5, { model: 'm', purpose: 'turn' })
    await a.charge(reservation, {
      provider: 'openai',
      usage,
      usd: 1.5,
      latencyMs: 1,
    })
    await expect(
      b.reserve(1, { model: 'm', purpose: 'turn' }),
    ).rejects.toBeInstanceOf(BudgetExceeded)
  })

  test('the run cap counts attempts across invocations', async () => {
    const attempt = (n: number) => ({
      execId: `e${n}`,
      task: 't',
      arm: 'on',
      model: 'm',
      runDir: dir,
    })
    const a = await Ledger.open(path, { capUsd: 10, maxRuns: 2 })
    await a.startAttempt(attempt(1))
    const b = await Ledger.open(path, { capUsd: 10, maxRuns: 2 })
    await b.startAttempt(attempt(2))
    expect(b.attemptsStarted()).toBe(2)
    await expect(b.startAttempt(attempt(3))).rejects.toBeInstanceOf(
      BudgetExceeded,
    )
  })

  test('two invocations reserving at once cannot both pass the cap', async () => {
    const a = await Ledger.open(path, { capUsd: 1, maxRuns: 5 })
    const b = await Ledger.open(path, { capUsd: 1, maxRuns: 5 })
    const results = await Promise.allSettled([
      a.reserve(0.6, { model: 'm', purpose: 'turn' }),
      b.reserve(0.6, { model: 'm', purpose: 'turn' }),
    ])
    expect(results.filter((r) => r.status === 'fulfilled')).toHaveLength(1)
    const refused = results.find((r) => r.status === 'rejected')
    expect((refused as PromiseRejectedResult).reason).toBeInstanceOf(
      BudgetExceeded,
    )
    const reopened = await Ledger.open(path, { capUsd: 1, maxRuns: 5 })
    expect(reopened.spentUsd()).toBeCloseTo(0.6)
  })

  test('two invocations starting runs at once cannot both pass the run cap', async () => {
    const attempt = (n: number) => ({
      execId: `e${n}`,
      task: 't',
      arm: 'on',
      model: 'm',
      runDir: dir,
    })
    const a = await Ledger.open(path, { capUsd: 10, maxRuns: 1 })
    const b = await Ledger.open(path, { capUsd: 10, maxRuns: 1 })
    const results = await Promise.allSettled([
      a.startAttempt(attempt(1)),
      b.startAttempt(attempt(2)),
    ])
    expect(results.filter((r) => r.status === 'fulfilled')).toHaveLength(1)
    const reopened = await Ledger.open(path, { capUsd: 10, maxRuns: 1 })
    expect(reopened.attemptsStarted()).toBe(1)
  })

  test('takes over a lock whose holder has died', async () => {
    const gone = Bun.spawn(['true'])
    await gone.exited
    await writeFile(`${path}.lock`, `${gone.pid}\n`)
    const ledger = await Ledger.open(path, { capUsd: 1, maxRuns: 1 })
    await ledger.reserve(0.1, { model: 'm', purpose: 'turn' })
    expect(await Bun.file(`${path}.lock`).exists()).toBe(false)
  })

  test('refuses to spend while a live invocation keeps the lock', async () => {
    await writeFile(`${path}.lock`, `${process.pid}\n`)
    const ledger = await Ledger.open(
      path,
      { capUsd: 1, maxRuns: 1 },
      { lockWaitMs: 100 },
    )
    await expect(
      ledger.reserve(0.1, { model: 'm', purpose: 'turn' }),
    ).rejects.toThrow(/locked/)
    expect(ledger.spentUsd()).toBe(0)
  })

  test('a zero cap refuses every paid call', async () => {
    const ledger = await Ledger.open(path, { capUsd: 0, maxRuns: 0 })
    await expect(
      ledger.reserve(0.0001, { model: 'm', purpose: 'turn' }),
    ).rejects.toBeInstanceOf(BudgetExceeded)
  })

  test('a damaged ledger stops spending instead of guessing', async () => {
    await writeFile(path, '{"kind":"reserve"\n')
    await expect(Ledger.open(path, { capUsd: 5, maxRuns: 1 })).rejects.toThrow(
      /not JSON/,
    )
  })

  test('writes one JSON line per entry, with usage', async () => {
    const ledger = await Ledger.open(path, { capUsd: 5, maxRuns: 1 })
    const reservation = await ledger.reserve(1, {
      model: 'm',
      purpose: 'judge',
    })
    await ledger.charge(reservation, {
      provider: 'openai',
      usage,
      usd: 0.01,
      latencyMs: 5,
      responseId: 'resp_1',
    })
    const lines = (await readFile(path, 'utf8'))
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line))
    expect(lines.map((line) => line.kind)).toEqual(['reserve', 'charge'])
    expect(lines[1].usage.inputTokens).toBe(1000)
    expect(lines[1].purpose).toBe('judge')
  })
})
