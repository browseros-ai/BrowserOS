import { describe, expect, it } from 'bun:test'
import {
  type AffectedPackage,
  computeAffectedSuites,
  parseAffectedPackages,
  SUITES,
  selectSuites,
} from './affected-suites'

function pkg(name: string, path: string): AffectedPackage {
  return { name, path }
}

function suiteNames(
  packages: AffectedPackage[],
  changedFiles: string[] = [],
): string[] {
  return computeAffectedSuites(packages, changedFiles).map((s) => s.suite)
}

describe('computeAffectedSuites', () => {
  it('returns nothing when nothing is affected', () => {
    expect(suiteNames([], [])).toEqual([])
  })

  it('maps a claw-app change to only the claw-app suite', () => {
    expect(suiteNames([pkg('@browseros/claw-app', 'apps/claw-app')])).toEqual([
      'claw-app',
    ])
  })

  it('maps an app-onboard change to only the app-onboard suite', () => {
    expect(
      suiteNames([pkg('@browseros/app-onboard', 'apps/app-onboard')]),
    ).toEqual(['app-onboard'])
  })

  it('maps the server package to all seven server suites', () => {
    expect(suiteNames([pkg('@browseros/server', 'apps/server')])).toEqual([
      'server-agent',
      'server-api',
      'server-tools',
      'server-browser',
      'server-integration',
      'server-lib',
      'server-root',
    ])
  })

  it('maps a neo-viewer change to only the neo-viewer suite', () => {
    expect(
      computeAffectedSuites(
        [pkg('@browseros/neo-viewer', 'tools/neo-viewer')],
        [],
      ),
    ).toEqual([
      {
        suite: 'neo-viewer',
        command:
          'bun run ./scripts/run-bun-test.ts --cwd=./tools/neo-viewer ./tools/neo-viewer/server ./tools/neo-viewer/shared ./tools/neo-viewer/web',
        junit_path: 'test-results/neo-viewer.xml',
        needs_browser: false,
        needs_rust: false,
      },
    ])
  })

  it('maps a neo-evals change to only the neo-evals suite', () => {
    expect(
      computeAffectedSuites(
        [pkg('@browseros/neo-evals', 'tools/neo-evals')],
        [],
      ),
    ).toEqual([
      {
        suite: 'neo-evals',
        command:
          'bun run ./scripts/run-bun-test.ts --cwd=./tools/neo-evals ./tools/neo-evals/src',
        junit_path: 'test-results/neo-evals.xml',
        needs_browser: false,
        needs_rust: false,
      },
    ])
  })

  it('maps the app package to the agent suite', () => {
    expect(suiteNames([pkg('@browseros/app', 'apps/app')])).toEqual(['agent'])
  })

  it('tests that the cursor package selects its own and pointer integration suites', () => {
    const suites = computeAffectedSuites(
      [pkg('@browseros/agent-cursor', 'packages/agent-cursor')],
      [],
    )
    expect(suites).toEqual([
      {
        suite: 'agent-cursor',
        command: '(cd packages/agent-cursor && bun run test)',
        junit_path: 'test-results/agent-cursor.xml',
        needs_browser: false,
        needs_rust: false,
      },
      {
        suite: 'build',
        command: 'bun run ./scripts/run-bun-test.ts ./scripts/build',
        junit_path: 'test-results/build.xml',
        needs_browser: false,
        needs_rust: false,
      },
    ])
  })

  it('tests that a committed cursor asset change selects its freshness suite', () => {
    expect(
      suiteNames(
        [],
        ['agent/crates/browseros-core/src/assets/agent-cursor.js'],
      ),
    ).toEqual(['agent-cursor', 'build', 'sdk-desktop-fixtures'])
  })

  it('tests that a vendored Playwright or engine asset change selects the engine freshness suite', () => {
    for (const changed of [
      'agent/crates/neo-sdk/neo-playwright/assets/injected.js',
      'agent/crates/neo-sdk/neo-playwright/assets/prelude.js',
      'agent/crates/neo-sdk/neo-playwright/tests/data/probe-protocol.json',
      'agent/crates/neo-sdk/neo-playwright/third_party/playwright/packages/injected/src/injectedScript.ts',
    ]) {
      expect(suiteNames([], [changed])).toEqual([
        'browseros-playwright-js',
        'sdk-desktop-fixtures',
      ])
    }
  })

  it('maps any affected Rust crate to all Rust suites', () => {
    expect(
      suiteNames([pkg('@browseros/unrelated-rust', 'crates/unrelated')]),
    ).toEqual(['claw-server', 'claw-server-quality', 'claw-mcp'])
  })

  it('treats the Rust server app path as a Rust package', () => {
    expect(
      suiteNames([pkg('@browseros/claw-server', 'apps/claw-server')]),
    ).toEqual(['claw-server', 'claw-server-quality', 'claw-mcp'])
  })

  it('does not select SDK fixtures for a claw-server-only change', () => {
    expect(
      suiteNames(
        [pkg('@browseros/claw-server', 'apps/claw-server')],
        ['agent/apps/claw-server/src/lib.rs'],
      ),
    ).not.toContain('sdk-desktop-fixtures')
  })

  it('selects SDK fixtures for a browseros-core change', () => {
    expect(
      suiteNames(
        [pkg('@browseros/browseros-core-rust', 'crates/browseros-core')],
        ['agent/crates/browseros-core/src/lib.rs'],
      ),
    ).toEqual([
      'claw-server',
      'claw-server-quality',
      'claw-mcp',
      'sdk-desktop-fixtures',
    ])
  })

  it('selects SDK fixtures from each watched package root without changed-file metadata', () => {
    for (const path of [
      'crates/neo-sdk/neo-captcha',
      'crates/neo-sdk/neo-playwright-js',
      'crates/browseros-core',
      'crates/browseros-cdp',
      'crates/browseros-mcp',
    ]) {
      expect(suiteNames([pkg('test-package', path)])).toContain(
        'sdk-desktop-fixtures',
      )
    }
  })

  it('selects SDK fixtures from each watched path without affected-package metadata', () => {
    for (const path of [
      'crates/neo-sdk/neo-captcha/Cargo.toml',
      'crates/neo-sdk/neo-server/tests/desktop-fixtures/README.md',
      'crates/browseros-core/src/lib.rs',
      'crates/browseros-cdp/src/lib.rs',
      'crates/browseros-mcp/src/lib.rs',
      'contracts/claw-mcp/fixtures/pages/act.html',
      'contracts/claw-mcp/tests/playwright/cases-browser.ts',
    ]) {
      expect(suiteNames([], [`agent/${path}`])).toContain(
        'sdk-desktop-fixtures',
      )
    }
  })

  it('keeps unrelated and similarly named Rust paths out of SDK fixtures', () => {
    for (const path of [
      'apps/claw-server',
      'crates/unrelated',
      'crates/neo-sdk-other',
      'crates/browseros-core-other',
    ]) {
      expect(
        suiteNames([pkg('test-package', path)], [`agent/${path}/src/lib.rs`]),
      ).not.toContain('sdk-desktop-fixtures')
    }
  })

  it('runs the Rust suites and its own check script for a claw-sdk change', () => {
    expect(
      suiteNames([pkg('@browseros/neo-server', 'crates/neo-sdk/neo-server')]),
    ).toEqual([
      'claw-server',
      'claw-server-quality',
      'claw-sdk-quality',
      'claw-mcp',
      'sdk-desktop-fixtures',
    ])
  })

  it('adds the build suite when scripts change', () => {
    expect(suiteNames([], ['agent/scripts/build/server.ts'])).toEqual(['build'])
  })

  it('adds the release suite for release scripts and workflows', () => {
    expect(
      suiteNames([], ['agent/scripts/release/commit-update-snapshot.sh']),
    ).toEqual(['release'])
    for (const nightlyWorkflow of [
      '.github/workflows/nightly-macos-browseros.yml',
      '.github/workflows/nightly-macos-browserclaw.yml',
      '.github/workflows/reusable-build-macos-nightly.yml',
    ]) {
      expect(suiteNames([], [nightlyWorkflow])).toEqual(['release'])
    }
  })

  it('marks the full catalogue affected on a test-harness change', () => {
    for (const harnessFile of [
      '.github/workflows/test.yml',
      'agent/ci/affected-suites.ts',
      'agent/scripts/run-bun-test.ts',
      'agent/scripts/run-cargo-test.ts',
    ]) {
      expect(new Set(suiteNames([], [harnessFile]))).toEqual(
        new Set(Object.keys(SUITES)),
      )
    }
  })

  it('adds the build suite when build-server-tools is affected', () => {
    expect(
      suiteNames([
        pkg('@browseros/build-server-tools', 'packages/build-server-tools'),
      ]),
    ).toEqual(['build'])
  })

  it('runs the desktop MCP suite when the claw-api or claw-mcp contract changes', () => {
    expect(SUITES['claw-mcp']).toEqual({
      suite: 'claw-mcp',
      command: 'bun run test:claw-mcp-contract',
      junit_path: 'test-results/claw-mcp.xml',
      needs_browser: true,
      needs_rust: true,
    })
    expect(suiteNames([], ['agent/contracts/claw-api/openapi.yaml'])).toEqual([
      'claw-mcp',
    ])
    expect(suiteNames([], ['agent/contracts/claw-mcp/tools.json'])).toEqual([
      'claw-mcp',
      'sdk-desktop-fixtures',
    ])
  })

  it('ignores unrelated non-package files', () => {
    expect(suiteNames([], ['README.md', 'docs/whatever.md'])).toEqual([])
  })

  it('tests that CAPTCHA test bed changes select SDK fixtures and the existing unit suite', () => {
    const suites = computeAffectedSuites(
      [],
      ['agent/crates/neo-sdk/neo-captcha/testbed/e2e/runner.ts'],
    )
    expect(suites.map((suite) => suite.suite)).toEqual([
      'sdk-desktop-fixtures',
      'captcha',
    ])
    expect(suites.find((suite) => suite.suite === 'captcha')).toMatchObject({
      command:
        'bun run ./scripts/run-bun-test.ts ./crates/neo-sdk/neo-captcha/testbed',
      junit_path: 'test-results/captcha.xml',
      needs_browser: false,
      needs_rust: false,
    })
  })

  it('selects claw-server when only the behaviour sample changes', () => {
    expect(
      suiteNames([], ['agent/apps/claw-server/examples/neo.toml']),
    ).toEqual(['claw-server'])
  })

  it('unions and de-duplicates across packages and paths, in declared order', () => {
    const result = suiteNames(
      [
        pkg('@browseros/claw-app', 'apps/claw-app'),
        pkg('@browseros/app', 'apps/app'),
        pkg('@browseros/browseros-mcp-rust', 'crates/browseros-mcp'),
      ],
      ['agent/contracts/claw-api/openapi.yaml'],
    )
    // claw-mcp appears once even though both the rust crate and the contract
    // path request it, and the order follows the SUITES declaration.
    expect(result).toEqual([
      'agent',
      'claw-app',
      'claw-server',
      'claw-server-quality',
      'claw-mcp',
      'sdk-desktop-fixtures',
    ])
  })

  it('surfaces every package-owned suite when a universal dependency changes', () => {
    // A change to @browseros/shared marks all packages affected (Turbo global
    // hash); the mapping should then request every suite.
    const allPackages: AffectedPackage[] = [
      pkg('@browseros/server', 'apps/server'),
      pkg('@browseros/app', 'apps/app'),
      pkg('@browseros/claw-app', 'apps/claw-app'),
      pkg('@browseros/claw-onboard', 'apps/claw-onboard'),
      pkg('@browseros/app-onboard', 'apps/app-onboard'),
      pkg('@browseros/firefox-sync', 'apps/firefox-sync'),
      pkg('@browseros/build-server-tools', 'packages/build-server-tools'),
      pkg('@browseros/claw-server', 'apps/claw-server'),
      pkg('@browseros/neo-server', 'crates/neo-sdk/neo-server'),
      pkg('@browseros/agent-cursor', 'packages/agent-cursor'),
      pkg('@browseros/neo-playwright-js', 'crates/neo-sdk/neo-playwright-js'),
      pkg('@browseros/neo-viewer', 'tools/neo-viewer'),
      pkg('@browseros/neo-evals', 'tools/neo-evals'),
    ]
    expect(new Set(suiteNames(allPackages))).toEqual(
      new Set(
        Object.keys(SUITES).filter(
          (suite) => !['release', 'captcha'].includes(suite),
        ),
      ),
    )
  })

  it('emits full suite config, not just names', () => {
    const [claw] = computeAffectedSuites(
      [pkg('@browseros/claw-app', 'apps/claw-app')],
      [],
    )
    expect(claw).toEqual({
      suite: 'claw-app',
      command: '(cd apps/claw-app && bun run test)',
      junit_path: 'test-results/claw-app.xml',
      needs_browser: false,
      needs_rust: false,
    })
  })
})

describe('selectSuites', () => {
  const extended = [
    'claw-server',
    'claw-sdk-quality',
    'claw-mcp',
    'sdk-desktop-fixtures',
  ]
  const all = Object.values(SUITES)

  it('partitions every harness suite once, in catalogue order', () => {
    const affected = computeAffectedSuites([], ['.github/workflows/test.yml'])
    const { selected, deferred } = selectSuites('pull_request', affected)
    expect(selected).toHaveLength(20)
    expect(selected).toEqual(all.filter((s) => !extended.includes(s.suite)))
    expect(deferred).toEqual(extended)
    expect([...selected.map((s) => s.suite), ...deferred].sort()).toEqual(
      Object.keys(SUITES).sort(),
    )
  })

  it('retains affected Rust lint and release checks alongside deferred work', () => {
    const affected = computeAffectedSuites(
      [pkg('@browseros/claw-server', 'apps/claw-server')],
      ['.github/workflows/reusable-build-macos-nightly.yml'],
    )
    expect(selectSuites('pull_request', affected)).toEqual({
      selected: [SUITES.release, SUITES['claw-server-quality']],
      deferred: ['claw-server', 'claw-mcp'],
    })
    expect(SUITES['claw-server-quality']?.command).toContain(
      'cargo fmt --all -- --check && cargo clippy',
    )
  })

  it('distinguishes no affected suites from an entirely deferred change', () => {
    expect(selectSuites('pull_request', [])).toEqual({
      selected: [],
      deferred: [],
    })
    const affected = computeAffectedSuites(
      [],
      ['agent/contracts/claw-mcp/tools.json'],
    )
    expect(selectSuites('pull_request', affected)).toEqual({
      selected: [],
      deferred: ['claw-mcp', 'sdk-desktop-fixtures'],
    })
  })

  it('runs all extended suites on push and the full catalogue on dispatch', () => {
    for (const affected of [[], all]) {
      expect(selectSuites('push', affected)).toEqual({
        selected: extended.map((name) => SUITES[name]),
        deferred: [],
      })
      expect(selectSuites('workflow_dispatch', affected)).toEqual({
        selected: all,
        deferred: [],
      })
    }
    expect(new Set(all.map((s) => s.suite)).size).toBe(24)
  })

  it('rejects unsupported events and a missing PR base before discovery', () => {
    for (const event of [undefined, '', 'pull_request_target']) {
      expect(() => selectSuites(event, all)).toThrow('Unsupported test event')
    }
    const result = Bun.spawnSync(
      [process.execPath, `${import.meta.dir}/affected-suites.ts`],
      {
        env: { GITHUB_EVENT_NAME: 'pull_request', BROWSEROS_AFFECTED_BASE: '' },
      },
    )
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr.toString()).toContain('Missing pull request base SHA')
    expect(result.stdout.toString()).toBe('')
  })
})

describe('parseAffectedPackages', () => {
  it('accepts Turbo results with and without affected packages', () => {
    for (const items of [[], [pkg('@browseros/app', 'apps/app')]]) {
      const raw = JSON.stringify({ packages: { count: items.length, items } })
      expect(parseAffectedPackages(raw)).toEqual(items)
    }
  })

  it('does not silently treat malformed or incomplete output as empty', () => {
    for (const raw of [
      'not json',
      '{}',
      '{"packages":{}}',
      '{"packages":{"items":{},"count":0}}',
      '{"packages":{"items":[],"count":1}}',
      '{"packages":{"items":[null],"count":1}}',
      '{"packages":{"items":[{"path":"apps/app"}],"count":1}}',
      '{"packages":{"items":[{"name":"app","path":""}],"count":1}}',
    ]) {
      expect(() => parseAffectedPackages(raw)).toThrow()
    }
  })
})
