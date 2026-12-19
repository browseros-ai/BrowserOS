import { Database } from 'bun:sqlite'
import { expect, test } from 'bun:test'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { localSourceScan } from './playwright/journal-source'

test('only the submitted local source cell may contain the journal marker', async () => {
  const root = await mkdtemp(join(tmpdir(), 'journal-scan-'))
  const path = join(root, 'browserclaw.sqlite')
  const wal = `${path}-wal`
  const code = 'return 8329'
  const longer = `return '${'x'.repeat(180)}'`
  const submitted = [null, code, longer]
  const markers = [code, longer, 'runtime-only']
  try {
    using db = new Database(path)
    db.exec(`
      PRAGMA journal_mode=WAL;
      CREATE TABLE tool_dispatches (id INTEGER PRIMARY KEY, session_id TEXT,
        tool_name TEXT, parent_dispatch_id INTEGER, args_json TEXT);
      CREATE TABLE local_run_sources (dispatch_id INTEGER PRIMARY KEY, code TEXT NOT NULL);
      INSERT INTO tool_dispatches VALUES
        (1, 'owner', 'run', NULL, NULL), (2, 'owner', 'run', NULL, NULL),
        (253, 'owner', 'run', NULL, NULL);`)
    const save = db.query('INSERT INTO local_run_sources VALUES (?, ?)')
    save.run(2, code)
    save.run(253, longer)
    const scan = await localSourceScan(root, 'owner', submitted, markers)
    const inspect = async (file: string, as = file) =>
      scan(as, await readFile(file))
    await inspect(wal)
    const leak = 'Private data persisted'
    await expect(
      inspect(wal, join(root, 'claw-sdk', 'trace.db-wal')),
    ).rejects.toThrow(leak)
    db.exec('PRAGMA wal_checkpoint(TRUNCATE)')
    await inspect(path)
    await expect(inspect(path, join(root, 'journal', 'copy'))).rejects.toThrow(
      leak,
    )
    expect(() => scan(path, Buffer.from('runtime-only'))).toThrow(leak)

    // Even the identical submitted text must trip the scan on another page.
    db.query('UPDATE tool_dispatches SET args_json = ? WHERE id = 2').run(code)
    await expect(inspect(wal)).rejects.toThrow(leak)
    db.exec('PRAGMA wal_checkpoint(TRUNCATE)')
    await expect(inspect(path)).rejects.toThrow(leak)
    await expect(
      localSourceScan(root, 'owner', [null, longer, code], markers),
    ).rejects.toThrow('dispatch')
    save.run(1, code)
    await expect(
      localSourceScan(root, 'owner', submitted, markers),
    ).rejects.toThrow('dispatch')
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
