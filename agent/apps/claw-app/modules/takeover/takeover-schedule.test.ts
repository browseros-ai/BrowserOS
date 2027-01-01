import { describe, expect, it } from 'bun:test'
import {
  nextIdleAttempt,
  TAKEOVER_POLL_ACTIVE_MS,
  takeoverPollDelayMs,
} from './takeover-schedule'

describe('takeover poll schedule', () => {
  it('polls faster only while a takeover is active', () => {
    expect(takeoverPollDelayMs(true, 0)).toBe(TAKEOVER_POLL_ACTIVE_MS)
    expect(takeoverPollDelayMs(true, 2)).toBe(TAKEOVER_POLL_ACTIVE_MS)
    expect(
      [0, 1, 2, 9].map((attempt) => takeoverPollDelayMs(false, attempt)),
    ).toEqual([15_000, 30_000, 60_000, 60_000])
  })

  it('backs off idle pages and resets once active', () => {
    expect(nextIdleAttempt(false, 0)).toBe(1)
    expect(nextIdleAttempt(false, 1)).toBe(2)
    expect(nextIdleAttempt(false, 2)).toBe(2)
    expect(nextIdleAttempt(true, 2)).toBe(0)
  })
})
