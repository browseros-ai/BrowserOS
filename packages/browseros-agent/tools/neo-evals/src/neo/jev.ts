/**
 * The Jev switch. Neo reads its Jev settings once, at start (`NEO_JEV_ENABLED=1` plus a readable,
 * non-blank `NEO_JEV_KEY_FILE`), so Jev on or off is a whole container, never a per-run flag:
 *
 *   on   the key file mounted read-only outside /home/neo, NEO_JEV_ENABLED=1, NEO_JEV_KEY_FILE set
 *   off  nothing mounted, NEO_JEV_ENABLED=0
 *
 * Neo writes the `run` description itself and names the Jev helpers in it exactly when they are
 * live (with them off it is byte-identical to a Neo without Jev), so start-up reads the arm Neo
 * actually serves from the description the model will see.
 */

import { access, constants, stat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { join } from 'node:path'

/** Where a Jev-on container sees the key: outside /home/neo, which the entrypoint re-owns. */
export const JEV_KEY_MOUNT = '/run/neo-keys/jev-api-key'

export const JEV_HELPERS = [
  'neo.jevFind',
  'neo.jevFindAll',
  'neo.jevCheck',
  'neo.jevChoose',
  'neo.stop',
] as const

const OBSOLETE_JEV_HELPERS = [
  'neo.find',
  'neo.findAll',
  'neo.check',
  'neo.choose',
] as const

function mentionedHelpers(
  helpers: readonly string[],
  description: string,
): string[] {
  return helpers.filter((helper) =>
    new RegExp(`(?<![\\w$])${helper.replaceAll('.', '\\.')}(?![\\w$])`).test(
      description,
    ),
  )
}

/** `NEO_EVALS_JEV_KEY_FILE`, else the dev kit's key, the one neo-grpo mounts too. */
export function defaultJevKeyFile(): string {
  return (
    process.env.NEO_EVALS_JEV_KEY_FILE ??
    join(homedir(), '.config', 'neo-jev', 'jev-api-key')
  )
}

/**
 * The key file, once it is a readable, non-empty file. Checked before any Docker object exists,
 * so a missing key never costs a container start. The key itself is never read here.
 */
export async function usableJevKeyFile(file: string): Promise<string> {
  const problem = await stat(file)
    .then(async (info) => {
      if (!info.isFile()) return 'is not a file'
      if (info.size === 0) return 'is empty'
      await access(file, constants.R_OK)
      return null
    })
    .catch(() => 'is not readable')
  if (problem) {
    throw new Error(
      `Jev is on, but the Jev key file ${file} ${problem}; set NEO_EVALS_JEV_KEY_FILE to a key file`,
    )
  }
  return file
}

/** The `docker run` arguments for Jev on (`keyFile` given) or off (null). */
export function jevContainerArgs(keyFile: string | null): string[] {
  if (keyFile === null) return ['-e', 'NEO_JEV_ENABLED=0']
  return [
    '-v',
    `${keyFile}:${JEV_KEY_MOUNT}:ro`,
    '-e',
    'NEO_JEV_ENABLED=1',
    '-e',
    `NEO_JEV_KEY_FILE=${JEV_KEY_MOUNT}`,
  ]
}

export function jevProblem(jev: boolean, description: string): string | null {
  const named = mentionedHelpers(JEV_HELPERS, description)
  const obsolete = mentionedHelpers(OBSOLETE_JEV_HELPERS, description)
  if (jev) {
    if (obsolete.length > 0) {
      const absent = JEV_HELPERS.filter((helper) => !named.includes(helper))
      const missing =
        absent.length > 0 ? ` and does not offer ${absent.join(', ')}` : ''
      return `Jev is on, but Neo's run description offers obsolete ${obsolete.join(', ')}${missing}`
    }
    if (named.length < JEV_HELPERS.length) {
      const absent = JEV_HELPERS.filter((helper) => !named.includes(helper))
      return `Jev is on, but Neo's run description does not offer ${absent.join(', ')}: the key was not usable or NEO_JEV_ENABLED was not applied`
    }
    return null
  }
  const offered = [...named, ...obsolete]
  if (offered.length > 0) {
    return `Jev is off, but Neo's run description offers ${offered.join(', ')}`
  }
  return null
}
