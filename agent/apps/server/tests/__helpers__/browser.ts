/**
 * @license
 * Copyright 2025 BrowserOS
 */
import { type Fixture, startFixture } from './fixture'
import type { TestRuntimePlan } from './test-runtime'

export function spawnBrowser(plan: TestRuntimePlan): Promise<Fixture> {
  const { ports, binaryPath, headless, extraArgs } = plan
  return startFixture({
    prefix: 'browseros-test-',
    port: ports.cdpPort,
    endpoint: '/json/version',
    timeoutMs: 15_000,
    command: (userDataDir) => [
      binaryPath,
      '--no-first-run',
      '--no-default-browser-check',
      '--use-mock-keychain',
      '--show-component-extension-options',
      '--disable-browseros-extensions',
      '--browseros-dock-icon=dev',
      '--enable-logging=stderr',
      ...(headless ? ['--headless=new'] : []),
      ...extraArgs,
      `--user-data-dir=${userDataDir}`,
      `--remote-debugging-port=${ports.cdpPort}`,
      `--browseros-mcp-port=${ports.serverPort}`,
      `--browseros-extension-port=${ports.extensionPort}`,
      '--disable-browseros-server',
      '--disable-browseros-server-updater',
    ],
  })
}
