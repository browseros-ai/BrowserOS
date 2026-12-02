/**
 * The Neo image a run uses. `--image <tag>` wins; otherwise this checkout's image, under the tag
 * `build.sh` gives it and `tools/neo-viewer/server/neo-container.ts` looks for:
 *
 *   neo-sdk:<browser version from browser.lock>-<9-char commit>[-dirty]-<engine arch>
 *
 * An eval must name the server it ran, so the clean tag of HEAD is used when the working tree's
 * changes leave Neo's build inputs alone (that image holds the same server), and a checkout that
 * changed a build input must pass `--image`. Nothing is built or pulled here: a missing image is
 * an error carrying the exact build command, and `docker run` gets `--pull never`.
 */

import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { type Docker, type DockerResult, dockerCli, firstLine } from './docker'

export interface ImageDeps {
  readonly docker: Docker
  /** Runs `git` in the checkout; `git -C <agentRoot>` in the real one. */
  readonly git: (args: readonly string[]) => Promise<DockerResult>
  /** `packages/browseros-agent`, which holds build.sh and every input of the image. */
  readonly agentRoot: string
}

/** `packages/browseros-agent`, from this file: src/neo → src → neo-evals → tools → it. */
export const AGENT_ROOT = join(import.meta.dir, '..', '..', '..', '..')

/**
 * The paths whose changes reach the image, as neo-viewer lists them: the build context the image's
 * `.dockerignore` keeps. A change elsewhere (this tool, say) leaves the server as HEAD's.
 */
export const BUILD_INPUTS = [
  'Cargo.toml',
  'Cargo.lock',
  'crates',
  'apps/claw-server',
]

const BUILD_SCRIPT = 'crates/neo-sdk/neo-server/docker/build.sh'

export async function resolveImage(
  override?: string,
  deps: ImageDeps = realDeps(),
): Promise<string> {
  if (override) {
    if (await imageExists(deps, override)) return override
    throw new Error(
      `Neo image ${override} is not on this machine, and runs never pull one. Pass a tag that \`docker images neo-sdk\` lists, or build this checkout's: ${await buildCommand(deps)}`,
    )
  }
  const tag = await checkoutTag(deps)
  if (tag.inputsChanged.length > 0) {
    throw new Error(
      `This checkout changes Neo's build inputs (${tag.inputsChanged.slice(0, 5).join(', ')}), so no built image is known to hold its server. Commit and build, or pass --image <tag>.`,
    )
  }
  if (await imageExists(deps, tag.cleanTag)) return tag.cleanTag
  throw new Error(
    `Neo image ${tag.cleanTag} (this checkout's commit) is not on this machine. Build it from a clean checkout (build.sh tags uncommitted changes -dirty; a cold build takes a while): ${await buildCommand(deps, tag.arch)}. Or pass --image <tag> to use an image you have.`,
  )
}

/** `build.sh`'s default tag, as neo-viewer's `imageTag` writes it. */
export function imageTag(parts: {
  readonly browserVersion: string
  readonly commit: string
  readonly dirty: boolean
  readonly arch: string
}): string {
  return `neo-sdk:${parts.browserVersion}-${parts.commit.slice(0, 9)}${parts.dirty ? '-dirty' : ''}-${parts.arch}`
}

async function checkoutTag(
  deps: ImageDeps,
): Promise<{ cleanTag: string; arch: string; inputsChanged: string[] }> {
  const lock = await readFile(
    join(deps.agentRoot, 'crates/neo-sdk/neo-server/docker/browser.lock'),
    'utf8',
  )
  const browserVersion = /^NEO_BROWSER_VERSION=(\S+)/m.exec(lock)?.[1]
  if (!browserVersion) {
    throw new Error('browser.lock names no NEO_BROWSER_VERSION')
  }
  const commit = (await gitOut(deps, ['rev-parse', 'HEAD'])).trim()
  const changed = await gitOut(deps, [
    'status',
    '--porcelain',
    '-z',
    '--untracked-files=all',
    '--',
    ...BUILD_INPUTS,
  ])
  const inputsChanged = changed
    .split('\0')
    .filter((entry) => entry.length > 3)
    .map((entry) => entry.slice(3))
  const arch = await engineArch(deps)
  return {
    cleanTag: imageTag({ browserVersion, commit, dirty: false, arch }),
    arch,
    inputsChanged,
  }
}

async function buildCommand(deps: ImageDeps, arch?: string): Promise<string> {
  const platform = arch ?? (await engineArch(deps).catch(() => 'arm64'))
  return `cd ${deps.agentRoot} && ${BUILD_SCRIPT} --platform linux/${platform}`
}

async function engineArch(deps: ImageDeps): Promise<string> {
  const result = await deps.docker(['version', '--format', '{{.Server.Arch}}'])
  const arch = result.stdout.trim()
  if (result.code !== 0 || !arch) {
    throw new Error(
      `docker version failed, is Docker running? ${firstLine(result.stderr)}`,
    )
  }
  return arch
}

/** True when the image is on this machine; a Docker that does not answer is an error, not "no". */
async function imageExists(deps: ImageDeps, tag: string): Promise<boolean> {
  const result = await deps.docker([
    'image',
    'inspect',
    '--format',
    '{{.Id}}',
    tag,
  ])
  if (result.code === 0) return true
  if (/no such (image|object)/i.test(result.stderr)) return false
  throw new Error(
    `docker image inspect ${tag} failed: ${firstLine(result.stderr)}`,
  )
}

async function gitOut(
  deps: ImageDeps,
  args: readonly string[],
): Promise<string> {
  const result = await deps.git(args)
  if (result.code !== 0) {
    throw new Error(`git ${args.join(' ')} failed: ${firstLine(result.stderr)}`)
  }
  return result.stdout
}

function realDeps(): ImageDeps {
  return {
    docker: dockerCli,
    agentRoot: AGENT_ROOT,
    git: async (args) => {
      const child = Bun.spawn(['git', '-C', AGENT_ROOT, ...args], {
        stdin: 'ignore',
        stdout: 'pipe',
        stderr: 'pipe',
      })
      const [stdout, stderr, code] = await Promise.all([
        new Response(child.stdout).text(),
        new Response(child.stderr).text(),
        child.exited,
      ])
      return { code, stdout, stderr }
    },
  }
}
