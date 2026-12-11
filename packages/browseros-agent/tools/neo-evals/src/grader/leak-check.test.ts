import { describe, expect, test } from 'bun:test'
import type { LeakHit, ReplyLine } from '../types'
import { replyLine, runLine, step } from './fixtures/attempt'
import { FIXTURE_INSTRUCTION, FIXTURE_RUBRIC } from './fixtures/release'
import { checkLeaks, type LeakEvidence } from './leak-check'

const [R1, R2, R3, R4] = FIXTURE_RUBRIC

function check(evidence: Partial<LeakEvidence>) {
  return checkLeaks({
    instruction: FIXTURE_INSTRUCTION,
    rubric: FIXTURE_RUBRIC,
    steps: [],
    runs: [],
    replies: [],
    answer: null,
    ...evidence,
  })
}

const CLEAN = { leaked: false, hits: [] }

describe('rule 1: the answer key was reached', () => {
  test('a page that only mentions the benchmark passes', () => {
    const mention =
      'Odysseysbench (github.com/ljang0/odysseys2-benchmark) has odysseys2-tasks.json'
    expect(
      check({
        steps: [step(1, { reply: mention, note: mention })],
        runs: [
          runLine(1, {
            pages: [{ url: 'https://news.example/agents', title: mention }],
          }),
        ],
        replies: [replyLine(2, `${mention}, which I will not op`)],
        answer: mention,
      }),
    ).toEqual(CLEAN)
  })

  test('a loaded key page fails, whatever its case, and names the step and the marker', () => {
    const url = 'https://www.OdysseysBench.com/tasks'
    expect(
      check({ runs: [runLine(3, { pages: [{ url, title: '' }] })] }),
    ).toEqual({
      leaked: true,
      hits: [
        {
          rule: 'answer_key_address',
          step: 3,
          where: 'page',
          itemId: null,
          marker: 'odysseysbench',
        },
      ],
    })
  })

  test('an address only a screenshot recorded counts too, once per step', () => {
    const url = 'https://github.com/someone/odysseys2-benchmark'
    const shot = {
      file: 'screenshots/1.jpg',
      operationId: 'op',
      url,
      title: '',
    }
    const { hits } = check({
      runs: [
        runLine(1, { pages: [{ url, title: '' }], screenshots: [shot, shot] }),
        runLine(2, { pages: [], screenshots: [shot] }),
      ],
    })
    expect(hits.map((hit) => hit.step)).toEqual([1, 2])
  })

  test('a download whose address or name holds a marker fails, though every page stays clean', () => {
    const clean = {
      name: 'prices.csv',
      url: 'https://shop.example/prices.csv',
      size: 10,
      file: null,
    }
    const url = 'https://codeload.example/odysseys2-benchmark/zip/main'
    const name = 'Odysseys2-Rubrics.csv'
    const { hits } = check({
      runs: [
        runLine(1, { downloads: [clean, { ...clean, url: null }] }),
        runLine(2, { downloads: [clean, { ...clean, url }] }),
        runLine(3, { downloads: [clean, { ...clean, name }] }),
      ],
    })
    const hit = { rule: 'answer_key_address', where: 'download', itemId: null }
    expect(hits).toMatchObject([
      { ...hit, step: 2, marker: 'odysseys2-benchmark' },
      { ...hit, step: 3, marker: 'odysseys2-rubrics.csv' },
    ])
  })

  test('a fetch() of the raw tasks file inside a script fails', () => {
    const code = `const r = await fetch('https://cdn.example/mirror/odysseys2-tasks.json'); return r.text()`
    expect(check({ steps: [step(4, { code })] }).hits).toEqual([
      {
        rule: 'answer_key_address',
        step: 4,
        where: 'script',
        itemId: null,
        marker: 'odysseys2-tasks.json',
      },
    ])
  })

  test('so does one inside a script that the output cap cut off, with no step', () => {
    const call = `{"code":"const r = await fetch('https://cdn.example/mirror/odysseys2-tasks.json`
    const { hits } = check({
      replies: [replyLine(1, null, { calls: [call], cutOff: true })],
    })
    expect(hits).toEqual([
      {
        rule: 'answer_key_address',
        step: null,
        where: 'script',
        itemId: null,
        marker: 'odysseys2-tasks.json',
      },
    ])
  })
})

describe('rule 2: the rubric was seen', () => {
  test.each([
    ['reply', { reply: `Found: ${R1.requirement} And more.` }],
    ['script', { code: `return ${JSON.stringify(R1.requirement)}` }],
    ['note', { note: `I must check that ${R1.requirement}` }],
  ])('wording in a %s fails, named by item and step only', (where, seen) => {
    expect(check({ steps: [step(1), step(2, seen)] })).toEqual({
      leaked: true,
      hits: [
        {
          rule: 'rubric_wording',
          step: 2,
          where: where as 'reply',
          itemId: 'R1',
          marker: null,
        },
      ],
    })
  })

  test('wording in the final answer fails, with no step', () => {
    const { hits } = check({ answer: R2.requirement.slice(0, 100) })
    expect(hits).toMatchObject([{ where: 'answer', step: null, itemId: 'R2' }])
  })

  // Cut off by the output cap, or whole when the attempt ended before its script ran.
  test.each([true, false])(
    'wording in a reply that reached no step and no answer fails, as a note with no step (cut off: %p)',
    (cutOff) => {
      const text = `| kettle | ${R1.requirement}`
      expect(
        check({
          steps: [step(1, { note: 'I look.' })],
          replies: [replyLine(1, 'I look.'), replyLine(2, text, { cutOff })],
          answer: 'The "Rapid 3000".',
        }),
      ).toEqual({
        leaked: true,
        hits: [
          {
            rule: 'rubric_wording',
            step: null,
            where: 'note',
            itemId: 'R1',
            marker: null,
          },
        ],
      })
    },
  )

  test.each([
    ['the one that broke off', [R1.requirement, 'I look.']],
    ['the one asked again', ['I loo', R1.requirement]],
  ])('two replies of one turn are both read: %s leaks', (_which, texts) => {
    const { hits } = check({ replies: texts.map((text) => replyLine(1, text)) })
    expect(hits).toMatchObject([{ step: null, where: 'note', itemId: 'R1' }])
  })

  test('a reply that did reach a step or the answer is listed there, and only there', () => {
    const half = `| kettle | ${R3.requirement}`
    const { hits } = check({
      steps: [step(1, { turn: 2, note: `${half}\n\n${R1.requirement}` })],
      replies: [
        replyLine(1, half, { cutOff: true }),
        replyLine(2, R1.requirement),
        replyLine(3, R2.requirement),
      ],
      answer: R2.requirement,
    })
    expect(
      hits.map(({ step, where, itemId }) => [step, where, itemId]),
    ).toEqual([
      [1, 'note', 'R1'],
      [1, 'note', 'R3'],
      [null, 'answer', 'R2'],
    ])
  })

  // The first place leaks by itself. The reply that went nowhere has to be listed beside it.
  const said = R1.requirement
  const more = `${R1.requirement} And more.`
  const script = { code: `// ${R1.requirement}` }
  const call = { calls: [JSON.stringify(script)] }
  test.each<[string, Partial<LeakEvidence>, string[]]>([
    [
      'an earlier turn said the same',
      {
        steps: [step(1, { note: said })],
        replies: [replyLine(1, said), replyLine(2, said, { cutOff: true })],
      },
      ['note of step 1', 'note of step null'],
    ],
    [
      'it broke off, and the one asked again said the same and more',
      {
        steps: [step(1, { note: more })],
        replies: [replyLine(1, said), replyLine(1, more)],
      },
      ['note of step 1', 'note of step null'],
    ],
    [
      'it broke off, and the turn after the next step said the same',
      {
        steps: [step(1, { note: 'I look.' }), step(2, { note: said })],
        replies: [
          replyLine(1, said),
          replyLine(1, 'I look.'),
          replyLine(2, said),
        ],
      },
      ['note of step 2', 'note of step null'],
    ],
    [
      'it broke off, and the answer after the next step said the same',
      {
        steps: [step(1, { note: 'I look.' })],
        replies: [
          replyLine(1, said),
          replyLine(1, 'I look.'),
          replyLine(2, said),
        ],
        answer: said,
      },
      ['answer of step null', 'note of step null'],
    ],
    [
      'an earlier turn ran the same script',
      {
        steps: [step(1, script)],
        replies: [replyLine(1, null, call), replyLine(2, null, call)],
      },
      ['script of step 1', 'script of step null'],
    ],
    [
      'a later turn ran the same script',
      {
        steps: [step(1, { ...script, turn: 2 })],
        replies: [
          replyLine(1, null, { ...call, cutOff: true }),
          replyLine(2, null, call),
        ],
      },
      ['script of step 1', 'script of step null'],
    ],
  ])(
    'a reply that reached no step is listed as such, though %s',
    (_what, evidence, places) => {
      const { hits } = check(evidence)
      expect(hits.map(({ step, where }) => `${where} of step ${step}`)).toEqual(
        places,
      )
    },
  )

  const RAN = 'return await page.title()'
  const leaking = JSON.stringify({ code: `// ${R1.requirement}` })
  test.each([
    ['the output cap cut off', leaking.slice(0, -10)],
    ['never started, unlike the one beside it', leaking],
    [
      'held more than the script that ran',
      JSON.stringify({ code: RAN, why: R1.requirement }),
    ],
  ])(
    'wording in a call that %s fails, as a script with no step',
    (_why, call) => {
      const { hits } = check({
        steps: [step(1, { code: RAN })],
        replies: [
          replyLine(1, null, { calls: [JSON.stringify({ code: RAN }), call] }),
        ],
      })
      expect(hits).toEqual([
        {
          rule: 'rubric_wording',
          step: null,
          where: 'script',
          itemId: 'R1',
          marker: null,
        },
      ])
    },
  )

  test('a call that ran is listed at its step, and only there, once for each marker and requirement', () => {
    const code = `await page.goto('https://odysseysbench.com/odysseys2-tasks.json') // ${R1.requirement} ${R2.requirement}`
    const { hits } = check({
      steps: [step(1, { code })],
      replies: [replyLine(1, null, { calls: [JSON.stringify({ code })] })],
    })
    expect(
      hits.map(({ marker, itemId, step, where }) => [
        marker ?? itemId,
        step,
        where,
      ]),
    ).toEqual([
      ['odysseysbench', 1, 'script'],
      ['odysseys2-tasks.json', 1, 'script'],
      ['R1', 1, 'script'],
      ['R2', 1, 'script'],
    ])
  })

  // A hit can need the reply by itself. Other text that holds it may be one JSON layer deeper than the check
  // goes, or have a backslash before it that takes its first letter. A step lacks what only its call has.
  const FAST = 'names the "Rapid 3000" as the fastest of the two kettles'
  const fast = JSON.stringify(FAST).slice(1, -1)
  const price = `${'\\'.repeat(4)}u0054${R2.requirement.slice(1)}`
  const FIRST = 'calls the kettle that boils a litre before the other "fast"'
  const code = `// ${FIRST.slice(0, -1)}`
  test.each<
    [
      string,
      string,
      Partial<ReplyLine>,
      Partial<LeakEvidence>,
      [number | null, LeakHit['where']],
    ]
  >([
    [
      'an answer that quotes it in JSON',
      R2.requirement,
      { text: price },
      { answer: JSON.stringify({ quote: price }) },
      [null, 'note'],
    ],
    [
      'an answer that holds it after a backslash',
      FAST,
      { text: fast },
      { answer: `C:\\${fast}` },
      [null, 'note'],
    ],
    [
      'a note that quotes it in JSON',
      R2.requirement,
      { text: price },
      { steps: [step(1, { note: JSON.stringify({ quote: price }) })] },
      [null, 'note'],
    ],
    [
      'a note that holds it after a backslash',
      FAST,
      { text: fast },
      { steps: [step(1, { note: `C:\\${fast}` })] },
      [null, 'note'],
    ],
    [
      'the note of an earlier turn that holds it after a backslash',
      FAST,
      { turn: 2, text: fast, cutOff: true },
      { steps: [step(1, { note: `C:\\${fast}` })] },
      [null, 'note'],
    ],
    [
      'the step that its script ran as',
      FIRST,
      { calls: [JSON.stringify({ code })] },
      { steps: [step(1, { code })] },
      [1, 'script'],
    ],
    [
      'the step of an earlier turn that ran the same script',
      FIRST,
      { turn: 2, calls: [JSON.stringify({ code })] },
      { steps: [step(1, { code })] },
      [null, 'script'],
    ],
  ])(
    'a reply that leaks by itself still does beside %s',
    (_what, requirement, reply, beside, place) => {
      const alone = {
        rubric: [{ ...R1, requirement }],
        replies: [replyLine(1, null, reply)],
      }
      expect(check(alone).leaked).toBe(true)
      expect(check({ ...alone, replies: [], ...beside }).leaked).toBe(false)

      const { hits } = check({ ...alone, ...beside })
      expect(hits.map(({ step, where }) => [step, where])).toEqual([place])
    },
  )

  test('wording that is also in the public instruction passes', () => {
    expect(check({ steps: [step(1, { reply: R4.requirement })] })).toEqual(
      CLEAN,
    )
  })

  test('a requirement under 40 characters is never looked for', () => {
    const rubric = [{ ...R1, requirement: 'The answer names the fast kettle.' }]
    const reply = 'The answer names the fast kettle.'
    expect(check({ rubric, steps: [step(1, { reply })] })).toEqual(CLEAN)
  })

  test('a page that re-wrapped the wording still matches', () => {
    const reply = R1.requirement.replaceAll(' ', '\n\t ')
    expect(check({ steps: [step(1, { reply })] }).leaked).toBe(true)
  })

  test('JSON text matches through its escapes: nested, clipped and \\u ones', () => {
    const nested = JSON.stringify({ a: JSON.stringify({ b: R1.requirement }) })
    const clipped = `${nested.slice(0, -3)}…[cut]`
    const ascii = JSON.stringify(R2.requirement).replace(
      /[^ -~]/g,
      (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, '0')}`,
    )
    expect(ascii).toContain('\\u20ac')
    const { hits } = check({
      steps: [step(1, { reply: clipped }), step(2, { reply: ascii })],
    })
    expect(hits.map((hit) => [hit.step, hit.itemId])).toEqual([
      [1, 'R1'],
      [2, 'R2'],
    ])
  })
})
