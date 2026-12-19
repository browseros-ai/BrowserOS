/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Enforces byte-for-byte identity between the mirrored `import-session/` deep
 * modules in `app-onboard` and `claw-onboard` so both products stay locked to
 * the exact same wire contract and state machine.
 */

import { describe, expect, it } from 'bun:test'
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const APP_DIR = dirname(fileURLToPath(import.meta.url))
const CLAW_DIR = resolve(
  APP_DIR,
  '../../../../claw-onboard/src/onboarding/import-session',
)

const EXPECTED_SHARED_FILES = [
  'adapters-mock.ts',
  'adapters-testing.ts',
  'adapters-webui.ts',
  'import-session.test.ts',
  'model.ts',
  'policy.ts',
  'session.ts',
  'wire.ts',
].sort()

describe('import-session byte-parity between app-onboard and claw-onboard', () => {
  it('contains the exact shared file list in both apps', () => {
    const appFiles = readdirSync(APP_DIR)
      .filter((name) => name !== 'parity.test.ts')
      .sort()
    const clawFiles = readdirSync(CLAW_DIR).sort()

    expect(appFiles).toEqual(EXPECTED_SHARED_FILES)
    expect(clawFiles).toEqual(EXPECTED_SHARED_FILES)
  })

  it('keeps every shared file byte-for-byte identical across both apps', () => {
    for (const fileName of EXPECTED_SHARED_FILES) {
      const appBytes = readFileSync(join(APP_DIR, fileName))
      const clawBytes = readFileSync(join(CLAW_DIR, fileName))
      expect(Buffer.compare(appBytes, clawBytes)).toBe(0)
    }
  })
})
