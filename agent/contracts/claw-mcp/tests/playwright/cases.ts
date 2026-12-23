/**
 * Behavioral contract for the Rust server over HTTP and stdio with BrowserOS
 * attached. The Pursue case uses the same router with a local billing gateway
 * and decisions worker.
 *
 * Cases run sequentially against one suite-owned browser profile. The runner
 * closes tabs between cases, including tabs opened by scripts that fail.
 */

import type { BrowserHandle } from '../browser'
import type { McpSession } from '../mcp-client'
import type { ContractServer } from '../rust-server'

export interface CaseContext {
  server: ContractServer
  browser: BrowserHandle
  /** Primary MCP session, shared across cases within one server run. */
  mcp: McpSession
  /** Extra sessions (ownership/naming/audit cases); auto-closed at run end. */
  openSession(clientName?: string): Promise<McpSession>
  /** URL on the primary fixture origin. */
  fixture(path: string): string
  /** URL on the secondary fixture origin (cross-origin iframes). */
  fixture2(path: string): string
  /** `run` opens a tab on the given session and returns its native tab id. */
  openPage(url: string, session?: McpSession): Promise<number>
  scratchDir: string
}

export interface ContractCase {
  name: string
  /** Browser arguments scoped to this case; changing them restarts the isolated runtime. */
  browserArgs?: string[]
  /** Override the suite's launch mode; visual batches can match hosted Neo's headed X server. */
  headless?: boolean
  /** Core browser and transport cases run by test:claw-mcp-smoke. */
  smoke?: boolean
  run(ctx: CaseContext): Promise<void>
}

import { runParityCases } from '../cases-write-parity'
import { backgroundCases } from './cases-background'
import { browserCases } from './cases-browser'
import { browserTakeover } from './cases-browser-takeover'
import { coverageCases } from './cases-coverage'
import { desktopCases } from './cases-desktop'
import { embeddedCases } from './cases-embedded'
import { helpCases } from './cases-help'
import { journalCases } from './cases-journal'
import { neoRunCases } from './cases-neo-run'
import { overlayCases } from './cases-overlay'
import { playwrightRunCases } from './cases-playwright-run'
import { pursueInputCases } from './cases-pursue'
import { pursueWriteCases } from './cases-pursue-writes'
import { resaveCases } from './cases-skill-resave'
import { skillCases } from './cases-skills'
import { transportCases } from './cases-transport'
import { savedProseRollback } from './cases-ultrafast'

export const contractCases: ContractCase[] = [
  ...backgroundCases,
  ...browserCases,
  ...transportCases,
  ...helpCases,
  ...journalCases,
  ...skillCases,
  ...resaveCases,
  // legacy-desktop-surface: exercises the switch back to the catalog mid-upgrade.
  savedProseRollback,
  ...neoRunCases,
  ...embeddedCases,
  ...overlayCases,
  browserTakeover,
  ...playwrightRunCases,
  ...desktopCases,
  ...pursueInputCases,
  ...pursueWriteCases,
  ...runParityCases,
  ...coverageCases,
]
