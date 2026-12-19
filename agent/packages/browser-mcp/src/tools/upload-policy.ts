import { constants } from 'node:fs'
import { access, realpath, stat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'

/**
 * Which local files the `upload` tool may hand to a page. Upload paths come from an agent, and an
 * agent can be steered by the page it reads (prompt injection), so a path is untrusted: without a
 * check, "upload ~/.ssh/id_ed25519 here" sends any readable file to any website.
 *
 * Each path is resolved to the real file it names (symlinks and `..` followed) and the resolved
 * path is what the browser receives, so a link cannot point a checked name somewhere else. A
 * resolved path inside a protected location (keys, cloud credentials, browser profiles,
 * BrowserClaw state) is refused; everything else stays allowed, because agents upload files from
 * project folders no fixed allowlist can predict. Mirrors
 * `crates/browseros-core/src/file_transfers/upload_policy.rs`.
 */

/** Directory names that hold secrets wherever they appear, e.g. a copied `.ssh` in a project. */
const SECRET_DIR_NAMES = ['.ssh', '.gnupg']

/** Locations under the home directory that hold credentials or browser profile data. */
const HOME_PROTECTED: readonly string[][] = [
  ['.ssh'],
  ['.gnupg'],
  ['.aws'],
  ['.azure'],
  ['.kube'],
  ['.docker'],
  ['.netrc'],
  ['_netrc'],
  ['.git-credentials'],
  ['.npmrc'],
  ['.pypirc'],
  ['.password-store'],
  ['.local', 'share', 'keyrings'],
  ['.cargo', 'credentials'],
  ['.cargo', 'credentials.toml'],
  ['.terraform.d'],
  ['.gem', 'credentials'],
  ['.m2', 'settings.xml'],
  ['.m2', 'settings-security.xml'],
  ['.config', 'op'],
  ['.config', 'gcloud'],
  ['.config', 'gh'],
  ['.config', 'google-chrome'],
  ['.config', 'chromium'],
  ['.config', 'browseros'],
  ['.config', 'BrowserOS'],
  ['.config', 'BrowserClaw'],
  ['.config', 'microsoft-edge'],
  ['.config', 'BraveSoftware'],
  ['.mozilla'],
  ['.browserclaw'],
  ['.browserclaw-dev'],
  ['Library', 'Keychains'],
  ['Library', 'Cookies'],
  ['Library', 'Application Support', 'Google', 'Chrome'],
  ['Library', 'Application Support', 'Chromium'],
  ['Library', 'Application Support', 'BrowserOS'],
  ['Library', 'Application Support', 'BrowserClaw'],
  ['Library', 'Application Support', 'Microsoft Edge'],
  ['Library', 'Application Support', 'BraveSoftware'],
  ['Library', 'Application Support', 'Firefox'],
]

/** Locations under `%LOCALAPPDATA%` and `%APPDATA%` on Windows. */
const WINDOWS_APPDATA_PROTECTED: readonly string[][] = [
  ['Google', 'Chrome'],
  ['Chromium'],
  ['BrowserOS'],
  ['BrowserClaw'],
  ['Microsoft', 'Edge'],
  ['Microsoft', 'Credentials'],
  ['Microsoft', 'Protect'],
  ['BraveSoftware'],
  ['Mozilla'],
]

/** A path refused by the policy; the tool reports its message as an error result. */
export class UploadPolicyError extends Error {}

const CASE_INSENSITIVE =
  process.platform === 'win32' || process.platform === 'darwin'

/**
 * Resolves every upload path to its real file and throws for any that is relative, missing, not a
 * regular file, unreadable, or protected. Returns the resolved paths in order; pass these, not the
 * originals, to `DOM.setFileInputFiles`.
 */
export async function resolveUploadFiles(files: string[]): Promise<string[]> {
  const protectedRoots = await protectedLocations()
  const resolved: string[] = []
  for (const file of files) {
    resolved.push(await resolveOne(file, protectedRoots))
  }
  return resolved
}

async function resolveOne(
  file: string,
  protectedRoots: string[],
): Promise<string> {
  // A relative path resolves against the server's working directory, which the agent cannot see.
  if (!isAbsolute(file)) {
    throw new UploadPolicyError(`Upload path must be absolute: ${file}`)
  }
  let real: string
  try {
    real = await realpath(file)
  } catch (error) {
    throw new UploadPolicyError(`Cannot upload ${file}: ${describe(error)}`)
  }
  const info = await stat(real).catch((error: unknown) => {
    throw new UploadPolicyError(
      `Cannot inspect upload file ${file}: ${describe(error)}`,
    )
  })
  if (!info.isFile()) {
    throw new UploadPolicyError(`Upload path is not a file: ${file}`)
  }
  if (isProtectedPath(real, protectedRoots)) {
    throw new UploadPolicyError(
      `Upload refused: ${file} is in a protected location (keys, credentials or browser profile data). Copy the file somewhere else first if it is safe to share.`,
    )
  }
  try {
    await access(real, constants.R_OK)
  } catch (error) {
    throw new UploadPolicyError(
      `Cannot read upload file ${file}: ${describe(error)}`,
    )
  }
  return real
}

/** Protected locations on this machine, resolved when they exist so they compare with real paths. */
async function protectedLocations(): Promise<string[]> {
  const roots: string[] = []
  const homes = new Set(
    [homedir(), process.env.HOME, process.env.USERPROFILE].filter(
      (home): home is string => Boolean(home),
    ),
  )
  for (const home of homes) {
    for (const parts of HOME_PROTECTED) roots.push(join(home, ...parts))
  }
  if (process.platform === 'win32') {
    for (const base of [process.env.LOCALAPPDATA, process.env.APPDATA]) {
      if (!base) continue
      for (const parts of WINDOWS_APPDATA_PROTECTED) {
        roots.push(join(base, ...parts))
      }
    }
  }
  return Promise.all(roots.map((root) => realpath(root).catch(() => root)))
}

/** Exported for tests: whether `path` is inside a protected root or a secret-named folder. */
export function isProtectedPath(
  path: string,
  protectedRoots: string[],
): boolean {
  const components = splitPath(path)
  if (components.some((part) => SECRET_DIR_NAMES.includes(part))) return true
  return protectedRoots.some((root) => {
    const rootParts = splitPath(root)
    return (
      rootParts.length <= components.length &&
      rootParts.every((part, index) => part === components[index])
    )
  })
}

function splitPath(path: string): string[] {
  const normalized = CASE_INSENSITIVE ? path.toLowerCase() : path
  return normalized
    .split(/[\\/]+/)
    .filter((part) => part !== '' && part !== '.')
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
