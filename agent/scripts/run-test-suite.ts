import { spawnSync } from 'node:child_process'
import { resolve } from 'node:path'

type TestCommand = {
  label: string
  cwd?: string
  argv: readonly [string, ...string[]]
}

const projectRoot = resolve(import.meta.dir, '..')
const bun = process.execPath

const testSuites = {
  all: [
    {
      label: 'agent cursor tests',
      cwd: resolve(projectRoot, 'packages/agent-cursor'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'neo-playwright engine tests',
      cwd: resolve(projectRoot, 'crates/neo-sdk/neo-playwright-js'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'Neo conformance harness tests',
      cwd: resolve(projectRoot, 'crates/neo-sdk/neo-server'),
      argv: [bun, 'run', 'test:conformance'],
    },
    {
      label: 'diagnostics tests',
      cwd: resolve(projectRoot, 'packages/diagnostics'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'neo-evals tests',
      cwd: resolve(projectRoot, 'tools/neo-evals'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'server tests',
      cwd: resolve(projectRoot, 'apps/server'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'claw-app tests',
      cwd: resolve(projectRoot, 'apps/claw-app'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'claw-onboard tests',
      cwd: resolve(projectRoot, 'apps/claw-onboard'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'firefox-sync tests',
      cwd: resolve(projectRoot, 'apps/firefox-sync'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'claw MCP suite unit tests',
      argv: [
        bun,
        'test',
        'contracts/claw-mcp/tests/catalog-skills.test.ts',
        'contracts/claw-mcp/tests/fixture-server.test.ts',
        'contracts/claw-mcp/tests/journal-source.test.ts',
        'contracts/claw-mcp/tests/mcp-client.test.ts',
        'contracts/claw-mcp/tests/playwright-shop-flows.test.ts',
        'contracts/claw-mcp/tests/playwright/coverage.test.ts',
        'contracts/claw-mcp/tests/playwright/saved.test.ts',
        'contracts/claw-mcp/tests/playwright/skill-takeover.test.ts',
        'contracts/claw-mcp/tests/pursue-shop.test.ts',
        'contracts/claw-mcp/tests/run.test.ts',
        'contracts/claw-mcp/tests/ultrafast-shop.test.ts',
        'contracts/claw-mcp/tests/write-parity.test.ts',
      ],
    },
    {
      label: 'captcha test bed unit tests',
      argv: [bun, 'test', 'crates/neo-sdk/neo-captcha/testbed'],
    },
    {
      // Skips cleanly (exit 0) unless BROWSEROS_BINARY is set, so it keeps
      // the real-browser suite from bit-rotting without gating the tree.
      label: 'claw MCP contract smoke (gated on BROWSEROS_BINARY)',
      argv: [bun, 'run', 'test:claw-mcp-smoke'],
    },
    {
      label: 'agent tests',
      cwd: resolve(projectRoot, 'apps/app'),
      argv: [bun, 'run', 'test'],
    },
    {
      label: 'build script tests',
      argv: [bun, 'run', './scripts/run-bun-test.ts', './scripts/build'],
    },
    {
      label: 'release script tests',
      argv: [bun, 'run', './scripts/run-bun-test.ts', './scripts/release'],
    },
  ],
  main: [
    {
      label: 'server tools tests',
      cwd: resolve(projectRoot, 'apps/server'),
      argv: [bun, 'run', 'test:tools'],
    },
    {
      label: 'server integration tests',
      cwd: resolve(projectRoot, 'apps/server'),
      argv: [bun, 'run', 'test:integration'],
    },
  ],
} satisfies Record<string, readonly TestCommand[]>

type TestSuiteName = keyof typeof testSuites

function isTestSuiteName(value: string): value is TestSuiteName {
  return value in testSuites
}

/** Prevents multi-step suites from overwriting a single shared JUnit report path. */
function buildCommandEnv(): NodeJS.ProcessEnv {
  const env = { ...process.env }
  delete env.BROWSEROS_JUNIT_PATH
  return env
}

function runCommand(command: TestCommand): number {
  console.log(`\n==> ${command.label}`)
  const result = spawnSync(command.argv[0], command.argv.slice(1), {
    cwd: command.cwd ?? projectRoot,
    env: buildCommandEnv(),
    stdio: 'inherit',
  })
  if (result.error) {
    throw result.error
  }
  if (result.signal) {
    console.error(
      `Command terminated by signal ${result.signal}: ${command.label}`,
    )
    return 1
  }
  const status = result.status ?? 1
  if (status !== 0) {
    console.error(`Command failed with exit code ${status}: ${command.label}`)
  }
  return status
}

/** Runs a named test suite without shell chaining so each step reports its own status. */
function runSuite(suiteName: TestSuiteName): number {
  let exitCode = 0
  for (const command of testSuites[suiteName]) {
    const status = runCommand(command)
    if (status !== 0 && exitCode === 0) {
      exitCode = status
    }
  }
  return exitCode
}

function printUsage(): void {
  console.error(
    `Usage: bun run ./scripts/run-test-suite.ts <${Object.keys(testSuites).join('|')}>`,
  )
}

if (import.meta.main) {
  const requestedSuite = process.argv[2]
  if (!requestedSuite || !isTestSuiteName(requestedSuite)) {
    printUsage()
    process.exit(1)
  }
  process.exit(runSuite(requestedSuite))
}
