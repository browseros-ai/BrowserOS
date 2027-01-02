import { describe, expect, it, mock } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import {
  type ConnectorsCatalog,
  type ConnectorsOverview,
  Harness,
  type Plan,
} from '@browseros/claw-api'
import {
  ApiResponseError,
  buildSessionPreviewUrl,
  buildSessionScreenshotUrl,
  ClawApiClient,
} from './index'

const baseUrl = 'http://127.0.0.1:9511'
const documentId = '33D25F3CF060E81B14070BC356FF1871'
const fixturesDir = join(
  import.meta.dir,
  '../../../contracts/claw-api/fixtures',
)

function loadFixture<T>(name: string): T {
  return JSON.parse(readFileSync(join(fixturesDir, name), 'utf8')) as T
}
const cockpitStats = {
  hasMeasuredStats: true,
  allTime: {
    browserClawTokenEstimate: 250_000,
    screenshotFirstTokenEstimate: 240_000,
    rawTokenSavingsEstimate: -10_000,
    humanTimeSavedMs: 7_200_000,
    sessionCount: 12,
    toolCallCount: 200,
  },
  last30Days: {
    browserClawTokenEstimate: 150_000,
    screenshotFirstTokenEstimate: 180_000,
    rawTokenSavingsEstimate: 30_000,
    humanTimeSavedMs: 3_600_000,
    sessionCount: 5,
    toolCallCount: 100,
  },
  last7Days: {
    browserClawTokenEstimate: 0,
    screenshotFirstTokenEstimate: 0,
    rawTokenSavingsEstimate: 0,
    humanTimeSavedMs: 0,
    sessionCount: 0,
    toolCallCount: 0,
  },
}

interface RecordedRequest {
  url: string
  method: string
  credentials: RequestCredentials
  headers: Headers
  body: string
}

function responseFor(request: Request): Response {
  const { pathname } = new URL(request.url)
  if (pathname.endsWith('/recording/events')) {
    return new Response('{"type":2}\n', {
      headers: { 'content-type': 'application/x-ndjson' },
    })
  }
  if (pathname.endsWith('/preview') || pathname.includes('/screenshots/')) {
    return new Response(new Uint8Array([0xff, 0xd8]), {
      headers: { 'content-type': 'image/jpeg' },
    })
  }
  if (pathname.endsWith('/screenshots')) {
    return Response.json({
      items: [{ screenshotId: 17, capturedAt: 123, toolName: 'act' }],
    })
  }
  if (pathname.endsWith('/sessions')) return Response.json({ items: [] })
  if (pathname.endsWith('/settings/telemetry')) {
    return Response.json({
      distinctId: 'install-1',
      enabled: false,
      consent: false,
    })
  }
  if (pathname.endsWith('/recordings/events')) {
    return Response.json({ accepted: 1, stop: false })
  }
  if (pathname.includes('/connections/')) {
    return Response.json({
      harness: Harness.Codex,
      installed: request.method === 'PUT',
      message: 'ok',
    })
  }
  return Response.json({ session: {}, dispatches: [] })
}

describe('ClawApiClient', () => {
  it('gets and unwraps cockpit stats from the exact route', async () => {
    const requests: Request[] = []
    const client = new ClawApiClient(`${baseUrl}/`, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        requests.push(request)
        return Response.json(cockpitStats)
      },
    })

    await expect(client.getCockpitStats()).resolves.toEqual(cockpitStats)
    expect(requests).toHaveLength(1)
    expect(requests[0]?.method).toBe('GET')
    expect(new URL(requests[0]?.url ?? '').pathname).toBe(
      '/api/v1/cockpit/stats',
    )
  })

  it('lists every audit agent from the exact route', async () => {
    const agents = {
      items: [
        {
          slug: 'claude-code',
          label: 'Claude Code',
          taskCount: 42,
          lastStartedAt: 1_767_225_600_000,
        },
      ],
    }
    const requests: Request[] = []
    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        requests.push(request)
        return Response.json(agents)
      },
    })

    await expect(client.listAuditAgents()).resolves.toEqual(agents)
    expect(requests[0]?.method).toBe('GET')
    expect(new URL(requests[0]?.url ?? '').pathname).toBe(
      '/api/v1/audit/agents',
    )
  })

  it('preserves standard API errors for cockpit stats', async () => {
    const client = new ClawApiClient(baseUrl, {
      fetch: async () =>
        Response.json(
          {
            code: 'internal_error',
            message: 'failed to aggregate cockpit stats',
            requestId: 'request-stats',
          },
          { status: 500 },
        ),
    })

    await expect(client.getCockpitStats()).rejects.toBeInstanceOf(
      ApiResponseError,
    )
  })

  it('tests that agent settings are read and updated on the exact route', async () => {
    const requests: Request[] = []
    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        requests.push(request)
        return Response.json({
          humanHelpEnabled: false,
          taskCleanupTipEnabled: false,
          workingOverlayEnabled: true,
        })
      },
    })

    const settings = {
      humanHelpEnabled: false,
      taskCleanupTipEnabled: false,
      workingOverlayEnabled: true,
    } as const
    await expect(client.getAgentSettings()).resolves.toEqual(settings)
    await expect(
      client.updateAgentSettings({ humanHelpEnabled: false }),
    ).resolves.toEqual(settings)

    expect(requests.map((request) => request.method)).toEqual(['GET', 'PUT'])
    for (const request of requests) {
      expect(new URL(request.url).pathname).toBe('/api/v1/settings/agent')
    }
    expect(requests[1]?.headers.get('content-type')).toBe('application/json')
    await expect(requests[1]?.text()).resolves.toBe(
      '{"humanHelpEnabled":false}',
    )
  })

  it('maps contract operations across JSON, NDJSON, text, blob, path, query, and headers', async () => {
    const requests: RecordedRequest[] = []
    const receivers: unknown[] = []
    async function receiverSensitiveFetch(
      this: void,
      input: Parameters<typeof globalThis.fetch>[0],
      init?: Parameters<typeof globalThis.fetch>[1],
    ): Promise<Response> {
      receivers.push(this)
      if (this !== undefined) throw new TypeError('Illegal invocation')
      const request =
        input instanceof Request ? input : new Request(input, init)
      requests.push({
        url: request.url,
        method: request.method,
        credentials: init?.credentials ?? request.credentials,
        headers: new Headers(request.headers),
        body: await request.clone().text(),
      })
      return responseFor(request)
    }

    const client = new ClawApiClient(baseUrl, {
      fetch: receiverSensitiveFetch,
    })

    await expect(
      client.listSessions({
        profileId: 'profile/one',
        search: 'agent work',
        status: 'live',
        since: 100,
        limit: 25,
      }),
    ).resolves.toEqual({ items: [] })
    await client.getSession({ sessionId: 'session / one' })
    await expect(
      client.updateTelemetry({
        updateTelemetryRequest: { consent: false },
      }),
    ).resolves.toMatchObject({ consent: false })
    const ndjson = '{"timestamp":100,"type":2,"data":{}}\n'
    await expect(
      client.appendRecordingEvents({
        xRecordingTabId: 101,
        xRecordingDocumentId: documentId,
        xRecordingBatchId: 'batch-1',
        xRecordingHasGap: true,
        body: ndjson,
      }),
    ).resolves.toEqual({ accepted: 1, stop: false })
    await expect(
      client.downloadRecordingEvents({ sessionId: 'session / one' }),
    ).resolves.toBe('{"type":2}\n')
    const preview = await client.getSessionPreview({
      sessionId: 'session / one',
      refresh: 456,
      browserTabId: 102,
    })
    await expect(preview.arrayBuffer()).resolves.toHaveProperty('byteLength', 2)
    await expect(
      client.listSessionScreenshots({ sessionId: 'session / one' }),
    ).resolves.toMatchObject({ items: [{ screenshotId: 17 }] })
    const screenshot = await client.getSessionScreenshot({
      sessionId: 'session / one',
      screenshotId: 17,
    })
    expect(screenshot.type).toBe('image/jpeg')
    await client.connectHarness({ harness: Harness.Codex })
    await client.disconnectHarness({ harness: Harness.Codex })

    const listUrl = new URL(requests[0]?.url ?? '')
    expect(listUrl.pathname).toBe('/api/v1/sessions')
    expect(Object.fromEntries(listUrl.searchParams)).toEqual({
      profileId: 'profile/one',
      search: 'agent work',
      status: 'live',
      since: '100',
      limit: '25',
    })
    expect(new URL(requests[1]?.url ?? '').pathname).toBe(
      '/api/v1/sessions/session%20%2F%20one',
    )
    expect(requests[2]).toMatchObject({
      method: 'PUT',
      body: '{"consent":false}',
    })
    expect(requests[2]?.headers.get('content-type')).toBe('application/json')
    expect(requests[3]).toMatchObject({ method: 'POST', body: ndjson })
    expect(requests[3]?.headers.get('content-type')).toBe(
      'application/x-ndjson',
    )
    expect(requests[3]?.headers.get('x-recording-tab-id')).toBe('101')
    expect(requests[3]?.headers.get('x-recording-document-id')).toBe(documentId)
    expect(requests[3]?.headers.get('x-recording-batch-id')).toBe('batch-1')
    expect(requests[3]?.headers.get('x-recording-has-gap')).toBe('true')
    expect(new URL(requests[4]?.url ?? '').pathname).toEndWith(
      '/recording/events',
    )
    expect(new URL(requests[5]?.url ?? '').searchParams.get('refresh')).toBe(
      '456',
    )
    expect(
      new URL(requests[5]?.url ?? '').searchParams.get('browserTabId'),
    ).toBe('102')
    expect(requests.at(-2)?.method).toBe('PUT')
    expect(requests.at(-1)?.method).toBe('DELETE')
    expect(requests.every((request) => request.credentials === 'omit')).toBe(
      true,
    )
    expect(
      requests.every(
        (request) => request.headers.get('accept') !== 'text/html',
      ),
    ).toBe(true)
    expect(receivers).toEqual(requests.map(() => undefined))
  })

  it('preserves an unconsumed error response after openapi-fetch parses it', async () => {
    const client = new ClawApiClient(baseUrl, {
      fetch: async () =>
        Response.json(
          {
            code: 'session_not_found',
            message: 'session not found',
            requestId: 'request-1',
          },
          {
            status: 404,
            headers: { 'x-request-id': 'request-1' },
          },
        ),
    })

    try {
      await client.getSession({ sessionId: 'missing' })
      throw new Error('expected getSession to reject')
    } catch (error) {
      expect(error).toBeInstanceOf(ApiResponseError)
      const response = (error as ApiResponseError).response
      expect(response.status).toBe(404)
      expect(response.headers.get('content-type')).toContain('application/json')
      expect(response.headers.get('x-request-id')).toBe('request-1')
      await expect(response.json()).resolves.toEqual({
        code: 'session_not_found',
        message: 'session not found',
        requestId: 'request-1',
      })
    }
  })

  it('reads the code, message and details of an API error body', async () => {
    const computers = [
      {
        installId: '2a9b7c6d-1e0f-4a3b-8c5d-6e7f8091a2b3',
        label: 'DESKTOP-4FQ7K2L',
        platform: 'windows',
        lastSeenAt: 1_793_059_200_000,
        activatedAt: 1_792_627_200_000,
        thisComputer: false,
      },
    ]
    const body = {
      code: 'key_full',
      message: 'This key is already on 5 computers. Remove one to use it here.',
      requestId: 'request-key-full',
      computers,
    }
    const client = new ClawApiClient(baseUrl, {
      fetch: async () => Response.json(body, { status: 409 }),
    })

    const error = await client
      .activatePlanKey({ key: 'pasted-key' })
      .catch((caught: unknown) => caught)

    expect(error).toBeInstanceOf(ApiResponseError)
    const apiError = error as ApiResponseError
    expect(apiError.code).toBe('key_full')
    expect(apiError.apiMessage).toBe(body.message)
    expect(apiError.requestId).toBe('request-key-full')
    expect(apiError.details).toEqual({ computers })
    expect(apiError.response.status).toBe(409)
    await expect(apiError.response.json()).resolves.toEqual(body)
  })

  it('keeps the status message when the error body is not JSON', async () => {
    const client = new ClawApiClient(baseUrl, {
      fetch: async () =>
        new Response('Bad Request', {
          status: 400,
          headers: { 'content-type': 'text/plain' },
        }),
    })

    const error = await client
      .startPlanCheckout({ plan: 'ultrafast', interval: 'month' })
      .catch((caught: unknown) => caught)

    expect(error).toBeInstanceOf(ApiResponseError)
    const apiError = error as ApiResponseError
    expect(apiError.message).toBe(
      'BrowserOS neo API request failed with status 400',
    )
    expect(apiError.code).toBeUndefined()
    expect(apiError.apiMessage).toBeUndefined()
    expect(apiError.details).toBeUndefined()
    expect(apiError.response.status).toBe(400)
    await expect(apiError.response.text()).resolves.toBe('Bad Request')
  })

  it('sends plan requests to their exact routes', async () => {
    const plan: Plan = {
      available: true,
      plan: 'ultrafast',
      planName: 'ultrafast',
      features: ['claw.ultrafast'],
      status: 'ending',
      periodEnd: 1_795_737_600_000,
      endsAt: 1_795_737_600_000,
      graceUntil: null,
      onKey: true,
      checkedAt: 1_793_145_600_000,
      stale: false,
    }
    const key = { hint: '7K2QM', cap: 5, computers: [] }
    const requests: Request[] = []
    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        requests.push(request)
        const { pathname } = new URL(request.url)
        if (pathname.endsWith('/rename')) return Response.json(key)
        if (pathname.startsWith('/api/v1/plan/checkout/')) {
          return Response.json({ status: 'open', plan: null })
        }
        return Response.json(plan)
      },
    })
    const installId = '2a9b7c6d-1e0f-4a3b-8c5d-6e7f8091a2b3'

    await expect(
      client.renamePlanComputer({ installId, name: 'Studio iMac' }),
    ).resolves.toEqual(key)
    await expect(
      client.getPlanCheckout({ checkoutId: 'checkout-1' }),
    ).resolves.toEqual({ status: 'open', plan: null })
    await expect(client.cancelPlan()).resolves.toEqual(plan)
    await expect(client.refreshPlan()).resolves.toEqual(plan)

    expect(
      requests.map((request) => [
        request.method,
        new URL(request.url).pathname,
      ]),
    ).toEqual([
      ['POST', `/api/v1/plan/key/computers/${installId}/rename`],
      ['GET', '/api/v1/plan/checkout/checkout-1'],
      ['POST', '/api/v1/plan/cancel'],
      ['POST', '/api/v1/plan/refresh'],
    ])
    await expect(requests[0]?.json()).resolves.toEqual({ name: 'Studio iMac' })
    await expect(requests[2]?.json()).resolves.toEqual({})
  })

  it('finds the developer tools only on a debug build and forgets this computer', async () => {
    const free: Plan = {
      available: true,
      plan: null,
      planName: null,
      features: [],
      status: 'none',
      periodEnd: null,
      endsAt: null,
      graceUntil: null,
      onKey: false,
      checkedAt: null,
      stale: false,
    }
    const requests: Request[] = []
    const debug = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        requests.push(request)
        return new URL(request.url).pathname === '/api/v1/plan/dev'
          ? new Response(null, { status: 204 })
          : Response.json(free)
      },
    })
    await expect(debug.hasPlanDevTools()).resolves.toBe(true)
    await expect(debug.forgetThisComputer()).resolves.toEqual(free)
    expect(
      requests.map((request) => [
        request.method,
        new URL(request.url).pathname,
      ]),
    ).toEqual([
      ['GET', '/api/v1/plan/dev'],
      ['POST', '/api/v1/plan/dev/forget-this-computer'],
    ])

    const release = new ClawApiClient(baseUrl, {
      fetch: async () =>
        Response.json(
          { code: 'not_found', message: 'not found' },
          { status: 404 },
        ),
    })
    await expect(release.hasPlanDevTools()).resolves.toBe(false)
  })

  it('does not clone successful response bodies', async () => {
    const response = Response.json({ items: [] })
    const originalClone = response.clone.bind(response)
    const clone = mock(originalClone)
    response.clone = clone
    const client = new ClawApiClient(baseUrl, {
      fetch: async () => response,
    })

    await expect(client.listSessions()).resolves.toEqual({ items: [] })
    expect(clone).not.toHaveBeenCalled()
  })

  it('exposes all 20 facade operations', () => {
    const client = new ClawApiClient(baseUrl, {
      fetch: async () => Response.json({}),
    })
    const methods = [
      'getHealth',
      'shutdown',
      'getSystemInfo',
      'getCockpitStats',
      'getTelemetry',
      'updateTelemetry',
      'listSessions',
      'getSession',
      'cancelSession',
      'getRecording',
      'downloadRecordingEvents',
      'appendRecordingEvents',
      'getSessionPreview',
      'listSessionScreenshots',
      'getSessionScreenshot',
      'listConnections',
      'connectHarness',
      'disconnectHarness',
      'getClaudeDesktopExtension',
      'installClaudeDesktopExtension',
    ] as const

    expect(methods).toHaveLength(20)
    for (const method of methods) expect(client[method]).toBeFunction()
  })

  it('calls all seven proxy-only connector overview, request, and account routes against contract fixtures, including both confirm bodies', async () => {
    const accountsFixture = loadFixture<ConnectorsOverview>(
      'connectors-accounts.json',
    )
    const authorizingFixture = loadFixture<ConnectorsOverview>(
      'connectors-request-authorizing.json',
    )
    const endedCancelledFixture = loadFixture<ConnectorsOverview>(
      'connectors-ended-cancelled.json',
    )
    const addressesFixture = loadFixture<ConnectorsOverview>(
      'connectors-addresses.json',
    )
    const removingFixture = loadFixture<ConnectorsOverview>(
      'connectors-removing.json',
    )

    const recorded: Array<{ method: string; url: string; body: string }> = []
    const responses: ConnectorsOverview[] = [
      accountsFixture,
      accountsFixture,
      authorizingFixture,
      authorizingFixture,
      authorizingFixture,
      accountsFixture,
      endedCancelledFixture,
      accountsFixture,
      addressesFixture,
      removingFixture,
    ]

    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        recorded.push({
          method: request.method,
          url: request.url,
          body: await request.clone().text(),
        })
        const next = responses.shift()
        if (!next) throw new Error('unexpected extra connector request')
        return Response.json(next)
      },
    })

    await expect(client.getConnectors()).resolves.toEqual(accountsFixture)
    await expect(client.getConnectors({ query: 'gmail' })).resolves.toEqual(
      accountsFixture,
    )
    await expect(
      client.createConnectorRequest({
        connector: 'gmail',
        label: 'work',
        access: 'read_and_change',
        tabId: 42,
      }),
    ).resolves.toEqual(authorizingFixture)
    await expect(
      client.createConnectorRequest({
        accountId: 'acc_gmail_personal',
        access: 'read',
        tabId: 42,
      }),
    ).resolves.toEqual(authorizingFixture)
    await expect(
      client.confirmConnectorRequest({
        id: 'req_asked_1',
        body: { access: 'read_and_change', tabId: 42 },
      }),
    ).resolves.toEqual(authorizingFixture)
    await expect(
      client.confirmConnectorRequest({
        id: 'req_confirm_diff_1',
        body: { sameAccount: false, access: 'read' },
      }),
    ).resolves.toEqual(accountsFixture)
    await expect(
      client.cancelConnectorRequest({ id: 'req_asked_1' }),
    ).resolves.toEqual(endedCancelledFixture)
    await expect(
      client.updateConnectorAccount({
        id: 'acc_gmail_work',
        body: { label: 'office', access: 'read' },
      }),
    ).resolves.toEqual(accountsFixture)
    await expect(
      client.checkConnectorAccountAddress({ id: 'acc_gmail_unconfirmed' }),
    ).resolves.toEqual(addressesFixture)
    await expect(
      client.disconnectConnectorAccount({ id: 'acc_gmail_old' }),
    ).resolves.toEqual(removingFixture)

    expect(
      recorded.map((entry) => [
        entry.method,
        new URL(entry.url).pathname + new URL(entry.url).search,
        entry.body,
      ]),
    ).toEqual([
      ['GET', '/api/v1/connectors', ''],
      ['GET', '/api/v1/connectors?query=gmail', ''],
      [
        'POST',
        '/api/v1/connectors/requests',
        '{"connector":"gmail","label":"work","access":"read_and_change","tabId":42}',
      ],
      [
        'POST',
        '/api/v1/connectors/requests',
        '{"accountId":"acc_gmail_personal","access":"read","tabId":42}',
      ],
      [
        'POST',
        '/api/v1/connectors/requests/req_asked_1/confirm',
        '{"access":"read_and_change","tabId":42}',
      ],
      [
        'POST',
        '/api/v1/connectors/requests/req_confirm_diff_1/confirm',
        '{"sameAccount":false,"access":"read"}',
      ],
      ['POST', '/api/v1/connectors/requests/req_asked_1/cancel', ''],
      [
        'PATCH',
        '/api/v1/connectors/accounts/acc_gmail_work',
        '{"label":"office","access":"read"}',
      ],
      ['POST', '/api/v1/connectors/accounts/acc_gmail_unconfirmed/address', ''],
      ['DELETE', '/api/v1/connectors/accounts/acc_gmail_old', ''],
    ])
  })

  it('surfaces connector error fixtures via ApiResponseError', async () => {
    const labelTakenBody = loadFixture<Record<string, unknown>>(
      'connectors-error-label-taken.json',
    )
    const notSetUpBody = loadFixture<Record<string, unknown>>(
      'connectors-error-not-set-up.json',
    )

    const labelTakenClient = new ClawApiClient(baseUrl, {
      fetch: async () => Response.json(labelTakenBody, { status: 409 }),
    })
    const labelTakenError = await labelTakenClient
      .createConnectorRequest({
        connector: 'gmail',
        label: 'work',
        access: 'read',
        tabId: 1,
      })
      .catch((caught: unknown) => caught)

    expect(labelTakenError).toBeInstanceOf(ApiResponseError)
    const labelTakenApi = labelTakenError as ApiResponseError
    expect(labelTakenApi.response.status).toBe(409)
    expect(labelTakenApi.code).toBe('label_taken')

    const notSetUpClient = new ClawApiClient(baseUrl, {
      fetch: async () => Response.json(notSetUpBody, { status: 503 }),
    })
    const notSetUpError = await notSetUpClient
      .createConnectorRequest({
        connector: 'gmail',
        label: 'work',
        access: 'read',
        tabId: 1,
      })
      .catch((caught: unknown) => caught)

    expect(notSetUpError).toBeInstanceOf(ApiResponseError)
    const notSetUpApi = notSetUpError as ApiResponseError
    expect(notSetUpApi.response.status).toBe(503)
    expect(notSetUpApi.code).toBe('not_set_up')
  })

  it('maps getConnectors refresh options to Cache-Control headers without leaking query params', async () => {
    const accountsFixture = loadFixture<ConnectorsOverview>(
      'connectors-accounts.json',
    )
    const seen: Array<{ url: string; cacheControl: string | null }> = []
    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        seen.push({
          url: request.url,
          cacheControl: request.headers.get('cache-control'),
        })
        return Response.json(accountsFixture)
      },
    })

    await client.getConnectors()
    await client.getConnectors({ refresh: 'foreground' })
    await client.getConnectors({ refresh: 'retry' })
    await client.getConnectors({ query: 'gmail', refresh: 'foreground' })

    expect(seen).toEqual([
      { url: `${baseUrl}/api/v1/connectors`, cacheControl: null },
      { url: `${baseUrl}/api/v1/connectors`, cacheControl: 'max-age=30' },
      { url: `${baseUrl}/api/v1/connectors`, cacheControl: 'no-cache' },
      {
        url: `${baseUrl}/api/v1/connectors?query=gmail`,
        cacheControl: 'max-age=30',
      },
    ])
  })

  it('reads the full connectors catalog and maps refresh options to Cache-Control headers', async () => {
    const catalogFixture = loadFixture<ConnectorsCatalog>(
      'connectors-catalog-ready.json',
    )
    const seen: Array<{
      method: string
      url: string
      cacheControl: string | null
    }> = []
    const client = new ClawApiClient(baseUrl, {
      fetch: async (input, init) => {
        const request =
          input instanceof Request ? input : new Request(input, init)
        seen.push({
          method: request.method,
          url: request.url,
          cacheControl: request.headers.get('cache-control'),
        })
        return Response.json(catalogFixture)
      },
    })

    await expect(client.getConnectorsCatalog()).resolves.toEqual(catalogFixture)
    await expect(
      client.getConnectorsCatalog({ refresh: 'foreground' }),
    ).resolves.toEqual(catalogFixture)
    await expect(
      client.getConnectorsCatalog({ refresh: 'retry' }),
    ).resolves.toEqual(catalogFixture)

    expect(seen).toEqual([
      {
        method: 'GET',
        url: `${baseUrl}/api/v1/connectors/catalog`,
        cacheControl: null,
      },
      {
        method: 'GET',
        url: `${baseUrl}/api/v1/connectors/catalog`,
        cacheControl: 'max-age=21600',
      },
      {
        method: 'GET',
        url: `${baseUrl}/api/v1/connectors/catalog`,
        cacheControl: 'no-cache',
      },
    ])
  })

  it('reads all four proxy-only connector overview states without keySource', async () => {
    const hostedOn = loadFixture<ConnectorsOverview>(
      'connectors-hosted-on.json',
    )
    const unreachable = loadFixture<ConnectorsOverview>(
      'connectors-unreachable.json',
    )
    const hostedNeedsPlan = loadFixture<ConnectorsOverview>(
      'connectors-hosted-needs-plan.json',
    )
    const hostedOff = loadFixture<ConnectorsOverview>(
      'connectors-not-set-up.json',
    )
    const responses = [hostedOn, unreachable, hostedNeedsPlan, hostedOff]
    const client = new ClawApiClient(baseUrl, {
      fetch: async () => {
        const next = responses.shift()
        if (!next) throw new Error('unexpected extra hosted request')
        return Response.json(next)
      },
    })

    await expect(client.getConnectors()).resolves.toEqual(hostedOn)
    await expect(client.getConnectors()).resolves.toEqual(unreachable)
    await expect(client.getConnectors()).resolves.toEqual(hostedNeedsPlan)
    await expect(client.getConnectors()).resolves.toEqual(hostedOff)
  })
})

describe('binary URL builders', () => {
  it('encodes path values and supports the optional preview refresh query', () => {
    expect(
      buildSessionPreviewUrl(`${baseUrl}/`, { sessionId: 'session / one' }),
    ).toBe(`${baseUrl}/api/v1/sessions/session%20%2F%20one/preview`)
    expect(
      buildSessionPreviewUrl(baseUrl, {
        sessionId: 'session / one',
        refresh: 0,
      }),
    ).toBe(`${baseUrl}/api/v1/sessions/session%20%2F%20one/preview?refresh=0`)
    expect(
      buildSessionPreviewUrl(baseUrl, {
        sessionId: 'session / one',
        browserTabId: 102,
      }),
    ).toBe(
      `${baseUrl}/api/v1/sessions/session%20%2F%20one/preview?browserTabId=102`,
    )
    expect(
      buildSessionScreenshotUrl(baseUrl, {
        sessionId: 'session / one',
        screenshotId: 17,
      }),
    ).toBe(`${baseUrl}/api/v1/sessions/session%20%2F%20one/screenshots/17`)
  })
})
