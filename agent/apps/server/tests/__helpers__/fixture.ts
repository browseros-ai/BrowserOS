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

async function stopChild(child: Bun.Subprocess): Promise<void> {
  // Linux AppImage launchers can run the browser in a child of the launcher.
  // Only signal the private group while its original leader is still running.
  function signal(name: NodeJS.Signals) {
    if (child.exitCode !== null || child.signalCode !== null) return
    if (process.platform === 'win32') {
      child.kill(name)
      return
    }
    try {
      process.kill(-child.pid, name)
    } catch (error) {
      if (error.code !== 'ESRCH') throw error
    }
  }

  signal('SIGTERM')
  const timeout = setTimeout(() => signal('SIGKILL'), 1500)
  try {
    await child.exited
  } finally {
    clearTimeout(timeout)
  }
}

/** Own the directory and the child together, including the interval before readiness. */
export async function startFixture(launch: Launch): Promise<Fixture> {
  await checkPort(launch.port)
  const directory = mkdtempSync(join(tmpdir(), launch.prefix))
  let child: Bun.Subprocess | undefined
  let stopping: Promise<void> | undefined

  async function dispose() {
    if (child) await stopChild(child)
    rmSync(directory, { recursive: true, force: true, maxRetries: 3 })
  }

  const debug =
    process.env.CI === 'true' || process.env.BROWSEROS_TEST_DEBUG === 'true'
  const stderr = Bun.file(join(directory, 'stderr.log'))
  const stdout = Bun.file(join(directory, 'stdout.log'))
  try {
    child = Bun.spawn(launch.command(directory), {
      detached: process.platform !== 'win32',
      stdout: debug ? 'inherit' : stdout,
      stderr: debug ? 'inherit' : stderr,
      env: {
        ...process.env,
        HOME: directory,
        CFFIXED_USER_HOME: directory,
        BROWSEROS_DIR: join(directory, '.browseros'),
        NODE_ENV: 'test',
        BROWSEROS_USE_MOCK_LLM: 'true',
      },
    })
    const isRunning = () =>
      child?.exitCode === null && child.signalCode === null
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

    const reason = isRunning()
      ? 'Timed out'
      : `Process exited (${child.signalCode ?? child.exitCode})`
    const logs = debug
      ? ''
      : await Promise.all(
          [stdout, stderr].map(async (file) =>
            (await file.slice(-4096).text()).trim(),
          ),
        ).then((lines) => lines.join('\n').trim())
    throw new Error(`${reason} waiting for ${url}\n${logs}`)
  } catch (error) {
    await dispose()
    throw error
  }
}
