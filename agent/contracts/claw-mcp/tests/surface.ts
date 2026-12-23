/** The CLI selects a deployment once. Every server in the test process,
 * including scoped and short-lived ones, inherits the same deployment. */
export type Surface = 'playwright' | 'hosted'

export function selectSurface(args: string[]): Surface {
  const flags = args.filter(
    (arg) => arg === '--surface' || arg.startsWith('--surface='),
  )
  if (!flags.length) return 'playwright'
  const value = flags[0]?.slice('--surface='.length)
  if (flags.length !== 1 || (value !== 'playwright' && value !== 'hosted')) {
    throw new Error('expected --surface=playwright or --surface=hosted')
  }
  return value
}

export function surfaceEnv(surface: Surface, parent: NodeJS.ProcessEnv) {
  const env = { ...parent }
  env.BROWSERCLAW_HOSTED_MODE = surface === 'hosted' ? '1' : '0'
  // Hosted starts with product defaults except where a case supplies neo.toml.
  if (surface === 'hosted') delete env.BROWSERCLAW_CONFIG_FILE
  return env
}

/** Decode the child process environment even when Bun runs the test file directly. */
export function serverSurface(env: NodeJS.ProcessEnv): Surface {
  return env.BROWSERCLAW_HOSTED_MODE === '1' ? 'hosted' : 'playwright'
}
