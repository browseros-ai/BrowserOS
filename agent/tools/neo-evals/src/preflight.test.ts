import { describe, expect, it } from 'bun:test'
import { createModels } from '@earendil-works/pi-ai/models'
import { fauxProvider } from '@earendil-works/pi-ai/providers/faux'
import { openaiProvider } from '@earendil-works/pi-ai/providers/openai'
import {
  modelProblem,
  preflightGrade,
  preflightRun,
  type RunPreflightDeps,
} from './preflight'
import { DEFAULTS, type ModelChoice, type PublicTask } from './types'

/** The real catalog the CLI uses: pi-ai's OpenAI provider, unmodified. */
function catalog() {
  const models = createModels()
  models.setProvider(openaiProvider())
  return models
}

const madeUpJudge: ModelChoice = {
  ...DEFAULTS.judge.model,
  modelId: 'made-up-model',
}

function task(id: string): PublicTask {
  return {
    id,
    title: `Task ${id}`,
    startUrl: `https://example.com/${id}`,
    instruction: `Do ${id}.`,
  }
}

/** Run deps whose Docker, image and benchmark checks record that they ran. */
function runDeps(overrides: Partial<RunPreflightDeps> = {}) {
  const touched: string[] = []
  const deps: RunPreflightDeps = {
    env: { OPENAI_API_KEY: 'sk-test' },
    models: catalog(),
    dockerProblem: async () => {
      touched.push('docker')
      return null
    },
    resolveImage: async (override) => {
      touched.push(`image:${override ?? 'default'}`)
      return override ?? 'neo-sdk:resolved'
    },
    publicTask: async (id) => {
      touched.push(`task:${id}`)
      if (id === 'cmub-999') throw new Error('no such task in the benchmark')
      return task(id)
    },
    ...overrides,
  }
  return { deps, touched }
}

describe('modelProblem', () => {
  it('passes the default agent and judge: both are priced in the pinned catalog', () => {
    expect(modelProblem(catalog(), DEFAULTS.agent, 'agent')).toBeNull()
    expect(modelProblem(catalog(), DEFAULTS.judge.model, 'judge')).toBeNull()
  })

  it('refuses a model the catalog does not list, naming it and the flag that picks another', () => {
    expect(modelProblem(catalog(), madeUpJudge, 'judge')).toBe(
      "judge model openai/made-up-model is not in pi-ai's catalog, so the spend cap cannot price it. Pick a catalogued model with --judge-model <id>.",
    )
    expect(
      modelProblem(
        catalog(),
        { ...DEFAULTS.agent, modelId: 'made-up-model' },
        'agent',
      ),
    ).toContain('--model <id>')
  })

  it('refuses a listed model that has no price', () => {
    const faux = fauxProvider({
      provider: 'openai',
      models: [
        {
          id: 'unpriced',
          reasoning: true,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
        },
      ],
    })
    const models = createModels()
    models.setProvider(faux.provider)
    expect(
      modelProblem(
        models,
        { ...DEFAULTS.agent, modelId: 'unpriced', effort: 'low' },
        'agent',
      ),
    ).toContain('has no price')
  })

  it('refuses an effort the model does not support, instead of letting pi-ai clamp it', () => {
    const problem = modelProblem(
      catalog(),
      { ...DEFAULTS.judge.model, effort: 'minimal' },
      'judge',
    )
    expect(problem).toContain('does not support effort minimal')
    expect(problem).toContain('--judge-effort')
  })

  it('refuses an output cap that is not a whole number from 1 to the catalog maximum', () => {
    const models = catalog()
    const listed = models.getModel('openai', DEFAULTS.agent.modelId)
    if (listed === undefined) throw new Error('the default agent is catalogued')
    const withCap = (maxOutputTokens: number) =>
      modelProblem(models, { ...DEFAULTS.agent, maxOutputTokens }, 'agent')
    for (const cap of [0, -1, 1.5, Number.NaN, listed.maxTokens + 1])
      expect(withCap(cap)).toBe(
        `agent model openai/${DEFAULTS.agent.modelId} has an output cap of ${cap} tokens, but it must be a whole number from 1 to the ${listed.maxTokens} the catalog allows, or the spend cap cannot hold each call. Pick another model with --model <id>, or fix maxOutputTokens (DEFAULTS in src/types.ts; run.json for a re-grade).`,
      )
    expect(withCap(1)).toBeNull()
    expect(withCap(listed.maxTokens)).toBeNull()
  })
})

describe('preflightRun', () => {
  it('stops at a missing key or an unpriced model, before Docker, the image or the benchmark', async () => {
    const { deps, touched } = runDeps({ env: {} })
    const result = await preflightRun(
      {
        taskIds: ['cmub-042'],
        agent: DEFAULTS.agent,
        judge: madeUpJudge,
        jev: false,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: [
        'OPENAI_API_KEY is not set.',
        expect.stringContaining('judge model openai/made-up-model'),
      ],
    })
    expect(touched).toEqual([])
  })

  it('refuses an OpenAI key that is not an API key, before Docker, the image or the benchmark', async () => {
    const { deps, touched } = runDeps({
      env: { OPENAI_API_KEY: 'eyJhbGciOiJSUzI1NiJ9.a-sign-in-token' },
    })
    const result = await preflightRun(
      {
        taskIds: ['cmub-042'],
        agent: DEFAULTS.agent,
        judge: DEFAULTS.judge.model,
        jev: false,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: [
        expect.stringContaining('OPENAI_API_KEY does not start with sk-'),
      ],
    })
    expect(touched).toEqual([])
  })

  it('refuses --jev on, saying why, before Docker, the image or the benchmark', async () => {
    const { deps, touched } = runDeps()
    const result = await preflightRun(
      {
        taskIds: ['cmub-042'],
        agent: DEFAULTS.agent,
        judge: DEFAULTS.judge.model,
        jev: true,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: [
        "--jev on is refused for now: with Jev, Neo's helpers call their own model on the mounted key, and the spend cap cannot hold that spend. Run with --jev off.",
      ],
    })
    expect(touched).toEqual([])
  })

  it('refuses an agent output cap of 0 before Docker, the image or the benchmark', async () => {
    const { deps, touched } = runDeps()
    const result = await preflightRun(
      {
        taskIds: ['cmub-042'],
        agent: { ...DEFAULTS.agent, maxOutputTokens: 0 },
        judge: DEFAULTS.judge.model,
        jev: false,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: [expect.stringContaining('has an output cap of 0 tokens')],
    })
    expect(touched).toEqual([])
  })

  it('returns the image and every task in order once all checks pass', async () => {
    const { deps, touched } = runDeps()
    const result = await preflightRun(
      {
        taskIds: ['cmub-020', 'cmub-042'],
        agent: DEFAULTS.agent,
        judge: DEFAULTS.judge.model,
        jev: false,
        image: 'neo-sdk:pinned',
      },
      deps,
    )
    expect(result).toEqual({
      ok: true,
      image: 'neo-sdk:pinned',
      tasks: [task('cmub-020'), task('cmub-042')],
    })
    expect(touched).toEqual([
      'docker',
      'image:neo-sdk:pinned',
      'task:cmub-020',
      'task:cmub-042',
    ])
  })

  it('reports an unreachable Docker without asking for the image, and an unknown task by id', async () => {
    const { deps, touched } = runDeps({
      dockerProblem: async () => 'Docker is not reachable: daemon down',
    })
    const result = await preflightRun(
      {
        taskIds: ['cmub-042', 'cmub-999'],
        agent: DEFAULTS.agent,
        judge: DEFAULTS.judge.model,
        jev: false,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: [
        'Docker is not reachable: daemon down',
        'task cmub-999: no such task in the benchmark',
      ],
    })
    expect(touched.some((entry) => entry.startsWith('image:'))).toBe(false)
  })

  it('names a missing image with the error resolveImage gave', async () => {
    const { deps } = runDeps({
      resolveImage: async () => {
        throw new Error('neo-sdk:abc is missing; build it with ...')
      },
    })
    const result = await preflightRun(
      {
        taskIds: [],
        agent: DEFAULTS.agent,
        judge: DEFAULTS.judge.model,
        jev: false,
      },
      deps,
    )
    expect(result).toEqual({
      ok: false,
      problems: ['Neo image: neo-sdk:abc is missing; build it with ...'],
    })
  })
})

describe('preflightGrade', () => {
  it('passes the default judge with a key set', () => {
    expect(
      preflightGrade(DEFAULTS.judge.model, {
        env: { OPENAI_API_KEY: 'sk-test' },
        models: catalog(),
      }),
    ).toEqual([])
  })

  it('refuses a key that is not an OpenAI API key, as run does', () => {
    expect(
      preflightGrade(DEFAULTS.judge.model, {
        env: { OPENAI_API_KEY: ' sk-with-a-leading-space' },
        models: catalog(),
      }),
    ).toEqual([expect.stringContaining('does not start with sk-')])
  })

  it('refuses a missing key and an unpriced judge: grading pays for the judge', () => {
    expect(preflightGrade(madeUpJudge, { env: {}, models: catalog() })).toEqual(
      [
        'OPENAI_API_KEY is not set.',
        expect.stringContaining("is not in pi-ai's catalog"),
      ],
    )
  })

  it('refuses a judge whose output cap the catalog cannot give, as a re-grade read from run.json may hold', () => {
    expect(
      preflightGrade(
        { ...DEFAULTS.judge.model, maxOutputTokens: 10_000_000 },
        { env: { OPENAI_API_KEY: 'sk-test' }, models: catalog() },
      ),
    ).toEqual([expect.stringContaining('has an output cap of 10000000 tokens')])
  })
})
