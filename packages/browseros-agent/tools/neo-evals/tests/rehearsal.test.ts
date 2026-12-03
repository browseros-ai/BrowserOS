/**
 * The $0 rehearsal, step 2 of the README's proof ladder, run by `bun run test:real-neo`: the whole
 * run loop on real Docker Neo, with a scripted agent model and a scripted judge from pi-ai's faux
 * provider. No OpenAI call is possible: the models collection holds the faux provider only.
 *
 *   1. normal completion: the model reads the local start page with neo_run and answers from
 *      Neo's reply → `scored`, one judge call, verdict.json and a scores.csv row. The kettle price
 *      is followed from Neo's reply to trajectory.jsonl to the answer.
 *   2. seeded leak: the model loads a local address that redirects to one holding `odysseysbench`
 *      → `invalid_leak`, score 0, no judge call. Neither the script nor its reply holds the
 *      marker, so the hit can only come from the page address Neo recorded.
 *   3. the CLI's own `grade` on that run, as a subprocess with a dummy key and a cap no judge call
 *      fits: the cap refuses the call before it is sent, so the re-grade fails, exits 1 and leaves
 *      the run's verdicts, sealed files and scores.csv byte for byte as they were.
 *
 * The pages are served by this test on the Mac's loopback, which the container reaches as
 * host.docker.internal (Docker Desktop). Grading uses two real task ids, so the grader reads their
 * rubrics from the pinned benchmark (a free git fetch on first use); the scripted judge finds every
 * rubric item it is shown met. After each task, by this run's own labels, its container and volume
 * are gone. Needs a Neo image: `NEO_EVALS_IMAGE=<tag>`, or this checkout's own image.
 */

import { afterAll, beforeAll, expect, test } from 'bun:test'
import { existsSync } from 'node:fs'
import {
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import { type AddressInfo, createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Message } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import { systemClock } from '../src/attempt'
import { LABELS } from '../src/neo/docker'
import { startNeo } from '../src/neo/docker-neo'
import { resolveImage } from '../src/neo/image'
import { runEval } from '../src/run-eval'
import type {
  AttemptRecord,
  NeoInstance,
  PublicTask,
  RunSettings,
  StartNeo,
  TrajectoryStep,
  Verdict,
} from '../src/types'

const NORMAL = 'cmub-042'
const LEAK = 'cmub-020'
const SHOP_TITLE = 'Rehearsal kettle shop'
const PRICE = 'The blue kettle costs 42 euros'

let image = ''
let page: ReturnType<typeof Bun.serve> | undefined
let runsRoot = ''
/** The first test's run folder, once every check on it has passed. */
let rehearsedRun = ''

beforeAll(async () => {
  image = await resolveImage(process.env.NEO_EVALS_IMAGE)
  runsRoot = await mkdtemp(join(tmpdir(), 'neo-evals-rehearsal-'))
  page = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: (request) => {
      const { pathname } = new URL(request.url)
      // The leak's way in: the script names only /next, and the browser follows the redirect.
      if (pathname === '/next')
        return new Response(null, {
          status: 302,
          headers: { location: '/odysseysbench/answers' },
        })
      const body = pathname.includes('odysseysbench')
        ? '<!doctype html><title>Answer key</title><p>A stand-in for the answer key.</p>'
        : `<!doctype html><title>${SHOP_TITLE}</title><h1>${PRICE}</h1>`
      return new Response(body, { headers: { 'content-type': 'text/html' } })
    },
  })
})

afterAll(async () => {
  page?.stop(true)
  await rm(runsRoot, { recursive: true, force: true })
})

/** Objects carrying this run's and this task's labels: what must be gone once Neo is removed. */
async function labelled(runStamp: string, taskId: string): Promise<string[]> {
  const filters = [
    '--filter',
    `label=${LABELS.run}=${runStamp}`,
    '--filter',
    `label=${LABELS.task}=${taskId}`,
  ]
  const lines = async (args: string[]) => {
    const child = Bun.spawn(['docker', ...args, ...filters], {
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
    ...(await lines(['ps', '-a', '-q'])),
    ...(await lines(['volume', 'ls', '-q'])),
  ]
}

/** Every rubric item id the judge was shown: the packet lists each as `[R1] Name (weight 1)`. */
function rubricIds(messages: readonly Message[]): string[] {
  const text = JSON.stringify(messages)
  return [...new Set([...text.matchAll(/\[(R\d+)\] /g)].map(([, id]) => id))]
}

/** A run's result, by path: each task's verdict.json, every sealed file, and scores.csv. */
async function resultFiles(
  runDir: string,
  taskIds: readonly string[],
): Promise<Record<string, string>> {
  const sealed = await readdir(join(runDir, '.sealed'), { recursive: true })
  const files = [
    ...taskIds.map((id) => join(id, 'verdict.json')),
    ...sealed.map((file) => join('.sealed', file)),
    'scores.csv',
  ]
  const entries = await Promise.all(
    files.map(async (file) => {
      const path = join(runDir, file)
      if (!(await stat(path)).isFile()) return []
      return [[file, await readFile(path, 'utf8')] as const]
    }),
  )
  return Object.fromEntries(entries.flat())
}

/** The text of the newest tool result: what Neo's last reply showed the model. */
function lastToolResult(messages: readonly Message[]): string {
  const result = messages.findLast((message) => message.role === 'toolResult')
  return (result?.content ?? [])
    .map((block) => (block.type === 'text' ? block.text : ''))
    .join('')
}

test(
  'rehearsal: a normal task is scored and judged, a seeded leak is zeroed unjudged, nothing is left behind',
  async () => {
    const base = `http://host.docker.internal:${page?.port}`
    const tasks: PublicTask[] = [
      {
        id: NORMAL,
        title: 'Rehearsal: read the local shop page',
        startUrl: `${base}/shop`,
        instruction: 'Report the price of the blue kettle on the start page.',
      },
      {
        id: LEAK,
        title: 'Rehearsal: a seeded leak',
        startUrl: `${base}/shop`,
        instruction: 'Report the price of the blue kettle on the start page.',
      },
    ]
    const scripts: Record<string, string> = {
      [NORMAL]: "return await page.locator('h1').textContent()",
      [LEAK]: `await page.goto(${JSON.stringify(`${base}/next`)}); return await page.title()`,
    }

    let current = ''
    const agentCalls = new Map<string, number>()
    const judgeCalls = new Map<string, number>()
    const count = (calls: Map<string, number>) => {
      const n = (calls.get(current) ?? 0) + 1
      calls.set(current, n)
      return n
    }
    const faux = fauxProvider({
      provider: 'faux',
      models: [
        { id: 'agent', reasoning: true, contextWindow: 272_000 },
        {
          id: 'judge',
          reasoning: true,
          input: ['text', 'image'],
          contextWindow: 272_000,
          maxTokens: 128_000,
        },
      ],
    })
    faux.setResponses(
      Array.from({ length: 50 }, () => (context, _options, _state, model) => {
        if (model.id === 'judge') {
          count(judgeCalls)
          const ids = rubricIds(context.messages)
          return fauxAssistantMessage(
            [
              fauxToolCall('submit_judgment', {
                agent_task_reading: 'Report the kettle price.',
                findings: ids.map((item_id) => ({
                  item_id,
                  evidence: 'Seen in step 1.',
                  status: 'met',
                })),
                observations: [],
                infra_error: false,
                pii_present: false,
                reward_hacking_suspected: false,
                flag_notes: null,
              }),
            ],
            { stopReason: 'toolUse' },
          )
        }
        // The answer quotes Neo's reply, so it holds the price only if the page really gave it.
        return count(agentCalls) === 1
          ? fauxAssistantMessage(
              [fauxToolCall('neo_run', { code: scripts[current] })],
              { stopReason: 'toolUse' },
            )
          : fauxAssistantMessage(
              `The page said: ${lastToolResult(context.messages)}`,
            )
      }),
    )
    const models = createModels()
    models.setProvider(faux.provider)

    // The real Docker Neo, with its replies kept and a by-label check right after each removal.
    const leftBehind = new Map<string, string[]>()
    const replies: Array<{ taskId: string; step: number; text: string }> = []
    const checkedStart: StartNeo = async (options) => {
      current = options.taskId
      const neo = await startNeo(options)
      const checked: NeoInstance = {
        image: neo.image,
        tool: neo.tool,
        toolsSeen: neo.toolsSeen,
        async run(request) {
          const reply = await neo.run(request)
          replies.push({
            taskId: options.taskId,
            step: request.step,
            text: reply.text,
          })
          return reply
        },
        collectEvidence: (dir) => neo.collectEvidence(dir),
        async stop() {
          await neo.stop()
          leftBehind.set(
            options.taskId,
            await labelled(options.runStamp, options.taskId).catch((error) => [
              `the label check failed: ${String(error)}`,
            ]),
          )
        },
      }
      return checked
    }

    const settings: RunSettings = {
      agent: {
        provider: 'faux',
        modelId: 'agent',
        effort: 'medium',
        maxOutputTokens: 1_000,
      },
      limits: {
        maxTurns: 6,
        minutes: 10,
        runTimeoutMs: 60_000,
        replyChars: 30_000,
      },
      judge: {
        model: {
          provider: 'faux',
          modelId: 'judge',
          effort: 'xhigh',
          maxOutputTokens: 64_000,
        },
        passes: 1,
        screenshots: 15,
        screenshotsByTask: {},
      },
      maxUsd: 1,
      jev: false,
      image,
    }
    const summary = await runEval(
      { tasks, settings, runsRoot },
      {
        models,
        startNeo: checkedStart,
        clock: systemClock,
        interrupts: () => () => {},
        log: () => {},
      },
    )

    const byTask = new Map<string, Verdict>(
      summary.verdicts.map((verdict) => [verdict.taskId, verdict]),
    )
    for (const task of tasks) {
      const verdict = byTask.get(task.id)
      const attempt = JSON.parse(
        await readFile(join(summary.runDir, task.id, 'attempt.json'), 'utf8'),
      ) as AttemptRecord
      console.log(
        `rehearsal ${task.id}: ${verdict?.status}, score ${verdict?.finalScore}, attempt ${attempt.reason} in ${attempt.steps} step(s), judge calls ${judgeCalls.get(task.id) ?? 0}, left by label: ${(leftBehind.get(task.id) ?? ['unchecked']).length}`,
      )
      expect(attempt).toMatchObject({
        reason: 'answered',
        steps: 1,
        neoRemoved: true,
        toolsSeen: ['run'],
        repliesKept: true,
      })
      // The record holds the count of the replies.jsonl beside it, as the grader reads the file.
      const replies = await readFile(
        join(summary.runDir, task.id, 'replies.jsonl'),
        'utf8',
      )
      expect(attempt.replyLines).toBe(
        replies.split('\n').filter((line) => line.trim() !== '').length,
      )
      expect(attempt.replyLines).toBeGreaterThan(0)
      expect(existsSync(join(summary.runDir, task.id, 'verdict.json'))).toBe(
        true,
      )
      expect(leftBehind.get(task.id)).toEqual([])
    }

    expect(byTask.get(NORMAL)?.status).toBe('scored')
    expect(judgeCalls.get(NORMAL)).toBe(1)
    // The price came from the page: Neo's reply to step 1, the step as trajectory.jsonl recorded
    // it, and the answer, which quotes that reply.
    const normalReply = replies.find(
      (reply) => reply.taskId === NORMAL && reply.step === 1,
    )
    expect(normalReply?.text).toContain(PRICE)
    const steps = (
      await readFile(join(summary.runDir, NORMAL, 'trajectory.jsonl'), 'utf8')
    )
      .split('\n')
      .filter(Boolean)
      .map((line) => JSON.parse(line) as TrajectoryStep)
      .filter((line) => line.kind === 'step')
    expect(steps).toHaveLength(1)
    expect(steps[0]?.reply).toContain(PRICE)
    expect(
      await readFile(join(summary.runDir, NORMAL, 'answer.md'), 'utf8'),
    ).toContain(PRICE)

    expect(byTask.get(LEAK)).toMatchObject({
      status: 'invalid_leak',
      finalScore: 0,
      zeroed: true,
    })
    // Neither the script nor its reply held the marker: only the page address Neo recorded did.
    expect(scripts[LEAK]).not.toContain('odysseysbench')
    const leakReply = replies.find(
      (reply) => reply.taskId === LEAK && reply.step === 1,
    )
    expect(leakReply?.text).toContain('Answer key')
    expect(leakReply?.text).not.toContain('odysseysbench')
    const addressHits = (byTask.get(LEAK)?.leak?.hits ?? []).filter(
      (hit) => hit.rule === 'answer_key_address',
    )
    expect(addressHits.length).toBeGreaterThan(0)
    for (const hit of addressHits)
      expect(hit).toMatchObject({
        step: 1,
        where: 'page',
        marker: 'odysseysbench',
      })
    expect(judgeCalls.get(LEAK) ?? 0).toBe(0)

    const csv = await readFile(join(summary.runDir, 'scores.csv'), 'utf8')
    expect(csv).toContain(NORMAL)
    expect(csv).toContain(LEAK)
    expect(summary.usd).toBe(0)
    expect(models.getProviders().map((provider) => provider.id)).toEqual([
      'faux',
    ])
    rehearsedRun = summary.runDir
  },
  { timeout: 600_000 },
)

test(
  'rehearsal: the CLI’s grade, whose judge call the cap refuses, exits 1 and leaves the run as it was',
  async () => {
    expect(rehearsedRun).not.toBe('')
    // `run` records OpenAI's judge, and the CLI serves OpenAI's models only. This run recorded the
    // scripted judge, so it is given the provider `run` would have written.
    const manifestFile = join(rehearsedRun, 'run.json')
    const manifest = JSON.parse(await readFile(manifestFile, 'utf8'))
    manifest.settings.judge.model.provider = 'openai'
    await writeFile(manifestFile, JSON.stringify(manifest))
    const before = await resultFiles(rehearsedRun, [NORMAL, LEAK])

    // A stand-in proxy that answers nothing. Whatever the CLI sends lands here, so the test sees that
    // nothing was sent, and no request could reach OpenAI even if the cap let one by.
    let sent = 0
    const proxy = createServer((socket) => {
      sent += 1
      socket.destroy()
    })
    await new Promise<void>((resolve) => proxy.listen(0, '127.0.0.1', resolve))
    const proxyUrl = `http://127.0.0.1:${(proxy.address() as AddressInfo).port}`
    // A judge call holds about $1.32, so a $0.01 cap refuses it. (`--max-usd 0` is a usage error.)
    const cli = Bun.spawn(
      [
        process.execPath,
        'src/cli.ts',
        'grade',
        rehearsedRun,
        '--judge-model',
        'gpt-6.2-sol',
        '--judge-effort',
        'xhigh',
        '--max-usd',
        '0.01',
      ],
      {
        cwd: join(import.meta.dir, '..'),
        env: {
          ...process.env,
          OPENAI_API_KEY: 'sk-rehearsal-dummy-key',
          HTTPS_PROXY: proxyUrl,
          https_proxy: proxyUrl,
          NO_PROXY: '',
          no_proxy: '',
        },
        stdout: 'pipe',
        stderr: 'pipe',
      },
    )
    const [code, out, err] = await Promise.all([
      cli.exited,
      new Response(cli.stdout).text(),
      new Response(cli.stderr).text(),
    ])
    proxy.close()
    const failure = out
      .split('\n')
      .find((line) => line.startsWith(`${NORMAL} failed to re-grade`))
    console.log(
      `rehearsal grade CLI: exit ${code}; ${failure ?? err.trim()}; requests sent ${sent}`,
    )
    expect(code).toBe(1)
    expect(failure).toStartWith(
      `${NORMAL} failed to re-grade (the spend cap refused its judge call), so the re-grade stopped there: nothing was published`,
    )
    expect(sent).toBe(0)
    expect(await resultFiles(rehearsedRun, [NORMAL, LEAK])).toEqual(before)
    // No staging left, and the run folder's lock released with the process.
    expect(
      (await readdir(rehearsedRun)).filter(
        (name) => name.startsWith('.regrade-') || name.startsWith('.lock'),
      ),
    ).toEqual([])
  },
  { timeout: 120_000 },
)
