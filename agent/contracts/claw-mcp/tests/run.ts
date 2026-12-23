#!/usr/bin/env bun
import { mkdirSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { buildRustServer } from './rust-server'
import { type Surface, selectSurface, surfaceEnv } from './surface'

const args = process.argv.slice(2)
let surface: Surface
try {
  surface = selectSurface(args, process.env)
} catch (error) {
  console.error(
    'claw-mcp contract suite:',
    error instanceof Error ? error.message : error,
  )
  process.exit(2)
}

if (!process.env.BROWSEROS_BINARY) {
  console.log(
    'claw-mcp contract suite skipped: BROWSEROS_BINARY is not set (point it at a BrowserOS/BrowserClaw executable to run)',
  )
  process.exit(0)
}

// legacy-desktop-surface: both desktop registries exercise Pursue.
buildRustServer(surface !== 'hosted')

const env = surfaceEnv(surface, process.env)
if (args.includes('--smoke')) env.CLAW_MCP_SMOKE = '1'

const junitPath = env.BROWSEROS_JUNIT_PATH?.trim()
if (junitPath) mkdirSync(dirname(junitPath), { recursive: true })
console.log('claw-mcp contract suite:', surface)
const result = Bun.spawnSync({
  cmd: [
    process.execPath,
    'test',
    resolve(import.meta.dir, 'rust-conformance.test.ts'),
    ...(junitPath
      ? ['--reporter=junit', `--reporter-outfile=${junitPath}`]
      : []),
  ],
  env,
  stdout: 'inherit',
  stderr: 'inherit',
})
process.exit(result.exitCode)
