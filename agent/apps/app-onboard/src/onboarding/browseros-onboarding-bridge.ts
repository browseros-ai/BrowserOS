/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportProgress,
  type BrowserOSImportSource,
  type BrowserOSImportSourceResult,
  type BrowserOSOnboardingCapability,
  type BrowserOSOnboardingChrome,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
  type BrowserOSSetupState,
  type BrowserOSStartBatchImportRequest,
  type BrowserOSStartImportRequest,
} from './browseros-onboarding-api'
import { MOCK_BROWSEROS_IMPORT_SOURCES } from './onboarding-v2.helpers'

export interface BrowserOSOnboardingBridge {
  isMock: boolean
  cancelImport(): void
  complete(): void
  pageReady(): void
  refreshSources(): void
  retryImport(): void
  retrySetup(): void
  registerReceiver(
    receiveState: (state: BrowserOSOnboardingState) => void,
  ): () => void
  startCombine(request: BrowserOSStartBatchImportRequest): void
  startImport(request: BrowserOSStartImportRequest): void
}

interface BrowserOSOnboardingBridgeOptions {
  chrome?: BrowserOSOnboardingChrome | null
  mockTiming?: 'delayed' | 'sync'
  /** Explicit preview outcome; setup never infers readiness from a timer. */
  mockSetupResult?: Exclude<BrowserOSSetupState, 'idle'>
}

const MOCK_READY_DELAY_MS = 250
const MOCK_PROGRESS_DELAY_MS = 650
const MOCK_SUCCESS_DELAY_MS = 1300

const MOCK_CAPABILITIES: readonly BrowserOSOnboardingCapability[] = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
  'combineImport',
]

const MOCK_BATCH_LIMITS: {
  maxEntries: number
  items: BrowserOSImportItem[]
} = {
  maxEntries: 8,
  items: ['bookmarks', 'history'],
}

const MOCK_CURRENT_PROFILE = { name: 'Profile 1' }

function getHostWindow(): Window | undefined {
  if (typeof window === 'undefined') return undefined
  return window
}

function getChromeBridge(
  chromeOverride: BrowserOSOnboardingChrome | null | undefined,
): BrowserOSOnboardingChrome | null {
  if (chromeOverride !== undefined) return chromeOverride
  const candidate = (
    globalThis as typeof globalThis & {
      chrome?: BrowserOSOnboardingChrome
    }
  ).chrome
  return typeof candidate?.send === 'function' ? candidate : null
}

function createState(
  status: BrowserOSOnboardingState['status'],
  progress?: BrowserOSImportProgress,
  results?: BrowserOSImportSourceResult[],
  canStartBatch = true,
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status,
    sources: [...MOCK_BROWSEROS_IMPORT_SOURCES],
    capabilities: [...MOCK_CAPABILITIES],
    currentProfile: { ...MOCK_CURRENT_PROFILE },
    canStartBatch,
    batchLimits: {
      maxEntries: MOCK_BATCH_LIMITS.maxEntries,
      items: [...MOCK_BATCH_LIMITS.items],
    },
    ...(progress ? { progress } : {}),
    ...(results ? { results } : {}),
  }
}

function emitMockState(state: BrowserOSOnboardingState) {
  getHostWindow()?.browserosOnboarding?.receiveState(state)
}

function recommendedItemsFor(request: BrowserOSStartImportRequest) {
  if (request.items?.length) return request.items
  return (
    MOCK_BROWSEROS_IMPORT_SOURCES.find(
      (source) => source.id === request.sourceId,
    )?.recommendedItems ?? []
  )
}

function mockSourceFor(sourceId: string) {
  return MOCK_BROWSEROS_IMPORT_SOURCES.find((source) => source.id === sourceId)
}

function sourceDisplayNameFor(
  sourceId: string,
  source: BrowserOSImportSource | undefined,
) {
  return source?.displayName ?? sourceId
}

function hasBatchResults(state: BrowserOSOnboardingState | undefined): boolean {
  return Boolean(
    state?.results?.length &&
      state.results.every((result) => result.destination !== undefined),
  )
}

function buildMockCombineSnapshots(
  request: BrowserOSStartBatchImportRequest,
): BrowserOSOnboardingState[] {
  const totalSources = request.entries.length
  const entries = request.entries.map((entry) => {
    const source = mockSourceFor(entry.sourceId)
    return {
      sourceId: entry.sourceId,
      displayName: sourceDisplayNameFor(entry.sourceId, source),
      items: entry.items,
    }
  })

  const snapshots: BrowserOSOnboardingState[] = []
  for (let activeIndex = 0; activeIndex < totalSources; activeIndex += 1) {
    const active = entries[activeIndex]
    const results: BrowserOSImportSourceResult[] = entries.map((entry, idx) => {
      if (idx < activeIndex) {
        return {
          sourceId: entry.sourceId,
          displayName: entry.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: MOCK_CURRENT_PROFILE.name,
            retained: true,
          },
          items: entry.items.map((item) => ({
            item,
            status: 'succeeded',
            importedCount: 1,
          })),
        }
      }
      if (idx === activeIndex) {
        return {
          sourceId: entry.sourceId,
          displayName: entry.displayName,
          status: 'importing',
          destination: {
            kind: 'current',
            profileName: MOCK_CURRENT_PROFILE.name,
            retained: false,
          },
          items: entry.items.map((item, itemIdx) => ({
            item,
            status: itemIdx === 0 ? 'importing' : 'pending',
            importedCount: 0,
          })),
        }
      }
      return {
        sourceId: entry.sourceId,
        displayName: entry.displayName,
        status: 'queued',
        destination: {
          kind: 'current',
          profileName: MOCK_CURRENT_PROFILE.name,
          retained: false,
        },
        items: entry.items.map((item) => ({
          item,
          status: 'pending',
          importedCount: 0,
        })),
      }
    })
    snapshots.push(
      createState(
        'importing',
        {
          currentItem: active.items[0],
          currentSourceId: active.sourceId,
          currentSourceName: active.displayName,
          completedItems: [],
          totalItems: active.items.length,
          completedSources: activeIndex,
          totalSources,
        },
        results,
        false,
      ),
    )
  }

  snapshots.push(
    createState(
      'succeeded',
      {
        completedItems: [],
        totalItems: 0,
        completedSources: totalSources,
        totalSources,
      },
      entries.map((entry) => ({
        sourceId: entry.sourceId,
        displayName: entry.displayName,
        status: 'succeeded',
        destination: {
          kind: 'current',
          profileName: MOCK_CURRENT_PROFILE.name,
          retained: true,
        },
        items: entry.items.map((item) => ({
          item,
          status: 'succeeded',
          importedCount: 1,
        })),
      })),
      false,
    ),
  )

  return snapshots
}

/** Creates the Chromium WebUI bridge, falling back to mock state in Vite. */
export function createBrowserOSOnboardingBridge(
  options: BrowserOSOnboardingBridgeOptions = {},
): BrowserOSOnboardingBridge {
  const chromeBridge = getChromeBridge(options.chrome)
  const isMock = !chromeBridge
  const mockIsSync = options.mockTiming === 'sync'

  let currentState: BrowserOSOnboardingState | undefined
  let receiver: ((state: BrowserOSOnboardingState) => void) | undefined
  let completionRequested = false
  let mockTimers: Array<ReturnType<typeof setTimeout> | number> = []

  function clearMockTimers() {
    const hostWindow = getHostWindow()
    for (const timer of mockTimers) {
      if (typeof hostWindow?.clearTimeout === 'function') {
        hostWindow.clearTimeout(timer as number)
      } else {
        globalThis.clearTimeout(timer)
      }
    }
    mockTimers = []
  }

  function scheduleMockState(state: BrowserOSOnboardingState, delayMs: number) {
    const hostWindow = getHostWindow()
    const timer: ReturnType<typeof setTimeout> | number =
      typeof hostWindow?.setTimeout === 'function'
        ? hostWindow.setTimeout(() => emitMockState(state), delayMs)
        : globalThis.setTimeout(() => emitMockState(state), delayMs)
    mockTimers.push(timer)
  }

  function updateState(state: BrowserOSOnboardingState) {
    // Older native snapshots omit setupState. Keep the local handoff visible
    // without changing importer status/error or requiring both releases at once.
    const setupState = state.setupState ?? currentState?.setupState
    currentState = { ...state, ...(setupState ? { setupState } : {}) }
    if (currentState.setupState && currentState.setupState !== 'idle') {
      completionRequested = true
    }
    receiver?.(currentState)
  }

  function requestSetup(message: BrowserOSOnboardingMessage) {
    const state = currentState ?? {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'idle',
      sources: [],
    }
    // Latch and notify before chrome.send: native can reply synchronously, and
    // its failure must win over optimistic preparing. Navigation belongs to
    // Chromium after extension readiness, even when setupState becomes ready.
    updateState({ ...state, setupState: 'preparing' })
    if (chromeBridge) {
      chromeBridge.send(message)
      return
    }
    if (options.mockSetupResult && options.mockSetupResult !== 'preparing') {
      updateState({ ...state, setupState: options.mockSetupResult })
    }
  }

  function emitMockImport(request: BrowserOSStartImportRequest) {
    clearMockTimers()
    const items = recommendedItemsFor(request)
    const source = mockSourceFor(request.sourceId)
    const sourceName = sourceDisplayNameFor(request.sourceId, source)
    const started = createState(
      'importing',
      {
        currentItem: items[0],
        currentSourceId: request.sourceId,
        currentSourceName: sourceName,
        completedItems: [],
        totalItems: items.length,
        completedSources: 0,
        totalSources: 1,
      },
      [
        {
          sourceId: request.sourceId,
          displayName: sourceName,
          status: 'importing',
        },
      ],
      false,
    )
    const halfway = createState(
      'importing',
      {
        currentItem: items[1],
        currentSourceId: request.sourceId,
        currentSourceName: sourceName,
        completedItems: items.slice(0, 1),
        totalItems: items.length,
        completedSources: 0,
        totalSources: 1,
      },
      [
        {
          sourceId: request.sourceId,
          displayName: sourceName,
          status: 'importing',
        },
      ],
      false,
    )
    const succeeded = createState(
      'succeeded',
      {
        completedItems: items,
        totalItems: items.length,
        completedSources: 1,
        totalSources: 1,
      },
      [
        {
          sourceId: request.sourceId,
          displayName: sourceName,
          status: 'succeeded',
        },
      ],
      false,
    )

    emitMockState(started)
    if (mockIsSync) {
      emitMockState(halfway)
      emitMockState(succeeded)
      return
    }
    scheduleMockState(halfway, MOCK_PROGRESS_DELAY_MS)
    scheduleMockState(succeeded, MOCK_SUCCESS_DELAY_MS)
  }

  function emitMockCombine(request: BrowserOSStartBatchImportRequest) {
    clearMockTimers()
    const snapshots = buildMockCombineSnapshots(request)
    const first = snapshots[0]
    if (!first) return
    emitMockState(first)
    if (mockIsSync) {
      for (let i = 1; i < snapshots.length; i += 1) {
        emitMockState(snapshots[i])
      }
      return
    }
    for (let i = 1; i < snapshots.length; i += 1) {
      scheduleMockState(snapshots[i], MOCK_PROGRESS_DELAY_MS * i)
    }
  }

  function emitMockCancel() {
    clearMockTimers()
    if (!currentState) return
    if (hasBatchResults(currentState) && currentState.results) {
      const settledResults: BrowserOSImportSourceResult[] =
        currentState.results.map((result) => {
          if (result.status !== 'importing' && result.status !== 'queued') {
            return result
          }
          const items = (result.items ?? []).map((item) =>
            item.status === 'pending' || item.status === 'importing'
              ? { ...item, status: 'cancelled' as const }
              : item,
          )
          const anySucceeded = items.some((item) => item.status === 'succeeded')
          return {
            ...result,
            status: anySucceeded ? 'partial' : 'cancelled',
            items,
          }
        })
      const anyRowSucceeded = settledResults.some(
        (result) =>
          result.status === 'succeeded' || result.status === 'partial',
      )
      const keptAnything = settledResults.some((result) =>
        Boolean(result.destination?.retained),
      )
      emitMockState(
        createState(
          anyRowSucceeded ? 'partial' : 'cancelled',
          {
            completedItems: [],
            totalItems: 0,
            completedSources: settledResults.length,
            totalSources: settledResults.length,
          },
          settledResults,
          !keptAnything && !completionRequested,
        ),
      )
      return
    }
    emitMockState(
      createState(
        'cancelled',
        currentState.progress,
        currentState.results?.map((result) => ({
          ...result,
          status: 'cancelled',
        })),
        !completionRequested,
      ),
    )
  }

  return {
    isMock,
    cancelImport() {
      if (currentState?.status !== 'importing') return
      if (!isMock) {
        chromeBridge.send(BrowserOSOnboardingMessage.CANCEL_IMPORT)
        return
      }
      emitMockCancel()
    },
    complete() {
      if (completionRequested) return
      requestSetup(BrowserOSOnboardingMessage.COMPLETE)
    },
    retryImport() {
      if (currentState?.status === 'importing') return
      if (completionRequested) return
      if (!currentState || !hasBatchResults(currentState)) return
      if (!isMock) {
        updateState({
          ...currentState,
          status: 'importing',
          error: undefined,
          canStartBatch: false,
        })
        chromeBridge.send(BrowserOSOnboardingMessage.RETRY_IMPORT)
        return
      }
      emitMockState(currentState)
    },
    retrySetup() {
      // Import failure cannot enable this action. A pending retry consumes the
      // setup failure immediately, so rapid repeated clicks send only once.
      if (currentState?.setupState !== 'failed') return
      requestSetup(BrowserOSOnboardingMessage.RETRY_SETUP)
    },
    pageReady() {
      if (!isMock) {
        chromeBridge.send(BrowserOSOnboardingMessage.PAGE_READY)
        return
      }
      clearMockTimers()
      emitMockState(createState('detecting'))
      if (mockIsSync) {
        emitMockState(createState('ready'))
        return
      }
      scheduleMockState(createState('ready'), MOCK_READY_DELAY_MS)
    },
    refreshSources() {
      if (!isMock) {
        chromeBridge.send(BrowserOSOnboardingMessage.REFRESH_SOURCES)
        return
      }
      clearMockTimers()
      emitMockState(createState('detecting'))
      if (mockIsSync) {
        emitMockState(createState('ready'))
        return
      }
      scheduleMockState(createState('ready'), MOCK_READY_DELAY_MS)
    },
    registerReceiver(receiveState) {
      const hostWindow = getHostWindow()
      if (!hostWindow) return () => undefined
      const previousClient = hostWindow.browserosOnboarding
      const previousReceiver = receiver
      receiver = receiveState
      const client = { receiveState: updateState }
      hostWindow.browserosOnboarding = client
      // Effect reattachment (including StrictMode) must not lose a synchronous
      // pageReady snapshot or issue another completion request.
      if (currentState) receiveState(currentState)
      return () => {
        if (hostWindow.browserosOnboarding !== client) return
        receiver = previousReceiver
        if (previousClient) {
          hostWindow.browserosOnboarding = previousClient
          return
        }
        delete hostWindow.browserosOnboarding
      }
    },
    startCombine(request) {
      if (request.entries.length < 2) return
      if (currentState?.status === 'importing') return
      if (completionRequested) return
      if (!isMock) {
        const sources = currentState?.sources ?? []
        const profileName = currentState?.currentProfile?.name ?? ''
        const results: BrowserOSImportSourceResult[] = request.entries.map(
          (entry) => {
            const source = sources.find((s) => s.id === entry.sourceId)
            return {
              sourceId: entry.sourceId,
              displayName: source?.displayName ?? entry.sourceId,
              status: 'queued',
              destination: {
                kind: 'current',
                profileName,
                retained: false,
              },
              items: entry.items.map((item) => ({
                item,
                status: 'pending',
              })),
            }
          },
        )
        // Publish before chrome.send so both UIs lock at once and a synchronous
        // native refusal replaces the optimistic snapshot on the same click.
        updateState({
          apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
          ...currentState,
          status: 'importing',
          sources,
          error: undefined,
          canStartBatch: false,
          progress: {
            completedItems: [],
            totalItems: request.entries.reduce(
              (sum, entry) => sum + entry.items.length,
              0,
            ),
            completedSources: 0,
            totalSources: request.entries.length,
          },
          results,
        })
        chromeBridge.send(BrowserOSOnboardingMessage.START_BATCH_IMPORT, [
          request,
        ])
        return
      }
      emitMockCombine(request)
    },
    startImport(request) {
      if (request.items && request.items.length === 0) return
      if (currentState?.status === 'importing') return
      if (!isMock) {
        const source = currentState?.sources.find(
          (source) => source.id === request.sourceId,
        )
        // Publish before chrome.send: this locks Copy/Skip during the native
        // handoff and prevents duplicate submissions. Native failures replace
        // this snapshot and permit retry, including synchronous replies.
        // Keep send on the click stack: Chromium requires recent interaction.
        updateState({
          apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
          ...currentState,
          status: 'importing',
          sources: currentState?.sources ?? [],
          error: undefined,
          progress: {
            currentSourceId: request.sourceId,
            currentSourceName: source?.displayName,
            completedItems: [],
            totalItems:
              request.items?.length ?? source?.recommendedItems.length ?? 0,
          },
          results: [],
        })
        chromeBridge.send(BrowserOSOnboardingMessage.START_IMPORT, [request])
        return
      }
      emitMockImport(request)
    },
  }
}
