import { afterAll, beforeAll, describe, expect, test } from 'bun:test'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { DockerResult } from './docker'
import { AGENT_ROOT, type ImageDeps, imageTag, resolveImage } from './image'

const HEAD = 'd097e1778aa0b1c2d3e4f5a6b7c8d9e0f1a2b3c4'
let agentRoot = ''

beforeAll(async () => {
  agentRoot = await mkdtemp(join(tmpdir(), 'neo-image-'))
  const docker = join(agentRoot, 'crates/neo-sdk/neo-server/docker')
  await mkdir(docker, { recursive: true })
  await writeFile(
    join(docker, 'browser.lock'),
    'NEO_BROWSER_VERSION=0.53.0.1\nOTHER=1\n',
  )
})
afterAll(() => rm(agentRoot, { recursive: true, force: true }))

const ok = (stdout = ''): DockerResult => ({ code: 0, stdout, stderr: '' })

/** A machine with these images, a checkout at HEAD with these changed build inputs. */
function machine(
  options: {
    images?: string[]
    changedInputs?: string[]
    dockerDown?: boolean
  } = {},
) {
  const dockerCalls: string[][] = []
  const deps: ImageDeps = {
    agentRoot,
    docker: async (args) => {
      dockerCalls.push([...args])
      if (options.dockerDown)
        return {
          code: 1,
          stdout: '',
          stderr: 'Cannot connect to the Docker daemon',
        }
      if (args[0] === 'version') return ok('arm64\n')
      const tag = args.at(-1) ?? ''
      return options.images?.includes(tag)
        ? ok('sha256:abc\n')
        : {
            code: 1,
            stdout: '',
            stderr: `Error response from daemon: No such image: ${tag}`,
          }
    },
    git: async (args) => {
      if (args[0] === 'rev-parse') return ok(`${HEAD}\n`)
      return ok(
        (options.changedInputs ?? []).map((path) => ` M ${path}\0`).join(''),
      )
    },
  }
  return { deps, dockerCalls }
}

describe('resolveImage', () => {
  test('the tag is build.sh and neo-viewer: neo-sdk:<browser>-<9-char commit>[-dirty]-<arch>', () => {
    expect(
      imageTag({
        browserVersion: '0.53.0.1',
        commit: HEAD,
        dirty: false,
        arch: 'arm64',
      }),
    ).toBe('neo-sdk:0.53.0.1-d097e1778-arm64')
    expect(
      imageTag({
        browserVersion: '0.53.0.1',
        commit: HEAD,
        dirty: true,
        arch: 'amd64',
      }),
    ).toBe('neo-sdk:0.53.0.1-d097e1778-dirty-amd64')
  })

  test('an override that is on the machine wins', async () => {
    const { deps } = machine({ images: ['neo-sdk:0.53.0.1-db88a2e26-arm64'] })
    expect(await resolveImage('neo-sdk:0.53.0.1-db88a2e26-arm64', deps)).toBe(
      'neo-sdk:0.53.0.1-db88a2e26-arm64',
    )
  })

  test('an override that is not on the machine is refused, never pulled', async () => {
    const { deps, dockerCalls } = machine()
    await expect(resolveImage('neo-sdk:nope', deps)).rejects.toThrow(
      /neo-sdk:nope is not on this machine, and runs never pull one/,
    )
    expect(dockerCalls.some((call) => call[0] === 'pull')).toBe(false)
  })

  test("this checkout's image by its clean tag, when present", async () => {
    const { deps } = machine({ images: ['neo-sdk:0.53.0.1-d097e1778-arm64'] })
    expect(await resolveImage(undefined, deps)).toBe(
      'neo-sdk:0.53.0.1-d097e1778-arm64',
    )
  })

  test('a missing image is an error with the exact build command', async () => {
    const { deps } = machine({ images: ['neo-sdk:0.53.0.1-db88a2e26-arm64'] })
    const error = await resolveImage(undefined, deps).catch(
      (caught: Error) => caught,
    )
    expect(error).toBeInstanceOf(Error)
    expect((error as Error).message).toContain(
      'neo-sdk:0.53.0.1-d097e1778-arm64',
    )
    expect((error as Error).message).toContain(
      `cd ${agentRoot} && crates/neo-sdk/neo-server/docker/build.sh --platform linux/arm64`,
    )
  })

  test('a checkout that changes a build input must name its image', async () => {
    const { deps } = machine({
      images: ['neo-sdk:0.53.0.1-d097e1778-arm64'],
      changedInputs: [
        'packages/browseros-agent/crates/neo-sdk/neo-server/src/app.rs',
      ],
    })
    await expect(resolveImage(undefined, deps)).rejects.toThrow(
      /changes Neo's build inputs .*pass --image/,
    )
  })

  test('a Docker that does not answer is an error, not a missing image', async () => {
    const { deps } = machine({ dockerDown: true })
    await expect(resolveImage('neo-sdk:x', deps)).rejects.toThrow(
      /docker image inspect neo-sdk:x failed: Cannot connect/,
    )
  })

  test('the real checkout root holds build.sh', async () => {
    expect(
      await Bun.file(
        join(AGENT_ROOT, 'crates/neo-sdk/neo-server/docker/build.sh'),
      ).exists(),
    ).toBe(true)
  })
})
