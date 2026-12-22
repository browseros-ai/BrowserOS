import { afterEach, describe, expect, it } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportSourceResult,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
} from './browseros-onboarding-api'
import {
  type BrowserOSOnboardingBridge,
  createBrowserOSOnboardingBridge,
} from './browseros-onboarding-bridge'
import { ChatThread } from './components/ChatThread'
import { ReplyDock } from './components/ReplyDock'
import {
  COMBINE_ITEM_LINE_TEXT,
  COMBINE_ITEMS,
  type CombineItem,
  type CombineMemory,
  combineSupportFor,
  planCombine,
  readCombineRejection,
  readCombineRun,
  rememberCombine,
} from './import-combine'
import type { ClientPlatform } from './import-selection'
import {
  handleChatAction,
  handleToggleChatItem,
  shouldAutoContinueImport,
} from './OnboardingChat'
import {
  buildOnboardingChat,
  type ChatAction,
  type ChatBubble,
  type ChatChoices,
  type ChatChoicesEvent,
  chatChoicesReducer,
  chatSource,
  createInitialChatChoices,
  initialChatChoices,
  type OnboardingChat,
} from './onboarding-chat'
import {
  COMBINE_FIXTURE,
  COMBINE_FIXTURE_SCRIPT,
  COMBINE_FIXTURE_SOURCES,
  createFakeNative,
  type FakeNative,
} from './tests/fake-native'

const originalWindow = globalThis.window

function installWindow() {
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {},
  })
}

afterEach(() => {
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: originalWindow,
  })
})

function createMemoryStandIn(): CombineMemory & { map: Map<string, string> } {
  const map = new Map<string, string>()
  return {
    map,
    getItem(key) {
      return map.get(key) ?? null
    },
    setItem(key, value) {
      map.set(key, value)
    },
    removeItem(key) {
      map.delete(key)
    },
  }
}

function renderChatMarkup(chat: OnboardingChat): {
  thread: string
  dock: string
  full: string
} {
  const revealed = new Set(
    chat.turns.flatMap((turn) => turn.bubbles.map((bubble) => bubble.id)),
  )
  const thread = renderToStaticMarkup(
    <ChatThread
      turns={chat.turns}
      reveal={{ revealed, typingTurnId: null, settled: true }}
      onToggleItem={() => undefined}
    />,
  )
  const dock = renderToStaticMarkup(
    <ReplyDock
      items={chat.dock}
      visible
      onAction={() => undefined}
      onPickSource={() => undefined}
    />,
  )
  return { thread, dock, full: `${thread}\n${dock}` }
}

function bubblesOf(chat: OnboardingChat): ChatBubble[] {
  return chat.turns.flatMap((turn) => turn.bubbles)
}

function textsOf(chat: OnboardingChat): string[] {
  return bubblesOf(chat).flatMap((bubble) =>
    'text' in bubble ? [bubble.text] : [],
  )
}

function dockLabelsOf(chat: OnboardingChat): string[] {
  return chat.dock.map((item) =>
    item.kind === 'profile' ? `profile:${item.selectedId}` : item.label,
  )
}

function chipsBubbleOf(chat: OnboardingChat) {
  const found = bubblesOf(chat).find((bubble) => bubble.kind === 'chips')
  if (found?.kind !== 'chips') throw new Error('expected chips bubble')
  return found
}

function combineBubbleOf(chat: OnboardingChat) {
  const found = bubblesOf(chat).find((bubble) => bubble.kind === 'combine')
  if (found?.kind !== 'combine') throw new Error('expected combine bubble')
  return found
}

interface ChatSession {
  readonly state: BrowserOSOnboardingState
  readonly choices: ChatChoices
  readonly bridge: BrowserOSOnboardingBridge
  readonly snapshots: BrowserOSOnboardingState[]
  dispatch(event: ChatChoicesEvent): void
  act(action: ChatAction, label?: string): void
  toggleItem(item: BrowserOSImportItem): void
  enterCombine(): void
  leaveCombine(): void
  toggleSource(sourceId: string): void
  build(): OnboardingChat
  render(): { thread: string; dock: string; full: string }
  reload(options?: { memory?: CombineMemory | null }): ChatSession
  dispose(): void
}

function createChatSession(
  fake: FakeNative,
  options: {
    memory?: CombineMemory | null
    platform?: ClientPlatform
    autoAdopt?: boolean
  } = {},
): ChatSession {
  installWindow()
  const platform = options.platform ?? 'mac'
  const memory = options.memory ?? null
  const autoAdopt = options.autoAdopt ?? true

  let state: BrowserOSOnboardingState = {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'idle',
    sources: [],
  }
  const snapshots: BrowserOSOnboardingState[] = []
  let choices: ChatChoices = createInitialChatChoices(memory)
  let didAdoptRun = false

  function syncMemory() {
    rememberCombine(memory, choices.combine)
  }

  function dispatch(event: ChatChoicesEvent) {
    const prevCombine = choices.combine
    choices = chatChoicesReducer(choices, event)
    if (choices.combine !== prevCombine) {
      syncMemory()
    }
  }

  const bridge = createBrowserOSOnboardingBridge({ chrome: fake.chrome })
  const cleanup = bridge.registerReceiver((nextState) => {
    state = nextState
    snapshots.push(nextState)
    if (autoAdopt && !didAdoptRun) {
      const run = readCombineRun(nextState)
      if (run) {
        didAdoptRun = true
        dispatch({ type: 'adoptRun', run })
      }
    }
  })

  bridge.pageReady()

  const session: ChatSession = {
    get state() {
      return state
    },
    get choices() {
      return choices
    },
    bridge,
    snapshots,
    dispatch,
    act(action, label = action) {
      handleChatAction(
        action,
        label,
        { state, choices, platform },
        bridge,
        dispatch,
      )
    },
    toggleItem(item) {
      handleToggleChatItem(item, { state, choices, platform }, dispatch)
    },
    enterCombine() {
      const preselect = chatSource({ state, choices, platform })?.id ?? null
      dispatch({ type: 'enterCombine', preselect, state })
    },
    leaveCombine() {
      dispatch({ type: 'leaveCombine', state })
    },
    toggleSource(sourceId) {
      dispatch({ type: 'toggleCombineSource', sourceId })
    },
    build() {
      return buildOnboardingChat({ state, choices, platform })
    },
    render() {
      return renderChatMarkup(this.build())
    },
    reload(reloadOptions) {
      cleanup()
      return createChatSession(fake, {
        memory:
          reloadOptions && 'memory' in reloadOptions
            ? reloadOptions.memory
            : memory,
        platform,
        autoAdopt,
      })
    },
    dispose() {
      cleanup()
    },
  }

  return session
}

function makeReadyState(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    sources: COMBINE_FIXTURE_SOURCES,
    capabilities: [
      'cancelImport',
      'combineImport',
      'retryImport',
      'itemOutcomes',
    ],
    currentProfile: { name: 'Profile 1' },
    canStartBatch: true,
    batchLimits: { maxEntries: 8, items: ['bookmarks', 'history'] },
    ...overrides,
  }
}

function assertL10ForbiddenAbsent(
  markup: string,
  forbiddenCounts: string[] = [],
) {
  expect(markup).not.toMatch(/saved logins/i)
  expect(markup).not.toMatch(/Mac login password/i)
  expect(markup).not.toMatch(/Keychain/i)
  expect(markup).not.toMatch(/Copy from/i)
  expect(markup).not.toMatch(/Bring my logins/i)
  expect(markup).not.toMatch(/Your logins are here/i)
  expect(markup).not.toMatch(/Bringing your logins/i)
  expect(markup).not.toMatch(/passwords were imported/i)
  expect(markup).not.toMatch(/passwords copied/i)
  for (const count of forbiddenCounts) {
    expect(markup).not.toContain(count)
  }
}

describe('C1-C7: claw-onboard combine chat behavior', () => {
  it('C1: unsupported snapshots match today with no combine switch; single Chrome source omits switch too', () => {
    const unsupported = makeReadyState({
      capabilities: undefined,
      canStartBatch: undefined,
      batchLimits: undefined,
    })
    const chat = buildOnboardingChat({
      state: unsupported,
      choices: { ...initialChatChoices, step: 'logins' },
      platform: 'mac',
    })
    const profileItem = chat.dock.find((item) => item.kind === 'profile')
    expect(profileItem?.kind).toBe('profile')
    if (profileItem?.kind === 'profile') {
      expect(profileItem.combine).toBeUndefined()
    }
    expect(textsOf(chat)).toContain('Want your AI to use your logins?')
    expect(dockLabelsOf(chat)).toEqual([
      'Not now',
      `profile:${COMBINE_FIXTURE.A.id}`,
      'Bring my logins',
    ])

    // Supported but only one combinable Chrome source -> no combine switch
    const oneChrome = makeReadyState({
      sources: [COMBINE_FIXTURE.A, COMBINE_FIXTURE.E, COMBINE_FIXTURE.F],
    })
    const oneChromeChat = buildOnboardingChat({
      state: oneChrome,
      choices: { ...initialChatChoices, step: 'logins' },
      platform: 'mac',
    })
    const oneProfile = oneChromeChat.dock.find(
      (item) => item.kind === 'profile',
    )
    expect(oneProfile?.kind).toBe('profile')
    if (oneProfile?.kind === 'profile') {
      expect(oneProfile.combine).toBeUndefined()
    }

    // Supported with 2+ Chrome sources -> combine switch attached with active: false
    const supportedChat = buildOnboardingChat({
      state: makeReadyState(),
      choices: { ...initialChatChoices, step: 'logins' },
      platform: 'mac',
    })
    const supportedProfile = supportedChat.dock.find(
      (item) => item.kind === 'profile',
    )
    expect(supportedProfile?.kind).toBe('profile')
    if (supportedProfile?.kind === 'profile') {
      expect(supportedProfile.combine?.active).toBe(false)
      expect(supportedProfile.combine?.options.map((o) => o.id)).toEqual([
        COMBINE_FIXTURE.A.id,
        COMBINE_FIXTURE.B.id,
        COMBINE_FIXTURE.C.id,
        COMBINE_FIXTURE.D.id,
      ])
    }
  })

  it('C2: combine picker, preselect rules, managed question, running, done outcomes, and carried chips', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')

    // Preselect skips managed source B and non-Chrome E
    session.dispatch({ type: 'pickSource', sourceId: COMBINE_FIXTURE.B.id })
    session.enterCombine()
    expect(session.choices.combine?.sourceIds).toEqual([])
    session.leaveCombine()
    session.dispatch({ type: 'pickSource', sourceId: COMBINE_FIXTURE.A.id })

    // Fresh session to check non-managed preselection of A
    const fresh = createChatSession(fake)
    fresh.act('start', 'Set me up')
    fresh.enterCombine()
    expect(fresh.choices.combine?.sourceIds).toEqual([COMBINE_FIXTURE.A.id])

    // Below 2 profiles: disabled button, no bookmarks order sentence, Pick profiles chip
    const pickerOne = fresh.build()
    expect(textsOf(pickerOne)).toContain('Want your Chrome things here?')
    expect(chipsBubbleOf(pickerOne).browser).toBe(
      'the Chrome profiles you pick',
    )
    expect(chipsBubbleOf(pickerOne).chips.map((c) => [c.item, c.on])).toEqual([
      ['bookmarks', true],
      ['history', true],
    ])
    expect(textsOf(pickerOne)).toContain(
      "I'll bring bookmarks and history from each one. Passwords and signed-in sites stay behind, so an account saved in two profiles never gets mixed up.",
    )
    expect(textsOf(pickerOne)).not.toContain(
      "I'll go in the order shown. Bookmarks from the first profile that has any become your bar if it's empty; the rest get a folder per profile.",
    )
    expect(pickerOne.dock.at(-1)).toMatchObject({
      kind: 'primary',
      label: 'Bring them over',
      disabled: true,
    })
    expect(fresh.render().dock).toContain('Pick profiles')
    expect(fresh.render().dock).toContain('aria-haspopup="listbox"')

    // Tick C (bookmarks only) and toggle bookmarks off -> profile-has-nothing notice
    fresh.toggleSource(COMBINE_FIXTURE.C.id)
    const pickerTwo = fresh.build()
    expect(chipsBubbleOf(pickerTwo).browser).toBe('2 Chrome profiles')
    expect(textsOf(pickerTwo)).toContain(
      "I'll go in the order shown. Bookmarks from the first profile that has any become your bar if it's empty; the rest get a folder per profile.",
    )
    expect(fresh.render().dock).toContain('2 Chrome profiles')

    fresh.toggleItem('bookmarks')
    const emptySourcePicker = fresh.build()
    expect(textsOf(emptySourcePicker)).toContain(
      'Work has none of the selected data. Untick it.',
    )
    expect(textsOf(emptySourcePicker)).not.toContain(
      "I'll go in the order shown. Bookmarks from the first profile that has any become your bar if it's empty; the rest get a folder per profile.",
    )
    expect(emptySourcePicker.dock.at(-1)).toMatchObject({ disabled: true })

    // Re-enable bookmarks, untick C, tick managed B -> leave & re-enter preserves ticks
    fresh.toggleItem('bookmarks')
    fresh.toggleSource(COMBINE_FIXTURE.C.id)
    fresh.toggleSource(COMBINE_FIXTURE.B.id)
    fresh.leaveCombine()
    expect(fresh.choices.combine).toBeNull()
    fresh.enterCombine()
    expect(fresh.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.B.id,
    ])

    // Click import -> managed question (singular)
    fresh.act('import', 'Bring them over')
    const managedChat = fresh.build()
    expect(textsOf(managedChat)).toContain(
      'Work is managed by an organization. Bring its bookmarks and history too?',
    )
    expect(chipsBubbleOf(managedChat).editable).toBe(false)
    expect(managedChat.dock).toEqual([
      { kind: 'secondary', label: 'Leave it out', action: 'declineManaged' },
      { kind: 'primary', label: 'Bring it too', action: 'confirmManaged' },
    ])

    // Decline managed unticks B and returns to picker
    fresh.act('declineManaged', 'Leave it out')
    expect(fresh.choices.managedAsk).toBe(false)
    expect(fresh.choices.combine?.sourceIds).toEqual([COMBINE_FIXTURE.A.id])

    // Re-tick B, ask again, confirm managed -> running
    fresh.toggleSource(COMBINE_FIXTURE.B.id)
    fresh.act('import', 'Bring them over')
    expect(fresh.choices.managedAsk).toBe(true)
    fresh.act('confirmManaged', 'Bring it too')

    const runningChat = fresh.build()
    expect(chipsBubbleOf(runningChat).browser).toBe('2 Chrome profiles')
    expect(chipsBubbleOf(runningChat).editable).toBe(false)
    expect(chipsBubbleOf(runningChat).chips.map((c) => [c.item, c.on])).toEqual(
      [
        ['bookmarks', true],
        ['history', true],
      ],
    )
    expect(combineBubbleOf(runningChat).rows).toHaveLength(2)
    expect(bubblesOf(runningChat)).toContainEqual(
      expect.objectContaining({
        kind: 'progress',
        text: 'Bringing them over… profile 1 of 2',
        value: 0,
      }),
    )
    expect(runningChat.dock).toEqual([
      {
        kind: 'secondary',
        label: 'Stop',
        action: 'cancelImport',
        disabled: false,
      },
    ])

    // Finish -> succeeded outcome
    fake.finish()
    const doneChat = fresh.build()
    expect(textsOf(doneChat)).toContain(
      'Done. Bookmarks and history from 2 profiles are here.',
    )
    expect(textsOf(doneChat)).not.toContain('What I already brought stays.')
    expect(textsOf(doneChat)).toContain('Nothing here was removed or replaced.')
    expect(textsOf(doneChat)).toContain(
      "Passwords and signed-in sites weren't copied. After setup, your cockpit shows you how to bring saved passwords in with Password Manager.",
    )
    expect(doneChat.dock).toEqual([
      { kind: 'primary', label: 'Continue', action: 'continue' },
    ])

    // Plural managed question wording
    const twoManagedSources = [
      COMBINE_FIXTURE.B,
      {
        ...COMBINE_FIXTURE.B,
        id: 'src-b2-corp',
        profileLabel: 'Corp',
        profileName: 'Corp',
        displayName: 'Google Chrome - Corp',
      },
    ]
    const pluralChat = buildOnboardingChat({
      state: makeReadyState({ sources: twoManagedSources }),
      choices: {
        ...initialChatChoices,
        step: 'logins',
        combine: {
          sourceIds: [COMBINE_FIXTURE.B.id, 'src-b2-corp'],
          items: null,
        },
        managedAsk: true,
      },
      platform: 'mac',
    })
    expect(textsOf(pluralChat)).toContain(
      'Work and Corp are managed by an organization. Bring their bookmarks and history too?',
    )

    // Bookmarks-only run carries only the Bookmarks chip in the run view
    const bookmarksOnlyRunState = makeReadyState({
      status: 'succeeded',
      canStartBatch: false,
      batchLimits: { maxEntries: 8, items: ['bookmarks'] },
      results: [
        {
          sourceId: COMBINE_FIXTURE.A.id,
          displayName: COMBINE_FIXTURE.A.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: true,
          },
          items: [{ item: 'bookmarks', status: 'succeeded', importedCount: 1 }],
        },
        {
          sourceId: COMBINE_FIXTURE.C.id,
          displayName: COMBINE_FIXTURE.C.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: true,
          },
          items: [{ item: 'bookmarks', status: 'succeeded', importedCount: 1 }],
        },
      ],
    })
    const bookmarksOnlyChat = buildOnboardingChat({
      state: bookmarksOnlyRunState,
      choices: initialChatChoices,
      platform: 'mac',
    })
    expect(chipsBubbleOf(bookmarksOnlyChat).chips).toEqual([
      { item: 'bookmarks', label: 'Bookmarks', optional: false, on: true },
    ])

    // Done outcomes: partial, failed, cancelled
    const outcomeCases: Array<{
      status: 'partial' | 'failed' | 'cancelled'
      headline: string
      retained: boolean
    }> = [
      {
        status: 'partial',
        headline: "Some things didn't come over.",
        retained: true,
      },
      {
        status: 'failed',
        headline: "I couldn't bring them over.",
        retained: false,
      },
      { status: 'cancelled', headline: 'Stopped.', retained: false },
    ]
    for (const c of outcomeCases) {
      const outcomeChat = buildOnboardingChat({
        state: makeReadyState({
          status: c.status,
          canStartBatch: !c.retained,
          results: [
            {
              sourceId: COMBINE_FIXTURE.A.id,
              displayName: COMBINE_FIXTURE.A.displayName,
              status: c.status,
              destination: {
                kind: 'current',
                profileName: 'Profile 1',
                retained: c.retained,
              },
              items: [
                {
                  item: 'bookmarks',
                  status: c.retained ? 'succeeded' : 'failed',
                  importedCount: c.retained ? 1 : 0,
                },
                {
                  item: 'history',
                  status: c.status === 'cancelled' ? 'cancelled' : 'failed',
                  importedCount: 0,
                },
              ],
            },
          ],
        }),
        choices: initialChatChoices,
        platform: 'mac',
      })
      expect(textsOf(outcomeChat)).toContain(c.headline)
      if (c.retained) {
        expect(textsOf(outcomeChat)).toContain('What I already brought stays.')
      } else {
        expect(textsOf(outcomeChat)).not.toContain(
          'What I already brought stays.',
        )
      }
    }

    session.dispose()
    fresh.dispose()
  })

  it('C3: auto-continue never fires for combine runs (including reload) and still fires for single import', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    expect(shouldAutoContinueImport(session.state, session.choices)).toBe(false)

    fake.finish()
    expect(session.state.status).toBe('succeeded')
    expect(shouldAutoContinueImport(session.state, session.choices)).toBe(false)
    // Even if importRequested were forced true, a combine run never auto-continues
    expect(
      shouldAutoContinueImport(session.state, {
        ...session.choices,
        importRequested: true,
      }),
    ).toBe(false)

    // After reload onto succeeded combine run -> still false
    const reloaded = session.reload()
    expect(reloaded.state.status).toBe('succeeded')
    expect(shouldAutoContinueImport(reloaded.state, reloaded.choices)).toBe(
      false,
    )
    reloaded.dispose()

    // Single import succeeded -> auto-continue fires
    const singleFake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const singleSession = createChatSession(singleFake)
    singleSession.act('start', 'Set me up')
    singleSession.act('import', 'Bring my logins')
    expect(
      shouldAutoContinueImport(singleSession.state, singleSession.choices),
    ).toBe(false)
    singleFake.finish()
    expect(singleSession.state.status).toBe('succeeded')
    expect(
      shouldAutoContinueImport(singleSession.state, singleSession.choices),
    ).toBe(true)
    singleSession.dispose()
  })

  it('C4: combine clicks never set importRequested and enterCombine clears it', () => {
    const state = makeReadyState()
    const starting: ChatChoices = {
      ...initialChatChoices,
      step: 'logins',
      importRequested: true,
    }
    const entered = chatChoicesReducer(starting, {
      type: 'enterCombine',
      preselect: COMBINE_FIXTURE.A.id,
      state,
    })
    expect(entered.importRequested).toBe(false)

    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createChatSession(fake)
    session.dispatch({ type: 'start' })
    session.dispatch({ type: 'importRequested' })
    expect(session.choices.importRequested).toBe(true)

    session.enterCombine()
    expect(session.choices.importRequested).toBe(false)

    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.act('import', 'Bring them over')
    expect(session.choices.importRequested).toBe(false)

    session.act('confirmManaged', 'Bring it too')
    expect(session.choices.importRequested).toBe(false)

    fake.finish()
    session.act('retryImport', 'Try again')
    expect(session.choices.importRequested).toBe(false)
    session.dispose()
  })

  it('C5: setup tail after a combine run clears run actions and shows setup/retrySetup', () => {
    const doneState = makeReadyState({
      status: 'partial',
      canStartBatch: false,
      results: [
        {
          sourceId: COMBINE_FIXTURE.A.id,
          displayName: COMBINE_FIXTURE.A.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: true,
          },
          items: [{ item: 'bookmarks', status: 'succeeded', importedCount: 1 }],
        },
        {
          sourceId: COMBINE_FIXTURE.D.id,
          displayName: COMBINE_FIXTURE.D.displayName,
          status: 'failed',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: false,
          },
          items: [
            {
              item: 'history',
              status: 'failed',
              reason: 'source_unreadable',
              importedCount: 0,
            },
          ],
        },
      ],
    })

    // Exit reply alone -> empty dock
    const exited = buildOnboardingChat({
      state: doneState,
      choices: { ...initialChatChoices, step: 'logins', exitReply: 'Continue' },
      platform: 'mac',
    })
    expect(textsOf(exited).at(-1)).toBe('Continue')
    expect(exited.dock).toEqual([])
    expect(exited.progress).toBe(2)

    // setupState: 'preparing' -> setup line, empty dock, progress 3
    const preparing = buildOnboardingChat({
      state: { ...doneState, setupState: 'preparing' },
      choices: { ...initialChatChoices, step: 'logins', exitReply: 'Continue' },
      platform: 'mac',
    })
    expect(preparing.progress).toBe(3)
    expect(textsOf(preparing).at(-1)).toBe('Getting your cockpit ready…')
    expect(preparing.dock).toEqual([])

    // setupState: 'failed' -> retrySetup only, no combine run buttons
    const failed = buildOnboardingChat({
      state: { ...doneState, setupState: 'failed' },
      choices: { ...initialChatChoices, step: 'logins', exitReply: 'Continue' },
      platform: 'mac',
    })
    expect(failed.progress).toBe(3)
    expect(textsOf(failed).at(-1)).toBe(
      'Setup didn’t finish. Let’s try that again.',
    )
    expect(failed.dock).toEqual([
      { kind: 'primary', label: 'Try again', action: 'retrySetup' },
    ])
    const actions = failed.dock.map((d) =>
      d.kind === 'profile' ? 'profile' : d.action,
    )
    expect(actions).not.toContain('retryImport')
    expect(actions).not.toContain('chooseAgain')
    expect(actions).not.toContain('continue')
  })

  it('C6: setup tail after Not now in the combine picker', () => {
    const baseChoices: ChatChoices = {
      ...initialChatChoices,
      step: 'logins',
      combine: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
      exitReply: 'Not now',
    }
    const exited = buildOnboardingChat({
      state: makeReadyState(),
      choices: baseChoices,
      platform: 'mac',
    })
    expect(chipsBubbleOf(exited).editable).toBe(false)
    expect(textsOf(exited).at(-1)).toBe('Not now')
    expect(exited.dock).toEqual([])
    expect(exited.progress).toBe(2)

    const preparing = buildOnboardingChat({
      state: makeReadyState({ setupState: 'preparing' }),
      choices: baseChoices,
      platform: 'mac',
    })
    expect(preparing.progress).toBe(3)
    expect(textsOf(preparing).slice(-2)).toEqual([
      'Not now',
      'Getting your cockpit ready…',
    ])
    expect(preparing.dock).toEqual([])

    const failed = buildOnboardingChat({
      state: makeReadyState({ setupState: 'failed' }),
      choices: baseChoices,
      platform: 'mac',
    })
    expect(failed.progress).toBe(3)
    expect(textsOf(failed).at(-1)).toBe(
      'Setup didn’t finish. Let’s try that again.',
    )
    expect(failed.dock).toEqual([
      { kind: 'primary', label: 'Try again', action: 'retrySetup' },
    ])
  })

  it('C7: reloading onto a run with choices.step === "hi" renders the run view, not the hi dock', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')

    // Reload with autoAdopt disabled to test render before adoptRun runs
    const reloaded = session.reload({ memory: null })
    const preAdoptChat = buildOnboardingChat({
      state: reloaded.state,
      choices: initialChatChoices,
      platform: 'mac',
    })
    expect(preAdoptChat.progress).toBe(2)
    expect(dockLabelsOf(preAdoptChat)).toEqual(['Stop'])
    expect(dockLabelsOf(preAdoptChat)).not.toContain('Set me up')
    expect(dockLabelsOf(preAdoptChat)).not.toContain('Reconnect')
    expect(combineBubbleOf(preAdoptChat).rows).toHaveLength(2)
    reloaded.dispose()
  })
})

describe('L1-L15: login collision and isolation suite', () => {
  it('L1: combining A and B sends only START_BATCH_IMPORT with bookmarks/history and loginItemsRequested === 0', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.act('import', 'Bring them over')
    session.act('confirmManaged', 'Bring it too')
    fake.finish()

    const batchCalls = fake.sent.filter(
      ([msg]) => msg === BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    )
    expect(batchCalls).toHaveLength(1)
    const request = batchCalls[0][1]?.[0] as {
      entries: Array<{ items: string[]; destination: { kind: string } }>
    }
    for (const entry of request.entries) {
      for (const item of entry.items) {
        expect((COMBINE_ITEMS as readonly string[]).includes(item)).toBe(true)
      }
      expect(entry.destination).toEqual({ kind: 'current' })
    }
    expect(fake.loginItemsRequested).toBe(0)
    expect(
      fake.sent.some(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toBe(false)
    session.dispose()
  })

  it('L2: forged batchLimits.items and forged selection.items with passwords/cookies cannot send login items', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.B.id)

    // Attempting to toggle login items in combine mode is ignored
    session.toggleItem('passwords')
    session.toggleItem('cookies')

    // Forge both batchLimits.items and choices.combine.items with passwords and cookies
    const forgedState: BrowserOSOnboardingState = {
      ...session.state,
      batchLimits: {
        maxEntries: 8,
        items: ['bookmarks', 'history', 'passwords', 'cookies'],
      },
    }
    const forgedChoices: ChatChoices = {
      ...session.choices,
      combine: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.B.id],
        items: [
          'bookmarks',
          'history',
          'passwords',
          'cookies',
        ] as unknown as CombineItem[],
      },
    }
    handleChatAction(
      'confirmManaged',
      'Bring it too',
      { state: forgedState, choices: forgedChoices, platform: 'mac' },
      session.bridge,
      session.dispatch,
    )
    fake.finish()

    const batchCalls = fake.sent.filter(
      ([msg]) => msg === BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    )
    expect(batchCalls).toHaveLength(1)
    const request = batchCalls[0][1]?.[0] as {
      entries: Array<{ items: string[] }>
    }
    for (const entry of request.entries) {
      expect(entry.items).toEqual(['bookmarks', 'history'])
    }
    expect(fake.loginItemsRequested).toBe(0)
    expect(
      fake.sent.some(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toBe(false)
    session.dispose()
  })

  it('L3: partial failure then Try again sends only RETRY_IMPORT, never START_IMPORT', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    session.act('retryImport', 'Try again')
    fake.finish()

    expect(
      fake.sent.filter(
        ([msg]) => msg === BrowserOSOnboardingMessage.RETRY_IMPORT,
      ),
    ).toEqual([[BrowserOSOnboardingMessage.RETRY_IMPORT, undefined]])
    expect(
      fake.sent.some(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toBe(false)
    expect(fake.loginItemsRequested).toBe(0)
    session.dispose()
  })

  it('L4: cancel mid-run, then Try again, then Continue sends no START_IMPORT', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.step()
    session.act('cancelImport', 'Stop')
    session.act('retryImport', 'Try again')
    fake.finish()
    session.act('continue', 'Continue')

    expect(fake.sent.map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
      BrowserOSOnboardingMessage.START_BATCH_IMPORT,
      BrowserOSOnboardingMessage.CANCEL_IMPORT,
      BrowserOSOnboardingMessage.RETRY_IMPORT,
      BrowserOSOnboardingMessage.COMPLETE,
    ])
    expect(fake.loginItemsRequested).toBe(0)
    session.dispose()
  })

  it('L5: deselecting down to one profile in combine mode disables submit, sends nothing, shows no login chips', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.toggleSource(COMBINE_FIXTURE.D.id) // back down to 1 (A only)

    const combineSelection = session.choices.combine
    expect(combineSelection).not.toBeNull()
    if (!combineSelection) throw new Error('expected combine selection')
    const plan = planCombine(session.state, combineSelection, {
      managedConfirmed: false,
    })
    expect(plan).toMatchObject({ ok: false, reason: 'too-few' })

    const beforeSent = fake.sent.length
    session.act('import', 'Bring them over')
    expect(fake.sent.length).toBe(beforeSent)

    const { full } = session.render()
    assertL10ForbiddenAbsent(full)
    expect(chipsBubbleOf(session.build()).chips.map((c) => c.item)).toEqual([
      'bookmarks',
      'history',
    ])
    session.dispose()
  })

  it('L6: start refused with invalid_request shows cannot-combine text, stays in combine mode, sends nothing further', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      combine: false,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')

    // Forge combine capability on to enter combine mode and attempt a start
    const forgedState = makeReadyState({ sources: COMBINE_FIXTURE_SOURCES })
    session.dispatch({
      type: 'enterCombine',
      preselect: COMBINE_FIXTURE.A.id,
      state: forgedState,
    })
    session.toggleSource(COMBINE_FIXTURE.D.id)

    handleChatAction(
      'import',
      'Bring them over',
      { state: forgedState, choices: session.choices, platform: 'mac' },
      session.bridge,
      session.dispatch,
    )

    expect(session.state.error?.code).toBe('invalid_request')
    expect(session.choices.combine).not.toBeNull()
    expect(textsOf(session.build())).toContain(
      "This version of the browser can't combine profiles. Switch to One profile to import.",
    )
    // Only PAGE_READY and the refused START_BATCH_IMPORT were sent; nothing further
    expect(fake.sent.map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
      BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    ])
    session.dispose()
  })

  it('L7: capability absent has no switch and sends exact single-profile request with logins included', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      combine: false,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    const chat = session.build()
    const profileItem = chat.dock.find((item) => item.kind === 'profile')
    expect(profileItem?.kind).toBe('profile')
    if (profileItem?.kind === 'profile') {
      expect(profileItem.combine).toBeUndefined()
    }

    session.act('import', 'Bring my logins')
    expect(fake.sent.at(-1)).toEqual([
      BrowserOSOnboardingMessage.START_IMPORT,
      [
        {
          sourceId: COMBINE_FIXTURE.A.id,
          items: ['history', 'bookmarks', 'cookies', 'passwords', 'autofill'],
        },
      ],
    ])
    session.dispose()
  })

  it('L8: forged START_IMPORT after a combine kept data is refused with batch_already_applied', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    session.bridge.startImport({
      sourceId: COMBINE_FIXTURE.A.id,
      items: ['passwords'],
    })
    expect(session.state.error?.code).toBe('batch_already_applied')
    session.dispose()
  })

  it('L9: reload during and after a run sends no start of either kind', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.step()

    const duringCount = fake.sent.length
    const reloadedDuring = session.reload()
    expect(fake.sent.slice(duringCount).map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
    ])
    expect(reloadedDuring.state.status).toBe('importing')

    fake.finish()
    const afterCount = fake.sent.length
    const reloadedAfter = reloadedDuring.reload()
    expect(fake.sent.slice(afterCount).map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
    ])
    expect(reloadedAfter.state.status).toBe('succeeded')
    reloadedAfter.dispose()
  })

  it('L10: rendered transcript and dock in combine picker, running, and done views satisfy copy and forbidden-phrase rules', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)

    // Combine picker
    const pickerMarkup = session.render().full
    expect(pickerMarkup).toContain(
      'Passwords and signed-in sites stay behind, so an account saved in two profiles never gets mixed up.',
    )
    assertL10ForbiddenAbsent(pickerMarkup)

    // Running view
    session.act('import', 'Bring them over')
    const runningMarkup = session.render().full
    assertL10ForbiddenAbsent(runningMarkup)

    // Done view with distinctive importedCount & skippedCount to verify zero item counts appear
    const countedDoneState = makeReadyState({
      status: 'succeeded',
      canStartBatch: false,
      results: [
        {
          sourceId: COMBINE_FIXTURE.A.id,
          displayName: COMBINE_FIXTURE.A.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: true,
          },
          items: [
            {
              item: 'bookmarks',
              status: 'succeeded',
              importedCount: 4217,
              skippedCount: 9981,
            },
            {
              item: 'history',
              status: 'succeeded',
              importedCount: 4217,
              skippedCount: 9981,
            },
          ],
        },
        {
          sourceId: COMBINE_FIXTURE.D.id,
          displayName: COMBINE_FIXTURE.D.displayName,
          status: 'succeeded',
          destination: {
            kind: 'current',
            profileName: 'Profile 1',
            retained: true,
          },
          items: [
            { item: 'bookmarks', status: 'succeeded', importedCount: 4217 },
            { item: 'history', status: 'succeeded', importedCount: 4217 },
          ],
        },
      ],
    })
    const doneMarkup = renderChatMarkup(
      buildOnboardingChat({
        state: countedDoneState,
        choices: session.choices,
        platform: 'mac',
      }),
    ).full
    expect(doneMarkup).toContain(
      'Passwords and signed-in sites weren&#x27;t copied. After setup, your cockpit shows you how to bring saved passwords in with Password Manager.',
    )
    assertL10ForbiddenAbsent(doneMarkup, ['4217', '9981'])
    session.dispose()
  })

  it('L11: run keeping nothing -> reload without storage -> Choose again stays in combine mode with ticks intact', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
        [COMBINE_FIXTURE.D.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
      },
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    // Reload onto the failed nothing-kept run with fresh state and no memory
    const reloaded = session.reload({ memory: null })
    expect(reloaded.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    expect(dockLabelsOf(reloaded.build())).toContain('Choose again')

    reloaded.act('chooseAgain', 'Choose again')
    expect(reloaded.choices.combine).toEqual({
      sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
      items: ['bookmarks', 'history'],
    })
    const { full } = reloaded.render()
    assertL10ForbiddenAbsent(full)
    expect(chipsBubbleOf(reloaded.build()).chips.map((c) => c.item)).toEqual([
      'bookmarks',
      'history',
    ])
    expect(
      fake.sent.some(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toBe(false)
    reloaded.dispose()
  })

  it('L12: refused single import -> combine failed nothing kept -> Choose again -> One profile is fresh', () => {
    let allowInteraction = false
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      interaction: () => allowInteraction,
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
        [COMBINE_FIXTURE.D.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
      },
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')

    // Refused single import sets importRequested: true and error on snapshot
    session.act('import', 'Bring my logins')
    expect(session.choices.importRequested).toBe(true)
    expect(session.state.error?.code).toBe('user_interaction_required')
    expect(textsOf(session.build())).toContain('I couldn’t bring them over.')

    // Enter combine mode -> clears importRequested and hides stale error
    session.enterCombine()
    expect(session.choices.importRequested).toBe(false)
    expect(textsOf(session.build())).not.toContain(
      'Click the button again to start.',
    )

    // Combine fails with nothing kept
    allowInteraction = true
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()
    expect(session.state.status).toBe('failed')

    // Choose again -> back in combine picker
    session.act('chooseAgain', 'Choose again')
    expect(session.choices.combine).not.toBeNull()

    // Switch to One profile -> fresh single picker
    session.leaveCombine()
    expect(session.choices.combine).toBeNull()
    expect(session.choices.importRequested).toBe(false)
    const oneProfileChat = session.build()
    expect(textsOf(oneProfileChat)).toContain(
      'Want your AI to use your logins?',
    )
    expect(textsOf(oneProfileChat)).not.toContain('I couldn’t bring them over.')
    expect(textsOf(oneProfileChat)).not.toContain("I couldn't bring them over.")
    expect(bubblesOf(oneProfileChat).some((b) => b.kind === 'progress')).toBe(
      false,
    )
    expect(chipsBubbleOf(oneProfileChat).editable).toBe(true)
    expect(dockLabelsOf(oneProfileChat).at(-1)).toBe('Bring my logins')
    session.dispose()
  })

  it('L13: three reloads with no run preserve combine mode and ticks via CombineMemory', () => {
    let allowInteraction = false
    const memory = createMemoryStandIn()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      interaction: () => allowInteraction,
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
        [COMBINE_FIXTURE.D.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
      },
    })

    // 1. Tick A and D in combine mode -> reload
    let session = createChatSession(fake, { memory })
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session = session.reload()
    expect(session.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10ForbiddenAbsent(session.render().full)

    // 2. Refused combine -> reload
    session.act('import', 'Bring them over')
    expect(session.state.error?.code).toBe('user_interaction_required')
    session = session.reload()
    expect(session.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10ForbiddenAbsent(session.render().full)

    // 3. Combine that kept nothing -> Choose again -> reload
    allowInteraction = true
    session.act('import', 'Bring them over')
    fake.finish()
    session.act('chooseAgain', 'Choose again')
    session = session.reload()
    expect(session.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10ForbiddenAbsent(session.render().full)
    expect(
      fake.sent.some(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toBe(false)
    session.dispose()
  })

  it('L15: calling the import handler while snapshot carries a run sends nothing', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    const beforeSent = fake.sent.length
    // Even if called with combine: null (one-profile mode choices) while snapshot has a run
    handleChatAction(
      'import',
      'Bring my logins',
      {
        state: session.state,
        choices: { ...initialChatChoices, step: 'logins', combine: null },
        platform: 'mac',
      },
      session.bridge,
      session.dispatch,
    )
    // And with combine non-null
    session.act('import', 'Bring them over')
    expect(fake.sent.length).toBe(beforeSent)
    session.dispose()
  })
})

describe('F5-F18: end-to-end combine chat flows', () => {
  it('F5: overlap — A and B succeed with two Copied rows and both fixed lines', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.act('import', 'Bring them over')
    session.act('confirmManaged', 'Bring it too')
    fake.finish()

    const chat = session.build()
    const rows = combineBubbleOf(chat).rows
    expect(rows.map((r) => r.label)).toEqual(['Personal', 'Work'])
    for (const row of rows) {
      expect(row.lines.map((l) => COMBINE_ITEM_LINE_TEXT[l.kind])).toEqual([
        'Copied',
        'Copied',
      ])
    }
    const markup = session.render().thread
    expect(markup).toContain('Personal')
    expect(markup).toContain('Work')
    expect(markup).toContain('Copied')
    expect(markup).toContain('Nothing here was removed or replaced.')
    expect(markup).toContain('Password Manager')
    session.dispose()
  })

  it('F6 & F7: partial unreadable then repair + retry runs only D history', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    // F6 assertions
    const partialChat = session.build()
    expect(textsOf(partialChat)).toContain("Some things didn't come over.")
    expect(textsOf(partialChat)).toContain('What I already brought stays.')
    const dRow = combineBubbleOf(partialChat).rows.find(
      (r) => r.sourceId === COMBINE_FIXTURE.D.id,
    )
    expect(
      dRow?.lines.map((l) => [l.item, COMBINE_ITEM_LINE_TEXT[l.kind]]),
    ).toEqual([
      ['bookmarks', 'Copied'],
      ['history', "Couldn't be read"],
    ])
    expect(dockLabelsOf(partialChat)).toEqual(['Try again', 'Continue'])
    expect(session.render().thread).toContain('Couldn&#x27;t be read')

    // F7: repair D's history and retry -> runs ONLY D's history
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    session.act('retryImport', 'Try again')
    fake.finish()

    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(2)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'history')).toBe(1)
    expect(session.state.status).toBe('succeeded')
    expect(textsOf(session.build())).toContain(
      'Done. Bookmarks and history from 2 profiles are here.',
    )
    session.dispose()
  })

  it('F8: crash-after-records shows Stopped part-way, offers no Try again, and survives forged nothing_to_retry', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.D.id]: { history: 'crash-after-records' },
      },
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    const chat = session.build()
    const dRow = combineBubbleOf(chat).rows.find(
      (r) => r.sourceId === COMBINE_FIXTURE.D.id,
    )
    const historyLine = dRow?.lines.find((l) => l.item === 'history')
    expect(historyLine).toMatchObject({ kind: 'kept-part', retryable: false })
    expect(session.render().thread).toContain(
      'Stopped part-way. What was copied stays.',
    )
    expect(dockLabelsOf(chat)).toEqual(['Continue'])

    // Forged retry gets nothing_to_retry and leaves page usable
    session.bridge.retryImport()
    expect(session.state.error?.code).toBe('nothing_to_retry')
    const afterRefusal = session.build()
    expect(textsOf(afterRefusal)).toContain(
      'There is nothing left to try again.',
    )
    expect(dockLabelsOf(afterRefusal)).toEqual(['Continue'])
    session.act('continue', 'Continue')
    expect(session.state.setupState).toBe('preparing')
    session.dispose()
  })

  it('F9: cancel mid-run shows Stopping…, keeps earlier rows, cancels later ones, and idle cancel sends nothing', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)

    // Cancel while idle sends nothing
    const beforeIdleCancel = fake.sent.length
    session.act('cancelImport', 'Stop')
    expect(fake.sent.length).toBe(beforeIdleCancel)

    session.act('import', 'Bring them over')
    session.act('confirmManaged', 'Bring it too')
    // Complete A's bookmarks and history so B is now running
    fake.step()
    fake.step()
    expect(readCombineRun(session.state)?.current?.sourceId).toBe(
      COMBINE_FIXTURE.B.id,
    )

    // Simulate click state before native's settled snapshot arrives
    const preCancelChoices = chatChoicesReducer(session.choices, {
      type: 'cancelRequested',
    })
    const stoppingChat = buildOnboardingChat({
      state: session.state,
      choices: preCancelChoices,
      platform: 'mac',
    })
    expect(stoppingChat.dock).toEqual([
      {
        kind: 'secondary',
        label: 'Stopping…',
        action: 'cancelImport',
        disabled: true,
      },
    ])

    // Real cancel click settles in fake native
    session.act('cancelImport', 'Stop')
    const settled = session.build()
    const [rowA, rowB, rowD] = combineBubbleOf(settled).rows
    expect(rowA.lines.map((l) => l.kind)).toEqual(['copied', 'copied'])
    expect(rowB.lines.map((l) => l.kind)).toEqual(['not-copied', 'not-copied'])
    expect(rowD.lines.map((l) => l.kind)).toEqual(['not-copied', 'not-copied'])
    expect(dockLabelsOf(settled)).toEqual(['Try again', 'Continue'])

    // Cancel after settled sends nothing
    const afterSettleSent = fake.sent.length
    session.act('cancelImport', 'Stop')
    expect(fake.sent.length).toBe(afterSettleSent)
    session.dispose()
  })

  it('F10: Choose again survives empty intermediate refresh snapshot; kept run does not offer it', () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
        [COMBINE_FIXTURE.D.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
      },
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.finish()

    const beforeRefresh = session.snapshots.length
    session.act('chooseAgain', 'Choose again')
    const refreshSnapshots = session.snapshots.slice(beforeRefresh)
    expect(
      refreshSnapshots.some(
        (s) => s.status === 'detecting' && s.sources.length === 0,
      ),
    ).toBe(true)

    // Rendering the intermediate empty detecting snapshot works cleanly with disabled button
    const emptySnapshot = refreshSnapshots.find(
      (s) => s.status === 'detecting' && s.sources.length === 0,
    )
    if (!emptySnapshot) throw new Error('expected empty detecting snapshot')
    const midRefreshChat = buildOnboardingChat({
      state: emptySnapshot,
      choices: session.choices,
      platform: 'mac',
    })
    expect(midRefreshChat.dock.at(-1)).toMatchObject({ disabled: true })
    expect(renderChatMarkup(midRefreshChat).dock).toContain('Pick profiles')

    // After refresh completes, ticks are still intact and button is enabled
    expect(session.choices.combine?.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    expect(session.build().dock.at(-1)).toMatchObject({
      label: 'Bring them over',
      disabled: false,
    })

    // Repair A's bookmarks so something is kept -> Choose again is not offered
    fake.repair(COMBINE_FIXTURE.A.id, 'bookmarks')
    session.act('import', 'Bring them over')
    fake.finish()
    expect(readCombineRun(session.state)?.canChooseAgain).toBe(false)
    expect(dockLabelsOf(session.build())).not.toContain('Choose again')
    session.dispose()
  })

  it('F11: reload during and after a run renders the run, starts nothing, and never auto-continues', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    fake.step()

    const reloadedDuring = session.reload()
    expect(combineBubbleOf(reloadedDuring.build()).rows).toHaveLength(2)
    expect(dockLabelsOf(reloadedDuring.build())).toEqual(['Stop'])
    expect(
      shouldAutoContinueImport(reloadedDuring.state, reloadedDuring.choices),
    ).toBe(false)

    fake.finish()
    const reloadedAfter = reloadedDuring.reload()
    expect(textsOf(reloadedAfter.build())).toContain(
      'Done. Bookmarks and history from 2 profiles are here.',
    )
    expect(dockLabelsOf(reloadedAfter.build())).toEqual(['Continue'])
    expect(
      shouldAutoContinueImport(reloadedAfter.state, reloadedAfter.choices),
    ).toBe(false)
    reloadedAfter.dispose()
  })

  it('F12: every refusal code renders its text in picker/run view, clears on next snapshot, and invalid_source offers Look again', () => {
    const pickerCodes = [
      'user_interaction_required',
      'import_in_progress',
      'batch_already_applied',
      'invalid_request',
      'profile_creation_not_allowed',
      'too_many_sources',
      'no_supported_items',
      'managed_source_unconfirmed',
      'invalid_source',
      'unknown_refusal_code',
    ]
    const combineChoices: ChatChoices = {
      ...initialChatChoices,
      step: 'logins',
      combine: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
    }

    for (const code of pickerCodes) {
      const errorState = makeReadyState({ error: { code, message: code } })
      const expected = readCombineRejection(errorState)
      if (!expected) throw new Error(`expected rejection for ${code}`)
      const chat = buildOnboardingChat({
        state: errorState,
        choices: combineChoices,
        platform: 'mac',
      })
      expect(textsOf(chat)).toContain(expected.text)
      if (code === 'invalid_source') {
        expect(chat.dock).toContainEqual({
          kind: 'quiet',
          label: 'Look again',
          action: 'refresh',
        })
      } else {
        expect(dockLabelsOf(chat)).not.toContain('Look again')
      }

      // Next snapshot without error removes the refusal text
      const nextChat = buildOnboardingChat({
        state: makeReadyState(),
        choices: combineChoices,
        platform: 'mac',
      })
      expect(textsOf(nextChat)).not.toContain(expected.text)
    }

    // Run-view refusal (nothing_to_retry) sits directly under the outcome headline and clears on next snapshot
    const baseResults: BrowserOSImportSourceResult[] = [
      {
        sourceId: COMBINE_FIXTURE.A.id,
        displayName: COMBINE_FIXTURE.A.displayName,
        status: 'partial',
        destination: {
          kind: 'current',
          profileName: 'Profile 1',
          retained: true,
        },
        items: [
          { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
          { item: 'history', status: 'failed', importedCount: 1 },
        ],
      },
    ]
    const refusedRunChat = buildOnboardingChat({
      state: makeReadyState({
        status: 'partial',
        canStartBatch: false,
        results: baseResults,
        error: { code: 'nothing_to_retry', message: 'nothing_to_retry' },
      }),
      choices: combineChoices,
      platform: 'mac',
    })
    const refusedTexts = textsOf(refusedRunChat)
    const headlineIdx = refusedTexts.indexOf("Some things didn't come over.")
    expect(refusedTexts[headlineIdx + 1]).toBe(
      'There is nothing left to try again.',
    )

    const clearedRunChat = buildOnboardingChat({
      state: makeReadyState({
        status: 'partial',
        canStartBatch: false,
        results: baseResults,
      }),
      choices: combineChoices,
      platform: 'mac',
    })
    expect(textsOf(clearedRunChat)).not.toContain(
      'There is nothing left to try again.',
    )
  })

  it('F13: single-profile regression and closed combine state after single import succeeds', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.act('import', 'Bring my logins')
    fake.finish()

    expect(fake.sent.at(-1)).toEqual([
      BrowserOSOnboardingMessage.START_IMPORT,
      [
        {
          sourceId: COMBINE_FIXTURE.A.id,
          items: ['history', 'bookmarks', 'cookies', 'passwords', 'autofill'],
        },
      ],
    ])
    expect(combineSupportFor(session.state).kind).toBe('closed')

    // If switched to combine mode while closed, shows closed notice and disables primary
    const closedCombineChat = buildOnboardingChat({
      state: { ...session.state, status: 'ready' },
      choices: {
        ...initialChatChoices,
        step: 'logins',
        combine: {
          sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
          items: null,
        },
      },
      platform: 'mac',
    })
    expect(textsOf(closedCombineChat)).toContain(
      "An import already ran in this setup, so profiles can't be combined now.",
    )
    expect(closedCombineChat.dock.at(-1)).toMatchObject({ disabled: true })
    session.dispose()
  })

  it('F14: skip (Not now) works unchanged in both one-profile and combine modes', () => {
    for (const mode of ['single', 'combine'] as const) {
      const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      if (mode === 'combine') {
        session.enterCombine()
        session.toggleSource(COMBINE_FIXTURE.D.id)
      }
      session.act('skip', 'Not now')
      expect(session.choices.exitReply).toBe('Not now')
      expect(fake.sent.at(-1)).toEqual([
        BrowserOSOnboardingMessage.COMPLETE,
        undefined,
      ])
      expect(session.build().progress).toBe(3)
      expect(session.build().dock).toEqual([])
      session.dispose()
    }
  })

  it('F15: while running there is no Continue, Skip, Not now, or Finish and no auto-continue', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')

    const chat = session.build()
    const labels = dockLabelsOf(chat)
    expect(labels).toEqual(['Stop'])
    expect(labels).not.toContain('Continue')
    expect(labels).not.toContain('Skip')
    expect(labels).not.toContain('Not now')
    expect(labels).not.toContain('Finish')
    expect(shouldAutoContinueImport(session.state, session.choices)).toBe(false)
    session.dispose()
  })

  it('F16: mid-run policy change leaves later history pending as Not copied, non-retryable, and nothing_to_retry on forged retry', () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')

    // After first item (A bookmarks), policy switches off history
    fake.step()
    fake.setAllowedItems(['bookmarks'])
    fake.finish()

    const chat = session.build()
    const dRow = combineBubbleOf(chat).rows.find(
      (r) => r.sourceId === COMBINE_FIXTURE.D.id,
    )
    const dHistory = dRow?.lines.find((l) => l.item === 'history')
    expect(dHistory).toMatchObject({ kind: 'not-copied', retryable: false })
    expect(session.render().thread).toContain('Not copied')
    expect(dockLabelsOf(chat)).toEqual(['Continue'])

    session.bridge.retryImport()
    expect(session.state.error?.code).toBe('nothing_to_retry')
    session.dispose()
  })

  it('F17: mode switches hide stale errors in both directions while later snapshots show new errors', () => {
    // 1. Refused combine -> switch to One profile hides combine error
    const combineErrorState = makeReadyState({
      error: { code: 'user_interaction_required', message: 'Combine refused.' },
    })
    let choices: ChatChoices = {
      ...initialChatChoices,
      step: 'logins',
      combine: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
    }
    expect(
      textsOf(
        buildOnboardingChat({
          state: combineErrorState,
          choices,
          platform: 'mac',
        }),
      ),
    ).toContain('Click the button again to start.')

    choices = chatChoicesReducer(choices, {
      type: 'leaveCombine',
      state: combineErrorState,
    })
    const singleAfterLeave = buildOnboardingChat({
      state: combineErrorState,
      choices,
      platform: 'mac',
    })
    expect(textsOf(singleAfterLeave)).not.toContain('Combine refused.')
    expect(textsOf(singleAfterLeave)).not.toContain(
      'Click the button again to start.',
    )

    // Next snapshot with a new error shows as usual
    const nextSingleError = makeReadyState({
      error: { code: 'import_failed', message: 'Single failed.' },
    })
    const singleNewErrorChat = buildOnboardingChat({
      state: nextSingleError,
      choices: { ...choices, importRequested: true },
      platform: 'mac',
    })
    expect(textsOf(singleNewErrorChat)).toContain('Single failed.')

    // 2. Refused single import -> switch to Combine hides single error
    const singleErrorState = makeReadyState({
      error: {
        code: 'user_interaction_required',
        message: 'Click Import to continue.',
      },
    })
    const enteredChoices = chatChoicesReducer(
      { ...initialChatChoices, step: 'logins', importRequested: true },
      {
        type: 'enterCombine',
        preselect: COMBINE_FIXTURE.A.id,
        state: singleErrorState,
      },
    )
    const combineAfterEnter = buildOnboardingChat({
      state: singleErrorState,
      choices: enteredChoices,
      platform: 'mac',
    })
    expect(textsOf(combineAfterEnter)).not.toContain(
      'Click the button again to start.',
    )
    expect(textsOf(combineAfterEnter)).not.toContain(
      'Click Import to continue.',
    )

    // Next snapshot with a combine refusal shows as usual
    const nextCombineError = makeReadyState({
      error: { code: 'too_many_sources', message: 'too_many_sources' },
    })
    const combineNewErrorChat = buildOnboardingChat({
      state: nextCombineError,
      choices: enteredChoices,
      platform: 'mac',
    })
    expect(textsOf(combineNewErrorChat)).toContain(
      "That's more profiles than can be combined at once. Untick some.",
    )
  })

  it('F18: running line shows profile 2 of 3 on first run and profile 2 of 4 when retrying B alone', () => {
    // First run of 3: [A, B, D]
    const fakeThree = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const sessionThree = createChatSession(fakeThree)
    sessionThree.act('start', 'Set me up')
    sessionThree.enterCombine()
    sessionThree.toggleSource(COMBINE_FIXTURE.B.id)
    sessionThree.toggleSource(COMBINE_FIXTURE.D.id)
    sessionThree.act('import', 'Bring them over')
    sessionThree.act('confirmManaged', 'Bring it too')
    // Step past A's 2 items -> now B is running (index 1 of 3)
    fakeThree.step()
    fakeThree.step()
    const runThreeChat = sessionThree.build()
    expect(bubblesOf(runThreeChat)).toContainEqual(
      expect.objectContaining({
        kind: 'progress',
        text: 'Bringing them over… profile 2 of 3',
      }),
    )
    const bRowThree = combineBubbleOf(runThreeChat).rows[1]
    expect(bRowThree.label).toBe('Work')
    expect(bRowThree.lines[0].kind).toBe('copying')
    sessionThree.dispose()

    // Retry of B alone among 4: [A, B, C, D]
    const fakeFour = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: { [COMBINE_FIXTURE.B.id]: { history: 'unreadable' } },
    })
    const sessionFour = createChatSession(fakeFour)
    sessionFour.act('start', 'Set me up')
    sessionFour.enterCombine()
    sessionFour.toggleSource(COMBINE_FIXTURE.B.id)
    sessionFour.toggleSource(COMBINE_FIXTURE.C.id)
    sessionFour.toggleSource(COMBINE_FIXTURE.D.id)
    sessionFour.act('import', 'Bring them over')
    sessionFour.act('confirmManaged', 'Bring it too')
    fakeFour.finish()

    fakeFour.repair(COMBINE_FIXTURE.B.id, 'history')
    sessionFour.act('retryImport', 'Try again')
    const retryFourChat = sessionFour.build()
    expect(bubblesOf(retryFourChat)).toContainEqual(
      expect.objectContaining({
        kind: 'progress',
        text: 'Bringing them over… profile 2 of 4',
      }),
    )
    const bRowFour = combineBubbleOf(retryFourChat).rows[1]
    expect(bRowFour.label).toBe('Work')
    expect(bRowFour.lines.find((line) => line.item === 'history')?.kind).toBe(
      'copying',
    )
    sessionFour.dispose()
  })
})

describe('P4: wire messages and payload credential guard', () => {
  function collectObjectKeys(value: unknown, keys: string[] = []): string[] {
    if (Array.isArray(value)) {
      for (const item of value) collectObjectKeys(item, keys)
    } else if (typeof value === 'object' && value !== null) {
      for (const [k, v] of Object.entries(value)) {
        keys.push(k)
        collectObjectKeys(v, keys)
      }
    }
    return keys
  }

  it('P4: sends only the 8 known onboarding messages and no payload has credential fields', () => {
    const knownMessages = new Set<string>(
      Object.values(BrowserOSOnboardingMessage),
    )
    expect(knownMessages.size).toBe(8)

    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createChatSession(fake)
    session.act('start', 'Set me up')
    session.act('refresh', 'Look again')
    session.enterCombine()
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.act('import', 'Bring them over')
    session.act('confirmManaged', 'Bring it too')
    fake.step()
    session.act('cancelImport', 'Stop')
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    session.act('retryImport', 'Try again')
    fake.finish()
    session.act('continue', 'Continue')
    session.act('retrySetup', 'Try again')

    for (const [message, args] of fake.sent) {
      expect(knownMessages.has(message)).toBe(true)
      const keys = collectObjectKeys(args)
      for (const key of keys) {
        expect(key).not.toMatch(
          /password|cookie|secret|token|credential|keychain|session/i,
        )
      }
    }
    const serialized = JSON.stringify(fake.sent)
    expect(serialized).not.toContain('synth-pw-a')
    expect(serialized).not.toContain('synth-pw-b')
    expect(serialized).not.toContain('synth-pw-dest')
    expect(serialized).not.toContain('shared@example.test')
    session.dispose()
  })

  it('keeps combine chips editable if a snapshot update clears managed-unconfirmed while managedAsk is set', () => {
    const withManaged = makeReadyState({
      sources: [COMBINE_FIXTURE.A, COMBINE_FIXTURE.B, COMBINE_FIXTURE.D],
    })
    const askingChoices: ChatChoices = {
      ...initialChatChoices,
      step: 'logins',
      combine: {
        sourceIds: [
          COMBINE_FIXTURE.A.id,
          COMBINE_FIXTURE.B.id,
          COMBINE_FIXTURE.D.id,
        ],
        items: null,
      },
      managedAsk: true,
    }
    const whileAsking = buildOnboardingChat({
      state: withManaged,
      choices: askingChoices,
      platform: 'mac',
    })
    expect(chipsBubbleOf(whileAsking).editable).toBe(false)
    expect(dockLabelsOf(whileAsking)).toEqual(['Leave it out', 'Bring it too'])

    const withoutManaged = makeReadyState({
      sources: [COMBINE_FIXTURE.A, COMBINE_FIXTURE.D],
    })
    const afterUpdate = buildOnboardingChat({
      state: withoutManaged,
      choices: askingChoices,
      platform: 'mac',
    })
    expect(chipsBubbleOf(afterUpdate).editable).toBe(true)
    expect(dockLabelsOf(afterUpdate)).toEqual([
      'Not now',
      `profile:${COMBINE_FIXTURE.A.id}`,
      'Bring them over',
    ])
  })

  it('uses accurate picker, managed-prompt, and completion wording for one-item policies, user deselection, and empty outcomes', () => {
    // History-only policy (including managed prompt)
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.B.id)
      const pickerTexts = textsOf(session.build()).join(' ')
      expect(pickerTexts).toContain("I'll bring history from each one.")
      expect(pickerTexts).not.toMatch(/bookmarks/i)

      session.act('import', 'Bring them over')
      const managedTexts = textsOf(session.build()).join(' ')
      expect(managedTexts).toContain(
        'Work is managed by an organization. Bring its history too?',
      )
      expect(managedTexts).not.toMatch(/bookmarks/i)

      session.act('confirmManaged', 'Bring it too')
      fake.finish()
      const doneTexts = textsOf(session.build()).join(' ')
      expect(doneTexts).toContain('Done. History from 2 profiles is here.')
      expect(doneTexts).not.toMatch(/bookmarks/i)
      session.dispose()
    }

    // Bookmarks-only policy (including managed prompt)
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['bookmarks'],
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.B.id)
      const pickerTexts = textsOf(session.build()).join(' ')
      expect(pickerTexts).toContain("I'll bring bookmarks from each one.")
      expect(pickerTexts).not.toMatch(/history/i)

      session.act('import', 'Bring them over')
      const managedTexts = textsOf(session.build()).join(' ')
      expect(managedTexts).toContain(
        'Work is managed by an organization. Bring its bookmarks too?',
      )
      expect(managedTexts).not.toMatch(/history/i)

      session.act('confirmManaged', 'Bring it too')
      fake.finish()
      const doneTexts = textsOf(session.build()).join(' ')
      expect(doneTexts).toContain('Done. Bookmarks from 2 profiles are here.')
      expect(doneTexts).not.toMatch(/history/i)
      session.dispose()
    }

    // User deselection of history -> bookmarks-only copy
    {
      const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.toggleItem('history')
      expect(textsOf(session.build())).toContain(
        "I'll bring bookmarks from each one. Passwords and signed-in sites stay behind, so an account saved in two profiles never gets mixed up.",
      )
      session.act('import', 'Bring them over')
      fake.finish()
      expect(textsOf(session.build())).toContain(
        'Done. Bookmarks from 2 profiles are here.',
      )
      session.dispose()
    }

    // Both requested, bookmarks empty across all rows, history copied -> history-only done line
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.A.id]: { bookmarks: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' },
        },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      expect(textsOf(session.build())).toContain(
        'Done. History from 2 profiles is here.',
      )
      session.dispose()
    }

    // All items empty -> neutral Done.
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.A.id]: { bookmarks: 'empty', history: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty', history: 'empty' },
        },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      expect(textsOf(session.build())).toContain('Done.')
      expect(textsOf(session.build())).not.toContain(
        'Done. Bookmarks and history from 2 profiles are here.',
      )
      session.dispose()
    }
  })

  it('uses neutral completion wording without profile counts when contributions vary across profiles', () => {
    // History-only: Personal copied, Side empty
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
        script: { [COMBINE_FIXTURE.D.id]: { history: 'empty' } },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      const texts = textsOf(session.build())
      expect(texts).toContain('Done. History is here.')
      expect(texts.join(' ')).not.toMatch(/from \d+ profiles/i)
      expect(texts.join(' ')).not.toMatch(/bookmarks/i)
      session.dispose()
    }

    // Bookmarks-only: Personal copied, Side empty
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['bookmarks'],
        script: { [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' } },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      const texts = textsOf(session.build())
      expect(texts).toContain('Done. Bookmarks are here.')
      expect(texts.join(' ')).not.toMatch(/from \d+ profiles/i)
      expect(texts.join(' ')).not.toMatch(/history/i)
      session.dispose()
    }

    // Split contributions (disjoint): Personal bookmarks only, Side history only
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' },
        },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      const texts = textsOf(session.build())
      expect(texts).toContain('Done. Bookmarks and history are here.')
      expect(texts.join(' ')).not.toMatch(/from \d+ profiles/i)
      session.dispose()
    }

    // Split contributions (asymmetric): Personal both, Side bookmarks only
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: { [COMBINE_FIXTURE.D.id]: { history: 'empty' } },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      const texts = textsOf(session.build())
      expect(texts).toContain('Done. Bookmarks and history are here.')
      expect(texts.join(' ')).not.toMatch(/from \d+ profiles/i)
      session.dispose()
    }

    // Three profiles where Personal and Work copied both and Side was empty
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty', history: 'empty' },
        },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.C.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()
      const texts = textsOf(session.build())
      expect(texts).toContain('Done. Bookmarks and history are here.')
      expect(texts.join(' ')).not.toMatch(/from \d+ profiles/i)
      session.dispose()
    }
  })

  it('avoids contradicting retained records on failed combine runs and explains maxEntries on over-selection', () => {
    // Failed run with retained records (crash-after-records) -> "Some things didn't come over." + "What I already brought stays."
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'crash-after-records' },
          [COMBINE_FIXTURE.D.id]: { history: 'crash-before-records' },
        },
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.act('import', 'Bring them over')
      fake.finish()

      const run = readCombineRun(session.state)
      expect(run?.outcome).toBe('failed')
      expect(run?.keptAnything).toBe(true)

      const texts = textsOf(session.build())
      expect(texts).toContain("Some things didn't come over.")
      expect(texts).toContain('What I already brought stays.')
      expect(texts).not.toContain("I couldn't bring them over.")
      session.dispose()
    }

    // Over-selecting past maxEntries explains the advertised limit immediately and clears on deselect
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        maxEntries: 3,
      })
      const session = createChatSession(fake)
      session.act('start', 'Set me up')
      session.enterCombine()
      session.toggleSource(COMBINE_FIXTURE.C.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)

      const primaryDisabled = (chat: OnboardingChat) => {
        const primary = chat.dock.find((d) => d.kind === 'primary')
        return primary && primary.kind === 'primary' ? primary.disabled : null
      }

      // At limit (3 of 3): enabled, no too-many notice
      const atLimit = session.build()
      expect(textsOf(atLimit).join(' ')).not.toContain(
        'Pick up to 3 profiles to combine at once.',
      )
      expect(primaryDisabled(atLimit)).toBe(false)

      // Over limit (4 of 3): disabled, immediate notice in transcript + profile menu
      session.toggleSource(COMBINE_FIXTURE.B.id)
      const overLimit = session.build()
      const tooManyBubble = overLimit.turns
        .flatMap((turn) => turn.bubbles)
        .find((bubble) => bubble.id === 'combine-too-many')
      expect(tooManyBubble).toEqual({
        id: 'combine-too-many',
        kind: 'text',
        tone: 'quiet',
        text: 'Pick up to 3 profiles to combine at once.',
        instant: true,
      })
      const overProfile = overLimit.dock.find((d) => d.kind === 'profile')
      expect(
        overProfile?.kind === 'profile'
          ? overProfile.combine?.limitNotice
          : undefined,
      ).toBe('Pick up to 3 profiles to combine at once.')
      expect(primaryDisabled(overLimit)).toBe(true)

      // Deselect back within limit (3 of 3): guidance clears and Bring them over re-enables
      session.toggleSource(COMBINE_FIXTURE.B.id)
      const validAgain = session.build()
      expect(textsOf(validAgain).join(' ')).not.toContain(
        'Pick up to 3 profiles to combine at once.',
      )
      const validProfile = validAgain.dock.find((d) => d.kind === 'profile')
      expect(
        validProfile?.kind === 'profile'
          ? validProfile.combine?.limitNotice
          : undefined,
      ).toBeUndefined()
      expect(primaryDisabled(validAgain)).toBe(false)
      session.dispose()
    }
  })
})
