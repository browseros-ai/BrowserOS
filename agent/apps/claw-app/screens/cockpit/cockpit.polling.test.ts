import { describe, expect, it } from 'bun:test'
import {
  liveSessionsPollInterval,
  RECENT_ACTIVITY_POLL_IDLE_MS,
  RECENT_ACTIVITY_POLL_LIVE_MS,
  recentActivityPollInterval,
} from './cockpit.polling'

describe('cockpit poll intervals', () => {
  it('polls live sessions fast while running and slower when idle or hidden', () => {
    expect(liveSessionsPollInterval(true, true)).toBe(1_500)
    expect(liveSessionsPollInterval(true, false)).toBe(5_000)
    expect(liveSessionsPollInterval(false, true)).toBe(5_000)
    expect(liveSessionsPollInterval(false, false)).toBe(15_000)
  })

  it('polls recent activity faster while a live session could finish', () => {
    expect(recentActivityPollInterval(true)).toBe(RECENT_ACTIVITY_POLL_LIVE_MS)
    expect(recentActivityPollInterval(false)).toBe(RECENT_ACTIVITY_POLL_IDLE_MS)
  })
})
