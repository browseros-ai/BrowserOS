import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { apiGet, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { type ContractServer, startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { checkHostChild, runValue } from './sdk-helpers'

async function skill(ctx: CaseContext, name: string) {
  const response = await apiGet(ctx.server, `/api/v1/skills/${name}`)
  assert(response.ok)
  const detail: unknown = await response.json()
  assert(
    detail &&
      typeof detail === 'object' &&
      'skill' in detail &&
      'body' in detail &&
      typeof detail.body === 'string' &&
      'runs' in detail &&
      Array.isArray(detail.runs),
  )
  return { skill: detail.skill, body: detail.body, runs: detail.runs }
}

export async function saveSkill(ctx: CaseContext, example: string) {
  const mcp = await ctx.openSession('skill-author')
  expect(mcp.instructions).toContain('neo.saveSkill')
  expect(mcp.instructions).toContain('neo.markSkillRun')
  const name = 'neo-daily-headlines'
  expect(await runValue({ mcp }, example)).toBe(`saved skill /${name}`)
  const list = await apiGet(ctx.server, '/api/v1/skills')
  assert(list.ok)
  expect(await list.json()).toMatchObject({
    items: expect.arrayContaining([
      expect.objectContaining({
        name,
        origin: 'agent',
        sourceSessionId: mcp.sessionId,
        description: 'Read the daily headlines',
        site: 'news.example',
        runCount: 0,
      }),
    ]),
  })
  const { body } = await skill(ctx, name)
  expect(body).toContain('neo.markSkillRun')
  expect(body).toContain('neo.saveSkill')
  expect(body).not.toMatch(/mark_skill_run|save_skill/)
  expect(body).toContain('page.locator("h2").allTextContents()')
  expect(body).toContain('Skip sponsored stories.')
  await checkHostChild(
    ctx.server,
    mcp,
    'save_skill',
    ['daily-headlines', 'Read the daily headlines', 'Skip sponsored stories.'],
    'ok',
  )

  const reader = await ctx.openSession('skill-reader')
  expect(
    await runValue(
      { mcp: reader },
      `return await neo.markSkillRun({ name: '${name}' })`,
    ),
  ).toBe(`recording this run of /${name}`)
  await checkHostChild(ctx.server, reader, 'mark_skill_run', [name], 'ok')
  assert((await reader.close()).ok)
  await waitUntil(
    async () => (await skill(ctx, name)).runs.length > 0,
    'the cockpit to record the completed skill run',
  )
  expect(await skill(ctx, name)).toMatchObject({
    skill: { runCount: 1 },
    runs: [{ skillName: name, sessionId: reader.sessionId, runNumber: 1 }],
  })
}

export async function markSkillRun(ctx: CaseContext, example: string) {
  const name = 'neo-daily-weather'
  const old = `---
name: ${name}
description: "Read the forecast"
tools: browseros-neo
---

## Steps
1. Call the mark_skill_run tool with name: ${name} so this run is recorded.
2. Read the forecast with browser.read.
`
  const url = `${ctx.server.baseUrl}/api/v1/skills`
  const headers = { 'content-type': 'application/json' }
  const created = await fetch(url, {
    method: 'POST',
    headers,
    body: JSON.stringify({ name, description: 'Read the forecast' }),
    signal: AbortSignal.timeout(10_000),
  })
  assert(created.ok)
  expect(await created.json()).toMatchObject({ name })
  const edited = await fetch(`${url}/${name}`, {
    method: 'PUT',
    headers,
    body: JSON.stringify({ body: old }),
    signal: AbortSignal.timeout(10_000),
  })
  assert(edited.ok)
  expect(await edited.json()).toMatchObject({ body: old })

  const mcp = await ctx.openSession('skill-upgrade')
  const reply = await runValue({ mcp }, example)
  assert(typeof reply === 'string')
  expect(reply).toContain(`recording this run of /${name}`)
  expect(reply).toContain('neo.saveSkill')
  expect(reply).toMatch(/calls\b.*\bused/i)
  const retry = await ctx.openSession('skill-retry')
  expect(await runValue({ mcp: retry }, example)).toContain('neo.saveSkill')
  expect((await skill(ctx, name)).body).toBe(old)

  expect(
    await runValue(
      { mcp },
      `return await neo.saveSkill({ name: '${name}', description: 'Read the forecast',
        steps: ['Read the forecast with page.locator("main").innerText().'] })`,
    ),
  ).toBe(`saved skill /${name}`)
  const updated = await skill(ctx, name)
  expect(updated.body).toContain('page.locator("main").innerText()')
  expect(updated.body).not.toContain('browser.read')
  const next = await ctx.openSession('skill-next')
  expect(await runValue({ mcp: next }, example)).toBe(
    `recording this run of /${name}`,
  )
}

/** Restart against the same skills directory and audit history on each visit. */
export function skillServer(
  ctx: CaseContext,
  root: string,
  ultrafast: boolean,
) {
  return async (
    surface: 'playwright' | 'catalog',
    use: (mcp: McpSession, server: ContractServer) => Promise<void>,
  ) => {
    const server = await startRustServer(ctx.browser.cdpPort, {
      env: {
        BROWSERCLAW_DIR: root,
        CLAW_PLAYWRIGHT_RUN: surface === 'catalog' ? '0' : undefined,
        CLAW_SERVER_ULTRAFAST: ultrafast ? '1' : undefined,
        CLAW_DECISIONS_URL: 'disabled',
      },
    })
    try {
      if (surface === 'playwright') {
        await waitUntil(
          async () => (await apiGet(server, '/system/ready')).ok,
          'skill SDK',
        )
      }
      const mcp = await McpSession.connect(server.baseUrl, 'skill-switch')
      try {
        if (surface === 'catalog' && ultrafast) {
          await waitUntil(
            async () =>
              !(await mcp.callTool('tabs', { action: 'list' })).isError,
            'catalog to attach',
          )
        }
        await use(mcp, server)
      } finally {
        await mcp.close()
      }
    } finally {
      await server.stop()
    }
  }
}

async function switchSurface(ctx: CaseContext, personal: boolean) {
  const root = await mkdtemp(join(ctx.scratchDir, 'skill-switch-'))
  const path = join(root, 'skills/neo-forecast/SKILL.md')
  const read = () => readFile(path, 'utf8')
  const visit = skillServer(ctx, root, false)
  const name = 'forecast'
  const mark = "return await neo.markSkillRun({ name: 'forecast' })"
  await visit('catalog', async (mcp) => {
    expectOk(
      await mcp.callTool('save_skill', {
        name,
        description: 'Weather',
        steps: ['Use browser.read.'],
        learnedNotes: ['Check the date.'],
      }),
    )
  })
  const custom =
    '\n## Inputs\n- City (string)\n\n## Personal instructions\nUse Celsius.\n'
  if (personal) {
    const original = (await read()).replace(
      '---\n\n## Steps',
      'license: MIT\nmetadata:\n  owner: local\n---\n\nToday’s weather.\n\n## Steps',
    )
    await writeFile(path, original + custom)
  }
  const old = await read()
  await visit('playwright', async (mcp) => {
    expect(await read()).toBe(old)
    expect(await runValue({ mcp }, mark)).toContain('neo.saveSkill')
    expect(await read()).toBe(old)
    const updated = {
      name,
      description: 'Daily weather',
      steps: ['Use page.title().\n   Keep this continuation.'],
    }
    expect(
      await runValue(
        { mcp },
        `return await neo.saveSkill(${JSON.stringify(updated)})`,
      ),
    ).toBe('saved skill /neo-forecast')
  })
  const saved = await read()
  if (personal) {
    expect(saved).toContain(
      'license: MIT\nmetadata:\n  owner: local\n---\n\nToday’s weather.',
    )
    expect(saved).toContain(custom)
  }
  expect(saved).toContain('Daily weather')
  expect(saved).toContain('neo.markSkillRun')
  expect(saved).toContain('neo.saveSkill')
  expect(saved).not.toMatch(/browser\.read|mark_skill_run|save_skill/)
  await visit('catalog', async (mcp) => {
    const catalog = await read()
    expect(catalog).toContain('mark_skill_run')
    expect(catalog).toContain('save_skill')
    expect(catalog).not.toMatch(/neo\.markSkillRun|neo\.saveSkill/)
    expect(catalog).toContain('Use page.title().\n   Keep this continuation.')
    if (personal) expect(catalog).toContain(custom)
    expectOk(await mcp.callTool('mark_skill_run', { name }))
    expect(await read()).toBe(catalog)
  })
  await visit('playwright', async (mcp) => {
    expect(await read()).toBe(saved)
    expect(await runValue({ mcp }, mark)).toBe(
      'recording this run of /neo-forecast',
    )
    expect(await read()).toBe(saved)
    expect(saved).toContain('Check the date.')
    expect(
      await runValue(
        { mcp },
        "return await neo.saveSkill({name: 'forecast', description: 'New title', learnedNotes: []})",
      ),
    ).toBe('saved skill /neo-forecast')
    const edited = await read()
    expect(edited).not.toContain('Check the date.')
    expect(edited).toContain('Use page.title().\n   Keep this continuation.')
    if (personal) expect(edited).toContain(custom)
  })
}

export const skillCases: ContractCase[] = [
  {
    name: 'skills: a plain skill follows the active tools through rollback and re-enable',
    run: (ctx) => switchSurface(ctx, false),
  },
  {
    name: 'skills: re-saving a personal skill preserves its frontmatter, summary, inputs and instructions',
    run: (ctx) => switchSurface(ctx, true),
  },
  {
    name: 'skills: scripts catch tool validation errors and failed calls stay redacted',
    async run(ctx) {
      const mcp = await ctx.openSession('skill-errors')
      const errors = await runValue(
        { mcp },
        `const attempt = async f => {
          try { return await f() }
          catch (e) { return { owner: e.owner, message: e.message } }
        }
        return [
          await attempt(() => neo.saveSkill({ name: 'bad name', description: 'Private task' })),
          await attempt(() => neo.markSkillRun({ name: 'missing-skill' })),
        ]`,
      )
      expect(errors).toEqual([
        {
          owner: 'host',
          message:
            'skill name must contain only lowercase letters, digits, and hyphens',
        },
        { owner: 'host', message: 'skill not found' },
      ])
      const privateValues = [
        'bad name',
        'Private task',
        'missing-skill',
        'skill name must contain',
        'skill not found',
      ]
      for (const tool of ['save_skill', 'mark_skill_run']) {
        await checkHostChild(ctx.server, mcp, tool, privateValues, 'error')
      }
    },
  },
]
