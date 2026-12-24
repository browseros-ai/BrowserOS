import { expect, test } from 'bun:test'
import { join } from 'node:path'

function run(...args: string[]) {
  return Bun.spawnSync({
    cmd: [process.execPath, join(import.meta.dir, 'run.ts'), ...args],
    env: { ...process.env, BROWSEROS_BINARY: '' },
  })
}

test('desktop and smoke runs skip without a browser', () => {
  for (const args of [[], ['--smoke']]) {
    const result = run(...args)
    expect(result.exitCode).toBe(0)
    expect(result.stdout.toString()).toContain('BROWSEROS_BINARY is not set')
  }
})

test('the removed surface option fails before a missing browser can skip the suite', () => {
  for (const args of [
    ['--surface=hosted'],
    ['--smoke', '--surface', 'hosted'],
    ['--surface=playwright'],
  ]) {
    const result = run(...args)
    expect(result.exitCode).toBe(2)
    expect(result.stderr.toString()).toContain('--surface was removed')
    expect(result.stderr.toString()).toContain('Only desktop is supported')
  }
})
