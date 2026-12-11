import { expect, test } from 'bun:test'
import type { Attempt } from './evidence'
import {
  attemptRecord,
  missingLine,
  replyLine,
  runLine,
  step,
} from './fixtures/attempt'
import { missingRecords } from './records'

/** The log of replies with a line for each of these turns. */
const repliesIn = (...turns: number[]) =>
  turns.map((turn) => replyLine(turn, 'I look.'))

/** Whole unless a test takes something away: steps 1 and 2, Neo's records of steps 0 to 2, three turns, an answer. */
function gaps(overrides: Partial<Attempt> = {}): string[] {
  return missingRecords({
    record: attemptRecord(),
    steps: [step(1), step(2)],
    runs: [runLine(0), runLine(1), runLine(2)],
    replies: repliesIn(1, 2, 3),
    answer: 'The "Rapid 3000".',
    tornLines: [],
    ...overrides,
  })
}

/** What `attempt.json` says when the evidence pass wrote `runs` lines. */
const counting = (runs: number) =>
  attemptRecord({ evidence: { runs, missingRecords: 0, missingFiles: 0 } })

const partial = { complete: false }

test.each<[string, Partial<Attempt>, string[]]>([
  [
    'both logs',
    { steps: [], runs: [] },
    [
      'no line in trajectory.jsonl: steps 1, 2',
      'neo-runs.jsonl has 0 of its 3 lines',
      'no line in neo-runs.jsonl: step 0',
    ],
  ],
  [
    'a counted step, though the log has as many lines as it should',
    { steps: [step(1), step(1)] },
    ['no line in trajectory.jsonl: step 2'],
  ],
  [
    'the record of step 0',
    { runs: [runLine(1), runLine(2)] },
    [
      'neo-runs.jsonl has 2 of its 3 lines',
      'no line in neo-runs.jsonl: step 0',
    ],
  ],
  [
    'the record of a later step',
    { runs: [runLine(0), runLine(2)] },
    [
      'neo-runs.jsonl has 2 of its 3 lines',
      'no line in neo-runs.jsonl: step 1',
    ],
  ],
  [
    'the record of a step, with another run in its place',
    { runs: [runLine(0), runLine(1), runLine(2, { runId: 'run-9' })] },
    ['no line in neo-runs.jsonl: step 2'],
  ],
  [
    'the record of a step that a stop cut off, which only the count knows of',
    { record: counting(4) },
    ['neo-runs.jsonl has 3 of its 4 lines'],
  ],
  [
    'everything Neo recorded, when nobody collected it',
    { record: attemptRecord({ evidence: null }) },
    ["Neo's run records were never collected"],
  ],
  [
    'a record that Neo could not hand over',
    { runs: [runLine(0), runLine(1), missingLine(2)] },
    ['Neo could not hand over its run record: step 2'],
  ],
  [
    'part of a record, named once for a step with two runs',
    {
      record: counting(4),
      runs: [
        runLine(0, partial),
        runLine(0, partial),
        runLine(1),
        runLine(2, partial),
      ],
    },
    ["Neo's run record is not whole: steps 0, 2"],
  ],
  [
    'the replies of two turns, though the log has as many lines as it should',
    { replies: repliesIn(2, 2, 2) },
    ['no line in replies.jsonl: turns 1, 3'],
  ],
  [
    'the reply of one turn',
    { replies: repliesIn(1, 2) },
    [
      'whole lines in replies.jsonl: 2, but attempt.json counts 3',
      'no line in replies.jsonl: turn 3',
    ],
  ],
  [
    'any reply, in a log that is there',
    { replies: [] },
    [
      'whole lines in replies.jsonl: 0, but attempt.json counts 3',
      'no line in replies.jsonl: turns 1, 2, 3',
    ],
  ],
  [
    'a reply that broke off, though each turn has a line',
    { record: attemptRecord({ replyLines: 4 }) },
    ['whole lines in replies.jsonl: 3, but attempt.json counts 4'],
  ],
  [
    'a reply that broke off before any turn counted',
    { record: attemptRecord({ turns: 0, replyLines: 1 }), replies: [] },
    ['whole lines in replies.jsonl: 0, but attempt.json counts 1'],
  ],
  [
    'the log of the replies it counts',
    { replies: null },
    ['whole lines in replies.jsonl: 0, but attempt.json counts 3'],
  ],
  [
    'a count that has all its replies',
    { replies: repliesIn(1, 2, 3, 3) },
    ['whole lines in replies.jsonl: 4, but attempt.json counts 3'],
  ],
  [
    'a count of its replies, though each turn has a line',
    { record: attemptRecord({ replyLines: null }) },
    ['the runner could not read replies.jsonl to count its lines'],
  ],
  [
    'a count of its replies, when no turn and no line can tell',
    { record: attemptRecord({ turns: 0, replyLines: null }), replies: [] },
    ['the runner could not read replies.jsonl to count its lines'],
  ],
  [
    'the end of a line',
    { tornLines: ['trajectory.jsonl:3'] },
    ['cut off in the middle: trajectory.jsonl:3'],
  ],
  [
    'the answer it promises',
    { answer: null },
    ['answer.md is missing or empty'],
  ],
  [
    'an answer with words in it',
    { answer: ' \n' },
    ['answer.md is missing or empty'],
  ],
])('an attempt without %s has a gap, and its name', (_what, lacking, notes) => {
  expect(gaps(lacking)).toEqual(notes)
})

test.each<[string, Partial<Attempt>]>([
  ['everything in its place', {}],
  [
    'a step Neo never gave a run id, which has no record to miss',
    {
      steps: [step(1), step(2, { runId: null, runStatus: 'no_reply' })],
      record: counting(2),
      runs: [runLine(0), runLine(1)],
    },
  ],
  [
    'a step whose reply was cut off but whose record was found',
    { steps: [step(1), step(2, { runId: null, runStatus: 'no_reply' })] },
  ],
  [
    'a step 0 that Neo never started',
    { record: counting(2), runs: [runLine(1), runLine(2)] },
  ],
  [
    'no answer, when the agent ran out of turns',
    { record: attemptRecord({ reason: 'turn_limit' }), answer: null },
  ],
  [
    'a log of replies that the run was too old to keep',
    {
      record: attemptRecord({ repliesKept: undefined, replyLines: undefined }),
      replies: null,
    },
  ],
  [
    'any number of replies, in a run from before they were counted',
    {
      record: attemptRecord({ replyLines: undefined }),
      replies: repliesIn(1, 2, 2, 3),
    },
  ],
  [
    'a reply that broke off, before the one asked again in its turn or at the very end',
    {
      record: attemptRecord({ replyLines: 5 }),
      replies: repliesIn(1, 2, 2, 3, 4),
    },
  ],
  [
    'an attempt that ended before its first reply',
    { record: attemptRecord({ turns: 0, replyLines: 0 }), replies: [] },
  ],
  [
    'a screenshot Neo could not hand over',
    {
      runs: [runLine(0), runLine(1, { missingFiles: ['op: 404'] }), runLine(2)],
    },
  ],
])('%s is no gap', (_what, attempt) => {
  expect(gaps(attempt)).toEqual([])
})
