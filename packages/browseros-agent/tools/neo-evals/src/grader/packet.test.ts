import { describe, expect, test } from 'bun:test'
import { runLine, step } from './fixtures/attempt'
import { jpeg } from './fixtures/jpeg'
import { FIXTURE_INSTRUCTION, FIXTURE_RUBRIC } from './fixtures/release'
import {
  buildPacket,
  clipMiddle,
  type Packet,
  type PacketEvidence,
  selectScreenshots,
} from './packet'

const ANSWER = 'The "Rapid 3000" boils a litre in 2:10 and costs 49,95 €.'
/** Sol's 272,000-token window less the judge's 64,000-token output cap. */
const SOL_INPUT = 208_000

function evidence(overrides: Partial<PacketEvidence> = {}): PacketEvidence {
  return {
    task: {
      id: 'fix-001',
      title: 'Compare two kettles',
      startUrl: 'https://shop.example/kettles',
      instruction: FIXTURE_INSTRUCTION,
    },
    rubric: FIXTURE_RUBRIC,
    steps: [step(1), step(2)],
    finalResult: ANSWER,
    files: [],
    screenshots: [],
    ...overrides,
  }
}

function build(overrides: Partial<PacketEvidence>, maxTokens: number): Packet {
  const packet = buildPacket(evidence(overrides), maxTokens)
  if (!packet) throw new Error('the packet did not fit')
  return packet
}

const texts = ({ content }: Packet) =>
  content.flatMap((part) => (part.type === 'text' ? [part.text] : []))
const images = ({ content }: Packet) =>
  content.filter((part) => part.type === 'image')
const stepNumbers = (packet: Packet) =>
  [
    ...texts(packet)
      .join('\n')
      .matchAll(/^\[step (\d+)\]/gm),
  ].map((match) => Number(match[1]))

const screenshots = (count: number) =>
  Array.from({ length: count }, (_, index) => ({
    step: index + 1,
    url: `https://shop.example/${index + 1}`,
    title: 'Kettles',
    jpeg: jpeg(index + 1),
  }))

describe('the sections the judge prompt names', () => {
  test('come in its order, each whole when there is room', () => {
    const packet = build(
      {
        steps: [
          step(1, { note: 'Opening the shop.', runStatus: 'timeout' }),
          step(2, { code: 'return 2', reply: '2' }),
        ],
        files: [
          { name: 'prices.csv', size: 12, text: 'a;b\n1;2', reason: null },
          { name: 'photo.png', size: 900, text: null, reason: 'binary' },
        ],
        screenshots: screenshots(1),
      },
      SOL_INPUT,
    )
    const sections = texts(packet)
    expect(sections.map((text) => /^<?\/?\[?\w+/.exec(text)?.[0])).toEqual([
      '<task',
      '<website',
      '<rubric',
      '<agent_trajectory',
      '<final_result',
      '<output_files',
      '<screenshots',
      '[screenshot',
      '</screenshots',
    ])
    expect(sections[0]).toBe(`<task>\n${FIXTURE_INSTRUCTION}\n</task>`)
    expect(sections[1]).toContain('https://shop.example/kettles')
    for (const { id, requirement } of FIXTURE_RUBRIC) {
      expect(sections[2]).toContain(`[${id}] `)
      expect(sections[2]).toContain(requirement)
    }
    expect(sections[3]).toContain(
      '[step 1] neo_run (status timeout)\nagent note:\nOpening the shop.\ncode:\n',
    )
    expect(sections[3]).toContain(
      '[step 2] neo_run (status ok)\ncode:\nreturn 2\ntool result:\n2',
    )
    expect(sections[4]).toBe(`<final_result>\n${ANSWER}\n</final_result>`)
    expect(sections[5]).toContain('prices.csv (12 bytes) ---\na;b\n1;2')
    expect(sections[5]).toContain('photo.png (900 bytes): binary')
    expect(sections[7]).toBe(
      '[screenshot after step 1] https://shop.example/1 (Kettles)',
    )
  })

  test('each screenshot follows its own label, as a JPEG', () => {
    const { content } = build({ screenshots: screenshots(2) }, SOL_INPUT)
    const image = (step: number) => ({
      type: 'image' as const,
      mimeType: 'image/jpeg',
      data: jpeg(step).toString('base64'),
    })
    expect(content.slice(-5, -1)).toEqual([
      {
        type: 'text',
        text: '[screenshot after step 1] https://shop.example/1 (Kettles)',
      },
      image(1),
      {
        type: 'text',
        text: '[screenshot after step 2] https://shop.example/2 (Kettles)',
      },
      image(2),
    ])
  })

  test('a long tool result keeps its start and end, with the omission marked', () => {
    const reply = `START${'x'.repeat(30_000)}END`
    const text = texts(build({ steps: [step(1, { reply })] }, SOL_INPUT)).join()
    expect(text).toContain('START')
    expect(text).toContain('END')
    expect(text).toMatch(/\[… 2\d{4} characters omitted …\]/)
  })

  test('no steps and no downloads say so', () => {
    const text = texts(build({ steps: [] }, SOL_INPUT)).join('\n')
    expect(text).toContain('<agent_trajectory>\n(no steps)\n')
    expect(text).toContain('<output_files>\nNone\n')
  })
})

describe('the bound', () => {
  /** Measured on the packet itself, at the rates the module documents as its conservative ones. */
  const tokens = (packet: Packet) =>
    Buffer.byteLength(texts(packet).join('')) / 2.5 +
    images(packet).length * 2_000

  const longRun = (count: number, reply: string) =>
    Array.from({ length: count }, (_, index) =>
      step(index + 1, {
        note: 'n'.repeat(2_000),
        code: 'c'.repeat(4_000),
        reply: `step ${index + 1} starts ${reply} step ${index + 1} ends`,
      }),
    )

  test('100 steps of 30,000-character replies and 15 screenshots fit the judge, first and last steps and the answer whole', () => {
    const steps = longRun(100, 'r'.repeat(30_000))
    const packet = build({ steps, screenshots: screenshots(15) }, SOL_INPUT)
    expect(tokens(packet)).toBeLessThanOrEqual(SOL_INPUT)
    // Most of the room is used: shrinking stops as soon as the packet fits.
    expect(tokens(packet)).toBeGreaterThan(SOL_INPUT * 0.75)
    expect(packet.tokens).toBeGreaterThanOrEqual(tokens(packet))
    expect(packet.omittedSteps).toBe(0)
    expect(images(packet)).toHaveLength(15)
    const text = texts(packet).join('\n')
    for (const number of [1, 2, 3, 91, 95, 99, 100]) {
      expect(text).toContain(`step ${number} starts`)
      expect(text).toContain(`step ${number} ends`)
    }
    expect(text).toContain(ANSWER)
  })

  test('text that takes more bytes per character is clipped harder', () => {
    const steps = longRun(100, '価'.repeat(30_000))
    const packet = build({ steps, screenshots: screenshots(48) }, SOL_INPUT)
    expect(tokens(packet)).toBeLessThanOrEqual(SOL_INPUT)
    expect(images(packet)).toHaveLength(48)
    expect(texts(packet).join('\n')).toContain('step 100 ends')
  })

  test('when tighter clips are not enough, steps go from the middle, and the gap says which', () => {
    const steps = longRun(100, 'r'.repeat(30_000))
    const packet = build({ steps }, 20_000)
    expect(tokens(packet)).toBeLessThanOrEqual(20_000)
    const kept = stepNumbers(packet)
    expect(kept.length).toBe(100 - packet.omittedSteps)
    expect(kept.slice(0, 3)).toEqual([1, 2, 3])
    expect(kept.slice(-10)).toEqual([91, 92, 93, 94, 95, 96, 97, 98, 99, 100])
    const gap = /\[steps (\d+) to (\d+) omitted/.exec(texts(packet).join('\n'))
    const missing = steps
      .map((each) => each.step)
      .filter((number) => !kept.includes(number))
    expect([Number(gap?.[1]), Number(gap?.[2])]).toEqual([
      missing.at(0) as number,
      missing.at(-1) as number,
    ])
    expect(texts(packet).join('\n')).toContain(ANSWER)
  })

  test('the first 3 and last 10 steps are never left out: below them there is no packet', () => {
    const steps = longRun(100, 'r'.repeat(30_000))
    const budgets = Array.from({ length: 200 }, (_, index) => index * 100)
    const smallest = budgets
      .map((maxTokens) => buildPacket(evidence({ steps }), maxTokens))
      .find((packet) => packet !== null)
    expect(smallest && stepNumbers(smallest)).toEqual([
      1, 2, 3, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100,
    ])
  })

  test('many downloads are clipped with the steps', () => {
    const files = Array.from({ length: 60 }, (_, index) => ({
      name: `file-${index}.txt`,
      size: 20_000,
      text: 'f'.repeat(20_000),
      reason: null,
    }))
    const packet = build({ files }, SOL_INPUT)
    expect(tokens(packet)).toBeLessThanOrEqual(SOL_INPUT)
    expect(texts(packet).join('\n')).toContain('file-59.txt')
  })

  test('what cannot fit is refused rather than sent', () => {
    const finalResult = 'a'.repeat(600_000)
    expect(buildPacket(evidence({ finalResult }), SOL_INPUT)).toBeNull()
  })
})

test('clipMiddle never returns more than it was allowed', () => {
  expect(clipMiddle('short', 100)).toBe('short')
  for (const limit of [200, 600, 6_000]) {
    expect(clipMiddle('x'.repeat(50_000), limit).length).toBeLessThanOrEqual(
      limit,
    )
  }
})

describe('selectScreenshots', () => {
  const shot = (number: number, name = 'last') => ({
    file: `screenshots/${number}-${name}.jpg`,
    operationId: `op-${number}-${name}`,
    url: `https://shop.example/${number}`,
    title: '',
  })
  const runs = (count: number) =>
    Array.from({ length: count + 1 }, (_, number) =>
      runLine(number, { screenshots: [shot(number, 'first'), shot(number)] }),
    )
  const chosen = (count: number, max: number) =>
    selectScreenshots(runs(count), max).map(({ step, file }) => {
      expect(file).toBe(`screenshots/${step}-last.jpg`)
      return step
    })

  test('takes the last one of each of the model’s steps, in order', () => {
    expect(chosen(4, 15)).toEqual([1, 2, 3, 4])
  })

  test('with more steps than room, keeps the final third and spreads the rest', () => {
    expect(chosen(30, 15)).toEqual([
      2, 4, 7, 9, 12, 14, 17, 19, 22, 24, 26, 27, 28, 29, 30,
    ])
    expect(chosen(100, 48)).toHaveLength(48)
    expect(chosen(5, 1)).toEqual([5])
    expect(chosen(5, 0)).toEqual([])
  })
})
