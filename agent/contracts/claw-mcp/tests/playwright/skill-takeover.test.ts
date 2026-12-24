import { expect, test } from 'bun:test'
import { startSkillTakeover } from './skill-takeover'

const refused = { status: 'refused', reason: 'write_unconfirmed' }

test('a search keeps the original call pending for Escape', async () => {
  const call = Promise.withResolvers<unknown>()
  const attempts: unknown[] = []
  let searching = false
  const started = startSkillTakeover(
    'triage',
    { saved: ['Dune'], searching: () => searching },
    (check) => {
      attempts.push(check)
      return call.promise
    },
  )
  searching = true
  const { pending } = await started
  expect(attempts).toEqual([undefined])
  call.resolve({ control: true })
  expect(await pending).toEqual({ control: true })
})

test('only a checked retry can take over after a guarded reply', async () => {
  const retry = Promise.withResolvers<unknown>()
  const events: string[] = []
  const books = {
    searching: () => events.includes('retry'),
    get saved() {
      events.push('read')
      return ['Dune']
    },
  }
  const { pending } = await startSkillTakeover(
    'triage',
    books,
    async (check) => {
      if (check) {
        events.push('retry')
        return retry.promise
      }
      events.push('refused')
      return refused
    },
  )
  expect(events).toEqual(['refused', 'read', 'retry'])
  retry.resolve({ control: true })
  expect(await pending).toEqual({ control: true })
})

test('the saved list must still contain exactly one original record after refusal', async () => {
  for (const changed of [[], ['Other'], ['Dune', 'Other'], ['Dune', 'Dune']]) {
    const books = { searching: () => false, saved: ['Dune'] }
    let calls = 0
    const start = startSkillTakeover('triage', books, async () => {
      calls++
      books.saved = changed
      return refused
    })
    await expect(start).rejects.toThrow('Library changed')
    expect(calls).toBe(1)
  }
})

test('a second refusal and a live refusal both stop without another attempt', async () => {
  for (const phase of ['triage', 'live'] as const) {
    const attempts: unknown[] = []
    const start = startSkillTakeover(
      phase,
      { searching: () => false, saved: ['Dune'] },
      async (check) => {
        attempts.push(check)
        return refused
      },
    )
    await expect(start).rejects.toThrow('write_unconfirmed')
    expect(attempts).toEqual(
      phase === 'triage' ? [undefined, true] : [undefined],
    )
  }
})

test('other completions surface only safe fields without waiting for a search', async () => {
  for (const [reply, status] of [
    [
      { status: 'refused', reason: 'needs_consent', page: 'private' },
      'refused',
    ],
    [{ status: 'needs_agent', reason: 'write_unconfirmed' }, 'needs_agent'],
    [{ status: 'private', reason: 'private' }, 'unknown'],
    [new Error('private'), 'rejected'],
  ] as const) {
    let calls = 0
    const start = startSkillTakeover(
      'triage',
      { searching: () => false, saved: ['Dune'] },
      async () => {
        calls++
        if (reply instanceof Error) throw reply
        return reply
      },
    )
    const error = await start.catch((e: Error) => e)
    expect(error).toBeInstanceOf(Error)
    expect(String(error)).toContain(`"status":"${status}"`)
    expect(String(error)).toContain('"searching":false')
    expect(String(error)).not.toContain('private')
    expect(calls).toBe(1)
  }
})
