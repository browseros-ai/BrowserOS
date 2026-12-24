import { Database } from 'bun:sqlite'
import { expect, test } from 'bun:test'
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  installCatalogFlow,
  seedCatalogSkill,
} from './playwright/catalog-skills'

test('catalog fixtures create the skill before replacing its body through REST', async () => {
  const requests: Array<{ method: string; path: string; data: unknown }> = []
  await using peer = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      const { method } = request
      const data = await request.json()
      requests.push({ method, path: new URL(request.url).pathname, data })
      return Response.json(data, { status: method === 'POST' ? 201 : 200 })
    },
  })
  const server = { baseUrl: peer.url.origin }
  for (const [fixture, slug, description] of [
    ['daily-weather', 'daily-weather', 'Read the forecast'],
    ['forecast', 'forecast', 'Weather'],
    ['plain', 'personal', 'Read the forecast'],
    ['save-book', 'save-book', 'Save a book to the reading list'],
  ] as const) {
    const name = `neo-${slug}`
    const body = await seedCatalogSkill(server, fixture, slug)
    expect(requests.splice(0)).toEqual([
      { method: 'POST', path: '/api/v1/skills', data: { name, description } },
      { method: 'PUT', path: `/api/v1/skills/${name}`, data: { body } },
    ])
    expect(body).toContain(`name: ${name}\n`)
    expect(body).toContain(`mark_skill_run tool with name: ${name}`)
    expect(body).not.toContain('browseros-run:')
    if (fixture === 'save-book') {
      expect(body).toContain('run_skill tool')
      expect(body.match(/^\d+\. /gm)).toHaveLength(4)
    }
  }
})

test('the book fixture seeds a pre-dialect flow and a matching unapproved row', async () => {
  const root = await mkdtemp(join(tmpdir(), 'catalog-skill-'))
  try {
    const dir = join(root, 'skills/neo-save-book')
    await mkdir(dir, { recursive: true })
    using db = new Database(join(root, 'browserclaw.sqlite'))
    db.exec(`CREATE TABLE skill_flows (
      skill_name TEXT PRIMARY KEY, status TEXT, flow_version INTEGER, effects TEXT,
      verified_at INTEGER, updated_at INTEGER, write_approved INTEGER DEFAULT 0
    )`)
    const origin = 'http://127.0.0.1:12345'
    const flow = await installCatalogFlow(root, origin)
    expect(await readFile(join(dir, 'flow.md'), 'utf8')).toBe(flow)
    const meta = Bun.YAML.parse(flow.split('---')[1])
    expect(meta).toMatchObject({
      name: 'neo-save-book',
      flowVersion: 1,
      effects: 'write',
    })
    expect(meta).not.toHaveProperty('dialect')
    expect(flow).toContain(`browser.open('${origin}/book`)
    expect(flow.match(/^### step .*$/gm)).toEqual([
      '### step 1',
      '### step 2',
      '### step 3 (commit)',
      '### step 4',
    ])
    expect(db.query('SELECT * FROM skill_flows').all()).toEqual([
      expect.objectContaining({
        skill_name: 'neo-save-book',
        status: 'verified',
        flow_version: 1,
        effects: 'write',
        write_approved: 0,
      }),
    ])
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
