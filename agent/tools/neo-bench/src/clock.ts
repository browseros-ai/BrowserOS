/**
 * Monotonic high-resolution milliseconds for benchmarks.
 *
 * Bun's `performance.now()` reads the event loop's cached time on some releases, so a fast call
 * can measure 0 ms and a stalled loop can even make it look like it went backwards. Direct
 * `process.hrtime.bigint()` reads the clock every call and is monotonic.
 */
const origin = process.hrtime.bigint()

export function now(): number {
  return Number(process.hrtime.bigint() - origin) / 1e6
}
