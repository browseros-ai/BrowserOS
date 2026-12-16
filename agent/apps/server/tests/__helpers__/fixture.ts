import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { checkPort } from './test-runtime'

export interface Fixture {
  isRunning(): boolean
  stop(): Promise<void>
}

interface Launch {
  prefix: string
  port: number
  endpoint: string
  timeoutMs: number
  command(directory: string): string[]
}

function spawnFixture(command: string[], directory: string, debug: boolean) {
  const env = {
    ...process.env,
    HOME: directory,
    CFFIXED_USER_HOME: directory,
    BROWSEROS_DIR: join(directory, '.browseros'),
    NODE_ENV: 'test',
    BROWSEROS_USE_MOCK_LLM: 'true',
  }
  const stdout = join(directory, 'stdout.log')
  const stderr = debug ? 'inherit' : Bun.file(join(directory, 'stderr.log'))
  if (process.platform === 'win32') {
    const child = Bun.spawn(command, {
      env,
      stdout: debug ? 'inherit' : Bun.file(stdout),
      stderr,
    })
    return {
      exited: child.exited,
      isRunning: () => child.exitCode === null && child.signalCode === null,
      failure: () => `Process exited (${child.signalCode ?? child.exitCode})`,
      async stop() {
        if (child.exitCode !== null || child.signalCode !== null) return
        child.kill('SIGTERM')
        const timeout = setTimeout(() => child.kill('SIGKILL'), 1500)
        try {
          await child.exited
        } finally {
          clearTimeout(timeout)
        }
      },
    }
  }

  let failure: string | undefined
  const supervisor = Bun.spawn(
    [
      process.execPath,
      join(import.meta.dir, 'fixture-supervisor.ts'),
      ...command,
    ],
    {
      env,
      detached: true,
      stdin: 'ignore',
      stdout: 'pipe',
      stderr,
      ipc(message) {
        failure = String(message)
      },
    },
  )
  // The launcher and its descendants inherit this pipe. Wait for the last
  // writer to close it as well as the group leader to exit before deleting files.
  const drained = Bun.write(debug ? Bun.stdout : stdout, supervisor.stdout)
  return {
    exited: supervisor.exited,
    isRunning: () =>
      !failure &&
      supervisor.exitCode === null &&
      supervisor.signalCode === null,
    failure: () => failure ?? 'Fixture supervisor exited',
    async stop() {
      if (supervisor.exitCode === null && supervisor.signalCode === null) {
        supervisor.disconnect()
      }
      await Promise.all([supervisor.exited, drained])
    },
  }
}

async function readLogs(directory: string): Promise<string> {
  const logs = await Promise.all(
    ['stdout.log', 'stderr.log'].map(async (name) => {
      const file = Bun.file(join(directory, name))
      return await file
        .slice(-4096)
        .text()
        .catch(() => '')
    }),
  )
  return logs.join('\n').trim()
}

/** Own the directory and the child together, including the interval before readiness. */
export async function startFixture(launch: Launch): Promise<Fixture> {
  await checkPort(launch.port)
  const directory = mkdtempSync(join(tmpdir(), launch.prefix))
  let child: ReturnType<typeof spawnFixture> | undefined
  let stopping: Promise<void> | undefined

  async function dispose() {
    await child?.stop()
    rmSync(directory, { recursive: true, force: true, maxRetries: 3 })
  }

  const debug =
    process.env.CI === 'true' || process.env.BROWSEROS_TEST_DEBUG === 'true'
  try {
    child = spawnFixture(launch.command(directory), directory, debug)
    const { isRunning } = child
    const url = `http://127.0.0.1:${launch.port}${launch.endpoint}`
    const deadline = Date.now() + launch.timeoutMs
    while (isRunning() && Date.now() < deadline) {
      const response = await fetch(url, {
        signal: AbortSignal.timeout(1000),
        redirect: 'error',
      }).catch(() => null)
      if (response?.ok && isRunning()) {
        return { isRunning, stop: () => (stopping ??= dispose()) }
      }
      await Promise.race([child.exited, Bun.sleep(250)])
    }

    const reason = isRunning() ? 'Timed out' : child.failure()
    await child.stop()
    child = undefined
    const logs = debug ? '' : await readLogs(directory)
    throw new Error(`${reason} waiting for ${url}\n${logs}`)
  } catch (error) {
    await dispose()
    throw error
  }
}
