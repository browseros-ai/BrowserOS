import { describe, expect, test } from 'bun:test'
import { join } from 'node:path'
import { packageRoot } from './paths'
import { loadSpec, parseJevList, parseSpec, SpecError } from './spec'

const GATEWAY =
  'oven/bun@sha256:b0885548002187f088af5c7e04008f852c0a30cbe4192b5d75c3266a7f0b01f5'

function specText(overrides: Record<string, string> = {}): string {
  const parts: Record<string, string> = {
    name: 'name: test-spec',
    benchmark: 'benchmark: odysseys2',
    tasks: 'tasks:\n  - cmub-052\n  - cmub-002',
    jev: "jev: ['on', 'off']",
    reps: 'reps: 1',
    systemPrompt: 'systemPrompt: ../prompts/system.md',
    model: `model:
  provider: openai
  model: gpt-6.2-astra
  reasoningEffort: medium
  maxOutputTokens: 16000
  attemptUsdEstimate: 9
  price: { inputPerM: 8, cachedInputPerM: 0.4, cacheWritePerM: 10, outputPerM: 40, asOf: '2026-12-01', source: pricing page }`,
    budgets: `budgets:
  maxTurns: 40
  attemptMinutes: 30
  gradeReserveMinutes: 6
  runTimeoutMs: 120000
  replyChars: 30000
  usd: 25
  maxRuns: 5`,
    neo: 'neo:\n  source: origin/feat/neo-jev-helpers',
    egress: `egress:\n  gatewayImage: ${GATEWAY}`,
    odysseys2: `odysseys2:
  repo: https://github.com/ljang0/odysseys2-benchmark.git
  commit: 02d42e1437b0154bd1313026957d4262f627102a
  judgePromptSha256: fc10c11068d0189a45b565a456260981ca7d6d757369b997bf20a5b543eec0d3
  judge:
    model: gpt-5.6-luna
    reasoningEffort: xhigh
    price: { inputPerM: 0.2, cachedInputPerM: 0.02, outputPerM: 1.2, asOf: '2026-12-01', source: pricing page }`,
    ...overrides,
  }
  return Object.values(parts).join('\n')
}

const SPEC_PATH = '/specs/evals/test.yaml'

describe('parseSpec', () => {
  test('reads tasks as a list, arms, budgets and the judge', () => {
    const spec = parseSpec(specText(), SPEC_PATH)
    expect(spec.tasks).toEqual(['cmub-052', 'cmub-002'])
    expect(spec.jev).toEqual(['on', 'off'])
    expect(spec.model.model).toBe('gpt-6.2-astra')
    expect(spec.model.price?.cacheWritePerM).toBe(10)
    expect(spec.budgets).toMatchObject({
      usd: 25,
      maxRuns: 5,
      attemptMinutes: 30,
      gradeReserveMinutes: 6,
    })
    expect(spec.odysseys2?.judge.model).toBe('gpt-5.6-luna')
    expect(spec.systemPromptPath).toBe('/specs/prompts/system.md')
  })

  test('command-line overrides win over the file', () => {
    const spec = parseSpec(specText(), SPEC_PATH, {
      tasks: ['cmub-048'],
      jev: ['off'],
      budgetUsd: 3,
      maxRuns: 1,
    })
    expect(spec.tasks).toEqual(['cmub-048'])
    expect(spec.jev).toEqual(['off'])
    expect(spec.budgets.usd).toBe(3)
    expect(spec.budgets.maxRuns).toBe(1)
  })

  test('a bare YAML on/off (booleans to a YAML 1.1 reader) still means the arm', () => {
    const spec = parseSpec(specText({ jev: 'jev: [on, off]' }), SPEC_PATH)
    expect(spec.jev).toEqual(['on', 'off'])
  })

  test.each([
    ['no tasks', { tasks: 'tasks: []' }, /at least one task/],
    ['a task twice', { tasks: 'tasks: [a, a]' }, /twice/],
    ['an arm twice', { jev: "jev: ['on', 'on']" }, /twice/],
    ['a bad arm', { jev: "jev: ['maybe']" }, /'on' or 'off'/],
    [
      'an unpinned gateway',
      { egress: 'egress:\n  gatewayImage: oven/bun:latest' },
      /pinned by digest/,
    ],
    [
      'a branch as the benchmark commit',
      {
        odysseys2:
          'odysseys2:\n  repo: x\n  commit: main\n  judgePromptSha256: y\n  judge: { model: m, price: { inputPerM: 1, cachedInputPerM: 1, outputPerM: 1, asOf: a, source: s } }',
      },
      /40-hex/,
    ],
    [
      'a negative budget',
      {
        budgets:
          'budgets: { maxTurns: 4, attemptMinutes: 5, gradeReserveMinutes: 1, runTimeoutMs: 30000, replyChars: 30000, usd: -1, maxRuns: 1 }',
      },
      /usd must be >= 0/,
    ],
    [
      'a grade reserve past the cap',
      {
        budgets:
          'budgets: { maxTurns: 4, attemptMinutes: 5, gradeReserveMinutes: 5, runTimeoutMs: 30000, replyChars: 30000, usd: 1, maxRuns: 1 }',
      },
      /gradeReserveMinutes/,
    ],
  ])('refuses %s', (_name, overrides, message) => {
    expect(() => parseSpec(specText(overrides), SPEC_PATH)).toThrow(message)
  })

  test('a paid model without a price is refused', () => {
    const model = 'model:\n  provider: openai\n  model: gpt-6.2-astra'
    expect(() => parseSpec(specText({ model }), SPEC_PATH)).toThrow(SpecError)
  })

  test('the shipped specs parse', async () => {
    const pilot = await loadSpec(
      join(packageRoot(), 'evals', 'odysseys2-pilot.yaml'),
    )
    expect(pilot.tasks.length).toBeGreaterThan(0)
    expect(pilot.budgets.usd).toBeLessThanOrEqual(25)
    expect(pilot.budgets.maxRuns).toBeLessThanOrEqual(5)
    expect(pilot.budgets.attemptMinutes).toBeLessThanOrEqual(30)
    const probe = await loadSpec(join(packageRoot(), 'evals', 'probe.yaml'))
    expect(probe.model.provider).toBe('scripted')
    expect(probe.budgets.usd).toBe(0)
  })
})

describe('model choice', () => {
  const LUNA_PRICE =
    "{ inputPerM: 0.2, cachedInputPerM: 0.02, cacheWritePerM: 0.25, outputPerM: 1.2, asOf: '2026-12-01', source: pricing page }"
  const ASTRA_PRICE =
    "{ inputPerM: 8, cachedInputPerM: 0.4, cacheWritePerM: 10, outputPerM: 40, asOf: '2026-12-01', source: pricing page }"
  const named = (choice: string) =>
    specText({
      model: `model: ${choice}
models:
  luna: { provider: openai, model: gpt-5.6-luna, reasoningEffort: high, attemptUsdEstimate: 1, price: ${LUNA_PRICE} }
  astra: { provider: openai, model: gpt-6.2-astra, reasoningEffort: medium, attemptUsdEstimate: 5, price: ${ASTRA_PRICE} }`,
    })

  test('model names an entry of models, with its own price and cost estimate', () => {
    const spec = parseSpec(named('luna'), SPEC_PATH)
    expect(spec.model).toMatchObject({
      provider: 'openai',
      model: 'gpt-5.6-luna',
      reasoningEffort: 'high',
      attemptUsdEstimate: 1,
    })
    expect(spec.model.price?.inputPerM).toBe(0.2)
  })

  test('--model picks another entry without editing the file', () => {
    const spec = parseSpec(named('luna'), SPEC_PATH, { model: 'astra' })
    expect(spec.model.model).toBe('gpt-6.2-astra')
    expect(spec.model.attemptUsdEstimate).toBe(5)
  })

  test('an unknown name is refused, listing the choices', () => {
    expect(() => parseSpec(named('sol'), SPEC_PATH)).toThrow(/luna, astra/)
    expect(() =>
      parseSpec(named('luna'), SPEC_PATH, { model: 'gpt-7' }),
    ).toThrow(/--model names model 'gpt-7'/)
  })

  test('--model needs a models list; an inline model has none', () => {
    expect(() => parseSpec(specText(), SPEC_PATH, { model: 'luna' })).toThrow(
      /does not list \(none\)/,
    )
  })

  test('the pilot spec offers Luna by default and Astra on request', async () => {
    const path = join(packageRoot(), 'evals', 'odysseys2-pilot.yaml')
    expect((await loadSpec(path)).model.model).toBe('gpt-5.6-luna')
    const astra = await loadSpec(path, { model: 'gpt-6.2-astra' })
    expect(astra.model.model).toBe('gpt-6.2-astra')
    expect(astra.model.price?.outputPerM).toBe(40)
  })
})

describe('parseJevList', () => {
  test('accepts on, off and both', () => {
    expect(parseJevList('on')).toEqual(['on'])
    expect(parseJevList('on,off')).toEqual(['on', 'off'])
  })

  test('refuses anything else', () => {
    expect(() => parseJevList('yes')).toThrow(SpecError)
    expect(() => parseJevList('on,on')).toThrow(SpecError)
  })
})
