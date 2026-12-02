/**
 * Lifecycle guards for the Neo instances this process runs in Docker (docker-neo.ts):
 *
 * - `instances` tracks every instance from before its first Docker object until it is removed, so
 *   an interrupt (cli.ts's SIGINT handler) can remove them all, one caught mid-launch included.
 *   Once `removeAll()` begins, `assertRunning()` stops each launch before its next object and its
 *   waits at their next poll; removeAll lets those launches unwind (each removes what it made)
 *   before sweeping what is left, so a `docker run` already underway cannot leave a container
 *   behind the sweep.
 * - `sharedStop` makes an instance's stop run once at a time, with removal that runs even when
 *   saving the instance's files fails: a full disk must never leave Neo running.
 */

/** Thrown by `assertRunning()` once the process is removing everything it started. */
export class Interrupted extends Error {
  override readonly name = 'Interrupted'

  constructor() {
    super("interrupted: removing this run's Docker objects")
  }
}

interface Tracked {
  remove: () => Promise<unknown>
  /** Resolves when the instance's launch has finished, either way. */
  launched: Promise<void>
}

export class InstanceRegistry {
  private readonly tracked = new Map<string, Tracked>()
  private interrupted = false
  private activeRemoval?: Promise<void>

  /**
   * Tracks an instance before it creates anything. Call `settle()` once its launch has finished,
   * whether it started or failed, and `untrack()` once its objects are gone.
   */
  track(id: string, remove: () => Promise<unknown>): { settle: () => void } {
    let settle = () => {}
    const launched = new Promise<void>((resolve) => {
      settle = resolve
    })
    this.tracked.set(id, { remove, launched })
    return { settle }
  }

  untrack(id: string): void {
    this.tracked.delete(id)
  }

  /** Throws `Interrupted` once `removeAll()` has begun, so no new Docker object is made. */
  assertRunning(): void {
    if (this.interrupted) throw new Interrupted()
  }

  /** Removes every tracked instance, after launches in flight unwind (at most `graceMs`). */
  async removeAll(graceMs = 60_000): Promise<void> {
    this.interrupted = true
    if (this.activeRemoval) {
      await this.activeRemoval
      if (this.tracked.size === 0) return
    }
    const sweep = (async () => {
      let timer: ReturnType<typeof setTimeout> | undefined
      await Promise.race([
        Promise.allSettled(
          [...this.tracked.values()].map((entry) => entry.launched),
        ),
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, graceMs)
        }),
      ])
      clearTimeout(timer)
      const left = [...this.tracked.values()]
      this.tracked.clear()
      await Promise.allSettled(left.map((entry) => entry.remove()))
    })()
    this.activeRemoval = sweep
    try {
      await sweep
    } finally {
      if (this.activeRemoval === sweep) this.activeRemoval = undefined
    }
  }
}

/** The registry docker-neo.ts and cli.ts share. */
export const instances = new InstanceRegistry()

/**
 * Wraps an instance's stop. Callers share a stop in flight (an interrupt during an attempt's own stop
 * waits for it rather than racing it); removal runs even when saving failed, and the save's error
 * comes back with the result; a stop whose removal failed or left objects behind (`isClean` false)
 * may be called again, so an incomplete stop is never taken for a finished one.
 */
export function sharedStop<T extends object>(
  save: (saveDir: string) => Promise<void>,
  remove: () => Promise<T>,
  isClean: (result: T) => boolean = () => true,
): (saveDir?: string) => Promise<T & { saveError?: string }> {
  let inFlight: Promise<T & { saveError?: string }> | undefined
  const run = async (saveDir?: string) => {
    let saveError: string | undefined
    if (saveDir !== undefined) {
      try {
        await save(saveDir)
      } catch (error) {
        saveError = error instanceof Error ? error.message : String(error)
      }
    }
    const removed = await remove()
    return saveError === undefined ? removed : { ...removed, saveError }
  }
  return (saveDir) => {
    if (!inFlight) {
      const current = run(saveDir)
      inFlight = current
      current.then(
        (result) => {
          if (!isClean(result) && inFlight === current) inFlight = undefined
        },
        () => {
          if (inFlight === current) inFlight = undefined
        },
      )
    }
    return inFlight
  }
}
