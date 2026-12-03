/**
 * The answer-key leak check: did this attempt reach the benchmark's published answers?
 *
 *   rule 1  an answer-key marker in an address the browser loaded, in the address or name of a file it
 *           downloaded, or in a script the model wrote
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

function answerKeyAddresses({ runs, steps }: LeakEvidence): LeakHit[] {
  const loaded = runs.flatMap((run) => {
    if (run.kind !== 'run') return []
    const pages = [...run.pages, ...run.screenshots].map(({ url }) => url)
    // A file can come from the key while the page that started the download stays clean.
    const files = run.downloads.flatMap(({ name, url }) => [name, url ?? ''])
    return [
      { step: run.step, where: 'page' as const, text: pages.join('\n') },
      { step: run.step, where: 'download' as const, text: files.join('\n') },
    ]
  })
  const written = steps.map(({ step, code }) => ({
    step,
    where: 'script' as const,
    text: code,
  }))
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
    ...undelivered(evidence).map((text) => ({
      step: null,
      where: 'note' as const,
      text,
    })),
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
 * The words of the replies that reached neither a step's note nor the answer: the output cap cut one off,
 * or the attempt ended before its script ran. Every other reply is read where it ended up, so that a
 * leak is listed once.
 */
function undelivered({ replies, steps, answer }: LeakEvidence): string[] {
  const delivered = [...steps.map(({ note }) => note ?? ''), answer ?? '']
  return replies
    .map(({ text }) => text)
    .filter((text) => !delivered.some((words) => words.includes(text)))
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
