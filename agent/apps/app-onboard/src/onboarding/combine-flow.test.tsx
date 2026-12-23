import { afterEach, describe, expect, it } from 'bun:test'
import { createRef } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { useForm } from 'react-hook-form'
import { MemoryRouter } from 'react-router'
import { Form } from '@/components/ui/form'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportItem,
  type BrowserOSImportSource,
  BrowserOSOnboardingMessage,
  type BrowserOSOnboardingState,
} from './browseros-onboarding-api'
import { createBrowserOSOnboardingBridge } from './browseros-onboarding-bridge'
import {
  type CombineDraft,
  type CombineDraftEvent,
  cancelCombineFromClick,
  chooseAgainFromClick,
  combineDraftReducer,
  createInitialCombineDraft,
  initialWizardStepFor,
  isStoppingCombine,
  resumeWizardOnCombineRun,
  retryCombineFromClick,
  startCombineFromClick,
  startSingleImportFromClick,
  visibleCombineState,
} from './combine-draft'
import {
  ManagedProfilesDialog,
  managedProfilesDialogBody,
} from './components/ManagedProfilesDialog'
import {
  type CombineItem,
  type CombineMemory,
  type CombinePlan,
  combinableSources,
  combineSupportFor,
  planCombine,
  readCombineRejection,
  readCombineRun,
  rememberCombine,
} from './import-combine'
import { importPhaseFor } from './Onboarding'
import {
  defaultImportItemsForSource,
  startImportRequestFor,
} from './onboarding-v2.helpers'
import {
  type OnboardingFormValues,
  onboardingFormDefaults,
  onboardingFormResolver,
} from './onboarding-v2.schemas'
import type { Step } from './onboarding-v2.types'
import { ImportStep, type ImportStepCombineProps } from './steps/ImportStep'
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

function decodeHtmlText(html: string): string {
  return html
    .replace(/<[^>]+>/g, ' ')
    .replace(/&#x27;|&apos;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/\s+/g, ' ')
    .trim()
}

function buttonMarkupFor(html: string, label: string): string {
  for (
    let labelIndex = html.indexOf(label);
    labelIndex !== -1;
    labelIndex = html.indexOf(label, labelIndex + 1)
  ) {
    const buttonStart = html.lastIndexOf('<button', labelIndex)
    const buttonEnd = html.indexOf('</button>', labelIndex)
    if (buttonStart === -1 || buttonEnd === -1) continue
    if (html.indexOf('</button>', buttonStart) !== buttonEnd) continue
    return html.slice(buttonStart, buttonEnd + '</button>'.length)
  }
  return ''
}

function ImportStepHarness({
  state,
  combine,
  formValues = {},
  onContinue = () => undefined,
}: {
  state: BrowserOSOnboardingState
  combine?: ImportStepCombineProps
  formValues?: Partial<OnboardingFormValues>
  onContinue?: () => void
}) {
  const form = useForm<OnboardingFormValues>({
    resolver: onboardingFormResolver,
    defaultValues: { ...onboardingFormDefaults, ...formValues },
  })
  return (
    <Form {...form}>
      <ImportStep
        phase={importPhaseFor(state.status)}
        state={state}
        form={form}
        onImport={() => undefined}
        onRefresh={() => undefined}
        onContinue={onContinue}
        combine={combine}
      />
    </Form>
  )
}

function renderImportStep(
  state: BrowserOSOnboardingState,
  combine?: ImportStepCombineProps,
  formValues: Partial<OnboardingFormValues> = {},
): string {
  return renderToStaticMarkup(
    <MemoryRouter>
      <ImportStepHarness
        state={state}
        combine={combine}
        formValues={formValues}
      />
    </MemoryRouter>,
  )
}

function noopCombineProps(draft: CombineDraft): ImportStepCombineProps {
  return {
    draft,
    onEnter: () => undefined,
    onLeave: () => undefined,
    onToggleSource: () => undefined,
    onToggleItem: () => undefined,
    onStart: () => ({ ok: false, sources: [], reason: 'unsupported' }),
    onRetry: () => undefined,
    onCancel: () => undefined,
    onChooseAgain: () => undefined,
  }
}

/** Asserts L10 copy and forbidden-phrase invariants on the entire ImportStep markup. */
function assertL10(html: string) {
  const text = decodeHtmlText(html)
  expect(text).toMatch(
    /Saved passwords and signed-in sites (?:are|were) not copied[.,]/,
  )
  expect(text).not.toMatch(/saved logins/i)
  expect(text).not.toMatch(/mac login password/i)
  expect(text).not.toMatch(/keychain/i)
  expect(text).not.toMatch(/copy from/i)
  expect(text).not.toMatch(/bring my logins/i)
  expect(text).not.toMatch(/\d+\s+categories\s+selected/i)
  expect(text).not.toMatch(/\d+\s*\/\s*\d+\s*items/i)
  expect(text).not.toMatch(/copied\s+\d+\s+items/i)
  expect(text).not.toMatch(
    /\b\d+\s+(?:bookmarks?|visits?|history|records?|items?)\b/i,
  )
  expect(text).not.toMatch(
    /(?:imported|copied)\s+(?:your\s+)?(?:saved\s+)?passwords/i,
  )
  expect(text).not.toMatch(
    /passwords\s+(?:were|are|have been)\s+(?:copied|imported)/i,
  )
  expect(text).not.toContain('@example.test')
  expect(text).not.toMatch(/Profile 1(?! of \d+)/)
}

interface WizardSession {
  bridge: ReturnType<typeof createBrowserOSOnboardingBridge>
  getState(): BrowserOSOnboardingState
  getVisibleState(): BrowserOSOnboardingState
  getDraft(): CombineDraft
  getStep(): Step
  setStep(step: Step): void
  getStates(): readonly BrowserOSOnboardingState[]
  dispatch(event: CombineDraftEvent): void
  pageReady(): void
  enter(preselect: string | null): void
  leave(): void
  toggleSource(sourceId: string): void
  toggleItem(item: CombineItem): void
  startCombine(options?: { managedConfirmed?: boolean }): CombinePlan
  retryCombine(): boolean
  cancelCombine(): boolean
  chooseAgain(): boolean
  startSingle(sourceId: string, items: readonly BrowserOSImportItem[]): boolean
  refresh(): void
  complete(): void
  render(formValues?: Partial<OnboardingFormValues>): string
}

function createWizardSession(
  fake: FakeNative,
  options: { memory?: CombineMemory | null; initialStep?: Step } = {},
): WizardSession {
  const memory = options.memory ?? null
  const bridge = createBrowserOSOnboardingBridge({ chrome: fake.chrome })
  let state: BrowserOSOnboardingState = {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'idle',
    sources: [],
  }
  const states: BrowserOSOnboardingState[] = []
  let draft = createInitialCombineDraft(memory)
  let step: Step = options.initialStep ?? initialWizardStepFor(draft)
  let resumed = false

  function dispatch(event: CombineDraftEvent) {
    draft = combineDraftReducer(draft, event)
    rememberCombine(memory, draft.active ? draft.selection : null)
  }

  bridge.registerReceiver((nextState) => {
    state = nextState
    states.push(nextState)
    resumed = resumeWizardOnCombineRun(state, step, resumed, dispatch, (s) => {
      step = s
    })
  })

  return {
    bridge,
    getState: () => state,
    getVisibleState: () => visibleCombineState(state, draft),
    getDraft: () => draft,
    getStep: () => step,
    setStep: (next) => {
      step = next
    },
    getStates: () => states,
    dispatch,
    pageReady: () => bridge.pageReady(),
    enter: (preselect) => dispatch({ type: 'enter', preselect, state }),
    leave: () => dispatch({ type: 'leave', state }),
    toggleSource: (sourceId) => dispatch({ type: 'toggleSource', sourceId }),
    toggleItem: (item) => {
      const support = combineSupportFor(state)
      if (support.kind === 'unsupported') return
      dispatch({ type: 'toggleItem', item, limits: support.limits })
    },
    startCombine: (startOptions) =>
      startCombineFromClick(state, draft, bridge, dispatch, startOptions),
    retryCombine: () => retryCombineFromClick(state, bridge, dispatch),
    cancelCombine: () => cancelCombineFromClick(state, bridge, dispatch),
    chooseAgain: () => chooseAgainFromClick(state, bridge),
    startSingle: (sourceId, items) =>
      startSingleImportFromClick(state, draft, sourceId, items, bridge),
    refresh: () => bridge.refreshSources(),
    complete: () => bridge.complete(),
    render: (formValues = {}) => {
      const visible = visibleCombineState(state, draft)
      return renderImportStep(
        visible,
        {
          draft,
          onEnter: (preselect) => dispatch({ type: 'enter', preselect, state }),
          onLeave: () => dispatch({ type: 'leave', state }),
          onToggleSource: (sourceId) =>
            dispatch({ type: 'toggleSource', sourceId }),
          onToggleItem: (item, limits) =>
            dispatch({ type: 'toggleItem', item, limits }),
          onStart: (startOptions) =>
            startCombineFromClick(state, draft, bridge, dispatch, startOptions),
          onRetry: () => retryCombineFromClick(state, bridge, dispatch),
          onCancel: () => cancelCombineFromClick(state, bridge, dispatch),
          onChooseAgain: () => chooseAgainFromClick(state, bridge),
        },
        formValues,
      )
    },
  }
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

function makeRunStateForStatus(
  status: 'importing' | 'failed' | 'partial' | 'cancelled' | 'succeeded',
): BrowserOSOnboardingState {
  const retainedA = status === 'succeeded' || status === 'partial'
  const aBookmarks =
    status === 'importing' ? 'importing' : retainedA ? 'succeeded' : status
  const aHistory =
    status === 'importing'
      ? 'pending'
      : status === 'partial'
        ? 'failed'
        : status
  const dBookmarks =
    status === 'importing'
      ? 'pending'
      : status === 'partial'
        ? 'failed'
        : status
  return makeReadyState({
    status,
    canStartBatch: false,
    currentProfile: { name: 'Current Dest Profile' },
    results: [
      {
        sourceId: COMBINE_FIXTURE.A.id,
        displayName: COMBINE_FIXTURE.A.displayName,
        status,
        destination: {
          kind: 'current',
          profileName: 'Current Dest Profile',
          retained: retainedA,
        },
        items: [
          {
            item: 'bookmarks',
            status: aBookmarks,
            importedCount: retainedA ? 1 : 0,
          },
          {
            item: 'history',
            status: aHistory,
            importedCount: status === 'succeeded' ? 1 : 0,
          },
        ],
      },
      {
        sourceId: COMBINE_FIXTURE.D.id,
        displayName: COMBINE_FIXTURE.D.displayName,
        status: status === 'importing' ? 'queued' : status,
        destination: {
          kind: 'current',
          profileName: 'Current Dest Profile',
          retained: status === 'succeeded',
        },
        items: [
          {
            item: 'bookmarks',
            status: dBookmarks,
            importedCount: status === 'succeeded' ? 1 : 0,
          },
        ],
      },
    ],
  })
}

function collectObjectKeys(value: unknown, out: Set<string>): void {
  if (!value || typeof value !== 'object') return
  if (Array.isArray(value)) {
    for (const item of value) collectObjectKeys(item, out)
    return
  }
  for (const [key, nested] of Object.entries(value)) {
    out.add(key)
    collectObjectKeys(nested, out)
  }
}

describe('Wizard UI (W1-W5)', () => {
  it('W1: hides the mode switch when the browser does not support combine', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      combine: false,
    })
    const session = createWizardSession(fake)
    session.pageReady()

    const html = session.render({
      selectedSourceId: COMBINE_FIXTURE.A.id,
      selectedItems: defaultImportItemsForSource(COMBINE_FIXTURE.A),
    })

    expect(html).not.toContain('Combine profiles')
    expect(html).not.toContain('One profile')
    expect(html).toContain('Pick a profile')
    expect(html).toContain(
      'Copy your history, bookmarks, and saved logins from your current browser.',
    )
  })

  it('W2: shows the switch with >= 2 combinable Chrome sources and hides it with 1', () => {
    installWindow()
    const twoPlus = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const sessionMany = createWizardSession(twoPlus)
    sessionMany.pageReady()
    const htmlMany = sessionMany.render({
      selectedSourceId: COMBINE_FIXTURE.A.id,
      selectedItems: defaultImportItemsForSource(COMBINE_FIXTURE.A),
    })
    expect(htmlMany).toContain('One profile')
    expect(htmlMany).toContain('Combine profiles')

    const oneChrome = createFakeNative({
      sources: [
        COMBINE_FIXTURE.A,
        COMBINE_FIXTURE.E,
        COMBINE_FIXTURE.F,
        COMBINE_FIXTURE.G,
      ],
    })
    const sessionOne = createWizardSession(oneChrome)
    sessionOne.pageReady()
    const htmlOne = sessionOne.render({
      selectedSourceId: COMBINE_FIXTURE.A.id,
      selectedItems: defaultImportItemsForSource(COMBINE_FIXTURE.A),
    })
    expect(htmlOne).not.toContain('Combine profiles')
    expect(htmlOne).not.toContain('One profile')
  })

  it('W3: renders combine picker copy, controls, collapse rule, bookmarks sentence, notices, and button labels', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      maxEntries: 3,
    })
    const session = createWizardSession(fake)
    session.pageReady()

    // Entering combine mode from managed source B does NOT pre-tick B.
    session.enter(COMBINE_FIXTURE.B.id)
    expect(session.getDraft().selection.sourceIds).toEqual([])

    // Fresh entry from non-managed Chrome source A pre-ticks A; leave/re-enter preserves ticks.
    const sessionA = createWizardSession(fake)
    sessionA.pageReady()
    sessionA.enter(COMBINE_FIXTURE.A.id)
    expect(sessionA.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
    ])

    // 1 profile ticked -> too-few button, NO bookmarks order sentence.
    let html = sessionA.render()
    assertL10(html)
    const textOne = decodeHtmlText(html)
    expect(textOne).toContain('Pick profiles to combine')
    expect(textOne).toContain('Refresh')
    expect(textOne).toContain(
      'Copy bookmarks and history from several Chrome profiles into this one. Everything stays on this machine.',
    )
    expect(textOne).toContain('Personal')
    expect(textOne).toContain('Work')
    expect(textOne).toContain('Managed')
    expect(textOne).toContain('Side')
    expect(textOne).not.toContain('Microsoft Edge')
    expect(textOne).not.toContain('Chrome Beta')
    expect(textOne).not.toContain('Empty')
    expect(textOne).toContain('Bookmarks')
    expect(textOne).toContain('History')
    expect(textOne).toContain(
      'Combining copies bookmarks and history into this profile. Nothing already here is changed. Saved passwords and signed-in sites are not copied, so an account saved in two profiles is never mixed up.',
    )
    expect(textOne).toContain(
      'You can bring saved passwords in after setup with Password Manager. That is a separate step you do yourself. To copy one profile with its logins, switch to One profile.',
    )
    expect(textOne).not.toContain('Profiles are copied in the order shown.')
    expect(buttonMarkupFor(html, 'Pick two or more profiles')).toContain(
      'disabled=""',
    )
    expect(buttonMarkupFor(html, 'Skip for now')).not.toContain('disabled=""')

    // Tick D -> 2 profiles -> button enabled + bookmarks order sentence shown.
    sessionA.toggleSource(COMBINE_FIXTURE.D.id)
    html = sessionA.render()
    assertL10(html)
    expect(decodeHtmlText(html)).toContain(
      'Profiles are copied in the order shown. Bookmarks from the first one that has any go onto your bookmarks bar if the bar is empty. All other bookmarks go into a folder per profile.',
    )
    expect(buttonMarkupFor(html, 'Combine 2 profiles')).not.toContain(
      'disabled=""',
    )

    // Leave and re-enter combine mode preserves prior ticks for page lifetime.
    sessionA.leave()
    sessionA.enter(COMBINE_FIXTURE.C.id)
    expect(sessionA.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])

    // Untick Bookmarks -> bookmarks order sentence disappears.
    sessionA.toggleItem('bookmarks')
    html = sessionA.render()
    assertL10(html)
    expect(decodeHtmlText(html)).not.toContain(
      'Profiles are copied in the order shown.',
    )

    // Tick C (bookmarks only) while only History is selected -> profile-has-nothing line above start button.
    sessionA.toggleSource(COMBINE_FIXTURE.C.id)
    html = sessionA.render()
    assertL10(html)
    const textMissing = decodeHtmlText(html)
    expect(textMissing).toContain(
      'Work has none of the selected data. Untick it.',
    )
    expect(textMissing.indexOf('has none of the selected data.')).toBeLessThan(
      textMissing.indexOf('Combine 3 profiles'),
    )
    expect(buttonMarkupFor(html, 'Combine 3 profiles')).toContain('disabled=""')

    // Untick History too -> nothing-selected button label.
    sessionA.toggleItem('history')
    html = sessionA.render()
    assertL10(html)
    expect(buttonMarkupFor(html, 'Select what to copy')).toContain(
      'disabled=""',
    )

    // Re-tick Bookmarks and tick B (4 profiles with maxEntries=3) -> too-many label.
    sessionA.toggleItem('bookmarks')
    sessionA.toggleSource(COMBINE_FIXTURE.B.id)
    html = sessionA.render()
    assertL10(html)
    expect(buttonMarkupFor(html, 'Pick up to 3 profiles')).toContain(
      'disabled=""',
    )

    // Collapse to 4 rows when > 4 combinable Chrome profiles, never hiding any ticked row.
    const sixChrome: BrowserOSImportSource[] = Array.from(
      { length: 6 },
      (_, idx) => ({
        ...COMBINE_FIXTURE.A,
        id: `chrome-${idx}`,
        profileLabel: `Chrome ${idx}`,
        profileName: `Chrome ${idx}`,
        displayName: `Google Chrome - Chrome ${idx}`,
      }),
    )
    const collapseState = makeReadyState({ sources: sixChrome })
    const collapseDraft: CombineDraft = {
      active: true,
      selection: { sourceIds: ['chrome-4', 'chrome-5'], items: null },
      cancelRequested: false,
      hiddenErrorOf: null,
      hasEntered: true,
    }
    const collapsedHtml = renderImportStep(
      collapseState,
      noopCombineProps(collapseDraft),
    )
    assertL10(collapsedHtml)
    expect(collapsedHtml).toContain('Chrome 0')
    expect(collapsedHtml).toContain('Chrome 1')
    expect(collapsedHtml).not.toContain('Chrome 2')
    expect(collapsedHtml).not.toContain('Chrome 3')
    expect(collapsedHtml).toContain('Chrome 4')
    expect(collapsedHtml).toContain('Chrome 5')
    expect(collapsedHtml).toContain('Show 2 more profiles')

    // Detecting state disables Refresh and shows "Looking for profiles".
    const detectingHtml = renderImportStep(
      makeReadyState({ status: 'detecting' }),
      noopCombineProps(collapseDraft),
    )
    expect(detectingHtml).toContain('Looking for profiles')
    expect(buttonMarkupFor(detectingHtml, 'Refresh')).toContain('disabled=""')

    // Closed and unsupported notices in combine mode.
    const closedHtml = renderImportStep(
      makeReadyState({ canStartBatch: false }),
      noopCombineProps({
        ...collapseDraft,
        selection: {
          sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
          items: null,
        },
      }),
    )
    assertL10(closedHtml)
    expect(decodeHtmlText(closedHtml)).toContain(
      "An import already ran in this setup, so profiles can't be combined now.",
    )
    expect(buttonMarkupFor(closedHtml, 'Combine 2 profiles')).toContain(
      'disabled=""',
    )

    const unsupportedHtml = renderImportStep(
      makeReadyState({
        capabilities: ['cancelImport'],
        canStartBatch: undefined,
        batchLimits: undefined,
      }),
      noopCombineProps(collapseDraft),
    )
    assertL10(unsupportedHtml)
    expect(decodeHtmlText(unsupportedHtml)).toContain(
      "This version of the browser can't combine profiles. Switch to One profile to import.",
    )
    expect(
      buttonMarkupFor(unsupportedHtml, 'Pick two or more profiles'),
    ).toContain('disabled=""')
  })

  it('W4: managed confirmation asks on every start, Back sends nothing, confirm sends managedConfirmed: true on managed entries only', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.A.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
        [COMBINE_FIXTURE.B.id]: {
          bookmarks: 'crash-before-records',
          history: 'crash-before-records',
        },
      },
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.B.id)

    // First click returns managed-unconfirmed without sending.
    const unconfirmed = session.startCombine()
    expect(unconfirmed.ok).toBe(false)
    if (unconfirmed.ok || unconfirmed.reason !== 'managed-unconfirmed') {
      throw new Error('Expected managed-unconfirmed plan')
    }
    expect(unconfirmed.managed.map((entry) => entry.source.id)).toEqual([
      COMBINE_FIXTURE.B.id,
    ])
    expect(fake.sent).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
    ])

    // Verify exact dialog copy for singular and plural managed profiles.
    expect(managedProfilesDialogBody(unconfirmed.managed)).toBe(
      'Work is managed by an organization. Bookmarks and history from it will be copied into this profile.',
    )
    const secondManaged = {
      ...unconfirmed.managed[0],
      label: 'Corp',
    }
    expect(
      managedProfilesDialogBody([unconfirmed.managed[0], secondManaged]),
    ).toBe(
      'Work and Corp are managed by an organization. Bookmarks and history from them will be copied into this profile.',
    )

    // Dialog component mounts cleanly when closed/open without throwing.
    const ref = createRef<HTMLButtonElement | null>()
    expect(() =>
      renderToStaticMarkup(
        <ManagedProfilesDialog
          open
          managed={unconfirmed.managed}
          onOpenChange={() => undefined}
          onConfirm={() => undefined}
          returnFocus={ref}
        />,
      ),
    ).not.toThrow()

    // Back closes without sending; clicking Start again still asks.
    const secondAsk = session.startCombine()
    expect(secondAsk.ok).toBe(false)
    expect(fake.sent).toHaveLength(1)

    // Confirming click sends START_BATCH_IMPORT with managedConfirmed ONLY on B.
    const confirmed = session.startCombine({ managedConfirmed: true })
    expect(confirmed.ok).toBe(true)
    const batchCall = fake.sent.find(
      ([msg]) => msg === BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    )
    expect(batchCall).toBeDefined()
    expect(batchCall?.[1]).toEqual([
      {
        entries: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
          },
          {
            sourceId: COMBINE_FIXTURE.B.id,
            items: ['bookmarks', 'history'],
            destination: { kind: 'current' },
            managedConfirmed: true,
          },
        ],
      },
    ])

    // Finish (nothing kept), Choose profiles again, then click Start again -> asks again (never stored!).
    fake.finish()
    expect(session.chooseAgain()).toBe(true)
    const reAsk = session.startCombine()
    expect(reAsk.ok).toBe(false)
    if (!reAsk.ok) {
      expect(reAsk.reason).toBe('managed-unconfirmed')
    }
  })

  it('W5: renders nothing of today single picker, legacy phase blocks, or Keychain UI in combine or run views', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)

    const pickerHtml = session.render({
      selectedSourceId: COMBINE_FIXTURE.A.id,
      selectedItems: defaultImportItemsForSource(COMBINE_FIXTURE.A),
    })
    assertL10(pickerHtml)
    expect(pickerHtml).not.toContain('type="radio"')
    expect(pickerHtml).not.toContain('Pick a profile')
    expect(pickerHtml).not.toContain('Also copy my browsing setup')
    expect(pickerHtml).not.toContain('Signed-in sessions (cookies)')
    expect(pickerHtml).not.toContain('Import your Chrome logins')

    session.startCombine()
    const runningHtml = session.render()
    assertL10(runningHtml)
    expect(runningHtml).not.toContain('type="radio"')
    expect(runningHtml).not.toContain('Importing ')
    expect(runningHtml).not.toContain('Import your Chrome logins')
    expect(runningHtml).not.toContain('Combine profiles')

    fake.finish()
    const doneHtml = session.render()
    assertL10(doneHtml)
    expect(doneHtml).not.toContain('Payment cards were skipped.')
    expect(doneHtml).not.toContain('Something went wrong.')
    expect(doneHtml).not.toContain('Import your Chrome logins')
  })
})

describe('Login collision suite (L1-L14)', () => {
  it('L1: combining A and B sends only START_BATCH_IMPORT with bookmarks/history and zero login items', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.B.id)
    const plan = session.startCombine({ managedConfirmed: true })
    expect(plan.ok).toBe(true)
    fake.finish()

    const starts = fake.sent.filter(
      ([msg]) =>
        msg === BrowserOSOnboardingMessage.START_BATCH_IMPORT ||
        msg === BrowserOSOnboardingMessage.START_IMPORT,
    )
    expect(starts).toHaveLength(1)
    expect(starts[0]?.[0]).toBe(BrowserOSOnboardingMessage.START_BATCH_IMPORT)
    const batchPayload = starts[0]?.[1]?.[0] as
      | { entries: Array<{ items: string[]; destination: { kind: string } }> }
      | undefined
    expect(batchPayload?.entries).toHaveLength(2)
    for (const entry of batchPayload?.entries ?? []) {
      expect(entry.destination).toEqual({ kind: 'current' })
      for (const item of entry.items) {
        expect(['bookmarks', 'history']).toContain(item)
      }
    }
    expect(fake.loginItemsRequested).toBe(0)
  })

  it('L2: forged passwords/cookies in batchLimits.items and selection.items still send only bookmarks/history', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()

    const forgedState: BrowserOSOnboardingState = {
      ...session.getState(),
      batchLimits: {
        maxEntries: 8,
        items: ['bookmarks', 'history', 'passwords', 'cookies'],
      },
    }
    const forgedDraft: CombineDraft = {
      active: true,
      selection: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.B.id],
        items: [
          'bookmarks',
          'history',
          'passwords',
          'cookies',
        ] as unknown as CombineItem[],
      },
      cancelRequested: false,
      hiddenErrorOf: null,
      hasEntered: true,
    }
    const plan = startCombineFromClick(
      forgedState,
      forgedDraft,
      session.bridge,
      session.dispatch,
      { managedConfirmed: true },
    )
    expect(plan.ok).toBe(true)
    expect(fake.loginItemsRequested).toBe(0)
    expect(
      fake.sent.filter(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toEqual([])
    const batchArgs = fake.sent.find(
      ([msg]) => msg === BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    )?.[1]?.[0] as { entries: Array<{ items: string[] }> }
    expect(batchArgs.entries.map((entry) => entry.items)).toEqual([
      ['bookmarks', 'history'],
      ['bookmarks', 'history'],
    ])
  })

  it('L3: partial failure then Try again sends only RETRY_IMPORT and never START_IMPORT', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.finish()

    expect(readCombineRun(session.getState())?.outcome).toBe('partial')
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    expect(session.retryCombine()).toBe(true)
    fake.finish()

    expect(fake.sent.map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
      BrowserOSOnboardingMessage.START_BATCH_IMPORT,
      BrowserOSOnboardingMessage.RETRY_IMPORT,
    ])
    expect(fake.sent[2]?.[1]).toBeUndefined()
    expect(fake.loginItemsRequested).toBe(0)
  })

  it('L4: cancel mid-run, Try again, then Continue never sends START_IMPORT', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.step()
    expect(session.cancelCombine()).toBe(true)
    expect(session.retryCombine()).toBe(true)
    fake.finish()
    session.complete()

    expect(fake.sent.map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
      BrowserOSOnboardingMessage.START_BATCH_IMPORT,
      BrowserOSOnboardingMessage.CANCEL_IMPORT,
      BrowserOSOnboardingMessage.RETRY_IMPORT,
      BrowserOSOnboardingMessage.COMPLETE,
    ])
    expect(fake.loginItemsRequested).toBe(0)
  })

  it('L5: deselecting down to one profile disables start, sends nothing, and shows no login rows', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)

    const plan = session.startCombine()
    expect(plan.ok).toBe(false)
    if (!plan.ok) expect(plan.reason).toBe('too-few')
    expect(fake.sent).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
    ])
    const html = session.render()
    assertL10(html)
    expect(buttonMarkupFor(html, 'Pick two or more profiles')).toContain(
      'disabled=""',
    )
    expect(html).not.toContain('Signed-in sessions (cookies)')
    expect(html).not.toContain('Saved passwords</span>')
  })

  it('L6: invalid_request refusal keeps combine mode, shows can-not-combine text, and sends nothing further', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      combine: false,
    })
    const session = createWizardSession(fake)
    session.pageReady()

    // Forge capability on so startCombineFromClick sends START_BATCH_IMPORT to combine:false fake.
    const forgedState = makeReadyState({ sources: COMBINE_FIXTURE_SOURCES })
    const draft: CombineDraft = {
      active: true,
      selection: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
      cancelRequested: false,
      hiddenErrorOf: null,
      hasEntered: true,
    }
    session.dispatch({
      type: 'enter',
      preselect: COMBINE_FIXTURE.A.id,
      state: forgedState,
    })
    session.toggleSource(COMBINE_FIXTURE.D.id)
    startCombineFromClick(forgedState, draft, session.bridge, session.dispatch)

    expect(session.getState().error?.code).toBe('invalid_request')
    expect(session.getDraft().active).toBe(true)
    const html = session.render()
    assertL10(html)
    expect(decodeHtmlText(html)).toContain(
      "This version of the browser can't combine profiles. Switch to One profile to import.",
    )
    expect(fake.sent.map(([msg]) => msg)).toEqual([
      BrowserOSOnboardingMessage.PAGE_READY,
      BrowserOSOnboardingMessage.START_BATCH_IMPORT,
    ])
  })

  it('L7: when combine capability is absent, one-profile payload is unchanged with logins included', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      combine: false,
    })
    const session = createWizardSession(fake)
    session.pageReady()

    const items = defaultImportItemsForSource(COMBINE_FIXTURE.A)
    const expected = startImportRequestFor(COMBINE_FIXTURE.A, items)
    expect(session.startSingle(COMBINE_FIXTURE.A.id, items)).toBe(true)

    const startCall = fake.sent.find(
      ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
    )
    expect(startCall?.[1]).toEqual([expected])
    expect(expected?.items).toContain('passwords')
    expect(expected?.items).toContain('cookies')
  })

  it('L8: forged START_IMPORT after a combine kept data is refused with batch_already_applied', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.finish()

    session.bridge.startImport({
      sourceId: COMBINE_FIXTURE.A.id,
      items: ['passwords', 'cookies'],
    })
    expect(session.getState().error?.code).toBe('batch_already_applied')
  })

  it('L9: reloading during and after a run sends no start of either kind', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const first = createWizardSession(fake)
    first.pageReady()
    first.enter(COMBINE_FIXTURE.A.id)
    first.toggleSource(COMBINE_FIXTURE.D.id)
    first.startCombine()
    fake.step()

    const countBeforeReload1 = fake.sent.length
    const duringReload = createWizardSession(fake, { initialStep: 0 })
    duringReload.pageReady()
    expect(fake.sent.slice(countBeforeReload1)).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
    ])
    expect(readCombineRun(duringReload.getState())?.phase).toBe('running')

    fake.finish()
    const countBeforeReload2 = fake.sent.length
    const afterReload = createWizardSession(fake, { initialStep: 0 })
    afterReload.pageReady()
    expect(fake.sent.slice(countBeforeReload2)).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
    ])
    expect(readCombineRun(afterReload.getState())?.outcome).toBe('succeeded')
  })

  it('L10: full ImportStep markup satisfies copy and forbidden-phrase rules across combine picker and every run state', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    assertL10(session.render())
    session.toggleSource(COMBINE_FIXTURE.D.id)
    assertL10(session.render())

    // Running (starting + active + stopping)
    session.startCombine()
    assertL10(session.render())
    fake.step()
    assertL10(session.render())
    // Simulate Stopping… while still importing
    session.dispatch({ type: 'cancelRequested' })
    assertL10(session.render())
    session.dispatch({ type: 'started' })

    // Partial done
    fake.finish()
    assertL10(session.render())

    // Succeeded done
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    session.retryCombine()
    fake.finish()
    assertL10(session.render())

    // Failed done
    const failFake = createFakeNative({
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
    const failSession = createWizardSession(failFake)
    failSession.pageReady()
    failSession.enter(COMBINE_FIXTURE.A.id)
    failSession.toggleSource(COMBINE_FIXTURE.D.id)
    failSession.startCombine()
    failFake.finish()
    assertL10(failSession.render())

    // Cancelled done
    const cancelFake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const cancelSession = createWizardSession(cancelFake)
    cancelSession.pageReady()
    cancelSession.enter(COMBINE_FIXTURE.A.id)
    cancelSession.toggleSource(COMBINE_FIXTURE.D.id)
    cancelSession.startCombine()
    cancelSession.cancelCombine()
    assertL10(cancelSession.render())
  })

  it('L11: reload after nothing-kept run then Choose profiles again returns to combine mode with run ticks', () => {
    installWindow()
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
    const first = createWizardSession(fake)
    first.pageReady()
    first.enter(COMBINE_FIXTURE.A.id)
    first.toggleSource(COMBINE_FIXTURE.D.id)
    first.startCombine()
    fake.finish()

    // Reload with fresh page state (no memory)
    const reloaded = createWizardSession(fake, { initialStep: 0 })
    reloaded.pageReady()
    expect(reloaded.getStep()).toBe(1)
    expect(reloaded.getDraft().active).toBe(true)
    expect(reloaded.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])

    expect(reloaded.chooseAgain()).toBe(true)
    expect(reloaded.getDraft().active).toBe(true)
    expect(reloaded.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    const html = reloaded.render()
    assertL10(html)
    expect(html).not.toContain('Copy from')
    expect(html).not.toContain('Signed-in sessions (cookies)')
    expect(
      fake.sent.filter(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toEqual([])
  })

  it('L12: refused single -> combine failed nothing kept -> Choose again -> One profile is fresh', () => {
    installWindow()
    let hasInteraction = false
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      interaction: () => hasInteraction,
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
    const session = createWizardSession(fake)
    session.pageReady()

    // Refused one-profile import
    session.startSingle(
      COMBINE_FIXTURE.A.id,
      defaultImportItemsForSource(COMBINE_FIXTURE.A),
    )
    expect(session.getState().error?.code).toBe('user_interaction_required')

    // Enter combine mode -> stale single error is hidden
    session.enter(COMBINE_FIXTURE.A.id)
    expect(readCombineRejection(session.getVisibleState())).toBeNull()

    // Run combine that fails with nothing kept
    hasInteraction = true
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.finish()
    expect(readCombineRun(session.getState())?.outcome).toBe('failed')

    // Choose profiles again, then switch to One profile
    expect(session.chooseAgain()).toBe(true)
    session.leave()

    const visible = session.getVisibleState()
    expect(importPhaseFor(visible.status)).toBe('picker')
    expect(visible.error).toBeUndefined()
    const html = session.render({
      selectedSourceId: COMBINE_FIXTURE.A.id,
      selectedItems: defaultImportItemsForSource(COMBINE_FIXTURE.A),
    })
    expect(html).toContain('Pick a profile')
    expect(html).toContain('Copy from Chrome')
    expect(html).not.toContain('Something went wrong.')
    expect(html).not.toContain('Nothing was copied.')
  })

  it('L13: three reloads with no run preserve combine mode and ticks via shared memory stand-in', () => {
    installWindow()
    const memory = createMemoryStandIn()
    let hasInteraction = false
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      interaction: () => hasInteraction,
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

    // Reload 1: after ticking profiles in combine mode
    const s1 = createWizardSession(fake, { memory })
    expect(s1.getStep()).toBe(0)
    s1.setStep(1)
    s1.pageReady()
    s1.enter(COMBINE_FIXTURE.A.id)
    s1.toggleSource(COMBINE_FIXTURE.D.id)

    const r1 = createWizardSession(fake, { memory })
    r1.pageReady()
    expect(r1.getStep()).toBe(1)
    expect(r1.getDraft().active).toBe(true)
    expect(r1.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10(r1.render())

    // Reload 2: after a refused combine
    r1.startCombine()
    expect(r1.getState().error?.code).toBe('user_interaction_required')

    const r2 = createWizardSession(fake, { memory })
    r2.pageReady()
    expect(r2.getStep()).toBe(1)
    expect(r2.getDraft().active).toBe(true)
    expect(r2.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10(r2.render())

    // Reload 3: after a combine that kept nothing and Choose profiles again
    hasInteraction = true
    r2.startCombine()
    fake.finish()
    expect(r2.chooseAgain()).toBe(true)

    const r3 = createWizardSession(fake, { memory })
    r3.pageReady()
    expect(r3.getStep()).toBe(1)
    expect(r3.getDraft().active).toBe(true)
    expect(r3.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    assertL10(r3.render())
    expect(
      fake.sent.filter(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toEqual([])
  })

  it('L14: all 5 combine run statuses render no legacy phase blocks and block one-profile start handler', () => {
    installWindow()
    const statuses: Array<
      'importing' | 'failed' | 'partial' | 'cancelled' | 'succeeded'
    > = ['importing', 'failed', 'partial', 'cancelled', 'succeeded']

    for (const status of statuses) {
      const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
      const session = createWizardSession(fake)
      const runState = makeRunStateForStatus(status)
      const html = renderImportStep(
        runState,
        noopCombineProps(session.getDraft()),
      )
      assertL10(html)
      expect(html).not.toContain('Current Dest Profile')
      expect(html).not.toContain('Pick a profile')
      expect(html).not.toContain('type="radio"')
      expect(html).not.toContain('Something went wrong.')
      expect(html).not.toContain('Refresh profiles')
      expect(html).not.toContain('Skip for now')
      expect(html).not.toContain('Importing ')
      expect(html).not.toContain('Payment cards were skipped.')

      // Calling the one-profile start handler directly sends nothing (even when draft.active is false!).
      const sentBefore = fake.sent.length
      const started = startSingleImportFromClick(
        runState,
        session.getDraft(),
        COMBINE_FIXTURE.A.id,
        defaultImportItemsForSource(COMBINE_FIXTURE.A),
        session.bridge,
      )
      expect(started).toBe(false)
      expect(fake.sent).toHaveLength(sentBefore)
    }

    // Also verify single start handler is blocked when draft.active is true in picker mode.
    const pickerFake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const pickerSession = createWizardSession(pickerFake)
    pickerSession.pageReady()
    pickerSession.enter(COMBINE_FIXTURE.A.id)
    expect(
      pickerSession.startSingle(
        COMBINE_FIXTURE.A.id,
        defaultImportItemsForSource(COMBINE_FIXTURE.A),
      ),
    ).toBe(false)
    expect(
      pickerFake.sent.filter(
        ([msg]) => msg === BrowserOSOnboardingMessage.START_IMPORT,
      ),
    ).toEqual([])
  })
})

describe('Flow and UI checks (F5-F18, P4)', () => {
  it('F5: overlap summary shows two succeeded rows with Copied and fixed lines', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.startCombine({ managedConfirmed: true })
    fake.finish()

    const html = session.render()
    assertL10(html)
    const text = decodeHtmlText(html)
    expect(text).toContain('Combined 2 profiles.')
    expect(text).toContain('Personal')
    expect(text).toContain('Work')
    expect(text.match(/Copied/g)?.length).toBeGreaterThanOrEqual(4)
    expect(text).toContain('Nothing in this profile was removed or replaced.')
    expect(text).toContain(
      'Saved passwords and signed-in sites were not copied. To bring saved passwords in after setup, use Password Manager. The Import your data card on your new tab page shows how.',
    )
    expect(text).not.toContain('What was copied stays.')
    expect(buttonMarkupFor(html, 'Continue')).not.toContain('disabled=""')
    expect(buttonMarkupFor(html, 'Try again')).toBe('')
    expect(buttonMarkupFor(html, 'Choose profiles again')).toBe('')
  })

  it('F6 & F7: partial unreadable shows both lines, offers Try again, and repair+retry runs only unreadable item', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.finish()

    const partialHtml = session.render()
    assertL10(partialHtml)
    const partialText = decodeHtmlText(partialHtml)
    expect(partialText).toContain("Some things didn't copy.")
    expect(partialText).toContain('What was copied stays.')
    expect(partialText).toContain('Copied')
    expect(partialText).toContain("Couldn't be read")
    expect(buttonMarkupFor(partialHtml, 'Try again')).not.toBe('')
    expect(buttonMarkupFor(partialHtml, 'Choose profiles again')).toBe('')

    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    expect(session.retryCombine()).toBe(true)
    fake.finish()

    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'history')).toBe(2)
    expect(fake.itemRuns(COMBINE_FIXTURE.D.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'bookmarks')).toBe(1)
    expect(fake.itemRuns(COMBINE_FIXTURE.A.id, 'history')).toBe(1)
    expect(decodeHtmlText(session.render())).toContain('Combined 2 profiles.')
  })

  it('F8: crash-after-records shows Stopped part-way, is not retryable, and forged retry gets nothing_to_retry', () => {
    installWindow()
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.D.id]: { history: 'crash-after-records' },
      },
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.finish()

    const run = readCombineRun(session.getState())
    expect(run?.canRetry).toBe(false)
    const html = session.render()
    assertL10(html)
    expect(decodeHtmlText(html)).toContain(
      'Stopped part-way. What was copied stays.',
    )
    expect(buttonMarkupFor(html, 'Try again')).toBe('')
    expect(session.retryCombine()).toBe(false)

    // Forged retry gets nothing_to_retry and leaves page usable
    session.bridge.retryImport()
    expect(session.getState().error?.code).toBe('nothing_to_retry')
    const afterRefusal = session.render()
    assertL10(afterRefusal)
    expect(decodeHtmlText(afterRefusal)).toContain(
      'There is nothing left to try again.',
    )
    expect(buttonMarkupFor(afterRefusal, 'Continue')).not.toContain(
      'disabled=""',
    )
  })

  it('F9: cancel mid-run preserves A, cancels later sources, shows Stopping… until settled, and no-ops when idle', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.B.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)

    // Cancel while idle sends nothing
    expect(session.cancelCombine()).toBe(false)
    expect(fake.sent).toEqual([
      [BrowserOSOnboardingMessage.PAGE_READY, undefined],
    ])

    session.startCombine({ managedConfirmed: true })
    // Finish A's two items so B is now running
    fake.step()
    fake.step()
    expect(readCombineRun(session.getState())?.current?.sourceId).toBe(
      COMBINE_FIXTURE.B.id,
    )

    // Verify Stopping… renders while importing + cancelRequested
    const stoppingDraft = combineDraftReducer(session.getDraft(), {
      type: 'cancelRequested',
    })
    expect(isStoppingCombine(session.getState(), stoppingDraft)).toBe(true)
    const stoppingHtml = renderImportStep(
      session.getState(),
      noopCombineProps(stoppingDraft),
    )
    expect(buttonMarkupFor(stoppingHtml, 'Stopping…')).toContain('disabled=""')

    // Execute real cancel -> fake settles immediately; Stopping… clears automatically
    expect(session.cancelCombine()).toBe(true)
    expect(isStoppingCombine(session.getState(), session.getDraft())).toBe(
      false,
    )
    const settledRun = readCombineRun(session.getState())
    expect(settledRun?.phase).toBe('done')
    expect(settledRun?.rows[0]?.lines.every((l) => l.kind === 'copied')).toBe(
      true,
    )
    expect(
      settledRun?.rows[2]?.lines.every((l) => l.kind === 'not-copied'),
    ).toBe(true)

    // Cancel again once settled sends nothing
    const sentCount = fake.sent.length
    expect(session.cancelCombine()).toBe(false)
    expect(fake.sent).toHaveLength(sentCount)
  })

  it('F10: Choose profiles again survives empty detecting snapshot and is hidden when anything was kept', () => {
    installWindow()
    const failFake = createFakeNative({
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
    const failSession = createWizardSession(failFake)
    failSession.pageReady()
    failSession.enter(COMBINE_FIXTURE.A.id)
    failSession.toggleSource(COMBINE_FIXTURE.D.id)
    failSession.startCombine()
    failFake.finish()

    expect(
      buttonMarkupFor(failSession.render(), 'Choose profiles again'),
    ).not.toBe('')
    expect(failSession.chooseAgain()).toBe(true)

    // Fake emits intermediate { status: 'detecting', sources: [] } before ready
    expect(
      failSession
        .getStates()
        .some((s) => s.status === 'detecting' && s.sources.length === 0),
    ).toBe(true)
    expect(failSession.getDraft().active).toBe(true)
    expect(failSession.getDraft().selection.sourceIds).toEqual([
      COMBINE_FIXTURE.A.id,
      COMBINE_FIXTURE.D.id,
    ])
    expect(readCombineRun(failSession.getState())).toBeNull()

    // When something was kept, Choose profiles again is hidden and handler sends nothing
    const keptFake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const keptSession = createWizardSession(keptFake)
    keptSession.pageReady()
    keptSession.enter(COMBINE_FIXTURE.A.id)
    keptSession.toggleSource(COMBINE_FIXTURE.D.id)
    keptSession.startCombine()
    keptFake.finish()
    expect(buttonMarkupFor(keptSession.render(), 'Choose profiles again')).toBe(
      '',
    )
    expect(keptSession.chooseAgain()).toBe(false)
  })

  it('F11: reload during and after a run moves wizard from Welcome step 0 to Import step 1 once', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const initial = createWizardSession(fake)
    initial.pageReady()
    initial.enter(COMBINE_FIXTURE.A.id)
    initial.toggleSource(COMBINE_FIXTURE.D.id)
    initial.startCombine()
    fake.step()

    // Reload during run from step 0 -> moves to step 1 and renders running view
    const during = createWizardSession(fake, { initialStep: 0 })
    during.pageReady()
    expect(during.getStep()).toBe(1)
    expect(decodeHtmlText(during.render())).toContain('Combining profiles…')

    // After finishing, moving forward to step 2 is NOT overridden by later snapshots (latched!)
    fake.finish()
    during.setStep(2)
    during.pageReady()
    expect(during.getStep()).toBe(2)

    // Reload after run from step 0 -> moves to step 1 and renders done view
    const after = createWizardSession(fake, { initialStep: 0 })
    after.pageReady()
    expect(after.getStep()).toBe(1)
    expect(decodeHtmlText(after.render())).toContain('Combined 2 profiles.')
  })

  it('F12: every refusal code shows in the right place, leaves page usable, clears on next snapshot, and invalid_source has Refresh', () => {
    installWindow()
    const codes = [
      'user_interaction_required',
      'import_in_progress',
      'batch_already_applied',
      'invalid_request',
      'profile_creation_not_allowed',
      'too_many_sources',
      'no_supported_items',
      'managed_source_unconfirmed',
      'invalid_source',
      'nothing_to_retry',
      'unexpected_native_code',
    ]
    const pickerDraft: CombineDraft = {
      active: true,
      selection: {
        sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
        items: null,
      },
      cancelRequested: false,
      hiddenErrorOf: null,
      hasEntered: true,
    }

    for (const code of codes) {
      const pickerState = makeReadyState({
        error: { code, message: `raw:${code}` },
      })
      const rejection = readCombineRejection(pickerState)
      expect(rejection).not.toBeNull()

      const pickerHtml = renderImportStep(
        pickerState,
        noopCombineProps(pickerDraft),
      )
      assertL10(pickerHtml)
      const pickerText = decodeHtmlText(pickerHtml)
      expect(pickerText).toContain(rejection?.text ?? '')
      expect(pickerText).not.toContain(`raw:${code}`)
      expect(pickerText.indexOf(rejection?.text ?? '')).toBeLessThan(
        pickerText.indexOf('Combine 2 profiles'),
      )
      expect(buttonMarkupFor(pickerHtml, 'Skip for now')).not.toContain(
        'disabled=""',
      )
      if (code === 'invalid_source') {
        expect(buttonMarkupFor(pickerHtml, 'Refresh')).not.toContain(
          'disabled=""',
        )
      }

      // Run view: refusal sits directly under the headline before the profile rows
      const runState = makeReadyState({
        status: 'partial',
        canStartBatch: false,
        error: { code, message: `raw:${code}` },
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
              { item: 'bookmarks', status: 'succeeded', importedCount: 1 },
            ],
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
            items: [{ item: 'history', status: 'failed', importedCount: 0 }],
          },
        ],
      })
      const runHtml = renderImportStep(runState, noopCombineProps(pickerDraft))
      assertL10(runHtml)
      const runText = decodeHtmlText(runHtml)
      expect(runText).toContain(rejection?.text ?? '')
      expect(runText.indexOf("Some things didn't copy.")).toBeLessThan(
        runText.indexOf(rejection?.text ?? ''),
      )
      expect(runText.indexOf(rejection?.text ?? '')).toBeLessThan(
        runText.indexOf('Personal'),
      )
      expect(buttonMarkupFor(runHtml, 'Continue')).not.toContain('disabled=""')
    }

    // Cleared on next snapshot without error
    const cleanHtml = renderImportStep(
      makeReadyState(),
      noopCombineProps(pickerDraft),
    )
    expect(decodeHtmlText(cleanHtml)).not.toContain(
      'Click the button again to start.',
    )
  })

  it('F13: single import works as today and transitions combine support to closed', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()

    const items = defaultImportItemsForSource(COMBINE_FIXTURE.A)
    expect(session.startSingle(COMBINE_FIXTURE.A.id, items)).toBe(true)
    fake.finish()

    expect(session.getState().status).toBe('succeeded')
    expect(readCombineRun(session.getState())).toBeNull()
    expect(combineSupportFor(session.getState()).kind).toBe('closed')
  })

  it('F14: Skip for now is available and enabled in both one-profile and combine modes', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()

    const singleSkip = buttonMarkupFor(session.render(), 'Skip for now')
    expect(singleSkip).toContain('Skip for now')
    expect(singleSkip).not.toContain('disabled=""')

    session.enter(COMBINE_FIXTURE.A.id)
    const combineSkip = buttonMarkupFor(session.render(), 'Skip for now')
    expect(combineSkip).toContain('Skip for now')
    expect(combineSkip).not.toContain('disabled=""')
  })

  it('F15: while phase === running, Continue, Skip, and Finish are never rendered', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()

    const html = session.render()
    const text = decodeHtmlText(html)
    expect(buttonMarkupFor(html, 'Cancel')).not.toContain('disabled=""')
    expect(text).not.toContain('Continue')
    expect(text).not.toContain('Skip for now')
    expect(text).not.toContain('Finish')
  })

  it('F16: policy change mid-run leaves later history item pending -> Not copied, non-retryable, and forged retry fails', () => {
    installWindow()
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const session = createWizardSession(fake)
    session.pageReady()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()

    // First item (A bookmarks) runs; policy drops history mid-run
    fake.step()
    fake.setAllowedItems(['bookmarks'])
    fake.finish()

    const run = readCombineRun(session.getState())
    expect(run?.phase).toBe('done')
    expect(run?.canRetry).toBe(false)
    const dHistoryLine = run?.rows[1]?.lines.find((l) => l.item === 'history')
    expect(dHistoryLine?.kind).toBe('not-copied')
    expect(dHistoryLine?.retryable).toBe(false)

    const html = session.render()
    assertL10(html)
    expect(decodeHtmlText(html)).toContain('Not copied')
    expect(buttonMarkupFor(html, 'Try again')).toBe('')

    session.bridge.retryImport()
    expect(session.getState().error?.code).toBe('nothing_to_retry')
  })

  it('F17: mode switches hide stale errors both ways while next snapshot error renders normally', () => {
    installWindow()
    let hasInteraction = false
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      interaction: () => hasInteraction,
    })
    const session = createWizardSession(fake)
    session.pageReady()

    // Refused combine -> switch to One profile -> combine error hidden
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    expect(session.getState().error?.code).toBe('user_interaction_required')
    expect(decodeHtmlText(session.render())).toContain(
      'Click the button again to start.',
    )

    session.leave()
    expect(session.getVisibleState().error).toBeUndefined()
    expect(decodeHtmlText(session.render())).not.toContain(
      'user_interaction_required',
    )

    // Refused single import -> shows in One profile, then hidden upon switching to Combine
    session.startSingle(
      COMBINE_FIXTURE.A.id,
      defaultImportItemsForSource(COMBINE_FIXTURE.A),
    )
    expect(session.getVisibleState().error?.code).toBe(
      'user_interaction_required',
    )
    expect(decodeHtmlText(session.render())).toContain(
      'user_interaction_required',
    )

    session.enter(COMBINE_FIXTURE.A.id)
    expect(session.getVisibleState().error).toBeUndefined()
    expect(decodeHtmlText(session.render())).not.toContain(
      'Click the button again to start.',
    )

    // Next snapshot error shows as usual
    session.startCombine()
    expect(session.getVisibleState().error?.code).toBe(
      'user_interaction_required',
    )
    expect(decodeHtmlText(session.render())).toContain(
      'Click the button again to start.',
    )
    hasInteraction = true
  })

  it('F18: running line names B as Profile 2 of 3 on first run and Profile 2 of 4 on retry', () => {
    installWindow()
    // First run: 3 profiles (A, B, D)
    const firstFake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    const first = createWizardSession(firstFake)
    first.pageReady()
    first.enter(COMBINE_FIXTURE.A.id)
    first.toggleSource(COMBINE_FIXTURE.B.id)
    first.toggleSource(COMBINE_FIXTURE.D.id)
    first.startCombine({ managedConfirmed: true })
    // Finish A's 2 items so B is active
    firstFake.step()
    firstFake.step()
    expect(decodeHtmlText(first.render())).toContain('Profile 2 of 3: Work')

    // Retry of B alone among 4 profiles (A, B, C, D)
    const retryFake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: {
        [COMBINE_FIXTURE.B.id]: { history: 'unreadable' },
      },
    })
    const retry = createWizardSession(retryFake)
    retry.pageReady()
    retry.enter(COMBINE_FIXTURE.A.id)
    retry.toggleSource(COMBINE_FIXTURE.B.id)
    retry.toggleSource(COMBINE_FIXTURE.C.id)
    retry.toggleSource(COMBINE_FIXTURE.D.id)
    retry.startCombine({ managedConfirmed: true })
    retryFake.finish()

    retryFake.repair(COMBINE_FIXTURE.B.id, 'history')
    expect(retry.retryCombine()).toBe(true)
    const retryHtml = retry.render()
    expect(decodeHtmlText(retryHtml)).toContain('Profile 2 of 4: Work')
  })

  it('P4: onboarding sends only the 8 known messages and no payload carries credential fields', () => {
    installWindow()
    const knownMessages = new Set<string>(
      Object.values(BrowserOSOnboardingMessage),
    )
    expect(knownMessages.size).toBe(8)

    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    const session = createWizardSession(fake)
    session.pageReady()
    session.refresh()
    session.enter(COMBINE_FIXTURE.A.id)
    session.toggleSource(COMBINE_FIXTURE.D.id)
    session.startCombine()
    fake.step()
    session.cancelCombine()
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    session.retryCombine()
    fake.finish()
    session.complete()

    const credentialKeyPattern =
      /^(?:password|passwords|cookie|cookies|token|secret|credential|credentials|username|accountName|email|keychain)$/i
    const keys = new Set<string>()
    for (const [message, args] of fake.sent) {
      expect(knownMessages.has(message)).toBe(true)
      collectObjectKeys(args, keys)
      const serialized = JSON.stringify(args ?? null)
      expect(serialized).not.toContain('synth-pw-')
      expect(serialized).not.toContain('shared@example.test')
      if (message === BrowserOSOnboardingMessage.START_BATCH_IMPORT) {
        expect(serialized).not.toContain('passwords')
        expect(serialized).not.toContain('cookies')
      }
    }
    for (const key of keys) {
      expect(key).not.toMatch(credentialKeyPattern)
    }

    // Verify combinableSources never leaks non-Chrome or empty sources
    const support = combineSupportFor(makeReadyState())
    expect(support.kind).toBe('ready')
    if (support.kind !== 'unsupported') {
      expect(
        combinableSources(makeReadyState(), support.limits).map(
          (entry) => entry.source.id,
        ),
      ).toEqual([
        COMBINE_FIXTURE.A.id,
        COMBINE_FIXTURE.B.id,
        COMBINE_FIXTURE.C.id,
        COMBINE_FIXTURE.D.id,
      ])
    }
    expect(
      planCombine(
        makeReadyState(),
        {
          sourceIds: [COMBINE_FIXTURE.A.id, COMBINE_FIXTURE.D.id],
          items: null,
        },
        { managedConfirmed: false },
      ).ok,
    ).toBe(true)
  })

  it('aligns CombineRunCard completion headline with empty, mixed, split, and retained-failure runs', () => {
    installWindow()

    // All empty -> "Nothing to copy.", never "Combined 2 profiles."
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.A.id]: { bookmarks: 'empty', history: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty', history: 'empty' },
        },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain('Nothing to copy.')
      expect(text).not.toContain('Combined 2 profiles.')
    }

    // Mixed history (Personal copied, Side empty) -> "History copied.", no profile count
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
        script: { [COMBINE_FIXTURE.D.id]: { history: 'empty' } },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain('History copied.')
      expect(text).not.toContain('Combined 2 profiles.')
      expect(text).not.toContain('Bookmarks copied.')
    }

    // Mixed bookmarks (Personal copied, Side empty) -> "Bookmarks copied.", no profile count
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['bookmarks'],
        script: { [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' } },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain('Bookmarks copied.')
      expect(text).not.toContain('Combined 2 profiles.')
      expect(text).not.toContain('History copied.')
    }

    // Split contributions (Personal bookmarks only, Side history only) -> "Bookmarks and history copied."
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' },
        },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain('Bookmarks and history copied.')
      expect(text).not.toContain('Combined 2 profiles.')
    }

    // Failed run with retained records (crash-after-records) -> never says "Nothing was copied."
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'crash-after-records' },
          [COMBINE_FIXTURE.D.id]: { history: 'crash-before-records' },
        },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const run = readCombineRun(session.getState())
      expect(run?.outcome).toBe('failed')
      expect(run?.keptAnything).toBe(true)

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain("Some things didn't copy.")
      expect(text).toContain('What was copied stays.')
      expect(text).toContain('Stopped part-way. What was copied stays.')
      expect(text).not.toContain('Nothing was copied.')
    }

    // Failed run with zero retained records -> "Nothing was copied." and no "What was copied stays."
    {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: ['history'],
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'crash-before-records' },
          [COMBINE_FIXTURE.D.id]: { history: 'crash-before-records' },
        },
      })
      const session = createWizardSession(fake)
      session.pageReady()
      session.enter(COMBINE_FIXTURE.A.id)
      session.toggleSource(COMBINE_FIXTURE.D.id)
      session.startCombine()
      fake.finish()

      const run = readCombineRun(session.getState())
      expect(run?.outcome).toBe('failed')
      expect(run?.keptAnything).toBe(false)

      const html = session.render()
      assertL10(html)
      const text = decodeHtmlText(html)
      expect(text).toContain('Nothing was copied.')
      expect(text).not.toContain('What was copied stays.')
    }
  })
})
