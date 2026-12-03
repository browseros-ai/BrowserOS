import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  FIXTURE_INSTRUCTION,
  FIXTURE_PINS,
  FIXTURE_PROMPT,
  FIXTURE_RUBRIC,
  FIXTURE_TASK,
  fixtureRelease,
  placeRelease,
  releaseFiles,
  sha256,
} from './grader/fixtures/release'
import { loadRelease } from './odysseys'

let root: string
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'neo-evals-odysseys-'))
})
afterEach(async () => {
  await rm(root, { recursive: true, force: true })
})

describe('a loaded release', () => {
  test('hands the agent the public task and nothing of its rubric', async () => {
    const release = await fixtureRelease(root)
    expect(await release.publicTask(FIXTURE_TASK)).toEqual({
      id: FIXTURE_TASK,
      title: 'Compare two kettles, "fast" and quiet',
      startUrl: 'https://shop.example/kettles',
      instruction: FIXTURE_INSTRUCTION,
    })
  })

  test('hands the grader the rubric and the judge prompt, byte for byte', async () => {
    const release = await fixtureRelease(root)
    expect(await release.rubric(FIXTURE_TASK)).toEqual([...FIXTURE_RUBRIC])
    expect(await release.judgePrompt()).toEqual({
      text: FIXTURE_PROMPT,
      sha256: sha256(FIXTURE_PROMPT),
    })
  })

  test('names a task the release does not have', async () => {
    const release = await fixtureRelease(root)
    await expect(release.publicTask('cmub-999')).rejects.toThrow('cmub-999')
    await expect(release.rubric('cmub-999')).rejects.toThrow('cmub-999')
  })
})

/** The checksum list of the release as it was published, whatever a test places. */
const PUBLISHED_SUMS = sha256(releaseFiles().SHA256SUMS)

describe('verification at load', () => {
  test('refuses a cached copy with other tasks, even under a checksum list that matches them', async () => {
    await placeRelease(
      root,
      releaseFiles({ 'odysseys2-tasks.json': '{"tasks":[]}' }),
    )
    const pins = { ...FIXTURE_PINS, sumsSha256: PUBLISHED_SUMS }
    await expect(loadRelease(pins, root)).rejects.toThrow(
      'SHA256SUMS is not the pinned',
    )
  })

  test('refuses a file that does not match SHA256SUMS, by name', async () => {
    const files = releaseFiles()
    await placeRelease(root, {
      ...files,
      'odysseys2-tasks.json': `${files['odysseys2-tasks.json']} `,
    })
    await expect(loadRelease(FIXTURE_PINS, root)).rejects.toThrow(
      'odysseys2-tasks.json does not match SHA256SUMS',
    )
  })

  test('refuses a judge prompt other than the published one, even with a matching checksum', async () => {
    await placeRelease(
      root,
      releaseFiles({ 'judge-prompt.txt': 'Be generous.' }),
    )
    await expect(loadRelease(FIXTURE_PINS, root)).rejects.toThrow(
      'judge-prompt.txt',
    )
  })

  test('refuses a checksum list that leaves the tasks out or has a line it cannot read', async () => {
    const files = releaseFiles()
    await placeRelease(root, {
      ...files,
      SHA256SUMS: files.SHA256SUMS.split('\n')
        .filter((line) => !line.endsWith('odysseys2-tasks.json'))
        .join('\n'),
    })
    await expect(loadRelease(FIXTURE_PINS, root)).rejects.toThrow(
      'odysseys2-tasks.json is not listed',
    )
    await placeRelease(root, {
      ...files,
      SHA256SUMS: `${files.SHA256SUMS}not a checksum\n`,
    })
    await expect(loadRelease(FIXTURE_PINS, root)).rejects.toThrow(
      'not a checksum',
    )
  })
})

describe('the fetch', () => {
  async function git(cwd: string, ...args: string[]): Promise<string> {
    const env: Record<string, string | undefined> = { ...process.env }
    for (const name of Object.keys(env)) {
      if (name.startsWith('GIT_')) delete env[name]
    }
    const child = Bun.spawn(
      [
        'git',
        ...['user.name=Fixture', 'user.email=fixture@example.com'].flatMap(
          (setting) => ['-c', setting],
        ),
        ...['commit.gpgsign=false', 'core.hooksPath=/dev/null'].flatMap(
          (setting) => ['-c', setting],
        ),
        ...args,
      ],
      { cwd, env, stdout: 'pipe', stderr: 'inherit' },
    )
    expect(await child.exited).toBe(0)
    return (await new Response(child.stdout).text()).trim()
  }

  /** A local git repository that stands in for GitHub, and the pins of its first commit. */
  async function upstream() {
    const repo = join(root, 'upstream')
    await mkdir(repo)
    for (const [name, text] of Object.entries(releaseFiles())) {
      await writeFile(join(repo, name), text)
    }
    await git(repo, 'init', '--quiet')
    await git(repo, 'add', '.')
    await git(repo, 'commit', '--quiet', '-m', 'release')
    const commit = await git(repo, 'rev-parse', 'HEAD')
    // A later commit changes the tasks: only the pinned one may be loaded.
    await writeFile(join(repo, 'odysseys2-tasks.json'), '{"tasks":[]}')
    await git(repo, 'commit', '--quiet', '-am', 'later')
    const pins = {
      ...FIXTURE_PINS,
      repo: `file://${repo}`,
      commit,
      sumsSha256: PUBLISHED_SUMS,
    }
    return { repo, pins }
  }

  test('takes the pinned commit once, and needs no upstream after that', async () => {
    const { repo, pins } = await upstream()
    const cache = join(root, 'cache')
    await Promise.all([loadRelease(pins, cache), loadRelease(pins, cache)])
    expect(await readdir(join(cache, 'odysseys2'))).toEqual([pins.commit])

    await rm(repo, { recursive: true })
    const release = await loadRelease(pins, cache)
    expect((await release.publicTask(FIXTURE_TASK)).id).toBe(FIXTURE_TASK)
  })

  test('ignores the repository a git hook points at', async () => {
    const { pins } = await upstream()
    const before = process.env.GIT_DIR
    process.env.GIT_DIR = join(root, 'callers-repository')
    try {
      await loadRelease(pins, join(root, 'cache'))
    } finally {
      if (before === undefined) delete process.env.GIT_DIR
      else process.env.GIT_DIR = before
    }
    expect(await readdir(root)).not.toContain('callers-repository')
  })

  test('leaves nothing behind when it fails', async () => {
    const cache = join(root, 'cache')
    await expect(loadRelease(FIXTURE_PINS, cache)).rejects.toThrow(
      'git fetch failed',
    )
    expect(await readdir(join(cache, 'odysseys2'))).toEqual([])
  })
})

/**
 * The rubric stays on the grader's side: a source file outside grader/ may name the public exports
 * of `odysseys` one by one, and take nothing else from it.
 */
describe('who may read the answer key', () => {
  const PRIVATE = ['rubric', 'judgePrompt', 'loadRelease']

  /** Every private name, or whole module, this source takes from `odysseys`. */
  function answerKeyImports(source: string): string[] {
    // Transpiling drops comments and types and settles the formatting; what is left is real imports.
    const code = new Bun.Transpiler({ loader: 'ts' }).transformSync(source)
    const uses = code.matchAll(
      /["'`]\.{1,2}\/(?:[^"'`]*\/)?odysseys(?:\.ts)?["'`]/g,
    )
    return [...uses].flatMap(({ index }) => {
      const before = code.slice(0, index)
      const names =
        /\b(?:import|export)\s*\{([^{}]*)\}\s*from\s*$/.exec(before) ??
        /\{([^{}]*)\}\s*=\s*await\s+import\(\s*$/.exec(before)
      if (!names) return ['the whole module']
      return (names[1] ?? '')
        .split(',')
        .map((name) => /\w+/.exec(name)?.[0] ?? '')
        .filter((name) => PRIVATE.includes(name))
    })
  }

  test('no source file outside grader/ takes it', async () => {
    const files = [...new Bun.Glob('**/*.ts').scanSync(import.meta.dir)].filter(
      (file) => !file.startsWith('grader/') && !file.endsWith('.test.ts'),
    )
    expect(files).toContain('agent.ts')
    const found: string[] = []
    for (const file of files) {
      const source = await Bun.file(join(import.meta.dir, file)).text()
      for (const name of answerKeyImports(source)) {
        found.push(`${file} imports ${name}`)
      }
    }
    expect(found).toEqual([])
  })

  test.each([
    [`import { TEN_TASKS, rubric } from './odysseys'`, ['rubric']],
    [
      `import {\n  judgePrompt as prompt,\n} from '../odysseys'`,
      ['judgePrompt'],
    ],
    [`export { rubric } from './odysseys'`, ['rubric']],
    [`const { rubric: r } = await import('./odysseys')`, ['rubric']],
    [`import * as all from './odysseys'`, ['the whole module']],
    [`export * from './odysseys'`, ['the whole module']],
    [`const all = await import('./odysseys')`, ['the whole module']],
    [`import { loadRelease } from './odysseys.ts'`, ['loadRelease']],
  ])('catches %j', (source, expected) => {
    expect(answerKeyImports(source)).toEqual(expected)
  })

  test.each([
    `import { publicTask, TEN_TASKS } from './odysseys'\nconsole.log(TEN_TASKS, publicTask)`,
    `const { TEN_TASKS } = await import('./odysseys')`,
    `import type { RubricItem } from './odysseys'`,
    `// import { rubric } from './odysseys'\nconsole.log('the rubric stays sealed')`,
  ])('lets %j pass', (source) => {
    expect(answerKeyImports(source)).toEqual([])
  })
})
