#!/usr/bin/env bun
import { mkdirSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { buildRustServer } from './rust-server'

const args = process.argv.slice(2)
if (args.some((arg) => arg === '--surface' || arg.startsWith('--surface='))) {
  console.error(
    'claw-mcp contract suite: --surface was removed. Only desktop is supported. Omit --surface to run it.',
  )
  process.exit(2)
}

if (!process.env.BROWSEROS_BINARY) {
  console.log(
    'claw-mcp contract suite skipped: BROWSEROS_BINARY is not set (point it at a BrowserOS/BrowserClaw executable to run)',
  )
  process.exit(0)
}

buildRustServer()

const env: NodeJS.ProcessEnv = { ...process.env, BROWSERCLAW_HOSTED_MODE: '0' }
if (args.includes('--smoke')) env.CLAW_MCP_SMOKE = '1'

const junitPath = env.BROWSEROS_JUNIT_PATH?.trim()
if (junitPath) mkdirSync(dirname(junitPath), { recursive: true })
console.log('claw-mcp contract suite: desktop')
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
