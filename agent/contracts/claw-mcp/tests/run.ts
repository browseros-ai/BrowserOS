#!/usr/bin/env bun
import { mkdirSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { buildRustServer } from './rust-server'

const args = process.argv.slice(2)
const surfaceArgs = args.filter(
  (arg) => arg === '--surface' || arg.startsWith('--surface='),
)
const surface = surfaceArgs[0]?.slice('--surface='.length)
if (
  surfaceArgs.length > 1 ||
  (surface !== undefined && surface !== 'catalog' && surface !== 'playwright')
) {
  console.error(
    'claw-mcp contract suite expects --surface=catalog or --surface=playwright',
  )
  process.exit(2)
}

if (!process.env.BROWSEROS_BINARY) {
  console.log(
    'claw-mcp contract suite skipped: BROWSEROS_BINARY is not set (point it at a BrowserOS/BrowserClaw executable to run)',
  )
  process.exit(0)
}

const catalog =
  surface === 'catalog' ||
  (surface === undefined && process.env.CLAW_PLAYWRIGHT_RUN === '0')
buildRustServer(!catalog)

const env = { ...process.env }
if (catalog) env.CLAW_PLAYWRIGHT_RUN = '0'
else delete env.CLAW_PLAYWRIGHT_RUN
if (args.includes('--smoke')) env.CLAW_MCP_SMOKE = '1'

const junitPath = env.BROWSEROS_JUNIT_PATH?.trim()
if (junitPath) mkdirSync(dirname(junitPath), { recursive: true })
console.log(
  'claw-mcp contract suite:',
  catalog ? 'catalog (kill switch)' : 'playwright (default)',
)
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
