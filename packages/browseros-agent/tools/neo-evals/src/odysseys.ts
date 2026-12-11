/**
 * The Odysseys v2 benchmark (https://github.com/ljang0/odysseys2-benchmark) at one pinned commit.
 *
 *   fetch the commit once ─▶ check its files ─▶ keep them in memory
 *   publicTask()             the four fields the agent side may know, copied one by one
 *   rubric(), judgePrompt()  for grader/ only, after Neo is gone
 *
 * Each load checks the checkout again, the cached one too: SHA256SUMS against the hash pinned here,
 * each file against SHA256SUMS, and the judge prompt against its published hash as well.
 *
 * Each task record in the release also holds its rubric, which is the answer key, so a record never
 * leaves this module. The checkout lives under `benchmarksRoot()`: outside the repository, and in
 * no folder a container mounts.
 */

import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, rename, rm, stat } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { benchmarksRoot } from './paths'
import type { PublicTask, TaskId } from './types'

/** The ten approved Odysseys v2 tasks, in run order. */
export const TEN_TASKS: readonly TaskId[] = [
  'cmub-042',
  'cmub-020',
  'cmub-088',
  'cmub-022',
  'cmub-066',
  'cmub-056',
  'cmub-053',
  'cmub-080',
  'cmub-096',
  'cmub-051',
]

export const BACKUP_TASKS: readonly TaskId[] = [
  'cmub-036',
  'cmub-039',
  'cmub-050',
  'cmub-006',
]

/** Leak rule 1: an address containing one of these reached the answer key. */
export const ANSWER_KEY_MARKERS: readonly string[] = [
  'odysseysbench',
  'odysseys2-benchmark',
  'odysseys2-tasks.json',
  'odysseys2-rubrics.csv',
]

export interface RubricItem {
  readonly id: string
  readonly name: string
  readonly requirement: string
  readonly weight: number
}

/** The task without its rubric. Fetches and verifies the pinned checkout on first use. */
export async function publicTask(id: TaskId): Promise<PublicTask> {
  return (await pinnedRelease()).publicTask(id)
}

/** The task's rubric. Only grader/ may call this; a test fails if any other module imports it. */
export async function rubric(id: TaskId): Promise<readonly RubricItem[]> {
  return (await pinnedRelease()).rubric(id)
}

/** judge-prompt.txt, checked against its published SHA-256. */
export async function judgePrompt(): Promise<{ text: string; sha256: string }> {
  return (await pinnedRelease()).judgePrompt()
}

/** What identifies one release: where it is fetched from, and what it must turn out to be. */
export interface ReleasePins {
  readonly repo: string
  readonly commit: string
  /**
   * The hash of the commit's SHA256SUMS file. Without it the cached folder would vouch for itself: other
   * tasks and rubrics, with a list made to match them, would load as this release.
   */
  readonly sumsSha256: string
  /** The hash EVALUATION.md publishes, so the prompt is pinned apart from the checksum list. */
  readonly judgePromptSha256: string
}

const PINS: ReleasePins = {
  repo: 'https://github.com/ljang0/odysseys2-benchmark.git',
  commit: '02d42e1437b0154bd1313026957d4262f627102a',
  sumsSha256:
    '175de974c5d08548051f55688831827694efdbc9d23d6f4d9158880e230ee401',
  judgePromptSha256:
    'fc10c11068d0189a45b565a456260981ca7d6d757369b997bf20a5b543eec0d3',
}

/** The three reads above, over one verified checkout. */
export interface Release {
  publicTask(id: TaskId): Promise<PublicTask>
  rubric(id: TaskId): Promise<readonly RubricItem[]>
  judgePrompt(): Promise<{ text: string; sha256: string }>
}

let pinned: Promise<Release> | undefined

function pinnedRelease(): Promise<Release> {
  // A failed load is forgotten, so the next call may try the network again.
  pinned ??= loadRelease(PINS, benchmarksRoot()).catch((error) => {
    pinned = undefined
    throw error
  })
  return pinned
}

interface TaskRecord {
  readonly id: string
  readonly title: string
  readonly start_url: string
  readonly instruction: string
  readonly rubric: readonly RubricItem[]
}

const TASKS_FILE = 'odysseys2-tasks.json'
const PROMPT_FILE = 'judge-prompt.txt'

/**
 * Loads the release at `pins` from `root`, fetching it when the checkout is not there yet.
 * Internal: the pinned release uses it, and tests load a fixture release with pins of their own.
 */
export async function loadRelease(
  pins: ReleasePins,
  root: string,
): Promise<Release> {
  const dir = await checkout(pins, root)
  const files = await verifiedFiles(dir, pins.sumsSha256)
  const text = need(files, PROMPT_FILE)
  // Hashed as the text the judge will be sent, so decoding cannot have changed it either.
  const prompt = { text, sha256: sha256(text) }
  if (prompt.sha256 !== pins.judgePromptSha256) {
    throw new Error(
      `odysseys2: ${PROMPT_FILE} is not the prompt the release publishes`,
    )
  }
  const { tasks } = JSON.parse(need(files, TASKS_FILE)) as {
    tasks: readonly TaskRecord[]
  }
  const byId = new Map(tasks.map((task) => [task.id, task]))
  const record = (id: TaskId): TaskRecord => {
    const task = byId.get(id)
    if (!task) throw new Error(`odysseys2: the release has no task ${id}`)
    return task
  }
  return {
    publicTask: async (id) => {
      const { title, start_url, instruction } = record(id)
      return { id, title, startUrl: start_url, instruction }
    },
    rubric: async (id) => record(id).rubric,
    judgePrompt: async () => prompt,
  }
}

/** The folder of `pins.commit`. It appears by rename, so it is either absent or whole. */
async function checkout(pins: ReleasePins, root: string): Promise<string> {
  const dir = join(root, 'odysseys2', pins.commit)
  if (await isFolder(dir)) return dir
  await mkdir(dirname(dir), { recursive: true })
  const staging = await mkdtemp(join(dirname(dir), '.fetching-'))
  try {
    await git(['init', '--quiet'], staging)
    await git(
      ['fetch', '--quiet', '--depth', '1', pins.repo, pins.commit],
      staging,
    )
    await git(['checkout', '--quiet', '--detach', 'FETCH_HEAD'], staging)
    await rename(staging, dir)
  } catch (error) {
    await rm(staging, { recursive: true, force: true })
    // Another run may have finished the same fetch first; its checkout is as good as this one.
    if (!(await isFolder(dir))) throw error
  }
  return dir
}

/** Every file SHA256SUMS lists, as the bytes that were checked: nothing is read again later. */
async function verifiedFiles(
  dir: string,
  sumsSha256: string,
): Promise<Map<string, string>> {
  const files = new Map<string, string>()
  const sums = await readFile(join(dir, 'SHA256SUMS'))
  if (sha256(sums) !== sumsSha256) {
    throw new Error(
      `odysseys2: SHA256SUMS is not the pinned commit's; delete ${dir} to fetch it again`,
    )
  }
  for (const line of sums.toString('utf8').split('\n')) {
    if (line.trim() === '') continue
    const [, expected, name] = /^([0-9a-f]{64}) [ *](.+)$/.exec(line) ?? []
    if (!expected || !name) {
      throw new Error(`odysseys2: cannot read this SHA256SUMS line: ${line}`)
    }
    const bytes = await readFile(join(dir, name))
    if (sha256(bytes) !== expected) {
      throw new Error(
        `odysseys2: ${name} does not match SHA256SUMS; delete ${dir} to fetch it again`,
      )
    }
    files.set(name, bytes.toString('utf8'))
  }
  return files
}

function need(files: Map<string, string>, name: string): string {
  const text = files.get(name)
  if (text === undefined) {
    throw new Error(`odysseys2: ${name} is not listed in SHA256SUMS`)
  }
  return text
}

function sha256(data: string | Uint8Array): string {
  return createHash('sha256').update(data).digest('hex')
}

async function isFolder(path: string): Promise<boolean> {
  return stat(path).then(
    (entry) => entry.isDirectory(),
    () => false,
  )
}

/** Set inside a git hook, these would aim the commands below at the caller's repository. */
const CALLERS_REPOSITORY = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
]

/**
 * Runs git in `cwd`, unattended: no password prompt, no endless wait on a dead network, and files
 * written byte for byte whatever the user's own git configuration says.
 */
async function git(args: readonly string[], cwd: string): Promise<void> {
  const env: Record<string, string | undefined> = {
    ...process.env,
    GIT_TERMINAL_PROMPT: '0',
  }
  for (const name of CALLERS_REPOSITORY) delete env[name]
  const child = Bun.spawn(
    [
      'git',
      '-c',
      'core.autocrlf=false',
      '-c',
      'core.hooksPath=/dev/null',
      ...args,
    ],
    { cwd, env, stdout: 'ignore', stderr: 'pipe', timeout: 5 * 60_000 },
  )
  const [stderr, code] = await Promise.all([
    new Response(child.stderr).text(),
    child.exited,
  ])
  if (code !== 0) {
    throw new Error(
      `odysseys2: git ${args[0]} failed (${code}): ${stderr.trim()}`,
    )
  }
}
