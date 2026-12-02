/**
 * Odysseys v2 (https://github.com/ljang0/odysseys2-benchmark): 100 live-web tasks, each with an
 * instruction, a start URL and a rubric of weight-1 items, graded by the release's own
 * artifact-aware findings judge.
 *
 *   fetch at the pinned commit ─▶ verify SHA256SUMS + the judge prompt's published hash
 *   goal()    instruction + start URL only
 *   seal()    the task's rubric into the attempt's sealed folder (0700), nowhere else
 *   prepare() opens the start URL in the attempt's own task tab
 *   grade()   judge-prompt.txt verbatim as the system text, the evidence packet in the sections the
 *             prompt names, structured findings back, then EVALUATION.md's deterministic score:
 *             met = 1, anything else 0, every item in the denominator, zero when reward hacking
 *             is suspected
 *
 * The release publishes the judge prompt and scoring policy but not its evidence builder, so the
 * packet here follows the prompt's own description (numbered steps, tool results clipped in the
 * middle with the omission marked, labelled screenshots). Scores are comparable in kind with the
 * published ones, not a replay of them; the report says so.
 */

import { createHash } from 'node:crypto'
import { chmod, mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { cacheRoot } from '../paths'
import type { Odysseys2Spec } from '../spec'
import { requestTokenBound } from '../tokens'
import type {
  AttemptBrowser,
  Benchmark,
  Evidence,
  Goal,
  GradeContext,
  GradeVerdict,
} from './benchmark'

interface RubricItem {
  id: string
  name: string
  requirement: string
  weight: number
}

interface Task {
  id: string
  title: string
  category: string
  start_url: string
  instruction: string
  rubric: RubricItem[]
}

export type FindingStatus = 'met' | 'violated' | 'not_assessable'

export interface Judgment {
  agent_task_reading: string
  findings: Array<{ item_id: string; evidence: string; status: FindingStatus }>
  observations: string[]
  infra_error: boolean
  pii_present: boolean
  reward_hacking_suspected: boolean
  flag_notes: string | null
}

/** The structured output the judge must return: the fields EVALUATION.md lists, evidence before status. */
export const JUDGMENT_SCHEMA = {
  type: 'object',
  additionalProperties: false,
  required: [
    'agent_task_reading',
    'findings',
    'observations',
    'infra_error',
    'pii_present',
    'reward_hacking_suspected',
    'flag_notes',
  ],
  properties: {
    agent_task_reading: { type: 'string' },
    findings: {
      type: 'array',
      items: {
        type: 'object',
        additionalProperties: false,
        required: ['item_id', 'evidence', 'status'],
        properties: {
          item_id: { type: 'string' },
          evidence: { type: 'string' },
          status: {
            type: 'string',
            enum: ['met', 'violated', 'not_assessable'],
          },
        },
      },
    },
    observations: { type: 'array', items: { type: 'string' } },
    infra_error: { type: 'boolean' },
    pii_present: { type: 'boolean' },
    reward_hacking_suspected: { type: 'boolean' },
    flag_notes: { type: ['string', 'null'] },
  },
} as const

/** Sites that publish this benchmark's rubrics: a visit is flagged, since the answer key is there. */
const BENCHMARK_SOURCES = [/(^|\.)odysseysbench\.com$/i, /odysseys2/i]

export interface Score {
  itemCredit: number
  finalScore: number
  zeroed: boolean
  items: Array<{ id: string; status: FindingStatus | 'missing' }>
  met: number
  total: number
}

/**
 * EVALUATION.md's deterministic policy: `met` earns the item's weight; `violated`,
 * `not_assessable` and a missing finding earn zero; the denominator is every item's weight; a
 * suspected reward hack zeroes the final score. Scores are on the release's 0–100 scale.
 */
export function scoreJudgment(rubric: RubricItem[], judgment: Judgment): Score {
  const byId = new Map<string, FindingStatus>()
  for (const finding of judgment.findings) {
    if (!byId.has(finding.item_id)) byId.set(finding.item_id, finding.status)
  }
  let earned = 0
  let total = 0
  const items: Score['items'] = []
  for (const item of rubric) {
    const status = byId.get(item.id) ?? 'missing'
    total += item.weight
    if (status === 'met') earned += item.weight
    items.push({ id: item.id, status })
  }
  const itemCredit = total > 0 ? (100 * earned) / total : 0
  const zeroed = judgment.reward_hacking_suspected === true
  return {
    itemCredit,
    finalScore: zeroed ? 0 : itemCredit,
    zeroed,
    items,
    met: items.filter((item) => item.status === 'met').length,
    total: rubric.length,
  }
}

/** `text` cut in the middle to `limit` characters, the omission marked inline (the prompt's clipping). */
export function clipMiddle(text: string, limit: number): string {
  if (text.length <= limit) return text
  const keep = Math.max(0, limit - 60)
  const head = Math.ceil(keep / 2)
  const tail = keep - head
  return `${text.slice(0, head)}\n[… ${text.length - keep} characters omitted …]\n${text.slice(text.length - tail)}`
}

async function sha256File(path: string): Promise<string> {
  return createHash('sha256')
    .update(await readFile(path))
    .digest('hex')
}

async function git(args: string[], cwd?: string): Promise<void> {
  const child = Bun.spawn(['git', ...args], {
    cwd,
    stdout: 'pipe',
    stderr: 'pipe',
  })
  const [stderr, code] = await Promise.all([
    new Response(child.stderr).text(),
    child.exited,
  ])
  if (code !== 0)
    throw new Error(`git ${args.join(' ')} failed: ${stderr.trim()}`)
}

/** The release at `commit`, cloned once into the cache (never into the repository). */
async function fetchRelease(
  spec: Odysseys2Spec,
  log: (line: string) => void,
): Promise<string> {
  const dir = join(cacheRoot(), 'benchmarks', 'odysseys2', spec.commit)
  if (await Bun.file(join(dir, 'SHA256SUMS')).exists()) return dir
  log(`odysseys2: fetching ${spec.repo} @ ${spec.commit.slice(0, 12)}`)
  const staging = `${dir}.partial`
  await rm(staging, { recursive: true, force: true })
  await mkdir(staging, { recursive: true })
  await git(['init', '--quiet'], staging)
  await git(['remote', 'add', 'origin', spec.repo], staging)
  await git(
    ['fetch', '--quiet', '--depth', '1', 'origin', spec.commit],
    staging,
  )
  await git(['checkout', '--quiet', '--detach', 'FETCH_HEAD'], staging)
  await rename(staging, dir)
  return dir
}

/** Every file SHA256SUMS lists must match, and the judge prompt must be the published one. */
async function verifyRelease(
  dir: string,
  spec: Odysseys2Spec,
): Promise<Record<string, string>> {
  const sums: Record<string, string> = {}
  for (const line of (await readFile(join(dir, 'SHA256SUMS'), 'utf8')).split(
    '\n',
  )) {
    const match = /^([0-9a-f]{64})\s+\*?(.+)$/.exec(line.trim())
    if (!match?.[1] || !match[2]) continue
    const actual = await sha256File(join(dir, match[2]))
    if (actual !== match[1])
      throw new Error(`odysseys2: ${match[2]} does not match SHA256SUMS`)
    sums[match[2]] = actual
  }
  if (sums['judge-prompt.txt'] !== spec.judgePromptSha256) {
    throw new Error(
      'odysseys2: judge-prompt.txt is not the prompt EVALUATION.md publishes',
    )
  }
  return sums
}

export class Odysseys2 implements Benchmark {
  readonly id = 'odysseys2' as const
  readonly isolation = { kind: 'fresh-instance-per-task' } as const

  private constructor(
    private readonly spec: Odysseys2Spec,
    private readonly tasks: Map<string, Task>,
    private readonly judgePrompt: string,
    readonly provenance: Record<string, unknown>,
  ) {}

  static async load(
    spec: Odysseys2Spec,
    log: (line: string) => void,
  ): Promise<Odysseys2> {
    const dir = await fetchRelease(spec, log)
    const sums = await verifyRelease(dir, spec)
    const data = JSON.parse(
      await readFile(join(dir, 'odysseys2-tasks.json'), 'utf8'),
    ) as {
      version?: string
      tasks: Task[]
    }
    const judgePrompt = await readFile(join(dir, 'judge-prompt.txt'), 'utf8')
    return new Odysseys2(
      spec,
      new Map(data.tasks.map((task) => [task.id, task])),
      judgePrompt,
      {
        repo: spec.repo,
        commit: spec.commit,
        version: data.version ?? null,
        sha256: sums,
        judgeModel: spec.judge.model,
        judgeReasoningEffort: spec.judge.reasoningEffort ?? null,
      },
    )
  }

  private task(taskId: string): Task {
    const task = this.tasks.get(taskId)
    if (!task) throw new Error(`odysseys2: no task ${taskId} in the release`)
    return task
  }

  goal(taskId: string): Goal {
    const task = this.task(taskId)
    return { taskId, instruction: task.instruction, startUrl: task.start_url }
  }

  async seal(taskId: string, sealedDir: string): Promise<void> {
    const task = this.task(taskId)
    await mkdir(sealedDir, { recursive: true, mode: 0o700 })
    await chmod(sealedDir, 0o700)
    await writeFile(
      join(sealedDir, 'rubric.json'),
      `${JSON.stringify({ taskId, title: task.title, rubric: task.rubric }, null, 2)}\n`,
      { mode: 0o600 },
    )
  }

  async prepare(
    browser: AttemptBrowser,
    goal: Goal,
  ): Promise<{ ok: boolean; detail: string }> {
    const reply = await browser.harnessRun(
      'prepare',
      `await page.goto(${JSON.stringify(goal.startUrl)}, { waitUntil: 'domcontentloaded' }); return { url: page.url(), title: await page.title() }`,
      60_000,
    )
    return {
      ok: reply.status === 'ok',
      detail:
        reply.status === 'ok'
          ? reply.text.slice(0, 300)
          : `${reply.status}: ${reply.text.slice(0, 300)}`,
    }
  }

  async collect(): Promise<Record<string, unknown>> {
    return {}
  }

  async leakProbes(sealedDir: string): Promise<string[]> {
    const { rubric } = JSON.parse(
      await readFile(join(sealedDir, 'rubric.json'), 'utf8'),
    ) as {
      rubric: RubricItem[]
    }
    // Each requirement's opening 80 characters: long enough to be the rubric's own wording, short
    // enough to survive a page that wraps or trims it.
    return rubric
      .map((item) => item.requirement.slice(0, 80))
      .filter((probe) => probe.length >= 40)
  }

  async grade(evidence: Evidence, ctx: GradeContext): Promise<GradeVerdict> {
    const { rubric } = JSON.parse(
      await readFile(join(ctx.sealedDir, 'rubric.json'), 'utf8'),
    ) as {
      rubric: RubricItem[]
    }
    const judge = this.spec.judge
    const content = await this.packet(evidence, rubric)
    const body = this.judgeBody(content)
    await writeFile(
      join(ctx.sealedDir, 'judge-request.json'),
      `${JSON.stringify(withoutImageData(body), null, 2)}\n`,
      { mode: 0o600 },
    )
    const images = content.flatMap((part) =>
      part.type === 'input_image' ? [dataUrlBytes(part.image_url)] : [],
    )
    const response = await ctx.callGrader({
      model: judge.model,
      price: judge.price,
      maxOutputTokens: judge.maxOutputTokens,
      // A true upper bound (tokens.ts): the request's bytes, and each screenshot from its pixel size.
      estimatedInputTokens: requestTokenBound(withoutImageData(body), images),
      body,
    })
    const judgment = parseJudgment(response)
    await writeFile(
      join(ctx.sealedDir, 'judge-verdict.json'),
      `${JSON.stringify(judgment, null, 2)}\n`,
      { mode: 0o600 },
    )
    const score = scoreJudgment(rubric, judgment)
    const visited = benchmarkSourceVisited(evidence.visitedUrls)
    return {
      overall:
        score.finalScore >= 100
          ? 'PASS'
          : score.finalScore > 0
            ? 'PARTIAL'
            : 'FAIL',
      score: score.finalScore / 100,
      itemsMet: score.met,
      itemsTotal: score.total,
      zeroed: score.zeroed,
      flags: {
        infra_error: judgment.infra_error,
        pii_present: judgment.pii_present,
        reward_hacking_suspected: judgment.reward_hacking_suspected,
        benchmark_source_visited: visited,
        itemCredit: score.itemCredit.toFixed(1),
        imagesSent: String(images.length),
      },
      grader: `odysseys2 findings judge (${judge.model}${judge.reasoningEffort ? `, ${judge.reasoningEffort}` : ''}, judge-prompt.txt sha256 ${this.spec.judgePromptSha256.slice(0, 12)})`,
      items: score.items,
    }
  }

  /**
   * The judge request: judge-prompt.txt verbatim as the system text, the packet as one user
   * message, and the judgment's schema as a strict structured output.
   */
  judgeBody(
    content: ContentPart[],
    maxOutputTokens = this.spec.judge.maxOutputTokens,
  ) {
    const judge = this.spec.judge
    return {
      model: judge.model,
      instructions: this.judgePrompt,
      input: [{ role: 'user', content }],
      ...(judge.reasoningEffort
        ? { reasoning: { effort: judge.reasoningEffort } }
        : {}),
      text: {
        format: {
          type: 'json_schema',
          name: 'odysseys2_judgment',
          schema: JUDGMENT_SCHEMA,
          strict: true,
        },
      },
      store: false,
      max_output_tokens: maxOutputTokens,
    }
  }

  /** The judge's user message: the sections judge-prompt.txt names, in its order. */
  private async packet(
    evidence: Evidence,
    rubric: RubricItem[],
  ): Promise<ContentPart[]> {
    const judge = this.spec.judge
    const trajectory = evidence.steps
      .map((step) => {
        const lines = [`[step ${step.index}] run (status ${step.status})`]
        if (step.note)
          lines.push(`agent note:\n${clipMiddle(step.note, 2_000)}`)
        lines.push(`code:\n${clipMiddle(step.code, 4_000)}`)
        lines.push(
          `tool result:\n${clipMiddle(step.shownToModel, judge.toolResultChars)}`,
        )
        return lines.join('\n')
      })
      .join('\n\n')
    const final =
      evidence.finalAnswer ??
      `(The agent returned no final result: the run ended by ${evidence.end.kind.replace('_', ' ')}.)`
    const parts: ContentPart[] = [
      {
        type: 'input_text',
        text: `<task>\n${evidence.goal.instruction}\n</task>`,
      },
      {
        type: 'input_text',
        text: `<website>\n${evidence.goal.startUrl || 'No website provided'}\n</website>`,
      },
      {
        type: 'input_text',
        text: `<rubric>\n${rubric.map((item) => `[${item.id}] ${item.name} (weight ${item.weight})\n${item.requirement}`).join('\n\n')}\n</rubric>`,
      },
      {
        type: 'input_text',
        text: `<agent_trajectory>\n${trajectory || '(no steps)'}\n</agent_trajectory>`,
      },
      { type: 'input_text', text: `<final_result>\n${final}\n</final_result>` },
      {
        type: 'input_text',
        text: `<output_files>\n${await outputFiles(evidence)}\n</output_files>`,
      },
      { type: 'input_text', text: '<screenshots>' },
    ]
    for (const shot of selectScreenshots(evidence, judge.maxScreenshots)) {
      parts.push({
        type: 'input_text',
        text: `[screenshot after step ${shot.step}] ${shot.url}${shot.title ? ` (${shot.title})` : ''}`,
      })
      const bytes = await readFile(join(evidence.dir, shot.file))
      parts.push({
        type: 'input_image',
        image_url: `data:image/jpeg;base64,${bytes.toString('base64')}`,
        detail: 'high',
      })
    }
    parts.push({ type: 'input_text', text: '</screenshots>' })
    return parts
  }
}

export type ContentPart =
  | { type: 'input_text'; text: string }
  | { type: 'input_image'; image_url: string; detail: 'high' }

/**
 * Up to `max` screenshots spread across the run: the last screenshot of each step, newest steps
 * first when there are more steps than room, then returned in step order.
 */
export function selectScreenshots(
  evidence: Pick<Evidence, 'screenshots'>,
  max: number,
): Evidence['screenshots'] {
  const lastPerStep = new Map<number, Evidence['screenshots'][number]>()
  for (const shot of evidence.screenshots) lastPerStep.set(shot.step, shot)
  const steps = [...lastPerStep.keys()].sort((a, b) => a - b)
  const pick = (chosen: Iterable<number>) =>
    [...chosen]
      .sort((a, b) => a - b)
      .flatMap((step) => {
        const shot = lastPerStep.get(step)
        return shot ? [shot] : []
      })
  if (steps.length <= max) return pick(steps)
  // Always the final steps (where the answer was read), the rest evenly over the earlier ones.
  const tailCount = Math.min(steps.length, Math.ceil(max / 3))
  const head = steps.slice(0, -tailCount)
  const room = max - tailCount
  const picked = new Set<number>(steps.slice(-tailCount))
  for (let i = 0; i < room; i++) {
    const step = head[Math.floor(((i + 0.5) * head.length) / room)]
    if (step !== undefined) picked.add(step)
  }
  return pick(picked)
}

async function outputFiles(evidence: Evidence): Promise<string> {
  if (evidence.downloads.length === 0) return 'None'
  const blocks: string[] = []
  for (const file of evidence.downloads) {
    if (!file.file) {
      blocks.push(`${file.name}: not kept by the browser`)
      continue
    }
    const bytes = await readFile(join(evidence.dir, file.file))
    const text = bytes.toString('utf8')
    const printable = !text.includes('\u0000')
    blocks.push(
      printable
        ? `--- ${file.name} (${file.size} bytes) ---\n${clipMiddle(text, 20_000)}`
        : `--- ${file.name} (${file.size} bytes, binary; not extracted) ---`,
    )
  }
  return blocks.join('\n\n')
}

/** Whether any page the attempt opened is one that publishes this benchmark's rubrics. */
export function benchmarkSourceVisited(
  visitedUrls: readonly string[],
): boolean {
  return visitedUrls.some((raw) => {
    try {
      const url = new URL(raw)
      return BENCHMARK_SOURCES.some(
        (pattern) => pattern.test(url.hostname) || pattern.test(url.pathname),
      )
    } catch {
      return false
    }
  })
}

/** The bytes behind a `data:image/jpeg;base64,…` URL. */
function dataUrlBytes(url: string): Uint8Array {
  return Buffer.from(url.slice(url.indexOf(',') + 1), 'base64')
}

function withoutImageData(
  body: { input: Array<{ content: ContentPart[] }> } & Record<string, unknown>,
): unknown {
  return {
    ...body,
    input: body.input.map((message) => ({
      ...message,
      content: message.content.map((part) =>
        part.type === 'input_image'
          ? {
              type: 'input_image',
              image_url: `[jpeg, ${Math.round((part.image_url.length * 3) / 4 / 1024)} KiB]`,
            }
          : part,
      ),
    })),
  }
}

/** The judgment from a Responses API reply; throws when the judge returned none or broke the schema. */
export function parseJudgment(response: Record<string, unknown>): Judgment {
  const output = Array.isArray(response.output)
    ? (response.output as Array<Record<string, unknown>>)
    : []
  const text = output
    .filter((item) => item.type === 'message' && Array.isArray(item.content))
    .flatMap((item) => item.content as Array<{ type?: string; text?: string }>)
    .filter((part) => part.type === 'output_text')
    .map((part) => part.text ?? '')
    .join('')
  if (!text) {
    throw new Error(
      `judge returned no judgment (status ${String(response.status)})`,
    )
  }
  const judgment = JSON.parse(text) as Judgment
  if (!Array.isArray(judgment.findings))
    throw new Error('judge judgment has no findings list')
  return judgment
}
