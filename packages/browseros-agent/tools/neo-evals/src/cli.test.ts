import { describe, expect, it } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { homedir, tmpdir } from 'node:os'
import { join } from 'node:path'
import { bunVersionProblem, exitCode } from './cli'
import { type CliDefaults, parseCommand, UsageError } from './cli-args'
import { BACKUP_TASKS, TEN_TASKS } from './odysseys'
import { DEFAULTS, type Status } from './types'

const PACKAGE = join(import.meta.dir, '..')
const CLI = join(import.meta.dir, 'cli.ts')
const defaults: CliDefaults = {
  settings: DEFAULTS,
  tasks: TEN_TASKS,
  backups: BACKUP_TASKS,
}

function cli(args: string[], env: Record<string, string | undefined> = {}) {
  const merged: Record<string, string> = {}
  for (const [key, value] of Object.entries({ ...process.env, ...env }))
    if (value !== undefined) merged[key] = value
  const child = spawnSync(process.execPath, [CLI, ...args], {
    cwd: PACKAGE,
    env: merged,
    encoding: 'utf8',
    timeout: 30_000,
  })
  return { code: child.status, stdout: child.stdout, stderr: child.stderr }
}

describe('the Bun version gate', () => {
  it('passes 1.4.2 and anything newer, compared as numbers', () => {
    for (const version of [
      '1.4.2',
      '1.4.10',
      '1.10.0',
      '2.0.0',
      '1.5.0-canary.3',
    ])
      expect(bunVersionProblem(version)).toBeNull()
  })

  it('refuses older Bun, and not-Bun, naming the pinned fix', () => {
    for (const version of ['1.3.8', '1.4.1', '0.9.9', undefined]) {
      const problem = bunVersionProblem(version)
      expect(problem).toContain('needs Bun 1.4.2 or newer')
      expect(problem).toContain('bunx bun@1.4.2 src/cli.ts')
    }
  })

  it('imports none of our modules statically, so the gate runs before node:sqlite is needed', async () => {
    const imports = new Bun.Transpiler({ loader: 'ts' }).scanImports(
      await Bun.file(CLI).text(),
    )
    const paths = (kind: string) =>
      imports.filter((entry) => entry.kind === kind).map(({ path }) => path)
    // The scanner does see this file's imports: the lazy ones, after the gate.
    expect(paths('dynamic-import')).toContain('./cli-args')
    expect(paths('dynamic-import')).toContain('./run-eval')
    for (const path of paths('import-statement')) {
      expect(path).toStartWith('node:')
    }
  })

  const oldBun = [Bun.which('bun'), join(homedir(), '.bun', 'bin', 'bun')]
    .filter((path): path is string => path !== null)
    .find((path) => {
      const version = spawnSync(path, ['--version'], { encoding: 'utf8' })
      return (
        version.status === 0 &&
        bunVersionProblem(version.stdout.trim()) !== null
      )
    })

  it.skipIf(oldBun === undefined)(
    'stops a real older Bun with the fix and a non-zero exit',
    () => {
      const child = spawnSync(oldBun as string, [CLI, 'run'], {
        cwd: PACKAGE,
        encoding: 'utf8',
      })
      expect(child.status).toBe(2)
      expect(child.stderr).toContain('needs Bun 1.4.2 or newer')
    },
  )
})

describe('parseCommand', () => {
  it('runs the ten tasks with the design defaults when given no flags', () => {
    const command = parseCommand(['run'], defaults)
    expect(command).toEqual({
      kind: 'run',
      tasks: TEN_TASKS,
      settings: DEFAULTS,
    })
  })

  it('applies every run flag to its own setting only', () => {
    const command = parseCommand(
      [
        'run',
        '--tasks',
        'cmub-020, cmub-042',
        '--max-usd',
        '12.5',
        '--model',
        'gpt-other',
        '--effort',
        'high',
        '--judge-model',
        'gpt-judge',
        '--judge-effort',
        'medium',
        '--judge-passes',
        '3',
        '--max-turns',
        '40',
        '--max-minutes',
        '30',
        '--jev',
        'on',
        '--image',
        'neo-sdk:test',
      ],
      defaults,
    )
    expect(command).toEqual({
      kind: 'run',
      tasks: ['cmub-020', 'cmub-042'],
      image: 'neo-sdk:test',
      settings: {
        ...DEFAULTS,
        agent: { ...DEFAULTS.agent, modelId: 'gpt-other', effort: 'high' },
        limits: { ...DEFAULTS.limits, maxTurns: 40, minutes: 30 },
        judge: {
          ...DEFAULTS.judge,
          model: {
            ...DEFAULTS.judge.model,
            modelId: 'gpt-judge',
            effort: 'medium',
          },
          passes: 3,
        },
        maxUsd: 12.5,
        jev: true,
      },
    })
  })

  it('re-grades with only the judge flags given, and resolves the folder', () => {
    expect(
      parseCommand(['grade', 'runs/x', '--judge-passes', '3'], defaults),
    ).toEqual({
      kind: 'grade',
      runDir: join(process.cwd(), 'runs/x'),
      judge: { passes: 3 },
      maxUsd: DEFAULTS.maxUsd,
    })
  })

  it('treats no command and --help as help, and parses cleanup', () => {
    expect(parseCommand([], defaults)).toEqual({ kind: 'help' })
    expect(parseCommand(['run', '--help'], defaults)).toEqual({ kind: 'help' })
    expect(parseCommand(['cleanup'], defaults)).toEqual({ kind: 'cleanup' })
  })

  it('refuses bad input with a plain sentence', () => {
    const cases: Array<[string[], string]> = [
      [['run', '--minutes', '5'], "Unknown option '--minutes'"],
      [['run', '--fake-model'], "Unknown option '--fake-model'"],
      [['run', '--effort', 'max'], '--effort must be one of'],
      [['run', '--judge-effort', 'huge'], '--judge-effort must be one of'],
      [['run', '--jev', 'maybe'], '--jev must be on or off'],
      [['run', '--max-usd=-1'], '--max-usd needs a number above 0'],
      [['run', '--max-usd', '0'], '--max-usd needs a number above 0'],
      [['run', '--max-usd', 'lots'], '--max-usd needs a number above 0'],
      [['run', '--max-turns', '1.5'], '--max-turns needs a whole number'],
      [['run', '--max-minutes', '1441'], '--max-minutes can be at most 1440'],
      [['run', '--judge-passes', '0'], '--judge-passes needs a number above 0'],
      [['run', '--tasks', 'a,b,a'], '--tasks names a twice'],
      [['run', '--tasks', ' , '], '--tasks needs at least one id'],
      [['run', 'extra'], 'run takes no arguments'],
      [['grade'], 'grade needs a run folder'],
      [['grade', 'runs/x', '--max-turns', '5'], '--max-turns is a run flag'],
      [['cleanup', '--image', 'x'], 'cleanup takes no arguments or flags'],
      [['launch'], 'unknown command "launch"'],
    ]
    for (const [argv, wanted] of cases) {
      expect(() => parseCommand(argv, defaults)).toThrow(UsageError)
      expect(() => parseCommand(argv, defaults)).toThrow(wanted)
    }
  })

  it('takes only the approved tasks and their backups, and lists both when refusing', () => {
    expect(
      parseCommand(['run', '--tasks', 'cmub-036,cmub-042'], defaults),
    ).toMatchObject({ kind: 'run', tasks: ['cmub-036', 'cmub-042'] })
    // cmub-001 is in the release, so only this list keeps it out.
    expect(() =>
      parseCommand(['run', '--tasks', 'cmub-042,cmub-001,cmub-999'], defaults),
    ).toThrow(
      `--tasks takes only the approved tasks (${TEN_TASKS.join(' ')}) and their backups (${BACKUP_TASKS.join(' ')}); not cmub-001, cmub-999`,
    )
  })
})

describe('the cli process', () => {
  it('refuses a judge the catalog cannot price before any Neo or paid call', () => {
    // No API key at all, so nothing here could reach OpenAI even if the order were wrong.
    const result = cli(['run', '--judge-model', 'made-up-model'], {
      OPENAI_API_KEY: undefined,
    })
    expect(result.code).toBe(2)
    expect(result.stderr).toContain('preflight refused')
    expect(result.stderr).toContain(
      "judge model openai/made-up-model is not in pi-ai's catalog, so the spend cap cannot price it",
    )
    expect(result.stderr).toContain('--judge-model <id>')
    expect(result.stderr).toContain('OPENAI_API_KEY is not set')
    expect(result.stderr).not.toContain('Docker')
  })

  it('refuses --jev on before Docker: the cap cannot hold what Jev spends', () => {
    const result = cli(['run', '--jev', 'on'], { OPENAI_API_KEY: undefined })
    expect(result.code).toBe(2)
    expect(result.stderr).toContain(
      "--jev on is refused for now: with Jev, Neo's helpers call their own model on the mounted key",
    )
    expect(result.stderr).not.toContain('Docker')
  })

  it('prints usage for --help and exits 0', () => {
    const result = cli(['--help'])
    expect(result.code).toBe(0)
    expect(result.stdout).toContain(
      '--max-minutes N      minutes per task (90)',
    )
    expect(result.stdout).toContain(
      `backups, to name in --tasks for a task that cannot run: ${BACKUP_TASKS.join(' ')}`,
    )
  })

  it('exits 2 on a usage error', () => {
    const result = cli(['run', '--minutes', '5'])
    expect(result.code).toBe(2)
    expect(result.stderr).toContain("Unknown option '--minutes'")
  })

  it('exits 2 when grade is pointed at a folder that is not a run', () => {
    const result = cli(['grade', PACKAGE])
    expect(result.code).toBe(2)
    expect(result.stderr).toContain('has no run.json')
    expect(existsSync(join(PACKAGE, '.lock'))).toBe(false)
  })

  it('exits 2 when a run or grade holds the run folder, or a dead one left its lock, before it reads the run or calls anything', async () => {
    const runDir = await mkdtemp(join(tmpdir(), 'neo-evals-cli-locked-'))
    const lockFile = join(runDir, '.lock')
    const since = '2026-12-02T09:30:00.000Z'
    // The PID of a process that has just ended.
    const gone = spawnSync(process.execPath, ['-e', '']).pid
    try {
      // Not a manifest at all: a grade that read it first would refuse for that instead.
      await writeFile(join(runDir, 'run.json'), '{}')
      for (const [pid, command, says] of [
        [
          process.pid,
          'run',
          `${runDir} is in use by a \`run\` (PID ${process.pid}, since ${since}), and one process at a time may write a run folder.`,
        ],
        [
          gone,
          'grade',
          `${lockFile} was left by a \`grade\` (PID ${gone}, since ${since}) that is no longer running. If no \`run\` or \`grade\` is using ${runDir}, remove ${lockFile} and try again.`,
        ],
      ] as const) {
        const lock = `${JSON.stringify({ pid, command, since })}\n`
        await writeFile(lockFile, lock)
        const result = cli(['grade', runDir], {
          OPENAI_API_KEY: 'sk-cli-test-dummy-key',
        })
        expect(result.code).toBe(2)
        expect(result.stderr).toStartWith(`neo-evals: ${says}`)
        // Left as it was: still that lock, and nothing staged beside it.
        expect(await readFile(lockFile, 'utf8')).toBe(lock)
        expect((await readdir(runDir)).sort()).toEqual(['.lock', 'run.json'])
      }
    } finally {
      await rm(runDir, { recursive: true, force: true })
    }
  })
})

describe('the exit code', () => {
  const rows = (...statuses: Status[]) => statuses.map((status) => ({ status }))

  it('is 0 when every task scored or leaked, 1 when any did not', () => {
    expect(
      exitCode({ stoppedBy: null, verdicts: rows('scored', 'invalid_leak') }),
    ).toBe(0)
    expect(
      exitCode({
        stoppedBy: null,
        verdicts: rows('scored', 'incomplete:model_error'),
      }),
    ).toBe(1)
  })

  it('is 130 after Ctrl-C, even when every task got graded', () => {
    expect(
      exitCode({
        stoppedBy: 'interrupted',
        verdicts: rows('scored', 'scored'),
      }),
    ).toBe(130)
  })

  it('is 1 when a Neo was left behind and the run stopped there', () => {
    expect(
      exitCode({
        stoppedBy: 'neo_not_removed',
        verdicts: rows('incomplete:neo_down', 'not_run'),
      }),
    ).toBe(1)
  })
})
