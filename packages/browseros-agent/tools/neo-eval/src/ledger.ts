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
 * errs towards having spent more, never less.
 *
 * Invocations may share the file at the same time: every check-and-append holds `<ledger>.lock` and
 * re-reads the file inside it, so a second invocation's spending is seen before anything is approved,
 * and two cannot both spend the same remaining balance.
 */

import {
  appendFile,
  type FileHandle,
  link,
  mkdir,
  open,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import { dirname } from 'node:path'
import type { TokenUsage } from './pricing'

/** How long one check-and-append waits for another invocation's before giving up. */
const LOCK_WAIT_MS = 30_000
const LOCK_POLL_MS = 20
/** A lock file that never got its holder's pid, this old, is debris from a crash, not a live lock. */
const LOCK_BLANK_STALE_MS = 10_000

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
    private readonly lockWaitMs: number,
  ) {}

  static async open(
    path: string,
    limits: { capUsd: number; maxRuns: number },
    options: { now?: () => Date; lockWaitMs?: number } = {},
  ): Promise<Ledger> {
    if (!(limits.capUsd >= 0))
      throw new Error('neo-eval: --budget-usd must be >= 0')
    if (!(limits.maxRuns >= 0))
      throw new Error('neo-eval: --max-runs must be >= 0')
    await mkdir(dirname(path), { recursive: true })
    const ledger = new Ledger(
      path,
      limits.capUsd,
      limits.maxRuns,
      options.now ?? (() => new Date()),
      options.lockWaitMs ?? LOCK_WAIT_MS,
    )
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
    return this.locked(async () => {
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
    })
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
    await this.locked(async () => {
      await this.refresh()
      await this.append({
        kind: 'charge',
        id: reservation.id,
        at: this.now().toISOString(),
        model: reservation.model,
        purpose: reservation.purpose,
        ...call,
      })
    })
  }

  /** Settles a reservation whose call failed before the provider reported any usage. */
  async release(reservation: Reservation, reason: string): Promise<void> {
    await this.locked(async () => {
      await this.refresh()
      await this.append({
        kind: 'release',
        id: reservation.id,
        at: this.now().toISOString(),
        reason,
      })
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
    await this.locked(async () => {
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
    })
  }

  /**
   * Runs `work` holding `<ledger>.lock`. Each lock is populated before being hard-linked into
   * place (`link`, atomic on a local disk) with the holder's pid and a unique token. Stale-lock
   * recovery is serialized through `<ledger>.lock.reclaim` and re-verifies the lock's inode and
   * holder before removing it, so two waiters racing a dead holder can never delete a live
   * replacement lock; one a live invocation keeps past `lockWaitMs` is an error, never a reason to
   * spend without it.
   */
  private async locked<T>(work: () => Promise<T>): Promise<T> {
    const lock = `${this.path}.lock`
    const token = crypto.randomUUID()
    const deadline = Date.now() + this.lockWaitMs
    while (!(await createLock(lock, token))) {
      if (await tryRecoverLock(lock, token)) break
      if (Date.now() > deadline) {
        throw new Error(
          `neo-eval: ledger ${this.path} stayed locked by another invocation for ${this.lockWaitMs / 1000} s; if no neo-eval is running, remove ${lock}`,
        )
      }
      await Bun.sleep(LOCK_POLL_MS)
    }
    try {
      return await work()
    } finally {
      await removeIfOwned(lock, token)
    }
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

interface LockInfo {
  ino: number
  text: string
  mtimeMs: number
}

/**
 * Atomically creates `lock` already populated with this process's pid and `token` by writing a
 * unique temp file first and hard-linking it into place; returns false when `lock` already exists.
 */
async function createLock(lock: string, token: string): Promise<boolean> {
  const tmp = `${lock}.${process.pid}.${token}.tmp`
  await writeFile(tmp, `${process.pid} ${token}\n`, { flag: 'wx', mode: 0o600 })
  try {
    await link(tmp, lock)
    return true
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'EEXIST') return false
    throw error
  } finally {
    await rm(tmp, { force: true })
  }
}

/** Reads a lock's inode, mtime and content from one open descriptor, or null when absent. */
async function inspectLock(lock: string): Promise<LockInfo | null> {
  let handle: FileHandle | undefined
  try {
    handle = await open(lock, 'r')
    const [info, text] = await Promise.all([
      handle.stat(),
      handle.readFile('utf8'),
    ])
    return { ino: info.ino, text, mtimeMs: info.mtimeMs }
  } catch {
    return null
  } finally {
    await handle?.close()
  }
}

/** True when the lock's holder is gone: its pid no longer runs, or it never wrote one, long ago. */
function isLockAbandoned(info: LockInfo): boolean {
  const pid = Number.parseInt(info.text, 10)
  if (pid > 0) return !processRuns(pid)
  // Blank: created a moment ago and not yet written, unless it is old.
  return Date.now() - info.mtimeMs > LOCK_BLANK_STALE_MS
}

function lockToken(text: string): string | null {
  const parts = text.trim().split(/\s+/)
  return parts[1] ?? null
}

/** Removes `lock` only if it still carries this caller's `token`. */
async function removeIfOwned(lock: string, token: string): Promise<void> {
  const info = await inspectLock(lock)
  if (info !== null && lockToken(info.text) === token) {
    await rm(lock, { force: true })
  }
}

/**
 * Takes over an abandoned `lock` without racing other waiters: acquires `<lock>.reclaim`,
 * re-validates that `lock` is still the same abandoned inode, removes it, and immediately tries to
 * acquire `lock` with `token`. Returns true only when this caller now owns `lock`.
 */
async function tryRecoverLock(lock: string, token: string): Promise<boolean> {
  const observed = await inspectLock(lock)
  if (!observed || !isLockAbandoned(observed)) return false

  const reclaim = `${lock}.reclaim`
  const reclaimToken = crypto.randomUUID()
  if (!(await createLock(reclaim, reclaimToken))) {
    const reclaimInfo = await inspectLock(reclaim)
    if (reclaimInfo && isLockAbandoned(reclaimInfo)) {
      await rm(reclaim, { force: true })
    }
    return false
  }
  try {
    const current = await inspectLock(lock)
    if (!current || !isLockAbandoned(current)) return false
    if (current.ino !== observed.ino || current.text !== observed.text) {
      return false
    }
    await rm(lock, { force: true })
    return await createLock(lock, token)
  } finally {
    await removeIfOwned(reclaim, reclaimToken)
  }
}

function processRuns(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    // EPERM: the process exists, under another user.
    return (error as NodeJS.ErrnoException).code === 'EPERM'
  }
}
