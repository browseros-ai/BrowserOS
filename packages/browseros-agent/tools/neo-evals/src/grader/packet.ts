/**
 * The judge's user message: the sections judge-prompt.txt names, in its order.
 *
 * The release publishes the prompt but not its evidence builder, so this follows the prompt's own
 * description: numbered steps, long tool results clipped in the middle with the omission marked,
 * every screenshot labelled with its step. Scores are comparable in kind with the published ones,
 * not a replay of them.
 *
 * A long attempt would overflow the judge's window, so the packet is fitted to a token budget:
 *
 *   everything at the usual clips ─▶ tighter clips ─▶ fewer middle steps ─▶ give up (null)
 *
 * The task, the rubric, the final answer, the screenshots and the first and last steps always stay.
 */

import type { ImageContent, TextContent } from '@earendil-works/pi-ai'
import type { RubricItem } from '../odysseys'
import type { NeoRunLine, PublicTask, TrajectoryStep } from '../types'

export interface PacketEvidence {
  readonly task: PublicTask
  readonly rubric: readonly RubricItem[]
  readonly steps: readonly TrajectoryStep[]
  readonly finalResult: string
  readonly files: readonly OutputFile[]
  readonly screenshots: readonly LoadedScreenshot[]
}

/** A file the browser downloaded during the attempt. */
export interface OutputFile {
  readonly name: string
  readonly size: number
  /** Null when there is no text to show; `reason` then says why. */
  readonly text: string | null
  readonly reason: string | null
}

export interface ChosenScreenshot {
  readonly step: number
  /** Relative to the task folder. */
  readonly file: string
  readonly url: string
  readonly title: string
}

export interface LoadedScreenshot extends Omit<ChosenScreenshot, 'file'> {
  readonly jpeg: Buffer
}

export interface Packet {
  readonly content: ReadonlyArray<TextContent | ImageContent>
  /** The estimate that was fitted. Real use is lower. */
  readonly tokens: number
  /** Steps left out of the middle to make it fit. */
  readonly omittedSteps: number
}

/**
 * Rates that run high on purpose, so a packet that fits here fits the judge. Real judge requests of
 * this benchmark, billed by OpenAI, came to 2.7–3.4 bytes of text per token and 1,100–1,700 tokens
 * per 1600×913 screenshot, the only size Neo takes.
 */
const BYTES_PER_TOKEN = 2.5
const SCREENSHOT_TOKENS = 2_000

export function estimateTextTokens(text: string): number {
  return Math.ceil(Buffer.byteLength(text) / BYTES_PER_TOKEN)
}

/** The usual clips, in characters. A smaller `scale` tightens them all. */
const CLIPS = { note: 2_000, code: 4_000, reply: 6_000, file: 20_000 }
const TIGHTEST_SCALE = 0.1
/** Steps that are never left out. */
const FIRST_STEPS = 3
const LAST_STEPS = 10

interface Shrink {
  readonly scale: number
  readonly omittedSteps: number
}

/** The largest packet whose estimate is at most `maxTokens`, or null when none is. */
export function buildPacket(
  evidence: PacketEvidence,
  maxTokens: number,
): Packet | null {
  const screenshots = evidence.screenshots.flatMap(screenshotParts)
  for (const shrink of shrinks(evidence.steps.length)) {
    const content = [
      ...sections(evidence, shrink).map(textPart),
      textPart('<screenshots>'),
      ...screenshots,
      textPart('</screenshots>'),
    ]
    const tokens = content.reduce(
      (sum, part) =>
        sum +
        (part.type === 'text'
          ? estimateTextTokens(part.text)
          : SCREENSHOT_TOKENS),
      0,
    )
    if (tokens <= maxTokens) {
      return { content, tokens, omittedSteps: shrink.omittedSteps }
    }
  }
  return null
}

/** Every way to shrink a packet of `steps` steps, mildest first. */
function* shrinks(steps: number): Generator<Shrink> {
  for (let scale = 1; scale > TIGHTEST_SCALE; scale *= 0.85) {
    yield { scale, omittedSteps: 0 }
  }
  const middle = Math.max(0, steps - FIRST_STEPS - LAST_STEPS)
  for (let omittedSteps = 0; omittedSteps <= middle; omittedSteps++) {
    yield { scale: TIGHTEST_SCALE, omittedSteps }
  }
}

function sections(evidence: PacketEvidence, shrink: Shrink): string[] {
  const { task, rubric, finalResult, files } = evidence
  const section = (name: string, text: string) =>
    `<${name}>\n${text}\n</${name}>`
  return [
    section('task', task.instruction),
    section('website', task.startUrl || 'No website provided'),
    section(
      'rubric',
      rubric
        .map(
          ({ id, name, weight, requirement }) =>
            `[${id}] ${name} (weight ${weight})\n${requirement}`,
        )
        .join('\n\n'),
    ),
    section('agent_trajectory', trajectory(evidence.steps, shrink)),
    section('final_result', finalResult),
    section(
      'output_files',
      files.map((file) => outputFile(file, shrink.scale)).join('\n\n') ||
        'None',
    ),
  ]
}

function trajectory(
  steps: readonly TrajectoryStep[],
  { scale, omittedSteps }: Shrink,
): string {
  if (steps.length === 0) return '(no steps)'
  const blocks = steps.map((step) => stepBlock(step, scale))
  if (omittedSteps > 0) {
    // The gap sits in the middle of the steps that may go, so both ends keep their neighbours.
    const mayGo = steps.length - FIRST_STEPS - LAST_STEPS
    const from = FIRST_STEPS + Math.floor((mayGo - omittedSteps) / 2)
    const gap = steps.slice(from, from + omittedSteps)
    blocks.splice(
      from,
      omittedSteps,
      `[steps ${gap.at(0)?.step} to ${gap.at(-1)?.step} omitted: the run is longer than fits here]`,
    )
  }
  return blocks.join('\n\n')
}

function stepBlock(step: TrajectoryStep, scale: number): string {
  return [
    `[step ${step.step}] neo_run (status ${step.runStatus})`,
    ...(step.note
      ? [`agent note:\n${clipMiddle(step.note, CLIPS.note * scale)}`]
      : []),
    `code:\n${clipMiddle(step.code, CLIPS.code * scale)}`,
    `tool result:\n${clipMiddle(step.reply, CLIPS.reply * scale)}`,
  ].join('\n')
}

function outputFile(file: OutputFile, scale: number): string {
  const title = `${file.name} (${file.size} bytes)`
  return file.text === null
    ? `--- ${title}: ${file.reason} ---`
    : `--- ${title} ---\n${clipMiddle(file.text, CLIPS.file * scale)}`
}

/** A page's address can be a whole `data:` document; its start is enough to say which page it was. */
const LABEL_CHARS = 500

function screenshotParts(shot: LoadedScreenshot): [TextContent, ImageContent] {
  const url = shot.url.slice(0, LABEL_CHARS)
  const title = shot.title ? ` (${shot.title.slice(0, LABEL_CHARS)})` : ''
  return [
    textPart(`[screenshot after step ${shot.step}] ${url}${title}`),
    {
      type: 'image',
      mimeType: 'image/jpeg',
      data: shot.jpeg.toString('base64'),
    },
  ]
}

function textPart(text: string): TextContent {
  return { type: 'text', text }
}

/** `text` cut in the middle to `limit` characters, the omission marked where it happened. */
export function clipMiddle(text: string, limit: number): string {
  if (text.length <= limit) return text
  const keep = Math.max(0, Math.floor(limit) - 60)
  const head = Math.ceil(keep / 2)
  const tail = keep - head
  return `${text.slice(0, head)}\n[… ${text.length - keep} characters omitted …]\n${text.slice(text.length - tail)}`
}

/**
 * Up to `max` screenshots spread over the run: the last one of each of the model's steps. With more
 * steps than room, the final third of the room goes to the last steps, where the answer was read,
 * and the rest is spread evenly over the earlier ones.
 */
export function selectScreenshots(
  runs: readonly NeoRunLine[],
  max: number,
): ChosenScreenshot[] {
  const perStep = runs.flatMap((run) => {
    const last =
      run.kind === 'run' && run.by === 'model' && run.screenshots.at(-1)
    if (!last) return []
    const { file, url, title } = last
    return [{ step: run.step, file, url, title }]
  })
  if (perStep.length <= max) return perStep
  const tail = Math.ceil(max / 3)
  const earlier = perStep.slice(0, perStep.length - tail)
  const room = max - tail
  const spread = Array.from({ length: room }, (_, index) =>
    Math.floor(((index + 0.5) * earlier.length) / room),
  )
  return [
    ...earlier.filter((_, index) => spread.includes(index)),
    ...perStep.slice(earlier.length),
  ]
}
