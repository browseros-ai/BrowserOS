/**
 * @license
 * Copyright 2025 BrowserOS
 */

import { Mutex } from 'async-mutex'
import { spawnBrowser } from './browser'
import type { Fixture } from './fixture'
import { spawnServer } from './server'
import {
  createTestRuntimePlan,
  type TestEnvironmentConfig,
} from './test-runtime'

export type { TestEnvironmentConfig } from './test-runtime'

interface Environment {
  config: TestEnvironmentConfig
  browser: Fixture
  server: Fixture
}

const mutex = new Mutex()
let current: Environment | undefined

async function stopEnvironment(): Promise<void> {
  if (!current) return
  const { server, browser } = current
  current = undefined
  try {
    await server.stop()
  } finally {
    await browser.stop()
  }
}

export function ensureBrowserOS(
  options: Partial<TestEnvironmentConfig> = {},
): Promise<TestEnvironmentConfig> {
  return mutex.runExclusive(async () => {
    if (current?.browser.isRunning() && current.server.isRunning()) {
      const { config } = current
      if (
        (options.cdpPort ?? config.cdpPort) === config.cdpPort &&
        (options.serverPort ?? config.serverPort) === config.serverPort &&
        (options.extensionPort ?? config.extensionPort) === config.extensionPort
      ) {
        return config
      }
    }

    await stopEnvironment()
    const plan = await createTestRuntimePlan(options)
    const browser = await spawnBrowser(plan)
    try {
      const server = await spawnServer(plan.ports)
      current = { browser, server, config: plan.ports }
      return plan.ports
    } catch (error) {
      await browser.stop()
      throw error
    }
  })
}

export function cleanupBrowserOS(): Promise<void> {
  return mutex.runExclusive(stopEnvironment)
}
