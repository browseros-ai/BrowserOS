/** Install pre-Playwright documents in a fresh contract profile. The current
 * server owns migrations, skill names, body paths and harness installation. */
import { Database } from 'bun:sqlite'
import { expect } from 'bun:test'
import { readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import type { ContractServer } from '../rust-server'

const fixtures = join(import.meta.dir, '../../fixtures/catalog-skills')

export async function seedCatalogSkill(
  server: Pick<ContractServer, 'baseUrl'>,
  fixture: 'daily-weather' | 'forecast' | 'plain' | 'save-book',
  slug: string = fixture,
) {
  const name = `neo-${slug}`
  const template = await readFile(join(fixtures, `${fixture}.md`), 'utf8')
  const body = template.replaceAll(`neo-${fixture}`, name)
  const { description } = Bun.YAML.parse(body.split('---')[1]) as {
    description: string
  }
  const url = `${server.baseUrl}/api/v1/skills`
  const headers = { 'content-type': 'application/json' }
  const created = await fetch(url, {
    method: 'POST',
    headers,
    body: JSON.stringify({ name, description }),
    signal: AbortSignal.timeout(10_000),
  })
  expect(created.status).toBe(201)
  expect(await created.json()).toMatchObject({ name })
  const edited = await fetch(`${url}/${name}`, {
    method: 'PUT',
    headers,
    body: JSON.stringify({ body }),
    signal: AbortSignal.timeout(10_000),
  })
  expect(edited.ok).toBe(true)
  expect(await edited.json()).toMatchObject({ body })
  return body
}

/** After stopping the seeding server, restore the old flow and its lifecycle
 * row. Startup scans skill_flows for rewrite candidates. No consent is seeded. */
export async function installCatalogFlow(root: string, origin: string) {
  const template = await readFile(join(fixtures, 'flow.md'), 'utf8')
  const flow = template.replace('{{origin}}', origin)
  await writeFile(join(root, 'skills/neo-save-book/flow.md'), flow)
  using db = new Database(join(root, 'browserclaw.sqlite'), { readwrite: true })
  const now = Date.now()
  db.query(`INSERT INTO skill_flows
    (skill_name, status, flow_version, effects, verified_at, updated_at)
    VALUES ('neo-save-book', 'verified', 1, 'write', ?, ?)`).run(now, now)
  return flow
}
