/**
 * @license
 * Copyright 2025 BrowserOS
 */

import { describe, expect, it } from 'bun:test'
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  buildTestCommand,
  getAtomicGroupTargets,
  listAllGroups,
  withTestEnv,
} from './__helpers__/run-test-group'

describe('withTestEnv', () => {
  it('defaults NODE_ENV to test when absent', () => {
    expect(withTestEnv({ PATH: '/usr/bin' }).NODE_ENV).toBe('test')
  })

  it('preserves an explicit NODE_ENV', () => {
    expect(withTestEnv({ NODE_ENV: 'production' }).NODE_ENV).toBe('production')
  })
})

describe('buildTestCommand', () => {
  it('preloads the test env bootstrap before running targets', () => {
    expect(buildTestCommand(['./tests/api'])).toEqual([
      process.execPath,
      '--env-file=../../.env.development',
      'test',
      '--preload=./tests/__helpers__/test-env.ts',
      './tests/api',
    ])
  })
})

describe('test groups', () => {
  it('includes the lib tests in the group list', () => {
    expect(listAllGroups()).toContain('lib')
  })

  it('excludes helper-only directories from the group list', () => {
    expect(listAllGroups()).not.toContain('_helpers')
    expect(listAllGroups()).not.toContain('__helpers__')
    expect(listAllGroups()).not.toContain('__fixtures__')
  })

  it('runs available integration tests in the integration group', () => {
    expect(getAtomicGroupTargets('integration')).toEqual([
      './tests/server.integration.test.ts',
    ])
  })

  it('does not duplicate group names', () => {
    const groups = listAllGroups()

    expect(new Set(groups).size).toBe(groups.length)
  })
})

it('manual cleanup gives teardown guidance without looking up processes or profiles', () => {
  const root = mkdtempSync(join(tmpdir(), 'manual-cleanup-'))
  try {
    mkdirSync(join(root, 'browseros-test-foreign'))
    for (const command of ['lsof', 'pgrep', 'pkill', 'find']) {
      writeFileSync(
        join(root, command),
        '#!/bin/sh\necho called >> "$TMPDIR/lookups"\nexit 1\n',
        { mode: 0o700 },
      )
    }
    const result = Bun.spawnSync(
      ['/bin/bash', join(import.meta.dir, '__helpers__/cleanup.sh')],
      {
        env: {
          PATH: root,
          TMPDIR: root,
          CDP_PORT: '0',
          SERVER_PORT: '0',
          EXTENSION_PORT: '0',
        },
      },
    )
    expect(result.exitCode).toBe(0)
    expect(result.stdout.toString()).toContain('cleanupBrowserOS')
    const remaining = readdirSync(root)
    expect(remaining).toContain('browseros-test-foreign')
    expect(remaining).not.toContain('lookups')
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})
