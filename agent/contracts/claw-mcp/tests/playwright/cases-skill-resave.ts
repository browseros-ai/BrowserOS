import { expect } from 'bun:test'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { apiGet, expectOk } from '../helpers'
import { McpSession } from '../mcp-client'
import type { CaseContext, ContractCase } from './cases'
import { skillServer } from './cases-skills'
import { seedCatalogSkill } from './catalog-skills'
import { runValue } from './sdk-helpers'

const names = ['plain', 'personal', 'cockpit', 'keep', 'crlf', 'tool']
const description = 'Read the forecast'

async function resaveSkills(ctx: CaseContext, ultrafast: boolean) {
  const root = await mkdtemp(join(ctx.scratchDir, 'old-skills-'))
  const path = (name: string) => join(root, 'skills', `neo-${name}`, 'SKILL.md')
  const read = (name: string) => readFile(path(name), 'utf8')
  const snapshot = () => Promise.all(names.map(read))
  const mark = (mcp: McpSession, name: string) =>
    runValue({ mcp }, `return await neo.markSkillRun({ name: '${name}' })`)
  const save = (mcp: McpSession, input: object) =>
    runValue({ mcp }, `return await neo.saveSkill(${JSON.stringify(input)})`)

  const seed = skillServer(ctx, root, false)
  await seed('playwright', async (_mcp, server) => {
    for (const name of names) {
      await seedCatalogSkill(server, 'plain', name)
    }
    const body = `${await read('cockpit')}\n## Personal instructions\nUse Celsius.\n`
    const edited = await fetch(`${server.baseUrl}/api/v1/skills/neo-cockpit`, {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ body }),
    })
    expect(edited.ok).toBe(true)
  })
  for (const name of ['personal', 'keep', 'crlf', 'tool']) {
    // Keep the continuation's trailing spaces through description-only saves.
    const body = `${(await read(name)).trimEnd()}  \n\n## Notes\nKeep ${name}.\n`
    await writeFile(
      path(name),
      name === 'crlf' ? body.replaceAll('\n', '\r\n') : body,
    )
  }

  const old = await snapshot()
  const visit = skillServer(ctx, root, ultrafast)
  const checkSaved = async (mcp: McpSession) => {
    for (const name of names) {
      expect(await mark(mcp, name)).toBe(`recording this run of /neo-${name}`)
    }
  }
  await visit('playwright', async (mcp, server) => {
    expect(await snapshot()).toEqual(old)
    if (ultrafast) {
      expect(
        await runValue({ mcp }, "return await neo.runSkill({ name: 'plain' })"),
      ).toMatchObject({
        status: 'refused',
        reason: 'no_flow',
        next: expect.stringContaining('neo.markSkillRun'),
      })
    }
    for (const name of names) {
      const reply = await mark(mcp, name)
      expect(reply).toContain(`recording this run of /neo-${name}`)
      expect(reply).toMatch(
        /intent of the old steps.*Playwright.*neo\.saveSkill.*same name.*calls.*used/i,
      )
      if (ultrafast) {
        expect(reply).toMatch(
          /old steps.*tell the user the result.*neo\.saveSkill.*steps.*flow.*brief/i,
        )
        expect(reply).not.toMatch(
          /and a flow|one step function|patch|make it fast/i,
        )
      } else {
        expect(reply).not.toContain('flow')
      }
    }
    expect(await snapshot()).toEqual(old)
    for (const input of [
      { name: 'personal' },
      { name: 'plain', steps: [] },
      { name: 'crlf', steps: [' ', '\t\n'] },
    ]) {
      const before = await read(input.name)
      const reply = await save(mcp, { ...input, description: 'Weather' })
      expect(await mark(mcp, input.name)).toMatch(/intent of the old steps/i)
      expect(reply).toMatch(
        /steps were not replaced.*Playwright.*neo\.saveSkill.*same name.*steps.*calls.*used/i,
      )
      expect(reply).not.toMatch(/^saved skill|pending|brief/i)
      expect(await read(input.name)).toBe(
        before.replace(description, 'Weather'),
      )
      if (ultrafast) {
        const response = await apiGet(
          server,
          `/api/v1/skills/neo-${input.name}`,
        )
        expect(await response.json()).toMatchObject({
          skill: { ultrafast: { status: 'none' } },
        })
      }
    }
    await save(mcp, { name: 'new', description })
    expect(await mark(mcp, 'new')).toBe('recording this run of /neo-new')
  })
  // legacy-desktop-surface: the old tool still records a run before the rewrite.
  await visit('catalog', async (mcp) => {
    const body = await read('personal')
    expect(body).toContain('mark_skill_run')
    expect(body).not.toContain('neo.markSkillRun')
    expectOk(await mcp.callTool('mark_skill_run', { name: 'personal' }))
    expect(await read('personal')).toBe(body)
  })
  await visit('playwright', async (mcp, server) => {
    expect(await mark(mcp, 'personal')).toMatch(/intent of the old steps/i)
    if (ultrafast) {
      // A verified flow does not replace the prose steps.
      const flowOnly = await save(mcp, {
        name: 'tool',
        effects: 'read',
        inputs: { city: 'string' },
        output: { city: 'string' },
        examples: ['Oslo', 'Paris', 'Rome'].map((city) => ({ city })),
        flow: [
          {
            step: 1,
            fn: 'async ({ state, inputs }) => { state.city = inputs.city }',
          },
          { step: 2, fn: 'async ({ state }) => ({ city: state.city })' },
        ],
      })
      expect(flowOnly).toContain('verified')
      const verified = await read('tool')
      await save(mcp, { name: 'tool', description: 'Weather' })
      expect(await read('tool')).toBe(verified.replace(description, 'Weather'))
      const flow = await apiGet(server, '/api/v1/skills/neo-tool')
      expect(await flow.json()).toMatchObject({
        skill: { ultrafast: { status: 'verified' } },
      })
      expect(await mark(mcp, 'tool')).toMatch(/intent of the old steps/i)
    }
    for (const name of names) {
      const input = { name, description, steps: ['Read with page.title().'] }
      const saved = await save(mcp, input)
      expect(saved).toContain(`saved skill /neo-${name}`)
      if (ultrafast) expect(saved).toContain('following the brief')
      expect(await read(name)).toContain('page.title()')
    }
    await save(mcp, { name: 'personal', description, learnedNotes: ['Check.'] })
    expect(await read('personal')).toContain('Read with page.title().')
    expect(await read('personal')).toContain('Keep personal.')
    const next = await McpSession.connect(server.baseUrl, 'after-save')
    try {
      await checkSaved(next)
    } finally {
      await next.close()
    }
  })
  const saved = await snapshot()
  await visit('playwright', checkSaved)
  expect(await snapshot()).toEqual(saved)
  // legacy-desktop-surface: rolling back after the rewrite keeps the saved steps.
  await visit('catalog', async (mcp) => {
    const rollback = await snapshot()
    for (const name of names) {
      expect(
        expectOk(await mcp.callTool('mark_skill_run', { name })),
      ).toContain(`recording this run of /neo-${name}`)
    }
    expect(await snapshot()).toEqual(rollback)
  })
  await visit('playwright', checkSaved)
  expect(await snapshot()).toEqual(saved)
  if (!ultrafast) {
    const enableFlows = skillServer(ctx, root, true)
    await enableFlows('playwright', async (mcp) => {
      expect(await mark(mcp, 'plain')).toContain(
        'call neo.saveSkill with name neo-plain and a flow',
      )
    })
  }
}

export const resaveCases: ContractCase[] = [false, true].map((ultrafast) => ({
  name: `skills: old steps need one same-name save through rollback (ultrafast=${ultrafast})`,
  run: (ctx) => resaveSkills(ctx, ultrafast),
}))
