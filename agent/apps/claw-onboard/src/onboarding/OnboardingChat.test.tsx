import { describe, expect, it } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { MemoryRouter } from 'react-router'
import { ChatThread } from './components/ChatThread'
import { flightSceneFrameAt } from './components/FlightScene'
import { ReplyDock } from './components/ReplyDock'
import { SYNTHETIC_ONBOARDING_SOURCES } from './import-session/adapters-mock'
import {
  createFakeClock,
  createFakeTransport,
} from './import-session/adapters-testing'
import {
  createSessionModel,
  projectOnboardingView,
  reduceSessionModel,
} from './import-session/model'
import { policyForProduct } from './import-session/policy'
import { createOnboardingSession } from './import-session/session'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportSource,
  type BrowserOSOnboardingState,
} from './import-session/wire'
import { OnboardingChat, startImportFromClick } from './OnboardingChat'
import {
  buildOnboardingChat,
  type OnboardingChat as Chat,
  type ChatNarrative,
  initialChatNarrative,
} from './onboarding-chat'
import { revealPlan } from './use-chat-reveal'

const [SOURCE_A, SOURCE_B, SOURCE_C, SOURCE_D] = SYNTHETIC_ONBOARDING_SOURCES
const CLAW_POLICY = policyForProduct('claw-onboard')
const CHROME_A: BrowserOSImportSource = {
  ...SOURCE_A,
  supportedItems: [
    'history',
    'bookmarks',
    'cookies',
    'passwords',
    'searchEngines',
    'autofill',
    'extensions',
  ],
  recommendedItems: [
    'history',
    'bookmarks',
    'cookies',
    'passwords',
    'autofill',
  ],
}
const ALL_CAPABILITIES = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
] as const

function renderThread(chat: Chat): string {
  const revealed = new Set(
    chat.turns.flatMap((turn) => turn.bubbles.map((bubble) => bubble.id)),
  )
  return renderToStaticMarkup(
    <ChatThread
      turns={chat.turns}
      reveal={{ revealed, typingTurnId: null, settled: true }}
      onToggleSource={() => undefined}
      onConfirmManaged={() => undefined}
      onDismissManaged={() => undefined}
      onToggleItem={() => undefined}
      onSetDestination={() => undefined}
      onToggleRetrySource={() => undefined}
    />,
  )
}

function renderDock(chat: Chat): string {
  return renderToStaticMarkup(
    <ReplyDock
      items={chat.dock}
      visible
      onAction={() => undefined}
      onPickSource={() => undefined}
    />,
  )
}

function buildOldNative(
  overrides: Partial<BrowserOSOnboardingState>,
  narrative: ChatNarrative,
  submit = false,
): Chat {
  let model = createSessionModel(CLAW_POLICY, 'mac')
  model = reduceSessionModel(model, {
    type: 'snapshotReceived',
    state: {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready',
      sources: [CHROME_A],
      ...overrides,
    },
  })
  if (submit) {
    model = reduceSessionModel(model, {
      type: 'intent',
      intent: { type: 'submitImport' },
    })
  }
  return buildOnboardingChat(projectOnboardingView(model), narrative)
}

function stripTags(html: string): string {
  return html.replace(/<[^>]+>/g, ' ')
}

describe('OnboardingChat page', () => {
  it('opens with the progress strip and neo typing before the first line', () => {
    const html = renderToStaticMarkup(
      <MemoryRouter>
        <OnboardingChat />
      </MemoryRouter>,
    )
    expect(html).toContain('aria-label="Onboarding progress"')
    expect(html).toContain('aria-valuenow="1"')
    expect(html).toContain('<main')
    // Nothing lands before the reveal timers run, so no reply is clickable yet.
    expect(html).not.toContain('Set me up')
  })
})

describe('ChatThread', () => {
  it('renders the Hi turn with the hero line and the flight scene', () => {
    const html = renderThread(buildOldNative({}, initialChatNarrative))
    expect(html).toContain('Hi, I’m BrowserOS')
    expect(html).toContain('>neo</em>')
    expect(html).toContain('I’m the browser your AI uses.')
    expect(html).toContain('google.com/travel/flights')
    // The card shows Claude Code in a terminal (owner, round 9).
    expect(html).toContain('Claude Code')
    expect(html).toContain(
      'Use neo, find me the cheapest one-way flight to NYC next Friday on Google Flights.',
    )
    expect(html).toContain('Cheapest is $142, nonstop, Fri 7:05 am.')
  })

  it('renders the chips as toggle buttons from the source', () => {
    const html = renderThread(buildOldNative({}, { step: 'logins' }))
    expect(html).toContain('I’ll bring these from Chrome:')
    expect(html).toContain('aria-pressed="true"')
    expect(html).toContain('Signed-in sites')
    expect(html).toMatch(/aria-pressed="false"[^>]*>.*Extensions/)
  })

  it('draws the Keychain heads-up as an inert picture for single-profile macOS Chrome logins', () => {
    const html = renderThread(buildOldNative({}, { step: 'logins' }, true))
    expect(html).toContain('Your Mac will ask for its password.')
    expect(html).toContain('Chrome Safe Storage')
    expect(html).not.toContain('<input')
  })

  it('renders profilePicker with inline managed confirmation and batchReview with Default AI badge and non-sensitive notice', () => {
    const clock = createFakeClock()
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      CLAW_POLICY,
    )
    const unsubscribe = session.subscribe(() => undefined)
    transport.push({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready',
      capabilities: [...ALL_CAPABILITIES],
      platform: 'mac',
      currentProfile: { name: 'Person 1' },
      canStartBatch: true,
      batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
      sources: [CHROME_A, SOURCE_B, SOURCE_C, SOURCE_D],
    })

    // Trigger inline managed confirmation under SOURCE_B.
    session.dispatch({ type: 'toggleSource', sourceId: SOURCE_B.id })
    const managedHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(managedHtml).toContain('Managed')
    expect(managedHtml).toContain(
      'This is a managed profile. Bring it over only if your organization allows it.',
    )
    expect(managedHtml).toContain('Include')
    expect(managedHtml).toContain('Your AI works in this profile (Person 1).')

    // Confirm managed B -> enters multi-profile batchReview.
    session.dispatch({ type: 'confirmManaged', sourceId: SOURCE_B.id })
    const reviewHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(reviewHtml).toContain('Your AI works in this one')
    expect(reviewHtml).toContain('Use for AI')
    expect(reviewHtml).toContain(
      'Other profiles stay separate. Your AI uses the first profile unless profile choice is on.',
    )
    expect(reviewHtml).toContain(
      'Multi-profile import copies bookmarks and history only.',
    )
    expect(reviewHtml).toContain('Bookmarks')
    expect(reviewHtml).toContain('History')
    expect(reviewHtml).not.toContain('Chrome Safe Storage')
    expect(stripTags(reviewHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )

    // Submit batch -> renders batchProgress with zero Keychain preview.
    session.dispatch({ type: 'submitImport' })
    const progressHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(progressHtml).toContain('Bringing profiles over… Profile 1 of 2')
    expect(progressHtml).toContain('Importing…')
    expect(progressHtml).toContain('Waiting')
    expect(progressHtml).not.toContain('Chrome Safe Storage')
    expect(stripTags(progressHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )

    // Partial failure + cancellation -> renders batchSummary with truthful items, reasons, subset retry checkboxes, batch notice, and Scenario 17 note.
    transport.push({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'partial',
      capabilities: [...ALL_CAPABILITIES],
      platform: 'mac',
      currentProfile: { name: 'Person 1' },
      canStartBatch: false,
      batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
      sources: [CHROME_A, SOURCE_B, SOURCE_C, SOURCE_D],
      results: [
        {
          sourceId: CHROME_A.id,
          displayName: CHROME_A.displayName,
          status: 'succeeded',
          destination: { kind: 'current', profileName: 'Personal' },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 5 },
            { item: 'bookmarks', status: 'empty', importedCount: 0 },
          ],
        },
        {
          sourceId: SOURCE_B.id,
          displayName: SOURCE_B.displayName,
          status: 'partial',
          destination: { kind: 'new', profileName: 'Work' },
          items: [
            { item: 'history', status: 'failed', reason: 'source_unreadable' },
            { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
          ],
        },
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'cancelled',
          destination: { kind: 'new', profileName: 'Work 2' },
          items: [
            { item: 'history', status: 'cancelled' },
            { item: 'bookmarks', status: 'cancelled' },
          ],
        },
      ],
    })
    const summaryHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(summaryHtml).toContain(
      'Import stopped. Some items were brought over.',
    )
    expect(summaryHtml).toContain('Copied: History')
    expect(summaryHtml).toContain('Nothing saved: Bookmarks')
    expect(summaryHtml).toContain(
      'Could not read this browser data file. Close the source browser and try again.',
    )
    expect(summaryHtml).toContain('Include Work in retry')
    expect(summaryHtml).toContain(
      'Multi-profile import copies bookmarks and history only.',
    )
    expect(summaryHtml).toContain(
      'Other profiles stay separate in the profile menu. Your AI uses the first profile unless profile choice is on. The profile picker may appear on a new launch, and you can turn it off there.',
    )
    expect(stripTags(summaryHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )
    unsubscribe()
  })

  it('renders binding r4 retained/unretained summary rows and 008.msg destination creation failures without jargon', () => {
    const buildBatchHtml = (state: BrowserOSOnboardingState) => {
      let model = createSessionModel(CLAW_POLICY, 'mac')
      model = reduceSessionModel(model, { type: 'snapshotReceived', state })
      return renderThread(
        buildOnboardingChat(projectOnboardingView(model), { step: 'logins' }),
      )
    }

    const base: BrowserOSOnboardingState = {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'succeeded',
      capabilities: [...ALL_CAPABILITIES],
      platform: 'mac',
      currentProfile: { name: 'Person 1' },
      canStartBatch: true,
      batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
      sources: [CHROME_A, SOURCE_B, SOURCE_C, SOURCE_D],
    }

    const emptyNewHtml = buildBatchHtml({
      ...base,
      status: 'succeeded',
      results: [
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'succeeded',
          destination: { kind: 'new', profileName: 'Work', retained: false },
          items: [
            { item: 'history', status: 'empty', importedCount: 0 },
            { item: 'bookmarks', status: 'empty', importedCount: 0 },
          ],
        },
      ],
    })
    expect(emptyNewHtml).toContain(
      'Nothing saved in this profile to bring over.',
    )
    expect(emptyNewHtml).toContain('No profile was created.')
    expect(emptyNewHtml).toContain('Not created')
    expect(emptyNewHtml).not.toContain('profile picker may appear')

    const retainedCancelledHtml = buildBatchHtml({
      ...base,
      status: 'cancelled',
      canStartBatch: false,
      results: [
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'cancelled',
          destination: { kind: 'new', profileName: 'Work', retained: true },
          items: [
            { item: 'history', status: 'cancelled', importedCount: 12 },
            { item: 'bookmarks', status: 'cancelled', importedCount: 0 },
          ],
        },
      ],
    })
    expect(retainedCancelledHtml).toContain(
      'Import stopped. Some data was kept.',
    )
    expect(retainedCancelledHtml).toContain(
      'Did not finish. Some data was kept: History (12).',
    )
    expect(retainedCancelledHtml).toContain('Cancelled: Bookmarks')
    expect(retainedCancelledHtml).toContain('New profile')
    expect(retainedCancelledHtml).not.toContain('No profile was created.')

    const destinationFailuresHtml = buildBatchHtml({
      ...base,
      status: 'failed',
      error: {
        code: 'import_failed',
        message: 'Could not create destination profiles.',
      },
      results: [
        {
          sourceId: SOURCE_B.id,
          displayName: SOURCE_B.displayName,
          status: 'failed',
          destination: { kind: 'new', profileName: 'Work', retained: false },
          error: {
            code: 'profile_creation_not_allowed',
            message:
              'Your organization policy does not allow creating new browser profiles.',
          },
          items: [
            {
              item: 'history',
              status: 'failed',
              reason: 'destination_unavailable',
              importedCount: 0,
            },
          ],
        },
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'failed',
          destination: { kind: 'new', profileName: 'Work 2', retained: false },
          error: {
            code: 'import_failed',
            message: 'Could not create a destination profile for this import.',
          },
          items: [
            {
              item: 'history',
              status: 'failed',
              reason: 'destination_unavailable',
              importedCount: 0,
            },
          ],
        },
      ],
    })
    expect(destinationFailuresHtml).toContain(
      'Your organization policy does not allow creating new browser profiles.',
    )
    expect(destinationFailuresHtml).toContain(
      'Could not create a destination profile for this import.',
    )
    expect(destinationFailuresHtml).toContain('No profile was created.')
    expect(destinationFailuresHtml).toContain('Not created')

    const partialRetainedCancelledHtml = buildBatchHtml({
      ...base,
      status: 'partial',
      canStartBatch: false,
      results: [
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'partial',
          destination: { kind: 'new', profileName: 'Work', retained: true },
          items: [
            { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
            { item: 'history', status: 'cancelled', importedCount: 4 },
          ],
        },
      ],
    })
    expect(partialRetainedCancelledHtml).toContain('Copied: Bookmarks')
    expect(partialRetainedCancelledHtml).toContain(
      'History: Did not finish (4 kept).',
    )

    for (const html of [
      emptyNewHtml,
      retainedCancelledHtml,
      destinationFailuresHtml,
      partialRetainedCancelledHtml,
    ]) {
      expect(stripTags(html)).not.toMatch(
        /\b(MCP|server|endpoint|terminal|config)\b/i,
      )
    }

    // Hydrated failed single C renders confirmation prompt without jargon, then opens visible picker on editSelection.
    let reloadedModel = createSessionModel(CLAW_POLICY, 'mac')
    reloadedModel = reduceSessionModel(reloadedModel, {
      type: 'snapshotReceived',
      state: {
        ...base,
        sources: [SOURCE_A, SOURCE_B, SOURCE_C],
        status: 'failed',
        error: { code: 'import_cancelled', message: 'Import was cancelled.' },
        results: [
          {
            sourceId: SOURCE_C.id,
            displayName: SOURCE_C.displayName,
            status: 'failed',
          },
        ],
      },
    })
    const reloadedChat = buildOnboardingChat(
      projectOnboardingView(reloadedModel),
      initialChatNarrative,
    )
    const reloadedHtml = renderThread(reloadedChat)
    expect(reloadedHtml).toContain(
      'Pick your profile and what to bring over before trying again.',
    )
    expect(renderDock(reloadedChat)).toContain('Review and try again')
    expect(stripTags(reloadedHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )
  })

  it('displays inline rejection beside retained batch results for partial (A/B/C/D nothing_to_retry), cancelled, and failed summaries without jargon and clears on accepted action', () => {
    const clock = createFakeClock()
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      CLAW_POLICY,
    )
    const unsub = session.subscribe(() => undefined)
    const batchBase: Omit<BrowserOSOnboardingState, 'status'> = {
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      capabilities: [...ALL_CAPABILITIES],
      platform: 'mac',
      currentProfile: { name: 'Person 1' },
      canStartBatch: false,
      batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
      sources: [SOURCE_A, SOURCE_B, SOURCE_C, SOURCE_D],
    }

    // Exact BOSP-5 case: synthetic A/B/C/D partial (D corrupt history) + RETRY_IMPORT [A] -> nothing_to_retry.
    transport.push({
      ...batchBase,
      status: 'partial',
      error: {
        code: 'nothing_to_retry',
        message: 'No retryable items remain for the selected profile.',
      },
      results: [
        {
          sourceId: SOURCE_A.id,
          displayName: SOURCE_A.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Personal',
            retained: true,
          },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 5 },
            { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
          ],
        },
        {
          sourceId: SOURCE_B.id,
          displayName: SOURCE_B.displayName,
          status: 'succeeded',
          destination: { kind: 'new', profileName: 'Work', retained: true },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 4 },
            { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
          ],
        },
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'succeeded',
          destination: { kind: 'new', profileName: 'Work 2', retained: true },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 6 },
            { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
          ],
        },
        {
          sourceId: SOURCE_D.id,
          displayName: SOURCE_D.displayName,
          status: 'partial',
          destination: { kind: 'new', profileName: 'Side', retained: true },
          items: [
            {
              item: 'history',
              status: 'failed',
              reason: 'source_unreadable',
              importedCount: 0,
            },
            { item: 'bookmarks', status: 'succeeded', importedCount: 4 },
          ],
        },
      ],
    })

    const partialChat = buildOnboardingChat(session.getView(), {
      step: 'logins',
    })
    const partialHtml = renderThread(partialChat)
    expect(partialHtml).toContain('role="alert"')
    expect(partialHtml).toContain(
      'No retryable items remain for the selected profile.',
    )
    expect(partialHtml).toContain('Personal')
    expect(partialHtml).toContain('Work 2')
    expect(partialHtml).toContain('Side')
    expect(partialHtml).toContain('Copied: Bookmarks')
    expect(renderDock(partialChat)).toContain('Retry failed')
    expect(stripTags(partialHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )

    // Accepted retry targets only [D] and clears stale rejection immediately.
    transport.clearSent()
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      { kind: 'RETRY_IMPORT', request: { sourceIds: [SOURCE_D.id] } },
    ])
    const afterRetryHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(afterRetryHtml).not.toContain('role="alert"')

    // Cancelled batch summary + rejected retry renders inline alert and clears on editSelection.
    transport.push({
      ...batchBase,
      status: 'cancelled',
      canStartBatch: true,
      error: {
        code: 'user_interaction_required',
        message: 'Click Retry failed to try again.',
      },
      results: [
        {
          sourceId: SOURCE_C.id,
          displayName: SOURCE_C.displayName,
          status: 'cancelled',
          destination: { kind: 'new', profileName: 'Work', retained: false },
          items: [{ item: 'history', status: 'cancelled', importedCount: 0 }],
        },
      ],
    })
    const cancelledHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(cancelledHtml).toContain('role="alert"')
    expect(cancelledHtml).toContain('Click Retry failed to try again.')
    expect(cancelledHtml).toContain('No profile was created.')
    expect(stripTags(cancelledHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )
    expect(session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    expect(
      renderThread(buildOnboardingChat(session.getView(), { step: 'logins' })),
    ).not.toContain('role="alert"')

    // Applicable failed batch summary + nothing_to_retry renders inline alert alongside retained data and clears on complete.
    transport.push({
      ...batchBase,
      status: 'failed',
      canStartBatch: false,
      error: {
        code: 'nothing_to_retry',
        message: 'Nothing left to retry for this batch.',
      },
      results: [
        {
          sourceId: SOURCE_D.id,
          displayName: SOURCE_D.displayName,
          status: 'failed',
          destination: { kind: 'new', profileName: 'Side', retained: true },
          items: [
            {
              item: 'history',
              status: 'failed',
              reason: 'internal_error',
              importedCount: 5,
            },
          ],
        },
      ],
    })
    const failedHtml = renderThread(
      buildOnboardingChat(session.getView(), { step: 'logins' }),
    )
    expect(failedHtml).toContain('role="alert"')
    expect(failedHtml).toContain('Nothing left to retry for this batch.')
    expect(failedHtml).toContain(
      'Did not finish. Some data was kept: History (5).',
    )
    expect(stripTags(failedHtml)).not.toMatch(
      /\b(MCP|server|endpoint|terminal|config)\b/i,
    )
    expect(session.dispatch({ type: 'complete' })).toEqual({ ok: true })
    expect(
      renderThread(buildOnboardingChat(session.getView(), { step: 'logins' })),
    ).not.toContain('role="alert"')
    unsub()
  })
})

describe('ReplyDock', () => {
  const logins: ChatNarrative = { step: 'logins' }

  it('shows one profile as a plain chip with its display name and no chevron', () => {
    const html = renderDock(buildOldNative({}, logins))
    expect(html).toContain(CHROME_A.displayName)
    expect(html).not.toContain('aria-haspopup')
    expect(html).toContain('Bring my logins')
  })

  it('carries the full display name as a tooltip on the chip and makes it a picker for several sources in P-old-native', () => {
    const html = renderDock(
      buildOldNative({ sources: [CHROME_A, SOURCE_B, SOURCE_C] }, logins),
    )
    expect(html).toContain(`title="${CHROME_A.displayName}"`)
    expect(html).toContain('aria-haspopup="listbox"')
    expect(html).toContain('aria-expanded="false"')
  })

  it('renders disabled Cancelling… secondary button cleanly', () => {
    const html = renderToStaticMarkup(
      <ReplyDock
        items={[
          {
            kind: 'secondary',
            label: 'Cancelling…',
            action: 'cancelImport',
            disabled: true,
          },
        ]}
        visible
        onAction={() => undefined}
        onPickSource={() => undefined}
      />,
    )
    expect(html).toContain('Cancelling…')
    expect(html).toContain('disabled')
  })

  it('renders nothing until the thread has settled', () => {
    const html = renderToStaticMarkup(
      <ReplyDock
        items={buildOldNative({}, initialChatNarrative).dock}
        visible={false}
        onAction={() => undefined}
        onPickSource={() => undefined}
      />,
    )
    expect(html).not.toContain('Set me up')
  })
})

describe('flightSceneFrameAt', () => {
  it('asks, works through the rows, then tags the cheapest flight', () => {
    expect(flightSceneFrameAt(0)).toMatchObject({
      asked: false,
      status: 'idle',
    })
    expect(flightSceneFrameAt(3000)).toMatchObject({
      asked: true,
      status: 'working',
      ring: 0,
      checked: 1,
    })
    expect(flightSceneFrameAt(6100)).toMatchObject({ ring: 2, tagged: true })
    expect(flightSceneFrameAt(7000)).toMatchObject({
      status: 'done',
      ring: -1,
      checked: 5,
    })
  })

  it('stops the working counter when the answer lands', () => {
    expect(flightSceneFrameAt(6800).seconds).toBe(6)
    expect(flightSceneFrameAt(9800).seconds).toBe(6)
  })
})

describe('the import click', () => {
  it('commits optimistic state via flushSync strictly before transport.send runs on the same stack', () => {
    const calls: string[] = []
    const clock = createFakeClock()
    const transport = createFakeTransport({
      onSend(command) {
        calls.push(`send:${command.kind}`)
      },
    })
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      CLAW_POLICY,
    )
    const unsubscribe = session.subscribe(() => {
      const view = session.getView()
      if (view.run?.status === 'importing') {
        calls.push(
          `listener:importing:keychain=${String(view.run.keychainNotice.required)}`,
        )
      }
    })

    transport.push({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'ready',
      sources: [CHROME_A],
    })
    calls.length = 0

    const result = startImportFromClick(
      session,
      { type: 'submitImport' },
      (commit) => {
        calls.push('flush:start')
        commit()
        calls.push('flush:end')
      },
    )

    expect(result).toEqual({ ok: true })
    expect(calls).toEqual([
      'flush:start',
      'listener:importing:keychain=true',
      'flush:end',
      'send:START_IMPORT',
    ])
    unsubscribe()
  })
})

describe('revealPlan', () => {
  const turns = buildOldNative({}, { step: 'logins' }, true).turns
  const typedBeforeClick = new Set(
    turns
      .flatMap((turn) => turn.bubbles.map((bubble) => bubble.id))
      .filter(
        (id) => !id.startsWith('you-import') && !id.startsWith('import-'),
      ),
  )

  it('shows the reply and the heads-up in the render that adds them', () => {
    const { shown, next } = revealPlan(turns, typedBeforeClick, false)
    expect(shown.has('you-import')).toBe(true)
    expect(shown.has('import-keychain')).toBe(true)
    expect(next?.id).toBe('import-progress')
  })

  it('holds instant bubbles behind one still being typed', () => {
    const { shown, next } = revealPlan(turns, new Set(['hi-hero']), false)
    expect(next?.id).toBe('hi-line')
    expect(shown.has('you-start')).toBe(false)
    expect(shown.has('import-keychain')).toBe(false)
  })

  it('shows reload-hydrated instant bubbles immediately with zero typing delay', () => {
    const clock = createFakeClock()
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock, fallbackPlatform: 'mac' },
      CLAW_POLICY,
    )
    const unsubscribe = session.subscribe(() => undefined)
    transport.push({
      apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
      status: 'importing',
      capabilities: [...ALL_CAPABILITIES],
      platform: 'mac',
      currentProfile: { name: 'Person 1' },
      canStartBatch: false,
      batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
      sources: [SOURCE_A, SOURCE_B],
      results: [
        {
          sourceId: SOURCE_A.id,
          displayName: SOURCE_A.displayName,
          status: 'importing',
          destination: { kind: 'current', profileName: 'Personal' },
          items: [{ item: 'history', status: 'importing' }],
        },
        {
          sourceId: SOURCE_B.id,
          displayName: SOURCE_B.displayName,
          status: 'queued',
          destination: { kind: 'new', profileName: 'Work' },
          items: [{ item: 'history', status: 'pending' }],
        },
      ],
    })
    const hydrated = buildOnboardingChat(
      session.getView(),
      initialChatNarrative,
    )
    const { shown, next } = revealPlan(hydrated.turns, new Set(), false)
    expect(next).toBeNull()
    expect(shown.has('import-batch-progress')).toBe(true)
    expect(shown.size).toBe(
      hydrated.turns.flatMap((turn) => turn.bubbles).length,
    )
    unsubscribe()
  })

  it('shows everything at once with reduced motion', () => {
    const { shown, next } = revealPlan(turns, new Set(), true)
    expect(next).toBeNull()
    expect(shown.size).toBe(turns.flatMap((turn) => turn.bubbles).length)
  })
})
