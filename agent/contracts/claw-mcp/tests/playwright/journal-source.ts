/** Desktop stores submitted code separately from shared dispatches. Verify the
 * owner and exact source first, then exclude only those cells from the raw
 * privacy scan. Searching and replacing scripts in a whole file would also
 * hide copies in shared rows, deleted records and earlier WAL frames.
 */
import { Database } from 'bun:sqlite'
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { waitUntil } from '../helpers'

export function checkPrivateData(
  value: string | Buffer,
  markers: readonly string[],
) {
  for (const marker of markers) {
    if (value.includes(marker)) throw new Error('Private data persisted')
  }
}

// The fixture has small row IDs and short scripts. Fail closed if they outgrow
// this subset of the SQLite record format (https://sqlite.org/fileformat.html).
function varint(n: number) {
  assert(n >= 0 && n < 16384)
  return n < 128 ? [n] : [128 | (n >> 7), n & 127]
}

function sourceCell(id: number, code: string) {
  const text = Buffer.from(code)
  // INTEGER PRIMARY KEY is the rowid and occupies a NULL slot in the record.
  const type = varint(13 + 2 * text.length)
  const header = [2 + type.length, 0, ...type]
  return Buffer.from([
    ...varint(header.length + text.length),
    ...varint(id),
    ...header,
    ...text,
  ])
}

export async function localSourceScan(
  root: string,
  session: string,
  completed: readonly (string | null)[],
  markers: readonly string[],
) {
  const path = join(root, 'browserclaw.sqlite')
  using db = new Database(path, { readonly: true })
  const runs = db.query<{ id: number; code: string | null }, [string]>(
    `SELECT d.id, s.code FROM tool_dispatches d
       LEFT JOIN local_run_sources s ON s.dispatch_id = d.id
       WHERE d.session_id = ? AND d.tool_name = 'run'
         AND d.parent_dispatch_id IS NULL ORDER BY d.id`,
  )
  // A completed MCP request only guarantees admission to the audit queue.
  await waitUntil(
    () => runs.all(session).length >= completed.length,
    'run audit',
  )
  const rows = runs.all(session)
  assert(rows.length === completed.length, 'Unexpected run dispatch')
  const cells: Buffer[] = []
  for (const [index, { id, code }] of rows.entries()) {
    assert(
      code === completed[index],
      'Unexpected local source for this dispatch',
    )
    if (code !== null) cells.push(sourceCell(id, code))
  }
  const layout = db
    .query<{ rootpage: number; size: number; copies: number }, []>(
      `SELECT rootpage, (SELECT page_size FROM pragma_page_size) AS size,
        (SELECT count(*) FROM local_run_sources) AS copies
       FROM sqlite_schema WHERE name = 'local_run_sources'`,
    )
    .get()
  assert(layout && layout.copies === cells.length, 'Unexpected source owner')
  const { rootpage, size } = layout

  // This fresh fixture fits on one leaf. Its cell pointers follow rowid order.
  // Earlier WAL versions hold prefixes of the same append-only dispatch list.
  function maskLeaf(page: Buffer) {
    if (page.length !== size || page[0] !== 13) return
    const count = page.readUInt16BE(3)
    for (const [index, cell] of cells.slice(0, count).entries()) {
      const offset = page.readUInt16BE(8 + index * 2)
      const actual = page.subarray(offset, offset + cell.length)
      if (actual.equals(cell)) actual.fill(0)
    }
  }

  // Only change the test's in-memory file copy. The 32-byte WAL header is
  // followed by page images, each with a 24-byte header naming its page.
  return (file: string, bytes: Buffer) => {
    if (file === path) {
      maskLeaf(bytes.subarray((rootpage - 1) * size, rootpage * size))
    } else if (file === `${path}-wal`) {
      for (let i = 32; i + 24 + size <= bytes.length; i += 24 + size) {
        if (bytes.readUInt32BE(i) === rootpage)
          maskLeaf(bytes.subarray(i + 24, i + 24 + size))
      }
    }
    checkPrivateData(bytes, markers)
  }
}
