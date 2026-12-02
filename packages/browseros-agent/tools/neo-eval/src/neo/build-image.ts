/**
 * The Neo image an eval runs, built from a source ref given as a setting (`spec.neo.source`), never
 * from this checkout: the Jev helpers live on a branch the harness must not merge.
 *
 *   git fetch origin <branch> ─▶ rev-parse ─▶ git archive packages/browseros-agent
 *     ─▶ <cache>/neo-src/<commit>/           a separate snapshot of exactly that commit
 *     ─▶ build.sh with NEO_SDK_SOURCE_{ROOT,REVISION,DIRTY}   (build.sh's own no-Git source mode)
 *     ─▶ TAG, IMAGE_ID and provenance.json   ─▶ <cache>/neo-images/<commit>-<arch>.json
 *
 * A run resolves the same ref to its commit, loads that record and checks Docker still holds the
 * image under the recorded id, so every manifest names the commit and the image digest it ran.
 */

import { mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { agentRoot, cacheRoot } from '../paths'
import { docker } from './docker-neo'

export interface NeoImageRecord {
  ref: string
  commit: string
  tag: string
  imageId: string
  platform: string
  builtAt: string
  provenance: unknown
}

async function git(args: string[]): Promise<string> {
  const child = Bun.spawn(['git', '-C', agentRoot(), ...args], {
    stdout: 'pipe',
    stderr: 'pipe',
  })
  const [stdout, stderr, code] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ])
  if (code !== 0)
    throw new Error(`git ${args.join(' ')} failed: ${stderr.trim()}`)
  return stdout.trim()
}

/** The commit a ref names now. An `origin/<branch>` ref is fetched first, so it is current. */
export async function resolveCommit(
  ref: string,
  log: (line: string) => void,
): Promise<string> {
  if (ref.startsWith('origin/')) {
    try {
      await git(['fetch', '--quiet', 'origin', ref.slice('origin/'.length)])
    } catch (error) {
      log(
        `neo: could not fetch ${ref} (${(error as Error).message}); using the local ref`,
      )
    }
  }
  return git(['rev-parse', '--verify', `${ref}^{commit}`])
}

async function enginePlatform(): Promise<string> {
  const arch = (
    await docker(['version', '--format', '{{.Server.Arch}}'])
  ).stdout.trim()
  if (arch !== 'arm64' && arch !== 'amd64')
    throw new Error(`unsupported Docker engine arch '${arch}'`)
  return `linux/${arch}`
}

function recordPath(commit: string, platform: string): string {
  return join(
    cacheRoot(),
    'neo-images',
    `${commit}-${platform.replace('linux/', '')}.json`,
  )
}

/** A snapshot of `packages/browseros-agent` at `commit`, outside every Git worktree. */
async function snapshot(commit: string): Promise<string> {
  const root = join(cacheRoot(), 'neo-src', commit)
  const agent = join(root, 'packages', 'browseros-agent')
  if (await Bun.file(join(agent, 'Cargo.toml')).exists()) return root
  const staging = `${root}.partial`
  await rm(staging, { recursive: true, force: true })
  await mkdir(staging, { recursive: true })
  const archive = Bun.spawn(
    [
      'sh',
      '-c',
      'git -C "$1" archive --format=tar "$2" packages/browseros-agent | tar -x -C "$3"',
      'sh',
      agentRoot(),
      commit,
      staging,
    ],
    { stdout: 'inherit', stderr: 'inherit' },
  )
  if ((await archive.exited) !== 0)
    throw new Error(`could not snapshot ${commit}`)
  await rename(staging, root)
  return root
}

/** Builds the image for `ref` (or reuses the record of an earlier build of the same commit). */
export async function buildNeoImage(
  ref: string,
  log: (line: string) => void,
): Promise<NeoImageRecord> {
  const commit = await resolveCommit(ref, log)
  const platform = await enginePlatform()
  const root = await snapshot(commit)
  const agent = join(root, 'packages', 'browseros-agent')
  log(
    `neo: building the image for ${ref} @ ${commit.slice(0, 12)} (${platform}); a cold build takes minutes`,
  )
  const build = Bun.spawn(
    [
      'bash',
      join(agent, 'crates/neo-sdk/neo-server/docker/build.sh'),
      '--platform',
      platform,
    ],
    {
      cwd: agent,
      env: {
        ...process.env,
        NEO_SDK_SOURCE_ROOT: root,
        NEO_SDK_SOURCE_REVISION: commit,
        NEO_SDK_SOURCE_DIRTY: 'false',
      },
      stdout: 'pipe',
      stderr: 'inherit',
    },
  )
  const stdout = await new Response(build.stdout).text()
  if ((await build.exited) !== 0)
    throw new Error('build.sh failed; its log is above')
  const tag = /^TAG=(.+)$/m.exec(stdout)?.[1]?.trim()
  const imageId = /^IMAGE_ID=(.+)$/m.exec(stdout)?.[1]?.trim()
  const provenanceText = stdout.slice(stdout.indexOf('{'))
  if (!tag || !imageId) throw new Error('build.sh printed no TAG= / IMAGE_ID=')
  const record: NeoImageRecord = {
    ref,
    commit,
    tag,
    imageId,
    platform,
    builtAt: new Date().toISOString(),
    provenance: JSON.parse(provenanceText),
  }
  await mkdir(join(cacheRoot(), 'neo-images'), { recursive: true })
  await writeFile(
    recordPath(commit, platform),
    `${JSON.stringify(record, null, 2)}\n`,
  )
  log(`neo: built ${tag} (${imageId.slice(0, 19)})`)
  return record
}

/** The built image for `ref`'s current commit, checked against Docker; throws when not built. */
export async function resolveNeoImage(
  ref: string,
  log: (line: string) => void,
): Promise<NeoImageRecord> {
  const commit = await resolveCommit(ref, log)
  const platform = await enginePlatform()
  const path = recordPath(commit, platform)
  let record: NeoImageRecord
  try {
    record = JSON.parse(await readFile(path, 'utf8')) as NeoImageRecord
  } catch {
    throw new Error(
      `no Neo image built for ${ref} @ ${commit.slice(0, 12)} (${platform}); run: bun run eval:neo:build`,
    )
  }
  const inspect = await docker([
    'image',
    'inspect',
    '--format',
    '{{.Id}}',
    record.tag,
  ])
  if (inspect.code !== 0 || inspect.stdout.trim() !== record.imageId) {
    throw new Error(
      `Docker no longer holds ${record.tag} as ${record.imageId.slice(0, 19)}; rebuild with bun run eval:neo:build`,
    )
  }
  return record
}
