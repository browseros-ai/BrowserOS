import type {
  ActivatePlanKeyRequest,
  AgentSettings,
  AppendRecordingEventsResponse,
  AuditAgentList,
  AuditCleanupResult,
  AuditRetention,
  AuditStorageState,
  CancelPlanRequest,
  CancelSessionResponse,
  ClaudeDesktopExtension,
  ClaudeDesktopInstallResult,
  CockpitStats,
  ConfirmConnectorRequest,
  Connection,
  ConnectionList,
  ConnectorsCatalog,
  ConnectorsOverview,
  CreateConnectorRequest,
  FeedbackInvitation,
  HealthResponse,
  Plan,
  PlanCheckout,
  PlanCheckoutStatus,
  PlanKey,
  PlanKeyChange,
  PlanPortal,
  PlanPortalRequest,
  PlanPricing,
  PlanSavings,
  RecordFeedbackInviteRequest,
  RecordingMetadata,
  ResolveHelpResponse,
  SaveConnectorsSetupRequest,
  SessionDetail,
  SessionList,
  SessionScreenshotList,
  SetAuditRetentionRequest,
  ShutdownResponse,
  Skill,
  SkillCreate,
  SkillDetail,
  SkillDraftStatus,
  SkillFlowSource,
  SkillList,
  SkillRunList,
  SkillUpdate,
  StartPlanCheckoutRequest,
  SystemInfo,
  TelemetryState,
  UpdateAgentSettingsRequest,
  UpdateConnectorAccountRequest,
  WatchSessionTabRequest,
} from '@browseros/claw-api'
import createClient, { type Client } from 'openapi-fetch'
import { ApiResponseError } from './errors'
import type { operations, paths } from './generated/openapi'
import type {
  GetSessionPreviewRequest,
  GetSessionScreenshotRequest,
} from './urls'

export type ApiFetcher = (
  input: Parameters<typeof globalThis.fetch>[0],
  init?: Parameters<typeof globalThis.fetch>[1],
) => ReturnType<typeof globalThis.fetch>

export interface ClawApiClientOptions {
  fetch?: ApiFetcher
  credentials?: RequestCredentials
}

export type ListSessionsRequest = NonNullable<
  operations['listSessions']['parameters']['query']
>

export interface UpdateTelemetryOperationRequest {
  updateTelemetryRequest: operations['updateTelemetry']['requestBody']['content']['application/json']
}

type RecordingHeaders =
  operations['appendRecordingEvents']['parameters']['header']

export interface AppendRecordingEventsRequest {
  xRecordingTabId: RecordingHeaders['X-Recording-Tab-Id']
  xRecordingDocumentId: RecordingHeaders['X-Recording-Document-Id']
  xRecordingBatchId: RecordingHeaders['X-Recording-Batch-Id']
  xRecordingHasGap?: RecordingHeaders['X-Recording-Has-Gap']
  body: operations['appendRecordingEvents']['requestBody']['content']['application/x-ndjson']
}

export type SessionRequest = operations['getSession']['parameters']['path']
export type HarnessRequest = operations['connectHarness']['parameters']['path']

export type SkillNameRequest = operations['getSkill']['parameters']['path']

export interface UpdateSkillRequest {
  name: SkillNameRequest['name']
  body: SkillUpdate
}

export interface ListSkillRunsRequest {
  name: SkillNameRequest['name']
  cursor?: number
  limit?: number
}

export type PlanCheckoutRequest =
  operations['getPlanCheckout']['parameters']['path']

export type PlanComputerRequest =
  operations['removePlanComputer']['parameters']['path']

export interface RenamePlanComputerOperationRequest {
  installId: PlanComputerRequest['installId']
  name: string
}

export type GetConnectorsRequest = NonNullable<
  operations['getConnectors']['parameters']['query']
>

export type ConnectorsRefresh = 'foreground' | 'retry'

export interface GetConnectorsOptions extends GetConnectorsRequest {
  /**
   * Controls cache revalidation via `Cache-Control`: omit for idle background
   * attention polls, pass `'foreground'` for the Connectors page's 30 s cache,
   * or `'retry'` for an explicit manual retry.
   */
  refresh?: ConnectorsRefresh
}

export interface GetConnectorsCatalogOptions {
  /**
   * Controls cache revalidation via `Cache-Control`: omit for cached reads,
   * pass `'foreground'` for a foreground read that refreshes past 6 hours,
   * or `'retry'` for an explicit manual retry.
   */
  refresh?: ConnectorsRefresh
}

export type ConnectorRequestPath =
  operations['confirmConnectorRequest']['parameters']['path']

export interface ConfirmConnectorOperationRequest {
  id: ConnectorRequestPath['id']
  body: ConfirmConnectorRequest
}

export type ConnectorAccountPath =
  operations['updateConnectorAccount']['parameters']['path']

export interface UpdateConnectorAccountOperationRequest {
  id: ConnectorAccountPath['id']
  body: UpdateConnectorAccountRequest
}

type ApiResult<T> =
  | { data: T; response: Response }
  | { error: unknown; response: Response }

export class ClawApiClient {
  private readonly client: Client<paths>
  private readonly responseClones = new WeakMap<Response, Response>()

  constructor(baseUrl: string, options: ClawApiClientOptions = {}) {
    const fetcher = options.fetch ?? globalThis.fetch
    const credentials = options.credentials ?? 'omit'
    const receiverSafeFetch = async (
      input: Parameters<typeof globalThis.fetch>[0],
      init?: Parameters<typeof globalThis.fetch>[1],
    ): Promise<Response> => {
      const response = await fetcher(input, {
        ...init,
        credentials: init?.credentials ?? credentials,
      })
      if (!response.ok) this.responseClones.set(response, response.clone())
      return response
    }
    this.client = createClient<paths>({
      baseUrl: baseUrl.replace(/\/+$/, ''),
      credentials,
      fetch: receiverSafeFetch,
    })
  }

  async getHealth(): Promise<HealthResponse> {
    return this.unwrap(await this.client.GET('/system/health'))
  }

  async shutdown(): Promise<ShutdownResponse> {
    return this.unwrap(await this.client.POST('/system/shutdown'))
  }

  async getSystemInfo(): Promise<SystemInfo> {
    return this.unwrap(await this.client.GET('/api/v1/system'))
  }

  async getCockpitStats(): Promise<CockpitStats> {
    return this.unwrap(await this.client.GET('/api/v1/cockpit/stats'))
  }

  async getFeedbackInvitation(): Promise<FeedbackInvitation> {
    return this.unwrap(await this.client.GET('/api/v1/feedback/invitation'))
  }

  async recordFeedbackInvite(
    body: RecordFeedbackInviteRequest,
  ): Promise<FeedbackInvitation> {
    return this.unwrap(
      await this.client.POST('/api/v1/feedback/invitation', { body }),
    )
  }

  async getTelemetry(): Promise<TelemetryState> {
    return this.unwrap(await this.client.GET('/api/v1/settings/telemetry'))
  }

  async getAgentSettings(): Promise<AgentSettings> {
    return this.unwrap(await this.client.GET('/api/v1/settings/agent'))
  }

  async updateAgentSettings(
    body: UpdateAgentSettingsRequest,
  ): Promise<AgentSettings> {
    return this.unwrap(
      await this.client.PUT('/api/v1/settings/agent', { body }),
    )
  }

  async getAuditStorage(): Promise<AuditStorageState> {
    return this.unwrap(await this.client.GET('/api/v1/audit/storage'))
  }

  async setAuditRetention(
    body: SetAuditRetentionRequest,
  ): Promise<AuditRetention> {
    return this.unwrap(
      await this.client.PUT('/api/v1/audit/retention', { body }),
    )
  }

  async runAuditCleanup(): Promise<AuditCleanupResult> {
    return this.unwrap(await this.client.POST('/api/v1/audit/cleanup'))
  }

  async listAuditAgents(): Promise<AuditAgentList> {
    return this.unwrap(await this.client.GET('/api/v1/audit/agents'))
  }

  async updateTelemetry(
    request: UpdateTelemetryOperationRequest,
  ): Promise<TelemetryState> {
    return this.unwrap(
      await this.client.PUT('/api/v1/settings/telemetry', {
        body: request.updateTelemetryRequest,
      }),
    )
  }

  async cockpitLive(): Promise<SessionList> {
    return this.unwrap(
      await this.client.POST('/api/v1/cockpit/live', { redirect: 'error' }),
    )
  }

  async watchSessionTab(
    sessionId: string,
    body: WatchSessionTabRequest,
  ): Promise<void> {
    const result = await this.client.POST(
      '/api/v1/sessions/{sessionId}/watch',
      {
        params: { path: { sessionId } },
        body,
        redirect: 'error',
        signal: AbortSignal.timeout(6000),
      },
    )
    this.expectSuccess(result)
    if (result.response.status !== 204)
      throw new Error('Watch was not confirmed')
  }

  async listSessions(request: ListSessionsRequest = {}): Promise<SessionList> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions', {
        params: { query: request },
      }),
    )
  }

  async getSession(request: SessionRequest): Promise<SessionDetail> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}', {
        params: { path: request },
      }),
    )
  }

  async getRunSource(
    request: operations['getRunSource']['parameters']['path'],
  ): Promise<string | null> {
    return this.unwrap(
      await this.client.GET(
        '/api/v1/sessions/{sessionId}/run-source/{dispatchId}',
        {
          params: { path: request },
        },
      ),
    )
  }

  async cancelSession(request: SessionRequest): Promise<CancelSessionResponse> {
    return this.unwrap(
      await this.client.POST('/api/v1/sessions/{sessionId}/cancel', {
        params: { path: request },
      }),
    )
  }

  /** Where making a skill from this finished task stands. */
  async getSkillDraft(request: SessionRequest): Promise<SkillDraftStatus> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}/skill-draft', {
        params: { path: request },
      }),
    )
  }

  /** Writes a skill draft from this finished task, or returns the one already written. */
  async draftSkillFromSession(
    request: SessionRequest,
  ): Promise<SkillDraftStatus> {
    return this.unwrap(
      await this.client.POST('/api/v1/sessions/{sessionId}/skill-draft', {
        params: { path: request },
      }),
    )
  }

  async resolveHelp(
    request: SessionRequest & { note?: string },
  ): Promise<ResolveHelpResponse> {
    return this.unwrap(
      await this.client.POST('/api/v1/sessions/{sessionId}/help/resolve', {
        params: { path: { sessionId: request.sessionId } },
        body: { note: request.note },
      }),
    )
  }

  async getRecording(request: SessionRequest): Promise<RecordingMetadata> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}/recording', {
        params: { path: request },
      }),
    )
  }

  async downloadRecordingEvents(request: SessionRequest): Promise<string> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}/recording/events', {
        params: { path: request },
        parseAs: 'text',
      }),
    )
  }

  async appendRecordingEvents(
    request: AppendRecordingEventsRequest,
  ): Promise<AppendRecordingEventsResponse> {
    return this.unwrap(
      await this.client.POST('/api/v1/recordings/events', {
        params: {
          header: {
            'X-Recording-Tab-Id': request.xRecordingTabId,
            'X-Recording-Document-Id': request.xRecordingDocumentId,
            'X-Recording-Batch-Id': request.xRecordingBatchId,
            'X-Recording-Has-Gap': request.xRecordingHasGap,
          },
        },
        body: request.body,
        bodySerializer: (body) => body,
        headers: { 'content-type': 'application/x-ndjson' },
      }),
    )
  }

  async getSessionPreview(request: GetSessionPreviewRequest): Promise<Blob> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}/preview', {
        params: {
          path: { sessionId: request.sessionId },
          query: {
            refresh: request.refresh,
            browserTabId: request.browserTabId,
          },
        },
        parseAs: 'blob',
      }),
    )
  }

  async listSessionScreenshots(
    request: SessionRequest,
  ): Promise<SessionScreenshotList> {
    return this.unwrap(
      await this.client.GET('/api/v1/sessions/{sessionId}/screenshots', {
        params: { path: request },
      }),
    )
  }

  async getSessionScreenshot(
    request: GetSessionScreenshotRequest,
  ): Promise<Blob> {
    return this.unwrap(
      await this.client.GET(
        '/api/v1/sessions/{sessionId}/screenshots/{screenshotId}',
        {
          params: { path: request },
          parseAs: 'blob',
        },
      ),
    )
  }

  async listConnections(): Promise<ConnectionList> {
    return this.unwrap(await this.client.GET('/api/v1/connections'))
  }

  async connectHarness(request: HarnessRequest): Promise<Connection> {
    return this.unwrap(
      await this.client.PUT('/api/v1/connections/{harness}', {
        params: { path: request },
      }),
    )
  }

  async disconnectHarness(request: HarnessRequest): Promise<Connection> {
    return this.unwrap(
      await this.client.DELETE('/api/v1/connections/{harness}', {
        params: { path: request },
      }),
    )
  }

  async getClaudeDesktopExtension(): Promise<ClaudeDesktopExtension> {
    return this.unwrap(
      await this.client.GET('/api/v1/claude-desktop/extension'),
    )
  }

  async installClaudeDesktopExtension(): Promise<ClaudeDesktopInstallResult> {
    return this.unwrap(
      await this.client.POST('/api/v1/claude-desktop/extension/install'),
    )
  }

  async listSkills(): Promise<SkillList> {
    return this.unwrap(await this.client.GET('/api/v1/skills'))
  }

  async getSkill(request: SkillNameRequest): Promise<SkillDetail> {
    return this.unwrap(
      await this.client.GET('/api/v1/skills/{name}', {
        params: { path: request },
      }),
    )
  }

  async createSkill(body: SkillCreate): Promise<Skill> {
    return this.unwrap(await this.client.POST('/api/v1/skills', { body }))
  }

  async updateSkill(request: UpdateSkillRequest): Promise<SkillDetail> {
    return this.unwrap(
      await this.client.PUT('/api/v1/skills/{name}', {
        params: { path: { name: request.name } },
        body: request.body,
      }),
    )
  }

  async deleteSkill(request: SkillNameRequest): Promise<void> {
    this.expectSuccess(
      await this.client.DELETE('/api/v1/skills/{name}', {
        params: { path: request },
      }),
    )
  }

  async listSkillRuns(request: ListSkillRunsRequest): Promise<SkillRunList> {
    const { name, ...query } = request
    return this.unwrap(
      await this.client.GET('/api/v1/skills/{name}/runs', {
        params: { path: { name }, query },
      }),
    )
  }

  async getSkillFlow(request: SkillNameRequest): Promise<SkillFlowSource> {
    return this.unwrap(
      await this.client.GET('/api/v1/skills/{name}/flow', {
        params: { path: request },
      }),
    )
  }

  async approveSkillWrite(request: SkillNameRequest): Promise<Skill> {
    return this.unwrap(
      await this.client.POST('/api/v1/skills/{name}/ultrafast/approve-write', {
        params: { path: request },
      }),
    )
  }

  async revokeSkillWrite(request: SkillNameRequest): Promise<Skill> {
    return this.unwrap(
      await this.client.DELETE(
        '/api/v1/skills/{name}/ultrafast/approve-write',
        {
          params: { path: request },
        },
      ),
    )
  }

  async getPlan(): Promise<Plan> {
    return this.unwrap(await this.client.GET('/api/v1/plan'))
  }

  async getPlanPricing(): Promise<PlanPricing> {
    return this.unwrap(await this.client.GET('/api/v1/plan/pricing'))
  }

  async getPlanSavings(): Promise<PlanSavings> {
    return this.unwrap(await this.client.GET('/api/v1/plan/savings'))
  }

  async startPlanCheckout(
    body: StartPlanCheckoutRequest,
  ): Promise<PlanCheckout> {
    return this.unwrap(
      await this.client.POST('/api/v1/plan/checkout', { body }),
    )
  }

  async getPlanCheckout(
    request: PlanCheckoutRequest,
  ): Promise<PlanCheckoutStatus> {
    return this.unwrap(
      await this.client.GET('/api/v1/plan/checkout/{checkoutId}', {
        params: { path: request },
      }),
    )
  }

  async getPlanKey(): Promise<PlanKey> {
    return this.unwrap(await this.client.GET('/api/v1/plan/key'))
  }

  /** The key is sent once and never comes back in any reply. */
  async activatePlanKey(body: ActivatePlanKeyRequest): Promise<PlanKeyChange> {
    return this.unwrap(
      await this.client.POST('/api/v1/plan/key/activate', { body }),
    )
  }

  async removePlanComputer(
    request: PlanComputerRequest,
  ): Promise<PlanKeyChange> {
    return this.unwrap(
      await this.client.POST('/api/v1/plan/key/computers/{installId}/remove', {
        params: { path: request },
      }),
    )
  }

  async renamePlanComputer(
    request: RenamePlanComputerOperationRequest,
  ): Promise<PlanKey> {
    return this.unwrap(
      await this.client.POST('/api/v1/plan/key/computers/{installId}/rename', {
        params: { path: { installId: request.installId } },
        body: { name: request.name },
      }),
    )
  }

  /** The new key is emailed; the reply carries only its hint. */
  async resetPlanKey(): Promise<PlanKeyChange> {
    return this.unwrap(await this.client.POST('/api/v1/plan/key/reset'))
  }

  async cancelPlan(body: CancelPlanRequest = {}): Promise<Plan> {
    return this.unwrap(await this.client.POST('/api/v1/plan/cancel', { body }))
  }

  async resumePlan(): Promise<Plan> {
    return this.unwrap(await this.client.POST('/api/v1/plan/resume'))
  }

  async openPlanPortal(body: PlanPortalRequest): Promise<PlanPortal> {
    return this.unwrap(await this.client.POST('/api/v1/plan/portal', { body }))
  }

  async refreshPlan(): Promise<Plan> {
    return this.unwrap(await this.client.POST('/api/v1/plan/refresh'))
  }

  /** Debug builds only. False where the server has no developer tools: every release build. */
  async hasPlanDevTools(): Promise<boolean> {
    try {
      this.expectSuccess(await this.client.GET('/api/v1/plan/dev'))
      return true
    } catch (error) {
      if (error instanceof ApiResponseError && error.response.status === 404) {
        return false
      }
      throw error
    }
  }

  /** Debug builds only: takes this computer off its plan, the way a new computer starts. */
  async forgetThisComputer(): Promise<Plan> {
    return this.unwrap(
      await this.client.POST('/api/v1/plan/dev/forget-this-computer'),
    )
  }

  async getConnectors(
    request: GetConnectorsOptions = {},
  ): Promise<ConnectorsOverview> {
    const { refresh, ...query } = request
    const headers = connectorsCacheControl(refresh, 30)
    return this.unwrap(
      await this.client.GET('/api/v1/connectors', {
        params: { query },
        headers,
      }),
    )
  }

  async getConnectorsCatalog(
    options: GetConnectorsCatalogOptions = {},
  ): Promise<ConnectorsCatalog> {
    const headers = connectorsCacheControl(options.refresh, 21_600)
    return this.unwrap(
      await this.client.GET('/api/v1/connectors/catalog', {
        headers,
      }),
    )
  }

  /** The provider key is sent once and never comes back in any reply. */
  async saveConnectorsSetup(
    body: SaveConnectorsSetupRequest,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.PUT('/api/v1/connectors/setup', { body }),
    )
  }

  async removeConnectorsSetup(): Promise<ConnectorsOverview> {
    return this.unwrap(await this.client.DELETE('/api/v1/connectors/setup'))
  }

  async createConnectorRequest(
    body: CreateConnectorRequest,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.POST('/api/v1/connectors/requests', { body }),
    )
  }

  async confirmConnectorRequest(
    request: ConfirmConnectorOperationRequest,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.POST('/api/v1/connectors/requests/{id}/confirm', {
        params: { path: { id: request.id } },
        body: request.body,
      }),
    )
  }

  async cancelConnectorRequest(
    request: ConnectorRequestPath,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.POST('/api/v1/connectors/requests/{id}/cancel', {
        params: { path: request },
      }),
    )
  }

  async updateConnectorAccount(
    request: UpdateConnectorAccountOperationRequest,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.PATCH('/api/v1/connectors/accounts/{id}', {
        params: { path: { id: request.id } },
        body: request.body,
      }),
    )
  }

  async checkConnectorAccountAddress(
    request: ConnectorAccountPath,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.POST('/api/v1/connectors/accounts/{id}/address', {
        params: { path: request },
      }),
    )
  }

  async disconnectConnectorAccount(
    request: ConnectorAccountPath,
  ): Promise<ConnectorsOverview> {
    return this.unwrap(
      await this.client.DELETE('/api/v1/connectors/accounts/{id}', {
        params: { path: request },
      }),
    )
  }

  private unwrap<T>(result: ApiResult<T | undefined>): T {
    const errorResponse = this.responseClones.get(result.response)
    this.responseClones.delete(result.response)
    if ('error' in result) {
      throw new ApiResponseError(errorResponse ?? result.response, result.error)
    }
    if (result.data === undefined) {
      throw new Error('BrowserOS neo API returned an empty success response')
    }
    return result.data
  }

  // A 204 response carries no body, so this only surfaces a failure.
  private expectSuccess(result: { error?: unknown; response: Response }): void {
    const errorResponse = this.responseClones.get(result.response)
    this.responseClones.delete(result.response)
    if ('error' in result) {
      throw new ApiResponseError(errorResponse ?? result.response, result.error)
    }
  }
}

function connectorsCacheControl(
  refresh: ConnectorsRefresh | undefined,
  foregroundMaxAgeSeconds: number,
): Record<string, string> | undefined {
  if (refresh === 'retry') return { 'Cache-Control': 'no-cache' }
  if (refresh === 'foreground') {
    return { 'Cache-Control': `max-age=${foregroundMaxAgeSeconds}` }
  }
  return undefined
}
