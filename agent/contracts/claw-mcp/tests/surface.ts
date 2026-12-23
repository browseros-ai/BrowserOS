/** The CLI selects a deployment once. Every server in the test process,
 * including scoped and short-lived ones, inherits the same deployment. */
export type Surface = 'playwright' | 'catalog' | 'hosted'

export function selectSurface(args: string[], env: NodeJS.ProcessEnv): Surface {
  const flags = args.filter(
    (arg) => arg === '--surface' || arg.startsWith('--surface='),
  )
  if (!flags.length)
    return env.CLAW_PLAYWRIGHT_RUN === '0' ? 'catalog' : 'playwright'
  const value = flags[0]?.slice('--surface='.length)
  if (
    flags.length !== 1 ||
    (value !== 'catalog' && value !== 'playwright' && value !== 'hosted')
  ) {
    throw new Error(
      'expected one of --surface=playwright, --surface=hosted or --surface=catalog',
    )
  }
  return value
}

export function surfaceEnv(surface: Surface, parent: NodeJS.ProcessEnv) {
  const env = { ...parent }
  env.BROWSERCLAW_HOSTED_MODE = surface === 'hosted' ? '1' : '0'
  if (surface === 'catalog') env.CLAW_PLAYWRIGHT_RUN = '0'
  else delete env.CLAW_PLAYWRIGHT_RUN
  // Hosted starts with product defaults except where a case supplies neo.toml.
  if (surface === 'hosted') delete env.BROWSERCLAW_CONFIG_FILE
  return env
}

/** Decode the child process environment even when Bun runs the test file directly. */
export function serverSurface(env: NodeJS.ProcessEnv): Surface {
  if (env.BROWSERCLAW_HOSTED_MODE === '1') return 'hosted'
  return env.CLAW_PLAYWRIGHT_RUN === '0' ? 'catalog' : 'playwright'
}
