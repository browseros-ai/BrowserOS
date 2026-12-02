import { describe, expect, test } from 'bun:test'
import { InstanceRegistry, Interrupted, sharedStop } from './lifecycle'

describe('InstanceRegistry', () => {
  test('removes every tracked instance, one still launching included', async () => {
    const registry = new InstanceRegistry()
    const removed: string[] = []
    registry.track('live', async () => removed.push('live')).settle()
    // Never settles: a launch stuck in a wait.
    registry.track('launching', async () => removed.push('launching'))
    await registry.removeAll(20)
    expect(removed.sort()).toEqual(['launching', 'live'])
  })

  test('lets a launch in flight unwind before sweeping, so nothing is made after the interrupt', async () => {
    const registry = new InstanceRegistry()
    const events: string[] = []
    const tracked = registry.track('a', async () => events.push('swept a'))
    // A launch between two Docker objects when the interrupt lands.
    const launch = (async () => {
      await Bun.sleep(20)
      try {
        registry.assertRunning()
        events.push('made the next object')
      } catch (error) {
        expect(error).toBeInstanceOf(Interrupted)
        events.push('launch removed what it made')
        registry.untrack('a')
      } finally {
        tracked.settle()
      }
    })()
    await registry.removeAll(1_000)
    await launch
    expect(events).toEqual(['launch removed what it made'])
  })

  test('lets every launch run until the interrupt', () => {
    const registry = new InstanceRegistry()
    expect(() => registry.assertRunning()).not.toThrow()
    void registry.removeAll(0)
    expect(() => registry.assertRunning()).toThrow(Interrupted)
  })
})

describe('sharedStop', () => {
  test('removes even when saving fails, and reports the save error', async () => {
    let removals = 0
    const stop = sharedStop(
      async () => {
        throw new Error('ENOSPC: no space left on device')
      },
      async () => {
        removals += 1
        return { leftovers: [] as string[] }
      },
    )
    expect(await stop('/tmp/x')).toEqual({
      leftovers: [],
      saveError: 'ENOSPC: no space left on device',
    })
    expect(removals).toBe(1)
  })

  test('callers share one stop in flight', async () => {
    let removals = 0
    const stop = sharedStop(
      async () => Bun.sleep(10),
      async () => {
        removals += 1
        return { leftovers: [] as string[] }
      },
    )
    const [first, second] = await Promise.all([stop('/tmp/x'), stop()])
    expect(first).toBe(second)
    expect(removals).toBe(1)
  })

  test('a stop whose removal failed can be called again', async () => {
    let calls = 0
    const stop = sharedStop(
      async () => {},
      async () => {
        calls += 1
        if (calls === 1) throw new Error('docker: daemon not responding')
        return { leftovers: [] as string[] }
      },
    )
    await expect(stop()).rejects.toThrow('daemon not responding')
    expect(await stop()).toEqual({ leftovers: [] })
    expect(calls).toBe(2)
  })
})
