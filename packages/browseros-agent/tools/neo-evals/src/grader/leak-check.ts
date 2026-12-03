/**
 * The answer-key leak check: did this attempt reach the benchmark's published answers?
 *
 *   rule 1  an answer-key marker in an address the browser loaded, in the address or name of a file it
 *           downloaded, or in a script the model wrote, whether it ran or not
 *   rule 2  a rubric requirement's opening words in anything the model saw or wrote, unless the
 *           public instruction holds them too
 *
 * Rule 1 never reads page text, so a site that only mentions the benchmark disqualifies nobody. The
 * rules cover each other: the first knows the places, the second the wording, wherever it was
 * copied to. Hits name items, markers and steps, never the text, so a verdict can carry them.
 */

import { ANSWER_KEY_MARKERS, type RubricItem } from '../odysseys'
import type {
  LeakCheck,
  LeakHit,
  NeoRunLine,
  ReplyLine,
  TrajectoryStep,
} from '../types'

export interface LeakEvidence {
  readonly instruction: string
  readonly rubric: readonly RubricItem[]
  readonly steps: readonly TrajectoryStep[]
  readonly runs: readonly NeoRunLine[]
  readonly replies: readonly ReplyLine[]
  readonly answer: string | null
}

/** Long enough to be the rubric's own wording, short enough to survive a page that trims it. */
const PROBE_CHARS = 80
/** Anything shorter could be anybody's sentence. */
const SHORTEST_REQUIREMENT = 40

export function checkLeaks(evidence: LeakEvidence): LeakCheck {
  const hits = [...answerKeyAddresses(evidence), ...rubricWording(evidence)]
  return { leaked: hits.length > 0, hits }
}

function answerKeyAddresses(evidence: LeakEvidence): LeakHit[] {
  const loaded = evidence.runs.flatMap((run) => {
    if (run.kind !== 'run') return []
    const pages = [...run.pages, ...run.screenshots].map(({ url }) => url)
    // A file can come from the key while the page that started the download stays clean.
    const files = run.downloads.flatMap(({ name, url }) => [name, url ?? ''])
    return [
      { step: run.step, where: 'page' as const, text: pages.join('\n') },
      { step: run.step, where: 'download' as const, text: files.join('\n') },
    ]
  })
  const written = [
    ...evidence.steps.map(({ step, code }) => ({
      step,
      where: 'script' as const,
      text: code,
    })),
    ...undelivered(evidence).filter(({ where }) => where === 'script'),
  ]
  return [...loaded, ...written].flatMap(({ step, where, text }) => {
    const lower = text.toLowerCase()
    return ANSWER_KEY_MARKERS.filter((marker) =>
      lower.includes(marker.toLowerCase()),
    ).map((marker) => ({
      rule: 'answer_key_address' as const,
      step,
      where,
      itemId: null,
      marker,
    }))
  })
}

function rubricWording(evidence: LeakEvidence): LeakHit[] {
  const { instruction, rubric, steps, answer } = evidence
  const given = squash(instruction)
  const probes = rubric
    .filter(({ requirement }) => requirement.length >= SHORTEST_REQUIREMENT)
    .map(({ id, requirement }) => ({
      id,
      text: squash(requirement).trim().slice(0, PROBE_CHARS).trimEnd(),
    }))
    .filter(({ text }) => !given.includes(text))
  const seen = [
    ...steps.flatMap(({ step, note, code, reply }) => [
      { step, where: 'note' as const, text: note ?? '' },
      { step, where: 'script' as const, text: code },
      { step, where: 'reply' as const, text: reply },
    ]),
    { step: null, where: 'answer' as const, text: answer ?? '' },
    ...undelivered(evidence),
  ]
  return seen.flatMap(({ step, where, text }) => {
    const readings = unescapedLayers(text).map(squash)
    return probes
      .filter((probe) =>
        readings.some((reading) => reading.includes(probe.text)),
      )
      .map(({ id }) => ({
        rule: 'rubric_wording' as const,
        step,
        where,
        itemId: id,
        marker: null,
      }))
  })
}

/**
 * What the model wrote that reached neither a step nor the answer: the output cap cut a reply off, it broke
 * off and was asked again in the same turn, or the attempt ended before its script ran. Text counts as a
 * note, the arguments of a call as a script. What did reach one is read there, so that a leak is listed once.
 */
function undelivered({ replies, steps, answer }: LeakEvidence) {
  const delivered = [...steps.map(({ note }) => note ?? ''), answer ?? '']
  const notes = replies
    .map(({ text }) => text)
    .filter((text) => !delivered.some((words) => words.includes(text)))
  // A call that ran, and held nothing but its script, is in its step.
  const ran = new Set(steps.map(({ code }) => JSON.stringify({ code })))
  const scripts = replies
    .flatMap(({ calls }) => calls)
    .filter((call) => !ran.has(call))
  return [
    ...notes.map((text) => ({ step: null, where: 'note' as const, text })),
    ...scripts.map((text) => ({ step: null, where: 'script' as const, text })),
  ]
}

/** Whitespace runs count as one space, so wording a page re-wrapped still matches. */
function squash(text: string): string {
  return text.replace(/\s+/g, ' ')
}

const JSON_ESCAPES: Record<string, string> = {
  '"': '"',
  '\\': '\\',
  '/': '/',
  b: '\b',
  f: '\f',
  n: '\n',
  r: '\r',
  t: '\t',
}
/** JSON nests rarely deeper than this in a reply: a script returning JSON text, inside Neo's reply. */
const UNESCAPE_LAYERS = 3

/**
 * `text` as it is, then with its JSON escapes undone layer by layer. Replies are often JSON text,
 * nested or clipped mid-way, where a quoted requirement would never match as written.
 */
function unescapedLayers(text: string): string[] {
  const layers = [text]
  let current = text
  for (let layer = 0; layer < UNESCAPE_LAYERS; layer++) {
    const next = current.replace(
      /\\(?:u([0-9a-fA-F]{4})|(["\\/bfnrt]))/g,
      (sequence, unit: string | undefined, char: string) =>
        unit
          ? String.fromCharCode(Number.parseInt(unit, 16))
          : (JSON_ESCAPES[char] ?? sequence),
    )
    if (next === current) break
    layers.push(next)
    current = next
  }
  return layers
}
