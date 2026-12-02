/**
 * The Jev arm switch. Neo reads its Jev settings once, at start (`NEO_JEV_ENABLED=1` plus a readable,
 * non-empty `NEO_JEV_KEY_FILE`), so an arm is a whole container, never a per-request flag:
 *
 *   on   the key file is mounted read-only outside /home/neo, NEO_JEV_ENABLED=1, NEO_JEV_KEY_FILE set
 *   off  nothing mounted, NEO_JEV_ENABLED=0, NEO_JEV_KEY_FILE left unset
 *
 * Both arms run the same image, so the arm is the only difference. At start the harness checks the
 * arm Neo actually serves: the `run` tool's description names `neo.find` exactly when Jev is live
 * (Neo writes that description itself, per arm, so the model's surface is arm-derived by Neo).
 */

import type { JevArm } from '../spec'

/** Where the Jev-on container sees the key; outside /home/neo, which the entrypoint re-owns. */
export const JEV_KEY_MOUNT = '/run/neo-keys/jev-api-key'

/** The `docker run` arguments that make `arm`. The key file is required for `on` only. */
export function jevContainerArgs(arm: JevArm, hostKeyFile?: string): string[] {
  if (arm === 'off') return ['-e', 'NEO_JEV_ENABLED=0']
  if (!hostKeyFile)
    throw new Error('neo-eval: the Jev-on arm needs a Jev key file')
  return [
    '-v',
    `${hostKeyFile}:${JEV_KEY_MOUNT}:ro`,
    '-e',
    'NEO_JEV_ENABLED=1',
    '-e',
    `NEO_JEV_KEY_FILE=${JEV_KEY_MOUNT}`,
  ]
}

/** The marker of a live Jev surface in the run description. */
const JEV_MARKER = /\bneo\.find\b/

/**
 * Null when the description matches the arm; otherwise why not. A mismatch means the container is
 * not the arm the run asked for, and the attempt must not start.
 */
export function checkJevArm(
  arm: JevArm,
  runDescription: string,
): string | null {
  const listed = JEV_MARKER.test(runDescription)
  if (arm === 'on' && !listed) {
    return 'Jev-on arm: the run tool description does not mention neo.find, so Jev is not live in this container (key unreadable, or NEO_JEV_ENABLED not applied)'
  }
  if (arm === 'off' && listed) {
    return 'Jev-off arm: the run tool description mentions neo.find, so Jev is live in a container that should have it off'
  }
  return null
}
