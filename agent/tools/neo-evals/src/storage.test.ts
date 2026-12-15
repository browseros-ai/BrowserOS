/**
 * Does pi-durable's SQLite journal work on this Bun? Its driver is Bun's own `node:sqlite`, so a Bun bump
 * alone can break it. pi-durable's conformance suite and one killed run make that loud.
 */

import { afterAll, describe, expect, it } from 'bun:test'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { BACKGROUND_CONTEXT } from '@earendil-works/chord/context'
import { fauxAssistantMessage } from '@earendil-works/pi-ai/providers/faux'
import { openNodeSqliteStorage } from '@earendil-works/pi-durable/storage/sqlite/node'
import { registerStorageConformance } from '@earendil-works/pi-durable/testing'
import { openRun } from './testing/killed-run'

const scratch = mkdtempSync(join(tmpdir(), 'neo-evals-storage-'))
afterAll(() => rmSync(scratch, { recursive: true, force: true }))
const newJournal = () =>
  join(mkdtempSync(join(scratch, 'run-')), 'trajectory.sqlite')

registerStorageConformance(
  // Typed for Vitest. Bun's runner has every member the suite uses.
  { describe, expect, it } as never,
  'openNodeSqliteStorage',
  async (use) => {
    const storage = await openNodeSqliteStorage(newJournal())
    try {
      await use(storage)
    } finally {
      await storage.close(BACKGROUND_CONTEXT)
    }
  },
)

describe('a run killed in the middle of a script', () => {
  it('finishes from its journal, and the script does not run again', async () => {
    const journal = newJournal()
    const marker = `${journal}.script-started`
    const child = Bun.spawn(
      [
        process.execPath,
        join(import.meta.dir, 'testing/killed-run.ts'),
        journal,
        marker,
      ],
      { stderr: 'inherit', timeout: 20_000, killSignal: 'SIGKILL' },
    )
    while (!existsSync(marker)) {
      if (child.exitCode !== null || child.signalCode !== null)
        throw new Error('the child ended before its script started')
      await Bun.sleep(10)
    }
    child.kill('SIGKILL')
    await child.exited

    let scripts = 0
    const { harness, root, run } = await openRun(
      journal,
      fauxAssistantMessage('RECOVERED ANSWER'),
      async () => `script ${++scripts}`,
    )
    const end = await run.wait(BACKGROUND_CONTEXT)
    const { items } = await root.entries(
      { order: 'ascending' },
      100,
      undefined,
      BACKGROUND_CONTEXT,
    )
    await harness.close(BACKGROUND_CONTEXT)

    expect(end.status).toBe('done')
    expect(JSON.stringify(items.at(-1))).toContain('RECOVERED ANSWER')
    expect(scripts).toBe(0)
    // One of each: the journal's run went on, no second one began beside it.
    const [script, ...more] = items.filter(
      ({ kind }) => kind === 'pi.tool-result',
    )
    expect(JSON.stringify(script)).toContain('interrupted')
    expect(more).toEqual([])
    expect(items.filter(({ kind }) => kind === 'pi.user')).toHaveLength(1)
  }, 30_000)
})
