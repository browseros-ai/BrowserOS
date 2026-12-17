/**
 * @license
 * Copyright 2025 BrowserOS
 */

import { afterAll } from 'bun:test'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { cleanupBrowserOS } from './setup'
import { cleanupWithBrowser } from './with-browser'

process.env.NODE_ENV = 'test'

if (!process.env.BROWSEROS_DIR) {
  const home = mkdtempSync(join(tmpdir(), 'browseros-server-test-home-'))
  process.env.BROWSEROS_DIR = home
  afterAll(() => rmSync(home, { recursive: true, force: true }))
}

afterAll(async () => {
  if (!process.env.KEEP_BROWSER) {
    await Promise.all([cleanupBrowserOS(), cleanupWithBrowser()])
  }
})
