/**
 * The Docker Neo adapter against a real container ($0, no model): `bun run test:real-neo`.
 *
 * Needs Docker and a Neo image on this machine: `NEO_EVALS_IMAGE=<tag>`, or this checkout's own
 * image (`resolveImage` names the build command when it is missing). Every object it makes carries
 * this tool's labels and a run stamp of its own, and the test proves by that label that the
 * container and its volume are gone afterwards. It never lists or removes anything else.
 * The Jev case mounts the Jev key (`NEO_EVALS_JEV_KEY_FILE`, else ~/.config/neo-jev/jev-api-key)
 * and only reads the run description: no helper runs, so nothing calls the Jev service. It is
 * skipped when no key file is set up.
 */

import { afterAll, beforeAll, describe, expect, test } from 'bun:test'
import { mkdtemp, readFile, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { LABELS } from '../src/neo/docker'
import { type DockerNeo, startNeo } from '../src/neo/docker-neo'
import { resolveImage } from '../src/neo/image'
import {
  defaultJevKeyFile,
  JEV_HELPERS,
  LEGACY_JEV_HELPERS,
  usableJevKeyFile,
} from '../src/neo/jev'
import { NeoDownError, type NeoRunLine } from '../src/types'

const TITLE = 'Neo evals probe'
const hasJevKey = await usableJevKeyFile(defaultJevKeyFile()).then(
  () => true,
  () => false,
)
let image = ''
let page: ReturnType<typeof Bun.serve> | undefined
const temps: string[] = []

beforeAll(async () => {
  image = await resolveImage(process.env.NEO_EVALS_IMAGE)
  // The container reaches this Mac's loopback as host.docker.internal (Docker Desktop).
  page = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: () =>
      new Response(
        `<!doctype html><title>${TITLE}</title><h1>Hello from the host</h1><a href="#next">next</a>`,
        { headers: { 'content-type': 'text/html' } },
      ),
  })
})

afterAll(async () => {
  page?.stop(true)
  for (const dir of temps) await rm(dir, { recursive: true, force: true })
})

function stamp(): string {
  return `real-neo-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`
}

/** The objects carrying a run's stamp label: what must be gone after `stop()`. */
async function labelled(runStamp: string): Promise<string[]> {
  const filter = `label=${LABELS.run}=${runStamp}`
  const lines = async (args: string[]) => {
    const child = Bun.spawn(['docker', ...args], {
      stdout: 'pipe',
      stderr: 'pipe',
    })
    const [out, code] = await Promise.all([
      new Response(child.stdout).text(),
      child.exited,
    ])
    if (code !== 0) throw new Error(`docker ${args.join(' ')} failed`)
    return out.split('\n').filter(Boolean)
  }
  return [
    ...(await lines(['ps', '-a', '-q', '--filter', filter])),
    ...(await lines(['volume', 'ls', '-q', '--filter', filter])),
  ]
}

async function start(runStamp: string, jev = false): Promise<DockerNeo> {
  return startNeo({
    taskId: 'real-neo-probe',
    runStamp,
    image,
    jev,
    idleCloseSeconds: 6_000,
  })
}

describe('Docker Neo, real container', () => {
  test(
    'runs scripts on a local page, saves its evidence, then leaves nothing by its label',
    async () => {
      const runStamp = stamp()
      const neo = await start(runStamp)
      try {
        expect(neo.toolsSeen).toEqual(['run'])
        expect(neo.tool.description.length).toBeGreaterThan(100)
        expect(await labelled(runStamp)).toHaveLength(2)
        const state = (await neo.readSettings()) as {
          settings: { tabs: { idleCloseSeconds: number; scope: string } }
          file: { state: string }
        }
        expect(state.file.state).toBe('applied')
        expect(state.settings.tabs).toMatchObject({
          idleCloseSeconds: 6_000,
          scope: 'task',
        })

        const url = `http://host.docker.internal:${page?.port}/probe`
        const opened = await neo.run({
          code: `await page.goto(${JSON.stringify(url)}); return await page.title()`,
          step: 0,
          by: 'harness',
          timeoutMs: 60_000,
        })
        expect(opened).toMatchObject({ isError: false, status: 'ok' })
        expect(opened.text).toContain(TITLE)
        expect(opened.runId).toBeString()

        const threw = await neo.run({
          code: "await page.locator('a').click(); throw new Error('boom from the script')",
          step: 1,
          by: 'model',
          timeoutMs: 30_000,
        })
        expect(threw).toMatchObject({ isError: true, status: 'error' })
        expect(threw.text).toContain('boom from the script')

        const dir = await mkdtemp(join(tmpdir(), 'real-neo-task-'))
        temps.push(dir)
        expect(await neo.collectEvidence(dir)).toEqual({
          runs: 2,
          missingRecords: 0,
          missingFiles: 0,
        })
        const lines = (await readFile(join(dir, 'neo-runs.jsonl'), 'utf8'))
          .trim()
          .split('\n')
          .map((line) => JSON.parse(line) as NeoRunLine)
        expect(lines.map((line) => [line.step, line.by, line.kind])).toEqual([
          [0, 'harness', 'run'],
          [1, 'model', 'run'],
        ])
        const first = lines[0]
        if (first?.kind !== 'run') throw new Error('expected a run line')
        expect(first.runId).toBe(opened.runId as string)
        expect(first.complete).toBe(true)
        expect(first.pages).toContainEqual({ url, title: TITLE })
        expect(first.screenshots.length).toBeGreaterThan(0)
        for (const shot of first.screenshots) {
          expect(shot.file).toStartWith('screenshots/')
          expect((await stat(join(dir, shot.file))).size).toBeGreaterThan(1_000)
        }
        expect(first.screenshots.some((shot) => shot.url === url)).toBe(true)
        expect(lines[1]).toMatchObject({ status: 'error' })
      } finally {
        await neo.stop()
      }
      expect(await labelled(runStamp)).toEqual([])
    },
    { timeout: 300_000 },
  )

  test(
    'a container killed mid-task: the next run throws NeoDownError, and stop still cleans up',
    async () => {
      const runStamp = stamp()
      const neo = await start(runStamp)
      try {
        const reply = await neo.run({
          code: 'return 1 + 1',
          step: 0,
          by: 'harness',
          timeoutMs: 30_000,
        })
        expect(reply).toMatchObject({ text: '2', isError: false, status: 'ok' })
        const kill = Bun.spawn(['docker', 'kill', neo.containerId], {
          stdout: 'ignore',
          stderr: 'pipe',
        })
        expect(await kill.exited).toBe(0)
        const error = await neo
          .run({ code: 'return 2', step: 1, by: 'model', timeoutMs: 30_000 })
          .catch((caught) => caught)
        expect(error).toBeInstanceOf(NeoDownError)
      } finally {
        await neo.stop()
      }
      expect(await labelled(runStamp)).toEqual([])
    },
    { timeout: 300_000 },
  )

  // A task's time limit aborts the run in flight. The browser may already have acted, so the
  // evidence must still show that run: its record is found by the request id it was sent with.
  test(
    'a run the caller gave up on still shows in the evidence, found by its request id',
    async () => {
      const runStamp = stamp()
      const neo = await start(runStamp)
      try {
        const url = `http://host.docker.internal:${page?.port}/slow`
        const controller = new AbortController()
        const slow = neo.run({
          code: `await page.goto(${JSON.stringify(url)}); await new Promise((done) => setTimeout(done, 6_000)); return 'late'`,
          step: 0,
          by: 'model',
          timeoutMs: 60_000,
          signal: controller.signal,
        })
        setTimeout(() => controller.abort('time_limit'), 2_000)
        expect(await slow.catch((caught) => caught)).toBe('time_limit')

        const dir = await mkdtemp(join(tmpdir(), 'real-neo-task-'))
        temps.push(dir)
        expect(await neo.collectEvidence(dir)).toEqual({
          runs: 1,
          missingRecords: 0,
          missingFiles: 0,
        })
        const [line] = (await readFile(join(dir, 'neo-runs.jsonl'), 'utf8'))
          .trim()
          .split('\n')
          .map((text) => JSON.parse(text) as NeoRunLine)
        if (line?.kind !== 'run') throw new Error('expected a run line')
        expect(line).toMatchObject({ step: 0, by: 'model', complete: true })
        expect(line.runId).toMatch(/\S/)
        expect(line.pages).toContainEqual({ url, title: TITLE })
      } finally {
        await neo.stop()
      }
      expect(await labelled(runStamp)).toEqual([])
    },
    { timeout: 300_000 },
  )

  test.skipIf(!hasJevKey)(
    'with Jev on, Neo offers every Jev helper (none is called)',
    async () => {
      const runStamp = stamp()
      const neo = await start(runStamp, true)
      try {
        const expected = neo.tool.description.includes('`neo.jevFind(page')
          ? JEV_HELPERS
          : LEGACY_JEV_HELPERS
        for (const helper of expected) {
          expect(neo.tool.description).toContain(`\`${helper}(page`)
        }
      } finally {
        await neo.stop()
      }
      expect(await labelled(runStamp)).toEqual([])
    },
    { timeout: 300_000 },
  )
})
