/** Observe a paused library search without losing an early runSkill reply. */
import { waitUntil } from '../helpers'

const statuses = ['done', 'needs_agent', 'refused', 'rejected']
const reasons = [
  'always_with_agent',
  'dialect_mismatch',
  'flow_broken',
  'inputs_invalid',
  'needs_consent',
  'no_flow',
  'with_agent',
  'write_unconfirmed',
]

// The reply can include the page, script source and inputs. Even a transport
// error may contain the entire tool result.
function summary(reply: unknown) {
  const data = reply && typeof reply === 'object' ? reply : {}
  return {
    status:
      statuses.find((s) => 'status' in data && data.status === s) ?? 'unknown',
    reason: reasons.find((r) => 'reason' in data && data.reason === r),
  }
}

export async function startSkillTakeover(
  phase: 'live' | 'triage',
  books: { searching(): boolean; saved: readonly string[] },
  run: (afterCheck?: true) => Promise<unknown>,
) {
  let afterCheck: true | undefined
  for (;;) {
    const start = performance.now()
    let elapsedMs: number | undefined
    const pending = run(afterCheck)
      .catch(() => ({ status: 'rejected' }))
      .finally(() => {
        elapsedMs = Math.round(performance.now() - start)
      })
    await waitUntil(
      () => elapsedMs !== undefined || books.searching(),
      `${phase} to start searching`,
    )
    // Keep the in-flight call for the Escape assertion. Awaiting it here
    // would deadlock on the link the library is withholding.
    if (elapsedMs === undefined) return { pending }

    const result = {
      ...summary(await pending),
      elapsedMs,
      searching: books.searching(),
    }
    if (
      phase !== 'triage' ||
      afterCheck ||
      result.searching ||
      result.status !== 'refused' ||
      result.reason !== 'write_unconfirmed'
    ) {
      throw new Error(
        `${phase} ended before takeover ${JSON.stringify(result)}`,
      )
    }

    // Handing back at the commit step leaves an open write. Check the
    // library again *after* the refusal before acknowledging it once.
    const { saved } = books
    const savedUnchanged = saved.length === 1 && saved[0] === 'Dune'
    console.info('Triage before takeover', { ...result, savedUnchanged })
    if (!savedUnchanged) throw new Error('Library changed before checked retry')
    afterCheck = true
  }
}
