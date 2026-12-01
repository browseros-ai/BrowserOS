/**
 * The spend ledger: one append-only JSONL file shared by every invocation (default
 * `<cache>/ledger.jsonl`), so the hard dollar cap (`--budget-usd`) and the full-run cap
 * (`--max-runs`) count everything ever spent through it, across runs, not one run's share.
 *
 *   reserve(worst case) ──▶ provider call ──▶ charge(actual usage, same id)
 *                                     └─ failed before any usage ──▶ release(same id)
 *
 * A call is reserved at its worst-case cost before it starts and refused when that would cross the
 * cap, so the cap holds even if every call spends its full output allowance. A reserve with no
 * matching charge or release (the process died mid-call) stays counted at its worst case: the ledger
 * errs towards having spent more, never less. The file is re-read before each reservation, so a
 * second invocation's spending is seen too.
 */

import { appendFile, mkdir, readFile } from 'node:fs/promises'
import { dirname } from 'node:path'
import type { TokenUsage } from './pricing'

interface Base {
  id: string
  at: string
}

export type LedgerEntry =
  | (Base & {
      kind: 'reserve'
      usd: number
      model: string
      purpose: string
      runDir?: string
    })
  | (Base & {
      kind: 'charge'
      provider: string
      model: string
      purpose: string
      usage: TokenUsage
      usd: number
      latencyMs: number
      responseId?: string
      execId?: string
      runDir?: string
    })
  | (Base & { kind: 'release'; reason: string })
  | (Base & {
      kind: 'attempt'
      execId: string
      task: string
      arm: string
      model: string
      runDir: string
    })

/** A spend the ledger refused: the call or attempt was never started. */
export class BudgetExceeded extends Error {
  override readonly name = 'BudgetExceeded'
}

export interface Reservation {
  id: string
  usd: number
  model: string
  purpose: string
}

export class Ledger {
  private entries: LedgerEntry[] = []

  private constructor(
    readonly path: string,
    readonly capUsd: number,
    readonly maxRuns: number,
    private readonly now: () => Date,
  ) {}

  static async open(
    path: string,
    limits: { capUsd: number; maxRuns: number },
    now: () => Date = () => new Date(),
  ): Promise<Ledger> {
    if (!(limits.capUsd >= 0))
      throw new Error('neo-eval: --budget-usd must be >= 0')
    if (!(limits.maxRuns >= 0))
      throw new Error('neo-eval: --max-runs must be >= 0')
    await mkdir(dirname(path), { recursive: true })
    const ledger = new Ledger(path, limits.capUsd, limits.maxRuns, now)
    await ledger.refresh()
    return ledger
  }

  /** Dollars spent: every charge, plus every reserve never settled (counted at its worst case). */
  spentUsd(): number {
    const settled = new Set<string>()
    for (const entry of this.entries) {
      if (entry.kind === 'charge' || entry.kind === 'release')
        settled.add(entry.id)
    }
    let usd = 0
    for (const entry of this.entries) {
      if (entry.kind === 'charge') usd += entry.usd
      else if (entry.kind === 'reserve' && !settled.has(entry.id))
        usd += entry.usd
    }
    return usd
  }

  /** Paid full task runs started so far, across every invocation. */
  attemptsStarted(): number {
    return this.entries.filter((entry) => entry.kind === 'attempt').length
  }

  /** Every entry, for reports. */
  all(): readonly LedgerEntry[] {
    return this.entries
  }

  /** Reserves `usd` for one call, or throws `BudgetExceeded` when the cap would be crossed. */
  async reserve(
    usd: number,
    what: { model: string; purpose: string; runDir?: string },
  ): Promise<Reservation> {
    await this.refresh()
    const spent = this.spentUsd()
    if (spent + usd > this.capUsd + 1e-9) {
      throw new BudgetExceeded(
        `budget cap $${this.capUsd.toFixed(2)} reached: spent $${spent.toFixed(4)}, this ${what.purpose} call could cost up to $${usd.toFixed(4)}`,
      )
    }
    const reservation: Reservation = {
      id: crypto.randomUUID(),
      usd,
      model: what.model,
      purpose: what.purpose,
    }
    await this.append({
      kind: 'reserve',
      id: reservation.id,
      at: this.now().toISOString(),
      usd,
      model: what.model,
      purpose: what.purpose,
      ...(what.runDir ? { runDir: what.runDir } : {}),
    })
    return reservation
  }

  /** Settles a reservation with the provider's own usage numbers. */
  async charge(
    reservation: Reservation,
    call: {
      provider: string
      usage: TokenUsage
      usd: number
      latencyMs: number
      responseId?: string
      execId?: string
      runDir?: string
    },
  ): Promise<void> {
    await this.append({
      kind: 'charge',
      id: reservation.id,
      at: this.now().toISOString(),
      model: reservation.model,
      purpose: reservation.purpose,
      ...call,
    })
  }

  /** Settles a reservation whose call failed before the provider reported any usage. */
  async release(reservation: Reservation, reason: string): Promise<void> {
    await this.append({
      kind: 'release',
      id: reservation.id,
      at: this.now().toISOString(),
      reason,
    })
  }

  /** Records the start of one paid full task run, or throws when `maxRuns` are already used. */
  async startAttempt(attempt: {
    execId: string
    task: string
    arm: string
    model: string
    runDir: string
  }): Promise<void> {
    await this.refresh()
    const started = this.attemptsStarted()
    if (started >= this.maxRuns) {
      throw new BudgetExceeded(
        `run cap reached: ${started} of ${this.maxRuns} full task runs already started`,
      )
    }
    await this.append({
      kind: 'attempt',
      id: attempt.execId,
      at: this.now().toISOString(),
      ...attempt,
    })
  }

  private async refresh(): Promise<void> {
    let text = ''
    try {
      text = await readFile(this.path, 'utf8')
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error
    }
    this.entries = text
      .split('\n')
      .filter((line) => line.trim() !== '')
      .map((line, index) => {
        try {
          return JSON.parse(line) as LedgerEntry
        } catch {
          throw new Error(
            `neo-eval: ledger ${this.path} line ${index + 1} is not JSON; fix or move the file before spending more`,
          )
        }
      })
  }

  private async append(entry: LedgerEntry): Promise<void> {
    await appendFile(this.path, `${JSON.stringify(entry)}\n`, { mode: 0o600 })
    this.entries.push(entry)
  }
}
