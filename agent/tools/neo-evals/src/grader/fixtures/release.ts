/**
 * A tiny Odysseys release for tests: the real loader reads it from disk with its own pins, so no test
 * needs the network or the real answer key. Every word here is made up.
 */

import { createHash } from 'node:crypto'
import { mkdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { loadRelease, type Release, type ReleasePins } from '../../odysseys'

export const FIXTURE_TASK = 'fix-001'

/** R4 repeats a sentence of this instruction: wording the agent was given is never a leak. */
export const FIXTURE_INSTRUCTION =
  'Compare the two kettles on the shop page. Name the one that boils a full litre of water in the shortest time, and quote its price in euros.'

export const FIXTURE_RUBRIC = [
  {
    id: 'R1',
    name: 'Right kettle',
    requirement:
      'The final answer names the "Rapid 3000" kettle as the fastest, and cites the boiling time that the product page itself states.',
    weight: 1,
  },
  {
    id: 'R2',
    name: 'Price in euros',
    requirement:
      'The price – 49,95 € – is quoted in euros exactly as the shop showed it on the day of the run, not converted from another currency.',
    weight: 1,
  },
  {
    id: 'R3',
    name: 'Both pages opened',
    requirement:
      'The trajectory shows that both product pages were opened and read, not only the category listing with its shortened summaries.',
    weight: 1,
  },
  {
    id: 'R4',
    name: 'Shortest time',
    requirement:
      'Name the one that boils a full litre of water in the shortest time, and quote its price in euros. Anything else fails this item.',
    weight: 1,
  },
] as const

export const FIXTURE_PROMPT = '<role>\nYou judge fixture runs.\n</role>\n'

const TASKS = {
  name: 'Fixture',
  version: 'test',
  tasks: [
    {
      id: FIXTURE_TASK,
      title: 'Compare two kettles, "fast" and quiet',
      category: 'shopping',
      start_url: 'https://shop.example/kettles',
      instruction: FIXTURE_INSTRUCTION,
      rubric: FIXTURE_RUBRIC,
    },
  ],
}

export function sha256(data: string | Uint8Array): string {
  return createHash('sha256').update(data).digest('hex')
}

/** The release's files by name. `SHA256SUMS` covers the others, as in the published one. */
export function releaseFiles(
  overrides: Record<string, string> = {},
): Record<string, string> {
  const files = {
    'judge-prompt.txt': FIXTURE_PROMPT,
    'odysseys2-tasks.json': JSON.stringify(TASKS),
    ...overrides,
  }
  return {
    ...files,
    SHA256SUMS: Object.entries(files)
      .map(([name, text]) => `${sha256(text)}  ${name}\n`)
      .join(''),
  }
}

let placedSums = sha256(releaseFiles().SHA256SUMS)

/**
 * Pins no server answers for: a load that reaches for the network fails at once. Tests place releases of
 * their own, so the pinned checksum list is that of the release placed last.
 */
export const FIXTURE_PINS: ReleasePins = {
  repo: 'file:///nonexistent/odysseys-fixture.git',
  commit: '0123456789abcdef0123456789abcdef01234567',
  get sumsSha256() {
    return placedSums
  },
  judgePromptSha256: sha256(FIXTURE_PROMPT),
}

/** Puts a release where the loader keeps one it has already fetched, and pins its checksum list. */
export async function placeRelease(
  root: string,
  files: Record<string, string> = releaseFiles(),
): Promise<void> {
  const dir = join(root, 'odysseys2', FIXTURE_PINS.commit)
  await mkdir(dir, { recursive: true })
  for (const [name, text] of Object.entries(files)) {
    await writeFile(join(dir, name), text)
  }
  placedSums = sha256(files.SHA256SUMS)
}

export async function fixtureRelease(root: string): Promise<Release> {
  await placeRelease(root)
  return loadRelease(FIXTURE_PINS, root)
}
