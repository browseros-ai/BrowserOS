import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { parse } from 'yaml'

const contractDir = join(import.meta.dir, '..')
const retiredBrowserTabPreview = [
  '/api/v1/sessions/{sessionId}',
  'browser-tabs',
  '{browserTabId}',
  'preview',
].join('/')
const retiredDispatchScreenshot = [
  '/api/v1',
  'dispatches',
  '{dispatchId}',
  'screenshot',
].join('/')
const retiredLatestScreenshotKey = ['lastScreenshot', 'DispatchId'].join('')
const retiredPreviewTimestampKey = ['preview', 'CapturedAt'].join('')
const retiredDispatchScreenshotKey = ['has', 'Screenshot'].join('')

function yaml(name: string): Record<string, unknown> {
  return parse(readFileSync(join(contractDir, name), 'utf8')) as Record<
    string,
    unknown
  >
}

describe('session visual API schema', () => {
  test('owns preview and screenshot routes beneath sessions', () => {
    const openapi = yaml('openapi.yaml') as {
      paths: Record<string, unknown>
    }

    expect(openapi.paths).toMatchObject({
      '/api/v1/sessions/{sessionId}/preview': {
        $ref: './paths/sessions.yaml#/preview',
      },
      '/api/v1/sessions/{sessionId}/screenshots': {
        $ref: './paths/sessions.yaml#/screenshots',
      },
      '/api/v1/sessions/{sessionId}/screenshots/{screenshotId}': {
        $ref: './paths/sessions.yaml#/screenshot',
      },
    })
    expect(openapi.paths).not.toHaveProperty(retiredBrowserTabPreview)
    expect(openapi.paths).not.toHaveProperty(retiredDispatchScreenshot)
  })

  test('defines session-owned operations and screenshot DTOs', () => {
    const paths = yaml('paths/sessions.yaml') as Record<
      string,
      {
        get?: {
          operationId?: string
          parameters?: Array<{
            name?: string
            in?: string
            schema?: Record<string, unknown>
          }>
        }
      }
    >
    const schemas = yaml('schemas/sessions.yaml') as Record<
      string,
      {
        enum?: string[]
        properties?: Record<string, unknown>
        required?: string[]
      }
    >
    const dispatches = yaml('schemas/dispatches.yaml') as Record<
      string,
      { properties?: Record<string, unknown>; required?: string[] }
    >

    expect(paths.preview?.get?.operationId).toBe('getSessionPreview')
    expect(paths.preview?.get?.parameters).toContainEqual({
      name: 'refresh',
      in: 'query',
      description: 'Ignored client cache-busting token for preview URLs.',
      schema: { type: 'integer', format: 'int64', minimum: 0 },
    })
    expect(paths.screenshots?.get?.operationId).toBe('listSessionScreenshots')
    expect(paths.screenshot?.get?.operationId).toBe('getSessionScreenshot')
    expect(schemas.SessionScreenshot?.required).toEqual([
      'screenshotId',
      'capturedAt',
      'toolName',
    ])
    expect(schemas.SessionScreenshotList?.required).toEqual(['items'])
    expect(schemas.SessionSummary?.properties).toHaveProperty(
      'latestScreenshotId',
    )
    expect(schemas.SessionSummary?.properties).not.toHaveProperty(
      retiredLatestScreenshotKey,
    )
    // Optional token-consumption totals: present on the summary shape, never required
    // (absent for legacy/unmeasured sessions), each a JavaScript-safe unsigned integer.
    const unsignedInteger = {
      type: 'integer',
      format: 'int64',
      minimum: 0,
      maximum: 9_007_199_254_740_991,
    }
    expect(schemas.SessionSummary?.properties).toHaveProperty('tokenUsage')
    expect(schemas.SessionSummary?.required ?? []).not.toContain('tokenUsage')
    // Optional agent-declared, PII-scrubbed search summary: present on the shape, never required
    // (absent for sessions that never declared one).
    expect(schemas.SessionSummary?.properties).toHaveProperty('taskSummary')
    expect(schemas.SessionSummary?.required ?? []).not.toContain('taskSummary')
    expect(schemas.SessionTokenUsage?.required).toEqual([
      'inputTokenEstimate',
      'outputTokenEstimate',
      'totalTokenEstimate',
    ])
    expect(schemas.SessionTokenUsage?.properties).toMatchObject({
      inputTokenEstimate: unsignedInteger,
      outputTokenEstimate: unsignedInteger,
      totalTokenEstimate: unsignedInteger,
    })
    expect(schemas.SessionBrowserTab?.properties).not.toHaveProperty(
      retiredPreviewTimestampKey,
    )
    expect(dispatches.Dispatch?.properties).toHaveProperty('screenshotId')
    expect(dispatches.Dispatch?.properties).not.toHaveProperty(
      retiredDispatchScreenshotKey,
    )
    expect(dispatches.Dispatch?.required).not.toContain('screenshotId')
    expect(schemas.SessionStatus?.enum).toEqual([
      'live',
      'done',
      'failed',
      'cancelled',
    ])
    expect(schemas.CancelSessionResponse?.required).toEqual([
      'status',
      'cancelledDispatches',
    ])
    expect(schemas.CancelSessionResponse?.properties).toEqual({
      status: { $ref: '#/SessionStatus' },
      cancelledDispatches: {
        type: 'integer',
        format: 'int64',
        minimum: 0,
      },
    })
  })
})

describe('cockpit stats API schema', () => {
  test('registers one parameterless GET operation', () => {
    const openapi = yaml('openapi.yaml') as {
      paths: Record<string, unknown>
      components: { schemas: Record<string, unknown> }
    }
    const paths = yaml('paths/cockpit.yaml') as Record<
      string,
      Record<string, unknown>
    >

    expect(openapi.paths['/api/v1/cockpit/stats']).toEqual({
      $ref: './paths/cockpit.yaml#/stats',
    })
    expect(openapi.components.schemas).toMatchObject({
      CockpitStats: { $ref: './schemas/cockpit.yaml#/CockpitStats' },
      CockpitStatsWindow: {
        $ref: './schemas/cockpit.yaml#/CockpitStatsWindow',
      },
    })
    expect(Object.keys(paths.stats ?? {})).toEqual(['get'])
    expect(paths.stats?.get).toMatchObject({
      operationId: 'getCockpitStats',
      responses: {
        '200': {
          content: {
            'application/json': {
              schema: { $ref: '../schemas/cockpit.yaml#/CockpitStats' },
            },
          },
        },
      },
    })
    expect(paths.stats?.get).not.toHaveProperty('parameters')
  })

  test('defines exact response fields with safe signed and unsigned integers', () => {
    const schemas = yaml('schemas/cockpit.yaml') as Record<
      string,
      {
        additionalProperties?: boolean
        properties?: Record<string, unknown>
        required?: string[]
      }
    >
    const unsignedInteger = {
      type: 'integer',
      format: 'int64',
      minimum: 0,
      maximum: 9_007_199_254_740_991,
    }

    expect(schemas.CockpitStats).toEqual({
      type: 'object',
      additionalProperties: false,
      required: ['hasMeasuredStats', 'allTime', 'last30Days', 'last7Days'],
      properties: {
        hasMeasuredStats: { type: 'boolean' },
        allTime: { $ref: '#/CockpitStatsWindow' },
        last30Days: { $ref: '#/CockpitStatsWindow' },
        last7Days: { $ref: '#/CockpitStatsWindow' },
      },
    })
    expect(schemas.CockpitStatsWindow).toEqual({
      type: 'object',
      additionalProperties: false,
      required: [
        'browserClawTokenEstimate',
        'screenshotFirstTokenEstimate',
        'rawTokenSavingsEstimate',
        'humanTimeSavedMs',
        'sessionCount',
        'toolCallCount',
      ],
      properties: {
        browserClawTokenEstimate: unsignedInteger,
        screenshotFirstTokenEstimate: unsignedInteger,
        rawTokenSavingsEstimate: {
          type: 'integer',
          format: 'int64',
          minimum: -9_007_199_254_740_991,
          maximum: 9_007_199_254_740_991,
        },
        humanTimeSavedMs: unsignedInteger,
        sessionCount: unsignedInteger,
        toolCallCount: unsignedInteger,
      },
    })
  })
})

describe('skills API schema', () => {
  test('registers skill and directory routes and DTOs', () => {
    const openapi = yaml('openapi.yaml') as {
      paths: Record<string, unknown>
      components: {
        parameters: Record<string, unknown>
        schemas: Record<string, unknown>
      }
    }

    expect(openapi.paths).toMatchObject({
      '/api/v1/skills': { $ref: './paths/skills.yaml#/collection' },
      '/api/v1/skills/{name}': { $ref: './paths/skills.yaml#/item' },
      '/api/v1/skills/{name}/runs': { $ref: './paths/skills.yaml#/runs' },
      '/api/v1/directory': { $ref: './paths/skills.yaml#/directory' },
      '/api/v1/directory/{name}': {
        $ref: './paths/skills.yaml#/directoryItem',
      },
      '/api/v1/directory/{name}/add': {
        $ref: './paths/skills.yaml#/directoryAdd',
      },
    })
    expect(openapi.components.parameters).toMatchObject({
      SkillName: { $ref: './parameters.yaml#/SkillName' },
    })
    expect(openapi.components.schemas).toMatchObject({
      SkillOrigin: { $ref: './schemas/skills.yaml#/SkillOrigin' },
      Skill: { $ref: './schemas/skills.yaml#/Skill' },
      SkillList: { $ref: './schemas/skills.yaml#/SkillList' },
      SkillDetail: { $ref: './schemas/skills.yaml#/SkillDetail' },
      SkillRun: { $ref: './schemas/skills.yaml#/SkillRun' },
      SkillRunList: { $ref: './schemas/skills.yaml#/SkillRunList' },
      SkillCreate: { $ref: './schemas/skills.yaml#/SkillCreate' },
      SkillUpdate: { $ref: './schemas/skills.yaml#/SkillUpdate' },
      DirectorySkill: { $ref: './schemas/skills.yaml#/DirectorySkill' },
      DirectorySkillList: {
        $ref: './schemas/skills.yaml#/DirectorySkillList',
      },
      DirectorySkillDetail: {
        $ref: './schemas/skills.yaml#/DirectorySkillDetail',
      },
    })
  })

  test('defines skill operations and DTO shapes', () => {
    const paths = yaml('paths/skills.yaml') as Record<
      string,
      Record<string, { operationId?: string }>
    >
    const schemas = yaml('schemas/skills.yaml') as Record<
      string,
      {
        enum?: string[]
        required?: string[]
        properties?: Record<string, unknown>
      }
    >

    expect(paths.collection?.get?.operationId).toBe('listSkills')
    expect(paths.collection?.post?.operationId).toBe('createSkill')
    expect(paths.item?.get?.operationId).toBe('getSkill')
    expect(paths.item?.put?.operationId).toBe('updateSkill')
    expect(paths.item?.delete?.operationId).toBe('deleteSkill')
    expect(paths.runs?.get?.operationId).toBe('listSkillRuns')
    expect(paths.directory?.get?.operationId).toBe('listDirectory')
    expect(paths.directoryItem?.get?.operationId).toBe('getDirectorySkill')
    expect(paths.directoryAdd?.post?.operationId).toBe('addDirectorySkill')

    expect(schemas.SkillOrigin?.enum).toEqual([
      'agent',
      'manual',
      'directory',
      'history',
    ])
    expect(schemas.Skill?.required).toEqual([
      'name',
      'description',
      'origin',
      'version',
      'linkedAgents',
      'runCount',
      'cleanRunCount',
      'createdAt',
      'updatedAt',
    ])
    expect(schemas.SkillRun?.required).toEqual([
      'id',
      'skillName',
      'sessionId',
      'runNumber',
      'agentId',
      'clean',
      'createdAt',
    ])
    expect(schemas.SkillDetail?.required).toEqual([
      'skill',
      'body',
      'runs',
      'tokenSavings',
    ])
    expect(schemas.SkillTokenSavings?.required).toEqual([
      'saved',
      'otherBrowsers',
      'used',
      'measuredRunCount',
    ])
    expect(schemas.DirectorySkill?.required).toEqual([
      'name',
      'category',
      'description',
      'installs',
    ])
  })

  test('defines skill drafts made from a finished task', () => {
    const sessionPaths = yaml('paths/sessions.yaml') as Record<
      string,
      Record<string, { operationId?: string }>
    >
    const schemas = yaml('schemas/skills.yaml') as Record<
      string,
      {
        enum?: string[]
        required?: string[]
        properties?: Record<string, unknown>
      }
    >

    expect(sessionPaths.skillDraft?.get?.operationId).toBe('getSkillDraft')
    expect(sessionPaths.skillDraft?.post?.operationId).toBe(
      'draftSkillFromSession',
    )
    expect(schemas.SkillDraftState?.enum).toEqual([
      'none',
      'writing',
      'ready',
      'failed',
      'saved',
    ])
    expect(schemas.SkillDraftFailureCode?.enum).toEqual([
      'limit_reached',
      'drafts_paused',
      'draft_unusable',
      'upstream_error',
      'in_progress',
    ])
    expect(schemas.SkillDraft?.required).toEqual([
      'name',
      'title',
      'description',
      'site',
      'steps',
      'inputs',
      'notes',
      'effects',
      'confidence',
    ])
    expect(Object.keys(schemas.SkillCreate?.properties ?? {})).toEqual(
      expect.arrayContaining(['sourceSessionId', 'summary', 'inputs']),
    )
  })
})

describe('plan API schema', () => {
  const routes = {
    '/api/v1/plan': ['plan', 'get', 'getPlan'],
    '/api/v1/plan/pricing': ['pricing', 'get', 'getPlanPricing'],
    '/api/v1/plan/savings': ['savings', 'get', 'getPlanSavings'],
    '/api/v1/plan/checkout': ['checkout', 'post', 'startPlanCheckout'],
    '/api/v1/plan/checkout/{checkoutId}': [
      'checkoutStatus',
      'get',
      'getPlanCheckout',
    ],
    '/api/v1/plan/key': ['key', 'get', 'getPlanKey'],
    '/api/v1/plan/key/activate': ['activateKey', 'post', 'activatePlanKey'],
    '/api/v1/plan/key/computers/{installId}/remove': [
      'removeComputer',
      'post',
      'removePlanComputer',
    ],
    '/api/v1/plan/key/computers/{installId}/rename': [
      'renameComputer',
      'post',
      'renamePlanComputer',
    ],
    '/api/v1/plan/key/reset': ['resetKey', 'post', 'resetPlanKey'],
    '/api/v1/plan/cancel': ['cancel', 'post', 'cancelPlan'],
    '/api/v1/plan/resume': ['resume', 'post', 'resumePlan'],
    '/api/v1/plan/portal': ['portal', 'post', 'openPlanPortal'],
    '/api/v1/plan/refresh': ['refresh', 'post', 'refreshPlan'],
    '/api/v1/plan/dev': ['devTools', 'get', 'getPlanDevTools'],
    '/api/v1/plan/dev/forget-this-computer': [
      'forgetThisComputer',
      'post',
      'forgetThisComputer',
    ],
  } as const

  test('registers every plan route under its operation', () => {
    const openapi = yaml('openapi.yaml') as {
      paths: Record<string, unknown>
    }
    const paths = yaml('paths/plan.yaml') as Record<
      string,
      Record<string, { operationId?: string }>
    >

    expect(Object.keys(routes)).toHaveLength(16)
    for (const [route, [name, method, operationId]] of Object.entries(routes)) {
      expect(openapi.paths[route]).toEqual({
        $ref: `./paths/plan.yaml#/${name}`,
      })
      expect(paths[name]?.[method]?.operationId).toBe(operationId)
    }
    expect(Object.keys(paths).toSorted()).toEqual(
      Object.values(routes)
        .map(([name]) => name)
        .toSorted(),
    )
  })

  test('never carries a licence key out of the server', () => {
    const schemas = yaml('schemas/plan.yaml') as Record<
      string,
      { properties?: Record<string, unknown> }
    >
    const withKeyField = Object.entries(schemas)
      .filter(([, schema]) => schema.properties && 'key' in schema.properties)
      .map(([name]) => name)

    expect(withKeyField.toSorted()).toEqual([
      'ActivatePlanKeyRequest',
      'PlanKeyChange',
    ])
    expect(schemas.PlanKeyChange?.properties?.key).toMatchObject({
      allOf: [{ $ref: '#/PlanKey' }],
    })
    expect(schemas.PlanKey?.properties).not.toHaveProperty('key')
    expect(schemas.PlanCheckoutStatus?.properties).not.toHaveProperty('key')
  })
})

describe('connectors API schema', () => {
  const operations = [
    ['/api/v1/connectors', 'overview', 'get', 'getConnectors'],
    ['/api/v1/connectors/catalog', 'catalog', 'get', 'getConnectorsCatalog'],
    ['/api/v1/connectors/setup', 'setup', 'put', 'saveConnectorsSetup'],
    ['/api/v1/connectors/setup', 'setup', 'delete', 'removeConnectorsSetup'],
    [
      '/api/v1/connectors/requests',
      'requests',
      'post',
      'createConnectorRequest',
    ],
    [
      '/api/v1/connectors/requests/{id}/confirm',
      'confirmRequest',
      'post',
      'confirmConnectorRequest',
    ],
    [
      '/api/v1/connectors/requests/{id}/cancel',
      'cancelRequest',
      'post',
      'cancelConnectorRequest',
    ],
    [
      '/api/v1/connectors/accounts/{id}',
      'account',
      'patch',
      'updateConnectorAccount',
    ],
    [
      '/api/v1/connectors/accounts/{id}/address',
      'accountAddress',
      'post',
      'checkConnectorAccountAddress',
    ],
    [
      '/api/v1/connectors/accounts/{id}',
      'account',
      'delete',
      'disconnectConnectorAccount',
    ],
  ] as const

  test('registers all ten connector routes with their operations and setup conflicts', () => {
    const openapi = yaml('openapi.yaml') as {
      paths: Record<string, unknown>
      components: {
        parameters: Record<string, unknown>
        responses: Record<string, unknown>
        schemas: Record<string, unknown>
      }
    }
    const paths = yaml('paths/connectors.yaml') as Record<
      string,
      Record<
        string,
        {
          operationId?: string
          responses?: Record<string, { description?: string }>
        }
      >
    >

    expect(operations).toHaveLength(10)
    for (const [route, pathKey, method, operationId] of operations) {
      expect(openapi.paths[route]).toEqual({
        $ref: `./paths/connectors.yaml#/${pathKey}`,
      })
      expect(paths[pathKey]?.[method]?.operationId).toBe(operationId)
    }

    expect(openapi.components.parameters).toMatchObject({
      ConnectorRequestId: { $ref: './parameters.yaml#/ConnectorRequestId' },
      ConnectorAccountId: { $ref: './parameters.yaml#/ConnectorAccountId' },
    })
    expect(openapi.components.responses).toMatchObject({
      ConnectorsForbidden: { $ref: './responses.yaml#/ConnectorsForbidden' },
      ConnectorsNotSetUp: { $ref: './responses.yaml#/ConnectorsNotSetUp' },
    })

    // Both setup routes can answer 409 request_open while a connect request is open.
    expect(paths.setup?.put?.responses?.['409']?.description).toContain(
      'request_open',
    )
    expect(paths.setup?.put?.responses?.['409']?.description).toContain(
      'different_project',
    )
    expect(paths.setup?.delete?.responses?.['409']?.description).toContain(
      'request_open',
    )
  })

  test('defines exact overview, account, request, ended, confirm and error schemas', () => {
    const schemas = yaml('schemas/connectors.yaml') as Record<
      string,
      {
        enum?: string[]
        required?: string[]
        additionalProperties?: boolean
        oneOf?: Array<{ $ref?: string }>
        properties?: Record<string, unknown>
      }
    >

    expect(schemas.ConnectorsSetupState?.enum).toEqual([
      'ready',
      'not_set_up',
      'key_rejected',
      'unreachable',
    ])
    expect(schemas.ConnectorsKeySource?.enum).toEqual([
      'page',
      'environment',
      'none',
    ])
    expect(schemas.ConnectorAccess?.enum).toEqual(['read', 'read_and_change'])
    expect(schemas.ConnectorAccountStatus?.enum).toEqual([
      'connected',
      'expired',
      'removing',
    ])
    expect(schemas.ConnectorAddAccountPolicy?.enum).toEqual([
      'allowed',
      'limit_reached',
      'plan_required',
    ])
    expect(schemas.ConnectorConnectPolicy?.enum).toEqual([
      'allowed',
      'plan_required',
    ])
    expect(schemas.ConnectorRequestStatus?.enum).toEqual([
      'asked',
      'authorizing',
      'confirm_identity',
    ])
    expect(schemas.ConnectorRequestPauseReason?.enum).toEqual([
      'sign_in_closed',
      'no_window',
    ])
    expect(schemas.ConnectorIdentityQuestion?.enum).toEqual([
      'different_account',
      'same_account',
    ])
    expect(schemas.ConnectorEndedRequestStatus?.enum).toEqual([
      'cancelled',
      'timed_out',
      'failed',
    ])
    expect(schemas.ConnectorErrorCode?.enum).toEqual([
      'label_taken',
      'request_open',
      'limit_reached',
      'invalid_label',
      'not_entitled',
      'not_set_up',
      'key_rejected',
      'different_project',
      'provider_unreachable',
    ])

    expect(schemas.ConnectorsOverview?.required).toEqual([
      'setup',
      'keySource',
      'providerName',
      'accountLimit',
      'connectors',
      'request',
      'ended',
    ])
    expect(schemas.ConnectorsCatalog?.required).toEqual([
      'setup',
      'connect',
      'apps',
    ])
    expect(schemas.ConnectorsCatalog?.additionalProperties).toBe(false)
    expect(Object.keys(schemas.ConnectorsCatalog?.properties ?? {})).toEqual([
      'setup',
      'connect',
      'apps',
    ])
    expect(schemas.ConnectorApp?.required).toEqual(['id', 'name', 'summary'])
    expect(schemas.ConnectorApp?.additionalProperties).toBe(false)
    expect(Object.keys(schemas.ConnectorApp?.properties ?? {})).toEqual([
      'id',
      'name',
      'summary',
      'logoUrl',
      'category',
    ])
    expect(schemas.ConnectorAccount?.required).toEqual([
      'id',
      'label',
      'addressConfirmed',
      'status',
      'access',
      'connectedAt',
    ])
    expect(Object.keys(schemas.ConnectorAccount?.properties ?? {})).toEqual([
      'id',
      'label',
      'address',
      'addressConfirmed',
      'status',
      'access',
      'connectedAt',
    ])
    expect(schemas.ConnectorConnectRequest?.required).toEqual([
      'id',
      'connector',
      'label',
      'askedAt',
      'status',
    ])
    expect(
      Object.keys(schemas.ConnectorConnectRequest?.properties ?? {}),
    ).toEqual([
      'id',
      'connector',
      'label',
      'accountId',
      'access',
      'askedBy',
      'reason',
      'askedAt',
      'status',
      'pausedBy',
      'question',
      'previous',
      'signedIn',
      'firstConnectedAt',
      'recentChanges',
    ])
    expect(schemas.ConnectorEndedRequest?.required).toEqual([
      'id',
      'connector',
      'label',
      'status',
    ])
    expect(schemas.ConnectorEndedRequest?.additionalProperties).toBe(false)
    expect(
      Object.keys(schemas.ConnectorEndedRequest?.properties ?? {}),
    ).toEqual(['id', 'connector', 'label', 'askedBy', 'status'])
    expect(schemas.ConnectorEndedRequest?.properties).not.toHaveProperty(
      'cause',
    )

    expect(schemas.ConfirmConnectorRequest?.oneOf).toEqual([
      { $ref: '#/ContinueConnectorRequest' },
      { $ref: '#/ConfirmConnectorIdentityRequest' },
    ])
    expect(schemas.ContinueConnectorRequest?.required).toEqual([
      'access',
      'tabId',
    ])
    expect(schemas.ConfirmConnectorIdentityRequest?.required).toEqual([
      'sameAccount',
      'access',
    ])
  })

  test('never carries a key, consent link, or provider account id out of the server', () => {
    const schemas = yaml('schemas/connectors.yaml') as Record<
      string,
      { properties?: Record<string, unknown> }
    >
    const withKey = Object.entries(schemas)
      .filter(([, schema]) => schema.properties && 'key' in schema.properties)
      .map(([name]) => name)

    expect(withKey).toEqual(['SaveConnectorsSetupRequest'])

    const forbiddenFields = [
      'redirect',
      'redirectUrl',
      'linkToken',
      'link_token',
      'consentUrl',
      'providerAccountId',
      'cause',
    ]
    for (const [name, schema] of Object.entries(schemas)) {
      for (const field of forbiddenFields) {
        expect(
          schema.properties && field in schema.properties,
          `${name} must not expose ${field}`,
        ).toBeFalsy()
      }
    }
  })
})
