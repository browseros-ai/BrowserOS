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

type Place = Pick<LeakHit, 'step' | 'where'>

/** A text to look through, and the place its hits are listed under. */
interface Passage extends Place {
  readonly text: string
}

export function checkLeaks(evidence: LeakEvidence): LeakCheck {
  const found = [...answerKeyAddresses(evidence), ...rubricWording(evidence)]
  // A reply that reached a step is read there and by itself, so a leak in it is found twice, at one place.
  const byPlace = new Map(found.map((hit) => [JSON.stringify(hit), hit]))
  return { leaked: found.length > 0, hits: [...byPlace.values()] }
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
    ...replied(evidence).filter(({ where }) => where === 'script'),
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
    ...replied(evidence),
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
 * Every reply of the model, its text as a note and the arguments of its calls as scripts. Some are in no other
 * file: the output cap cut one off, it broke off and was asked again in the same turn, or the attempt ended
 * before its script ran. One that did reach a step or the answer goes under that place, to be listed once.
 *
 * That place is all that is decided here. No reply may be left out for being in another text, which can read
 * differently: a backslash before the reply takes its first letter, and JSON around it adds a layer of escapes
 * to those that `unescapedLayers` undoes.
 */
function replied(evidence: LeakEvidence): Passage[] {
  return evidence.replies.flatMap((reply) => [
    { ...placeOfWords(reply, evidence), text: reply.text },
    ...reply.calls.map((call) => ({
      ...placeOfCall(call, reply, evidence),
      text: call,
    })),
  ])
}

/**
 * A reply's words go into the note of the next step, which can be a later turn's. After the last step they can
 * be the answer. Only a whole part of the note counts, as `agent.ts` joins them: a reply that broke off reached
 * no step, but the one asked again in its turn may begin with the same words.
 */
function placeOfWords(
  { turn, text }: ReplyLine,
  { steps, answer }: LeakEvidence,
): Place {
  const next = steps.find((step) => step.turn >= turn)
  if (!next) return { step: null, where: text === answer ? 'answer' : 'note' }
  const part = (words: string) => `\n\n${words}\n\n`
  const noted = part(next.note ?? '').includes(part(text))
  return { step: noted ? next.step : null, where: 'note' }
}

/** A call ran as a step of its own turn. The same script in another turn is another call. */
function placeOfCall(
  call: string,
  { turn }: ReplyLine,
  { steps }: LeakEvidence,
): Place {
  const ran = steps.find(
    (step) =>
      step.turn === turn && JSON.stringify({ code: step.code }) === call,
  )
  return { step: ran?.step ?? null, where: 'script' }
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
