import { describe, expect, test } from 'bun:test'
import { readdir, readFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { parse } from 'yaml'
import {
  emitRustModuleIndex,
  emitTypeScriptModelIndex,
  extractModelGroups,
  mergeRustModels,
  mergeTypeScriptModels,
} from './claw-api'

interface OpenApiOperation {
  operationId?: string
  parameters?: Array<{
    in?: string
    name?: string
  }>
}

interface OpenApiDocument {
  openapi?: string
  paths?: Record<string, Record<string, OpenApiOperation> & { $ref?: string }>
  components?: {
    schemas?: Record<string, unknown>
  }
}

const contractPath = join(
  import.meta.dir,
  '../../contracts/claw-api/openapi.yaml',
)
const contractDirectory = dirname(contractPath)

const expectedPaths = [
  '/system/diagnostics',
  '/system/health',
  '/system/ready',
  '/system/shutdown',
  '/api/v1/extension/update-ready',
  '/api/v1/system',
  '/api/v1/cockpit/live',
  '/api/v1/cockpit/stats',
  '/api/v1/feedback/invitation',
  '/api/v1/settings/telemetry',
  '/api/v1/settings/agent',
  '/api/v1/help/events',
  '/api/v1/sessions',
  '/api/v1/sessions/{sessionId}',
  '/api/v1/sessions/{sessionId}/run-source/{dispatchId}',
  '/api/v1/sessions/{sessionId}/watch',
  '/api/v1/sessions/{sessionId}/cancel',
  '/api/v1/sessions/{sessionId}/help/resolve',
  '/api/v1/sessions/{sessionId}/skill-draft',
  '/api/v1/sessions/{sessionId}/recording',
  '/api/v1/sessions/{sessionId}/recording/events',
  '/api/v1/recordings/events',
  '/api/v1/sessions/{sessionId}/preview',
  '/api/v1/sessions/{sessionId}/screenshots',
  '/api/v1/sessions/{sessionId}/screenshots/{screenshotId}',
  '/api/v1/connections',
  '/api/v1/connections/{harness}',
  '/api/v1/claude-desktop/extension',
  '/api/v1/claude-desktop/extension/install',
  '/api/v1/audit/storage',
  '/api/v1/audit/retention',
  '/api/v1/audit/cleanup',
  '/api/v1/audit/agents',
  '/api/v1/skills',
  '/api/v1/skills/{name}',
  '/api/v1/skills/{name}/runs',
  '/api/v1/skills/{name}/flow',
  '/api/v1/skills/{name}/ultrafast/approve-write',
  '/api/v1/directory',
  '/api/v1/directory/{name}',
  '/api/v1/directory/{name}/add',
  '/api/v1/plan',
  '/api/v1/plan/pricing',
  '/api/v1/plan/checkout',
  '/api/v1/plan/checkout/{checkoutId}',
  '/api/v1/plan/key',
  '/api/v1/plan/key/activate',
  '/api/v1/plan/key/computers/{installId}/remove',
  '/api/v1/plan/key/computers/{installId}/rename',
  '/api/v1/plan/key/reset',
  '/api/v1/plan/cancel',
  '/api/v1/plan/resume',
  '/api/v1/plan/portal',
  '/api/v1/plan/refresh',
  '/api/v1/plan/dev',
  '/api/v1/plan/dev/forget-this-computer',
  '/api/v1/plan/savings',
  '/api/v1/connectors',
  '/api/v1/connectors/catalog',
  '/api/v1/connectors/setup',
  '/api/v1/connectors/requests',
  '/api/v1/connectors/requests/{id}/confirm',
  '/api/v1/connectors/requests/{id}/cancel',
  '/api/v1/connectors/accounts/{id}',
  '/api/v1/connectors/accounts/{id}/address',
]

const expectedPathGroups: Record<string, string> = {
  '/system/diagnostics': 'system',
  '/system/health': 'system',
  '/system/ready': 'system',
  '/system/shutdown': 'system',
  '/api/v1/extension/update-ready': 'system',
  '/api/v1/system': 'system',
  '/api/v1/cockpit/live': 'sessions',
  '/api/v1/cockpit/stats': 'cockpit',
  '/api/v1/feedback/invitation': 'feedback',
  '/api/v1/settings/telemetry': 'settings',
  '/api/v1/settings/agent': 'settings',
  '/api/v1/help/events': 'sessions',
  '/api/v1/sessions': 'sessions',
  '/api/v1/sessions/{sessionId}': 'sessions',
  '/api/v1/sessions/{sessionId}/run-source/{dispatchId}': 'sessions',
  '/api/v1/sessions/{sessionId}/watch': 'sessions',
  '/api/v1/sessions/{sessionId}/cancel': 'sessions',
  '/api/v1/sessions/{sessionId}/help/resolve': 'sessions',
  '/api/v1/sessions/{sessionId}/skill-draft': 'sessions',
  '/api/v1/sessions/{sessionId}/recording': 'recordings',
  '/api/v1/sessions/{sessionId}/recording/events': 'recordings',
  '/api/v1/recordings/events': 'recordings',
  '/api/v1/sessions/{sessionId}/preview': 'sessions',
  '/api/v1/sessions/{sessionId}/screenshots': 'sessions',
  '/api/v1/sessions/{sessionId}/screenshots/{screenshotId}': 'sessions',
  '/api/v1/connections': 'connections',
  '/api/v1/connections/{harness}': 'connections',
  '/api/v1/claude-desktop/extension': 'claude_desktop',
  '/api/v1/claude-desktop/extension/install': 'claude_desktop',
  '/api/v1/audit/storage': 'audit',
  '/api/v1/audit/retention': 'audit',
  '/api/v1/audit/cleanup': 'audit',
  '/api/v1/audit/agents': 'audit',
  '/api/v1/skills': 'skills',
  '/api/v1/skills/{name}': 'skills',
  '/api/v1/skills/{name}/runs': 'skills',
  '/api/v1/skills/{name}/flow': 'skills',
  '/api/v1/skills/{name}/ultrafast/approve-write': 'skills',
  '/api/v1/directory': 'skills',
  '/api/v1/directory/{name}': 'skills',
  '/api/v1/directory/{name}/add': 'skills',
  '/api/v1/plan': 'plan',
  '/api/v1/plan/pricing': 'plan',
  '/api/v1/plan/checkout': 'plan',
  '/api/v1/plan/checkout/{checkoutId}': 'plan',
  '/api/v1/plan/key': 'plan',
  '/api/v1/plan/key/activate': 'plan',
  '/api/v1/plan/key/computers/{installId}/remove': 'plan',
  '/api/v1/plan/key/computers/{installId}/rename': 'plan',
  '/api/v1/plan/key/reset': 'plan',
  '/api/v1/plan/cancel': 'plan',
  '/api/v1/plan/resume': 'plan',
  '/api/v1/plan/portal': 'plan',
  '/api/v1/plan/refresh': 'plan',
  '/api/v1/plan/dev': 'plan',
  '/api/v1/plan/dev/forget-this-computer': 'plan',
  '/api/v1/plan/savings': 'plan',
  '/api/v1/connectors': 'connectors',
  '/api/v1/connectors/catalog': 'connectors',
  '/api/v1/connectors/setup': 'connectors',
  '/api/v1/connectors/requests': 'connectors',
  '/api/v1/connectors/requests/{id}/confirm': 'connectors',
  '/api/v1/connectors/requests/{id}/cancel': 'connectors',
  '/api/v1/connectors/accounts/{id}': 'connectors',
  '/api/v1/connectors/accounts/{id}/address': 'connectors',
}

const expectedModelGroups = {
  ActivatePlanKeyRequest: 'plan',
  AgentSettings: 'settings',
  ApiError: 'common',
  AppendRecordingEventsResponse: 'recordings',
  AuditAgent: 'audit',
  AuditAgentList: 'audit',
  AuditCleanupResult: 'audit',
  AuditRetention: 'audit',
  AuditRetentionMode: 'audit',
  AuditStorageState: 'audit',
  AuditStorageUsage: 'audit',
  BrowserLink: 'system',
  CancelPlanRequest: 'plan',
  CancelSessionResponse: 'sessions',
  ClaudeDesktopExtension: 'claude_desktop',
  ClaudeDesktopInstallResult: 'claude_desktop',
  ClaudeDesktopInstallStatus: 'claude_desktop',
  CockpitStats: 'cockpit',
  CockpitStatsWindow: 'cockpit',
  ConfirmConnectorIdentityRequest: 'connectors',
  ConfirmConnectorRequest: 'connectors',
  Connection: 'connections',
  ConnectionList: 'connections',
  Connector: 'connectors',
  ConnectorAccess: 'connectors',
  ConnectorAccount: 'connectors',
  ConnectorAccountAddress: 'connectors',
  ConnectorAccountStatus: 'connectors',
  ConnectorAddAccountPolicy: 'connectors',
  ConnectorApp: 'connectors',
  ConnectorConnectPolicy: 'connectors',
  ConnectorConnectRequest: 'connectors',
  ConnectorEndedRequest: 'connectors',
  ConnectorEndedRequestStatus: 'connectors',
  ConnectorErrorCode: 'connectors',
  ConnectorIdentityQuestion: 'connectors',
  ConnectorRequestPauseReason: 'connectors',
  ConnectorRequestStatus: 'connectors',
  ConnectorsCatalog: 'connectors',
  ConnectorsKeySource: 'connectors',
  ConnectorsOverview: 'connectors',
  ConnectorsSetupConflictError: 'connectors',
  ConnectorsSetupState: 'connectors',
  ContinueConnectorRequest: 'connectors',
  CreateConnectorRequest: 'connectors',
  DirectorySkill: 'skills',
  DirectorySkillDetail: 'skills',
  DirectorySkillList: 'skills',
  Dispatch: 'dispatches',
  FeedbackInvitation: 'feedback',
  FeedbackInviteOutcome: 'feedback',
  Harness: 'connections',
  HealthResponse: 'system',
  HelpRequest: 'sessions',
  HelpRequestKind: 'sessions',
  LiveSessionActivityState: 'sessions',
  LiveSessionState: 'sessions',
  Plan: 'plan',
  PlanCheckout: 'plan',
  PlanCheckoutPhase: 'plan',
  PlanCheckoutStatus: 'plan',
  PlanComputer: 'plan',
  PlanKey: 'plan',
  PlanKeyChange: 'plan',
  PlanKeyFullError: 'plan',
  PlanPortal: 'plan',
  PlanPortalFlow: 'plan',
  PlanPortalRequest: 'plan',
  PlanPrice: 'plan',
  PlanPricing: 'plan',
  PlanRateLimitedError: 'plan',
  PlanSavings: 'plan',
  PlanSavingsMeter: 'plan',
  PlanSavingsPeriod: 'plan',
  PlanSavingsPeriods: 'plan',
  PlanSavingsSite: 'plan',
  PlanStatus: 'plan',
  PlanTrialKind: 'plan',
  PriceInterval: 'plan',
  PricedPlan: 'plan',
  ReconnectConnectorAccountRequest: 'connectors',
  RecordFeedbackInviteRequest: 'feedback',
  RecordingMetadata: 'recordings',
  RecordingSegmentMetadata: 'recordings',
  RecordingTabMetadata: 'recordings',
  RenamePlanComputerRequest: 'plan',
  ResolveHelpRequest: 'sessions',
  ResolveHelpResponse: 'sessions',
  SaveConnectorsSetupRequest: 'connectors',
  SchemaStatus: 'system',
  ScreencastFrameHeader: 'screencasts',
  ScreencastWatch: 'screencasts',
  ScreencastWatchMessage: 'screencasts',
  SessionBrowserProfile: 'sessions',
  SessionBrowserTab: 'sessions',
  SessionDetail: 'sessions',
  SessionList: 'sessions',
  SessionPursueRun: 'sessions',
  SessionPursueStep: 'sessions',
  SessionScreenshot: 'sessions',
  SessionScreenshotList: 'sessions',
  SessionStatus: 'sessions',
  SessionStopReason: 'sessions',
  SessionSummary: 'sessions',
  SessionTokenUsage: 'sessions',
  SessionUltrafastRun: 'sessions',
  SetAuditRetentionRequest: 'audit',
  ShutdownResponse: 'system',
  Skill: 'skills',
  SkillCreate: 'skills',
  SkillDetail: 'skills',
  SkillDraft: 'skills',
  SkillDraftConfidence: 'skills',
  SkillDraftEffects: 'skills',
  SkillDraftFailure: 'skills',
  SkillDraftFailureCode: 'skills',
  SkillDraftInput: 'skills',
  SkillDraftInputKind: 'skills',
  SkillDraftLimitScope: 'skills',
  SkillDraftState: 'skills',
  SkillDraftStatus: 'skills',
  SkillFlowSource: 'skills',
  SkillList: 'skills',
  SkillOrigin: 'skills',
  SkillRun: 'skills',
  SkillRunList: 'skills',
  SkillRunMode: 'skills',
  SkillTokenSavings: 'skills',
  SkillUltrafast: 'skills',
  SkillUltrafastAlwaysWith: 'skills',
  SkillUltrafastChoiceVia: 'skills',
  SkillUltrafastRuns: 'skills',
  SkillUltrafastRunsMode: 'skills',
  SkillUltrafastStatus: 'skills',
  SkillUpdate: 'skills',
  StartConnectorAccountRequest: 'connectors',
  StartPlanCheckoutRequest: 'plan',
  SystemCapabilities: 'system',
  SystemDiagnostics: 'system',
  SystemInfo: 'system',
  TelemetryState: 'settings',
  ToolEvent: 'sessions',
  UpdateAgentSettingsRequest: 'settings',
  UpdateConnectorAccountRequest: 'connectors',
  UpdateTelemetryRequest: 'settings',
  WatchSessionTabRequest: 'sessions',
}

const expectedOperationGroups = {
  activatePlanKey: 'plan',
  addDirectorySkill: 'skills',
  appendRecordingEvents: 'recordings',
  approveSkillWrite: 'skills',
  cancelConnectorRequest: 'connectors',
  cancelPlan: 'plan',
  cancelSession: 'sessions',
  checkConnectorAccountAddress: 'connectors',
  cockpitLive: 'sessions',
  confirmConnectorRequest: 'connectors',
  connectHarness: 'connections',
  createConnectorRequest: 'connectors',
  createSkill: 'skills',
  deleteSkill: 'skills',
  disconnectConnectorAccount: 'connectors',
  disconnectHarness: 'connections',
  downloadRecordingEvents: 'recordings',
  draftSkillFromSession: 'sessions',
  forgetThisComputer: 'plan',
  getAgentSettings: 'settings',
  getAuditStorage: 'audit',
  getClaudeDesktopExtension: 'claude_desktop',
  getCockpitStats: 'cockpit',
  getConnectors: 'connectors',
  getConnectorsCatalog: 'connectors',
  getDirectorySkill: 'skills',
  getFeedbackInvitation: 'feedback',
  getHealth: 'system',
  getPlan: 'plan',
  getPlanCheckout: 'plan',
  getPlanDevTools: 'plan',
  getPlanKey: 'plan',
  getPlanPricing: 'plan',
  getPlanSavings: 'plan',
  getReadiness: 'system',
  getRecording: 'recordings',
  getRunSource: 'sessions',
  getSession: 'sessions',
  getSessionPreview: 'sessions',
  getSessionScreenshot: 'sessions',
  getSkill: 'skills',
  getSkillDraft: 'sessions',
  getSkillFlow: 'skills',
  getSystemDiagnostics: 'system',
  getSystemInfo: 'system',
  getTelemetry: 'settings',
  installClaudeDesktopExtension: 'claude_desktop',
  listAuditAgents: 'audit',
  listConnections: 'connections',
  listDirectory: 'skills',
  listSessionScreenshots: 'sessions',
  listSessions: 'sessions',
  listSkillRuns: 'skills',
  listSkills: 'skills',
  notifyExtensionUpdateReady: 'system',
  openPlanPortal: 'plan',
  recordFeedbackInvite: 'feedback',
  refreshPlan: 'plan',
  removeConnectorsSetup: 'connectors',
  removePlanComputer: 'plan',
  renamePlanComputer: 'plan',
  resetPlanKey: 'plan',
  resolveHelp: 'sessions',
  resumePlan: 'plan',
  revokeSkillWrite: 'skills',
  runAuditCleanup: 'audit',
  saveConnectorsSetup: 'connectors',
  setAuditRetention: 'audit',
  shutdown: 'system',
  startPlanCheckout: 'plan',
  streamHelpEvents: 'sessions',
  updateAgentSettings: 'settings',
  updateConnectorAccount: 'connectors',
  updateSkill: 'skills',
  updateTelemetry: 'settings',
  watchSessionTab: 'sessions',
}

describe('BrowserClaw OpenAPI contract', () => {
  test('defines only the approved canonical surface with unique operation IDs', async () => {
    const source = await readFile(contractPath, 'utf8')
    const document = parse(source) as OpenApiDocument

    expect(document.openapi).toBe('3.0.3')
    expect(Object.keys(document.paths ?? {}).sort()).toEqual(
      expectedPaths.toSorted(),
    )

    const pathItems = await resolvePathItems(document)
    const operations = pathItems.flatMap(({ pathItem }) =>
      Object.entries(pathItem).filter(([method]) =>
        ['get', 'put', 'post', 'delete', 'patch'].includes(method),
      ),
    )
    const operationIds = operations.map(
      ([, operation]) => operation.operationId,
    )
    expect(operationIds.every(Boolean)).toBe(true)
    expect(new Set(operationIds).size).toBe(operationIds.length)
  })

  test('does not expose legacy execution identities', async () => {
    const files = await yamlFiles(contractDirectory)
    const skillsSchemasPath = join(contractDirectory, 'schemas/skills.yaml')
    for (const file of files) {
      const source = await readFile(file, 'utf8')
      expect(source, file).not.toMatch(/\b(?:taskId|runId)\b/)
      if (file === skillsSchemasPath) {
        // SkillRun.agentId is an existing pre-connectors contract field; keep
        // every other schema in skills.yaml free of agentId.
        const schemas = parse(source) as Record<
          string,
          { properties?: Record<string, unknown>; required?: string[] }
        >
        const schemasWithAgentId = Object.entries(schemas)
          .filter(
            ([, schema]) =>
              (schema.properties && 'agentId' in schema.properties) ||
              schema.required?.includes('agentId'),
          )
          .map(([name]) => name)
        expect(schemasWithAgentId).toEqual(['SkillRun'])
      } else {
        expect(source, file).not.toMatch(/\bagentId\b/)
      }
    }
  })

  test('owns every model and operation through its grouped source file', async () => {
    const source = await readFile(contractPath, 'utf8')
    const document = parse(source) as OpenApiDocument
    expect(
      extractModelGroups(source, Object.keys(expectedModelGroups)),
    ).toEqual(expectedModelGroups)

    expect(
      (await readdir(join(contractDirectory, 'paths'))).toSorted(),
    ).toEqual([
      'audit.yaml',
      'claude_desktop.yaml',
      'cockpit.yaml',
      'connections.yaml',
      'connectors.yaml',
      'feedback.yaml',
      'plan.yaml',
      'recordings.yaml',
      'sessions.yaml',
      'settings.yaml',
      'skills.yaml',
      'system.yaml',
    ])
    for (const [path, pathItem] of Object.entries(document.paths ?? {})) {
      const group = pathItem.$ref?.match(
        /^\.\/paths\/([a-z][a-z0-9_]*)\.yaml#\/[A-Za-z][A-Za-z0-9]*$/,
      )?.[1]
      expect(group).toBe(expectedPathGroups[path])
    }

    const pathItems = await resolvePathItems(document)
    const operationGroups = pathItems.flatMap(({ group, pathItem }) =>
      Object.entries(pathItem)
        .filter(([method]) =>
          ['get', 'put', 'post', 'delete', 'patch'].includes(method),
        )
        .map(([, operation]) => [operation.operationId, group]),
    )
    expect(Object.fromEntries(operationGroups)).toEqual(expectedOperationGroups)
  })
})

interface ResolvedPathItem {
  group: string
  pathItem: Record<string, OpenApiOperation>
}

async function resolvePathItems(
  document: OpenApiDocument,
): Promise<ResolvedPathItem[]> {
  return Promise.all(
    Object.values(document.paths ?? {}).map(async (pathItem) => {
      const match = pathItem.$ref?.match(
        /^\.\/paths\/([a-z][a-z0-9_]*)\.yaml#\/([A-Za-z][A-Za-z0-9]*)$/,
      )
      if (!match) throw new Error(`Invalid grouped path ref: ${pathItem.$ref}`)

      const group = parse(
        await readFile(
          resolve(contractDirectory, `./paths/${match[1] as string}.yaml`),
          'utf8',
        ),
      ) as Record<string, Record<string, OpenApiOperation>>
      const resolved = group[match[2] as string]
      if (!resolved)
        throw new Error(`Missing grouped path item: ${pathItem.$ref}`)
      return { group: match[1] as string, pathItem: resolved }
    }),
  )
}

describe('TypeScript Claw API package boundary', () => {
  test('exports generated DTOs and wire enums without a transport client', async () => {
    const packageDirectory = resolve(import.meta.dir, '../../packages/claw-api')
    const generatedDirectory = join(packageDirectory, 'src/generated')
    const files = await treeFiles(generatedDirectory)
    const modelFiles = files.filter((file) => file.startsWith('models/'))

    expect(files).toContain('index.ts')
    expect(modelFiles).toEqual([
      'models/audit.ts',
      'models/claude_desktop.ts',
      'models/cockpit.ts',
      'models/common.ts',
      'models/connections.ts',
      'models/connectors.ts',
      'models/dispatches.ts',
      'models/feedback.ts',
      'models/plan.ts',
      'models/recordings.ts',
      'models/screencasts.ts',
      'models/sessions.ts',
      'models/settings.ts',
      'models/skills.ts',
      'models/system.ts',
    ])
    expect(
      files.every(
        (file) =>
          file === 'index.ts' || /^models\/[a-z][a-z0-9_]*\.ts$/.test(file),
      ),
    ).toBe(true)

    const generatedSource = (
      await Promise.all(
        files.map((file) => readFile(join(generatedDirectory, file), 'utf8')),
      )
    ).join('\n')
    expect(generatedSource).not.toMatch(
      /\b(?:Configuration|DefaultApi|ResponseError|FromJSON|ToJSON|runtime)\b/,
    )
    expect(await readFile(join(packageDirectory, 'src/index.ts'), 'utf8')).toBe(
      "export * from './generated/index.js'\n",
    )
  })
})

describe('TypeScript Claw API client generation boundary', () => {
  test('exports type-only paths, operations, and components', async () => {
    const generatedPath = resolve(
      import.meta.dir,
      '../../packages/claw-api-client/src/generated/openapi.ts',
    )
    const source = await readFile(generatedPath, 'utf8')

    expect(source).toStartWith(
      '// This file is generated from contracts/claw-api/openapi.yaml. Do not edit.\n',
    )
    expect(source).toMatch(/export interface paths \{/)
    expect(source).toMatch(/export interface operations \{/)
    expect(source).toMatch(/export interface components \{/)
    expect(source).not.toMatch(/\b(?:DefaultApi|Configuration|runtime)\b/)
  })
})

describe('extractModelGroups', () => {
  test('derives model groups from schema ref files', () => {
    const source = `components:
  schemas:
    ApiError:
      $ref: ./schemas/common.yaml#/ApiError
    SessionDetail:
      $ref: ./schemas/sessions.yaml#/SessionDetail
`

    expect(extractModelGroups(source, ['SessionDetail', 'ApiError'])).toEqual({
      ApiError: 'common',
      SessionDetail: 'sessions',
    })
  })

  test('rejects schema refs outside the group-file convention', () => {
    const source = `components:
  schemas:
    ApiError:
      $ref: ./shared.yaml#/ApiError
`

    expect(() => extractModelGroups(source, ['ApiError'])).toThrow(
      'ApiError schema ref must match ./schemas/<group>.yaml#/<model>',
    )
  })

  test('rejects contract and generated model drift in either direction', () => {
    const source = `components:
  schemas:
    ApiError:
      $ref: ./schemas/common.yaml#/ApiError
`

    expect(() => extractModelGroups(source, ['Unexpected'])).toThrow(
      'Generated model Unexpected has no schema group',
    )
    expect(() => extractModelGroups(source, [])).toThrow(
      'OpenAPI schema ApiError has no generated model',
    )
  })
})

describe('mergeRustModels', () => {
  const header = `/*
 * BrowserClaw API
 *
 * Generated by: https://openapi-generator.tech
 */`

  test('deduplicates the header and imports and sorts member bodies', () => {
    expect(
      mergeRustModels({
        Zebra: `${header}

use serde::{Deserialize, Serialize};
use crate::models;

pub struct Zebra;
`,
        Alpha: `${header}

use crate::models;
use serde::{Deserialize, Serialize};

pub struct Alpha;
`,
      }),
    ).toBe(`${header}

use crate::models;
use serde::{Deserialize, Serialize};

pub struct Alpha;

pub struct Zebra;
`)
  })

  test('rejects differing generated headers', () => {
    expect(() =>
      mergeRustModels({
        Alpha: `${header}\n\nuse crate::models;\n\npub struct Alpha;\n`,
        Beta: `/* changed */\n\nuse crate::models;\n\npub struct Beta;\n`,
      }),
    ).toThrow('Rust model Beta has a different generated header')
  })

  test('prefixes model-local helper types that lose their module namespace', () => {
    expect(
      mergeRustModels({
        Alpha: `${header}

use serde::{Deserialize, Serialize};

pub struct Alpha {
    pub status: Status,
}
pub enum Status { Ok }
impl Default for Status {
    fn default() -> Status { Status::Ok }
}
`,
        Beta: `${header}

use serde::{Deserialize, Serialize};

pub struct Beta {
    pub status: Status,
}
pub enum Status { Ok }
`,
      }),
    ).toContain('pub status: AlphaStatus')
    expect(
      mergeRustModels({
        Alpha: `${header}\n\nuse serde::Serialize;\n\npub struct Alpha;\npub enum Status { Ok }\n`,
        Beta: `${header}\n\nuse serde::Serialize;\n\npub struct Beta;\npub enum Status { Ok }\n`,
      }),
    ).toContain('pub enum BetaStatus')
    expect(
      mergeRustModels({
        Alpha: `${header}\n\nuse serde::Serialize;\n\npub struct Alpha;\npub enum Status { Ok }\n`,
      }),
    ).toContain('pub use super::AlphaStatus as Status;')
  })
})

describe('emitRustModuleIndex', () => {
  test('declares sorted group modules with flat re-exports', () => {
    expect(emitRustModuleIndex(['system', 'common', 'sessions'])).toBe(
      `pub mod common;
pub use self::common::*;
pub mod sessions;
pub use self::sessions::*;
pub mod system;
pub use self::system::*;
`,
    )
  })
})

describe('mergeTypeScriptModels', () => {
  const preamble = `/* tslint:disable */
/* eslint-disable */
/** Generated model. */`
  const modelGroups = {
    Alpha: 'sessions',
    Beta: 'sessions',
    Common: 'common',
    Zebra: 'connections',
  }

  test('rewrites and merges imports, then sorts member bodies', () => {
    expect(
      mergeTypeScriptModels(
        {
          Beta: `${preamble}

import { mapValues } from '../runtime.js';
import type { Alpha } from './Alpha.js';
import type { Zebra } from './Zebra.js';
import {
    ZebraFromJSON,
    ZebraToJSON,
} from './Zebra.js';
export interface Beta {}
`,
          Alpha: `${preamble}

import { mapValues } from '../runtime.js';
import type { Common } from './Common.js';
import { CommonFromJSON } from './Common.js';
import type { Zebra } from './Zebra.js';
import { ZebraFromJSON } from './Zebra.js';

export interface Alpha {}
`,
        },
        modelGroups,
      ),
    ).toBe(`${preamble}

import { mapValues } from '../runtime.js';
import type { Common } from './common.js';
import { CommonFromJSON } from './common.js';
import type { Zebra } from './connections.js';
import {
    ZebraFromJSON,
    ZebraToJSON,
} from './connections.js';

export interface Alpha {}

export interface Beta {}
`)
  })

  test('rejects imports outside the generated model shapes', () => {
    expect(() =>
      mergeTypeScriptModels(
        {
          Alpha: `${preamble}

import defaultValue from './Common.js';

export interface Alpha {}
`,
        },
        modelGroups,
      ),
    ).toThrow('TypeScript model Alpha has an unrecognized import')
  })

  test('rejects imports hidden behind generated comments', () => {
    expect(() =>
      mergeTypeScriptModels(
        {
          Alpha: `${preamble}

// A changed generator template may insert a comment before imports.
import AlphaValue from './AlphaValue.js';

export interface Alpha {}
`,
        },
        modelGroups,
      ),
    ).toThrow('TypeScript model Alpha has an unrecognized import')
  })

  test('merges generated enum models that have no imports', () => {
    expect(
      mergeTypeScriptModels(
        {
          Alpha: `${preamble}

export const Alpha = { Value: 'value' } as const;
`,
        },
        modelGroups,
      ),
    ).toBe(`${preamble}

export const Alpha = { Value: 'value' } as const;
`)
  })
})

describe('emitTypeScriptModelIndex', () => {
  test('exports one sorted module per group', () => {
    expect(emitTypeScriptModelIndex(['system', 'common', 'sessions'])).toBe(
      `export * from './models/common.js'
export * from './models/sessions.js'
export * from './models/system.js'
`,
    )
  })
})

async function yamlFiles(directory: string): Promise<string[]> {
  const entries = await readdir(directory, { withFileTypes: true })
  const nested = await Promise.all(
    entries.map((entry) => {
      const path = join(directory, entry.name)
      if (entry.isDirectory()) return yamlFiles(path)
      return Promise.resolve(entry.name.endsWith('.yaml') ? [path] : [])
    }),
  )
  return nested.flat()
}

async function treeFiles(directory: string): Promise<string[]> {
  const entries = await readdir(directory, { withFileTypes: true })
  const nested = await Promise.all(
    entries.map(async (entry) => {
      if (!entry.isDirectory()) return [entry.name]
      return (await treeFiles(join(directory, entry.name))).map((file) =>
        join(entry.name, file),
      )
    }),
  )
  return nested.flat().toSorted()
}
