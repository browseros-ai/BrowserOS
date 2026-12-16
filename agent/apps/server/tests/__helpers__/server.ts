/**
 * @license
 * Copyright 2025 BrowserOS
 */
import { writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { type Fixture, startFixture } from './fixture'
import type { TestEnvironmentConfig } from './test-runtime'

const SERVER_ENTRYPOINT_PATH = resolve(import.meta.dir, '../../src/index.ts')
const MONOREPO_ROOT = resolve(import.meta.dir, '../../../..')

export function spawnServer(config: TestEnvironmentConfig): Promise<Fixture> {
  return startFixture({
    prefix: 'browseros-server-config-',
    port: config.serverPort,
    endpoint: '/system/health',
    timeoutMs: 30_000,
    command(configDir) {
      const configPath = join(configDir, 'sidecar.json')
      writeFileSync(
        configPath,
        `${JSON.stringify(
          {
            ports: {
              server: config.serverPort,
              cdp: config.cdpPort,
              proxy: config.serverPort,
            },
            directories: {
              resources: join(MONOREPO_ROOT, 'resources'),
              execution: configDir,
            },
            flags: {
              allow_remote_in_mcp: false,
            },
            instance: {
              client_id: '',
              install_id: '',
              browseros_version: '',
              chromium_version: '',
            },
          },
          null,
          2,
        )}\n`,
      )

      return ['bun', SERVER_ENTRYPOINT_PATH, '--config', configPath]
    },
  })
}
