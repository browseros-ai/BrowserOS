import { describe, expect, it } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { SYNTHETIC_ONBOARDING_SOURCES } from '../import-session/adapters-mock'
import {
  createFakeClock,
  createFakeTransport,
} from '../import-session/adapters-testing'
import {
  createSessionModel,
  type OnboardingIntent,
  type OnboardingView,
  projectOnboardingView,
  reduceSessionModel,
} from '../import-session/model'
import { policyForProduct } from '../import-session/policy'
import { createOnboardingSession } from '../import-session/session'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportSource,
  type BrowserOSOnboardingState,
  type HostPlatform,
} from '../import-session/wire'
import { effectiveOnboardingStep } from '../Onboarding'
import { ImportStep } from './ImportStep'

const APP_POLICY = policyForProduct('app-onboard')

const NEW_CAPABILITIES = [
  'multiProfileImport',
  'cancelImport',
  'retryImport',
  'itemOutcomes',
] as const

/** Synthetic Chrome/Edge sources advertising full single-profile items (zero real data). */
const SYNTHETIC_FULL_SOURCES: readonly BrowserOSImportSource[] = [
  {
    id: 'syn-chrome-personal',
    displayName: 'Google Chrome - Personal',
    browserName: 'Google Chrome',
    profileName: '',
    profileLabel: 'Personal',
    accountName: 'a@example.test',
    isManaged: false,
    supportedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'searchEngines',
      'autofill',
      'extensions',
    ],
    recommendedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
  },
  {
    id: 'syn-chrome-work-managed',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    profileLabel: 'Work',
    accountName: 'b@example.test',
    isManaged: true,
    supportedItems: [
      'history',
      'bookmarks',
      'cookies',
      'passwords',
      'autofill',
    ],
    recommendedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
  },
  {
    id: 'syn-chrome-work-dup',
    displayName: 'Google Chrome - Work',
    browserName: 'Google Chrome',
    profileName: 'Work',
    profileLabel: 'Work',
    accountName: 'c@example.test',
    isManaged: false,
    supportedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
    recommendedItems: ['history', 'bookmarks'],
  },
  {
    id: 'syn-edge-side',
    displayName: 'Microsoft Edge - Side',
    browserName: 'Microsoft Edge',
    profileName: 'Side',
    profileLabel: 'Side',
    accountName: '',
    isManaged: false,
    supportedItems: ['history', 'bookmarks', 'cookies', 'passwords'],
    recommendedItems: ['history', 'bookmarks'],
  },
]

function makeState(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return {
    apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
    status: 'ready',
    sources: [...SYNTHETIC_FULL_SOURCES],
    ...overrides,
  }
}

function makeBatchState(
  overrides: Partial<BrowserOSOnboardingState> = {},
): BrowserOSOnboardingState {
  return makeState({
    capabilities: [...NEW_CAPABILITIES],
    platform: 'mac',
    currentProfile: { name: 'Person 1' },
    canStartBatch: true,
    batchLimits: { maxEntries: 8, items: ['history', 'bookmarks'] },
    ...overrides,
  })
}

function projectView(
  snapshots: readonly BrowserOSOnboardingState[],
  options: {
    platform?: HostPlatform
    intents?: readonly OnboardingIntent[]
  } = {},
): OnboardingView {
  let model = createSessionModel(APP_POLICY, options.platform ?? 'mac')
  for (const snapshot of snapshots) {
    model = reduceSessionModel(model, {
      type: 'snapshotReceived',
      state: snapshot,
    })
  }
  for (const intent of options.intents ?? []) {
    model = reduceSessionModel(model, { type: 'intent', intent })
  }
  return projectOnboardingView(model)
}

function renderView(view: OnboardingView): string {
  return renderToStaticMarkup(
    <ImportStep
      view={view}
      onIntent={() => undefined}
      onContinue={() => undefined}
    />,
  )
}

function checklistRowFor(html: string, label: string): string {
  const checklistStart = html.indexOf('What to copy')
  const labelIndex = html.indexOf(`>${label}</span>`, checklistStart)
  if (checklistStart === -1 || labelIndex === -1) return ''
  const rowStart = html.lastIndexOf('<label', labelIndex)
  const rowEnd = html.indexOf('</label>', labelIndex)
  return html.slice(rowStart, rowEnd + '</label>'.length)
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

describe('ImportStep — P-old-native single-profile fallback', () => {
  it('renders radio group, expanded checklist, default vs optional split, and macOS Keychain hint', () => {
    const view = projectView([makeState()])
    const html = renderView(view)

    const checklistStart = html.indexOf('What to copy')
    const profileListHtml = html.slice(0, checklistStart)
    expect(view.mode).toBe('single')
    expect(profileListHtml).toContain('role="radiogroup"')
    expect(profileListHtml.match(/type="radio"/g)).toHaveLength(4)
    expect(profileListHtml).not.toContain('type="checkbox"')
    expect(html).toContain('Pick a profile')
    expect(html).toContain('Personal')
    expect(html).toContain('Microsoft Edge')
    expect(html).toContain('What to copy')
    expect(html).toContain('5 categories selected')
    for (const label of [
      'History',
      'Bookmarks',
      'Signed-in sessions (cookies)',
      'Saved passwords',
      'Autofill',
    ]) {
      expect(checklistRowFor(html, label)).toContain('aria-checked="true"')
    }
    const detailsStart = html.indexOf('<details')
    const detailsEnd = html.indexOf('</details>', detailsStart)
    const details = html.slice(detailsStart, detailsEnd)
    expect(html).toContain('Also copy my browsing setup')
    expect(details).toContain('Search engines')
    expect(details).toContain('Extensions')
    expect(checklistRowFor(html, 'Search engines')).toContain(
      'aria-checked="false"',
    )
    expect(checklistRowFor(html, 'Extensions')).toContain(
      'aria-checked="false"',
    )
    expect(html).toContain('macOS may ask for your Mac login password.')
    expect(html).not.toContain('Always Allow')
    expect(html).not.toContain('/icon/keychain-prompt.png')
    expect(buttonMarkupFor(html, 'Copy from Chrome')).not.toContain(
      'disabled=""',
    )
    expect(buttonMarkupFor(html, 'Skip for now')).not.toContain('disabled=""')
  })

  it('disables submit when all items are unchecked, detecting, empty sources, or zero supported items', () => {
    const emptyItemsView = projectView([makeState()], {
      intents: [
        {
          type: 'toggleItem',
          sourceId: 'syn-chrome-personal',
          item: 'history',
        },
        {
          type: 'toggleItem',
          sourceId: 'syn-chrome-personal',
          item: 'bookmarks',
        },
        {
          type: 'toggleItem',
          sourceId: 'syn-chrome-personal',
          item: 'cookies',
        },
        {
          type: 'toggleItem',
          sourceId: 'syn-chrome-personal',
          item: 'passwords',
        },
        {
          type: 'toggleItem',
          sourceId: 'syn-chrome-personal',
          item: 'autofill',
        },
      ],
    })
    const emptyItemsHtml = renderView(emptyItemsView)
    expect(emptyItemsHtml).toContain('0 categories selected')
    expect(buttonMarkupFor(emptyItemsHtml, 'Select what to copy')).toContain(
      'disabled=""',
    )

    const detectingHtml = renderView(
      projectView([makeState({ status: 'detecting' })]),
    )
    expect(detectingHtml).toContain('Looking for profiles')
    expect(buttonMarkupFor(detectingHtml, 'Copy from Chrome')).toContain(
      'disabled=""',
    )
    expect(buttonMarkupFor(detectingHtml, 'Skip for now')).not.toContain(
      'disabled=""',
    )

    const noSourcesHtml = renderView(projectView([makeState({ sources: [] })]))
    expect(noSourcesHtml).toContain('No profiles found.')
    expect(buttonMarkupFor(noSourcesHtml, 'Pick a profile')).toContain(
      'disabled=""',
    )
    expect(buttonMarkupFor(noSourcesHtml, 'Skip for now')).not.toContain(
      'disabled=""',
    )

    const unsupportedHtml = renderView(
      projectView([
        makeState({
          sources: [
            {
              ...SYNTHETIC_FULL_SOURCES[0],
              supportedItems: [],
              recommendedItems: [],
            },
          ],
        }),
      ]),
    )
    expect(
      buttonMarkupFor(unsupportedHtml, 'Nothing to copy from this profile'),
    ).toContain('disabled=""')
    expect(unsupportedHtml).toContain('Nothing to copy')
    expect(unsupportedHtml).not.toContain('What to copy')
  })

  it('renders single-profile importing progress with Keychain reminder and without Cancel or Skip', () => {
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock: createFakeClock(), fallbackPlatform: 'mac' },
      APP_POLICY,
    )
    const unsub = session.subscribe(() => undefined)
    transport.push(makeState())
    expect(session.dispatch({ type: 'submitImport' }).ok).toBe(true)
    expect(transport.sent.at(-1)?.kind).toBe('START_IMPORT')

    transport.push(
      makeState({
        status: 'importing',
        progress: {
          currentItem: 'cookies',
          currentSourceId: SYNTHETIC_FULL_SOURCES[0].id,
          currentSourceName: SYNTHETIC_FULL_SOURCES[0].displayName,
          completedItems: ['history', 'bookmarks'],
          totalItems: 5,
          completedSources: 0,
          totalSources: 1,
        },
        results: [
          {
            sourceId: SYNTHETIC_FULL_SOURCES[0].id,
            displayName: SYNTHETIC_FULL_SOURCES[0].displayName,
            status: 'importing',
          },
        ],
      }),
    )

    const html = renderView(session.getView())
    unsub()

    expect(html).toContain('Importing Signed-in sessions (cookies)...')
    expect(html).toContain('Google Chrome - Personal')
    expect(html).toContain('2 / 5 items')
    expect(html).toContain('If macOS asks')
    expect(html).not.toContain('Always Allow')
    expect(html).not.toContain('>Cancel<')
    expect(html).not.toContain('Skip for now')
  })

  it('renders truthful single-profile succeeded, missing progress, empty completedItems, and failed states', () => {
    const succeededHtml = renderView(
      projectView([
        makeState({
          status: 'succeeded',
          progress: {
            completedItems: [
              'history',
              'bookmarks',
              'cookies',
              'passwords',
              'autofill',
            ],
            totalItems: 5,
            completedSources: 1,
            totalSources: 1,
          },
          results: [
            {
              sourceId: SYNTHETIC_FULL_SOURCES[0].id,
              displayName: SYNTHETIC_FULL_SOURCES[0].displayName,
              status: 'succeeded',
            },
          ],
        }),
      ]),
    )
    expect(succeededHtml).toContain(
      'Copied 5 items from Google Chrome - Personal.',
    )
    expect(succeededHtml).toContain('History, Bookmarks')
    expect(succeededHtml).toContain('Continue')
    expect(succeededHtml).not.toContain('Skip for now')

    const missingProgressHtml = renderView(
      projectView([makeState({ status: 'succeeded' })]),
    )
    expect(missingProgressHtml).toContain('Copied 0 items from Personal.')
    expect(missingProgressHtml).toContain('No item details reported')

    const emptyCompletedHtml = renderView(
      projectView([
        makeState({
          status: 'succeeded',
          progress: { completedItems: [], totalItems: 5 },
        }),
      ]),
    )
    expect(emptyCompletedHtml).toContain('Copied 0 items from Personal.')
    expect(emptyCompletedHtml).toContain('No completed items reported')

    let inSessionModel = createSessionModel(APP_POLICY, 'mac')
    inSessionModel = reduceSessionModel(inSessionModel, {
      type: 'snapshotReceived',
      state: makeState(),
    })
    inSessionModel = reduceSessionModel(inSessionModel, {
      type: 'intent',
      intent: { type: 'submitImport' },
    })
    inSessionModel = reduceSessionModel(inSessionModel, {
      type: 'snapshotReceived',
      state: makeState({
        status: 'failed',
        error: {
          code: 'import_failed',
          message: 'Close Chrome before importing.',
        },
      }),
    })
    const failedHtml = renderView(projectOnboardingView(inSessionModel))
    expect(failedHtml).toContain('Something went wrong.')
    expect(failedHtml).toContain('Close Chrome before importing.')
    expect(failedHtml).toContain('Try again')
    expect(failedHtml).toContain('Change selection')
    expect(failedHtml).toContain('Refresh profiles')
    expect(buttonMarkupFor(failedHtml, 'Skip for now')).not.toContain(
      'disabled=""',
    )
  })

  it('keeps a selected profile outside the first four visible while collapsed', () => {
    const sources = Array.from({ length: 7 }, (_, index) => ({
      ...SYNTHETIC_FULL_SOURCES[0],
      id: `syn-profile-${index}`,
      profileName: `Person ${index}`,
      profileLabel: `Person ${index}`,
    }))
    const view = projectView([makeState({ sources })], {
      intents: [{ type: 'toggleSource', sourceId: 'syn-profile-6' }],
    })
    const html = renderView(view)

    expect(html).toContain('Person 6')
    expect(html).not.toContain('Person 3')
    expect(html).not.toContain('Person 4')
    expect(html).toContain('Show 3 more profiles')
    expect(html.match(/type="radio"/g)).toHaveLength(4)
  })
})

describe('ImportStep — P-new single-profile preservation vs multi-profile batch', () => {
  it('preserves 1-click single-profile START_IMPORT for 1 source -> current with full items and macOS Keychain', () => {
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock: createFakeClock(), fallbackPlatform: 'mac' },
      APP_POLICY,
    )
    const unsub = session.subscribe(() => undefined)
    transport.push(makeBatchState())

    const view = session.getView()
    const html = renderView(view)

    const fieldsetStart = html.indexOf('<fieldset')
    const fieldsetEnd = html.indexOf('</fieldset>', fieldsetStart)
    const profileListHtml = html.slice(fieldsetStart, fieldsetEnd)
    expect(view.mode).toBe('batch')
    expect(view.picker.isBatchImport).toBe(false)
    expect(view.picker.keychainNotice.required).toBe(true)
    expect(fieldsetStart).toBeGreaterThan(-1)
    expect(profileListHtml).toContain('aria-label="Browser profiles"')
    expect(html).toContain('Pick profiles (1 selected)')
    expect(profileListHtml.match(/type="checkbox"/g)).toHaveLength(4)
    expect(profileListHtml).not.toContain('type="radio"')
    expect(html).toContain('Managed')
    expect(html).toContain('a@example.test')
    expect(html).toContain('b@example.test')
    expect(html).toContain('c@example.test')
    expect(html).toContain('Copying into this profile (Person 1)')
    expect(html).toContain('Copy into a new profile')
    expect(html).toContain('What to copy')
    expect(html).toContain('Saved passwords')
    expect(html).toContain('Signed-in sessions (cookies)')
    expect(html).toContain('macOS may ask for your Mac login password.')
    expect(buttonMarkupFor(html, 'Copy from Chrome')).not.toContain(
      'disabled=""',
    )

    expect(session.dispatch({ type: 'submitImport' }).ok).toBe(true)
    expect(transport.sent.at(-1)?.kind).toBe('START_IMPORT')
    unsub()
  })

  it('switches 1 source -> new into batch review with history/bookmarks only and zero Keychain', () => {
    const view = projectView([makeBatchState()], {
      intents: [
        {
          type: 'setDestination',
          sourceId: 'syn-chrome-personal',
          destination: { kind: 'new', profileName: 'Personal Fresh' },
        },
      ],
    })
    const html = renderView(view)

    expect(view.picker.isBatchImport).toBe(true)
    expect(view.picker.sensitiveItemsExcludedForBatch).toBe(true)
    expect(view.picker.keychainNotice.required).toBe(false)
    expect(html).toContain('Destinations &amp; items')
    expect(html).toContain('new profile')
    expect(html).toContain('value="Personal Fresh"')
    expect(html).toContain('Use this profile')
    expect(html).toContain('History')
    expect(html).toContain('Bookmarks')
    expect(html).not.toContain('Saved passwords')
    expect(html).not.toContain('Signed-in sessions (cookies)')
    expect(html).toContain(
      'Multi-profile import copies bookmarks and history only.',
    )
    expect(html).not.toContain('macOS may ask for your Mac login password.')
    expect(buttonMarkupFor(html, 'Copy into new profile')).not.toContain(
      'disabled=""',
    )
  })

  it('renders multi-profile batch review, managed confirmation, duplicate names, and maxEntries limit', () => {
    const pendingManagedView = projectView([makeBatchState()], {
      intents: [{ type: 'toggleSource', sourceId: 'syn-chrome-work-managed' }],
    })
    expect(pendingManagedView.picker.pendingManagedConfirmation).toEqual({
      sourceId: 'syn-chrome-work-managed',
      label: 'Work',
      displayName: 'Google Chrome - Work',
      accountName: 'b@example.test',
    })

    const batchView = projectView(
      [
        makeBatchState({
          batchLimits: { maxEntries: 3, items: ['history', 'bookmarks'] },
        }),
      ],
      {
        intents: [
          { type: 'confirmManaged', sourceId: 'syn-chrome-work-managed' },
          { type: 'toggleSource', sourceId: 'syn-chrome-work-dup' },
        ],
      },
    )
    const html = renderView(batchView)

    expect(batchView.picker.selectedCount).toBe(3)
    expect(batchView.picker.atMaxEntries).toBe(true)
    expect(batchView.picker.keychainNotice.required).toBe(false)
    expect(html).toContain('Pick profiles (3 selected)')
    expect(html).toContain('Max profiles reached')
    expect(html).toContain('Destinations &amp; items')
    expect(html).toContain('this profile (Person 1)')
    expect(html).toContain('Use new profile')
    expect(html).toContain('Use this profile')
    expect(html).toContain('b@example.test')
    expect(html).toContain('c@example.test')
    expect(html).toContain(
      'Multi-profile import copies bookmarks and history only.',
    )
    expect(html).not.toContain('Saved passwords')
    expect(html).not.toContain('Signed-in sessions (cookies)')
    expect(html).not.toContain('macOS may ask for your Mac login password.')
    expect(buttonMarkupFor(html, 'Copy 3 profiles')).not.toContain(
      'disabled=""',
    )
  })

  it('keeps all selected profiles visible when collapsed with more than four profiles selected', () => {
    const sources = Array.from({ length: 6 }, (_, index) => ({
      ...SYNTHETIC_ONBOARDING_SOURCES[0],
      id: `syn-many-${index}`,
      displayName: `Google Chrome - Profile ${index}`,
      profileName: `Profile ${index}`,
      profileLabel: `Profile ${index}`,
      isManaged: false,
    }))
    const view = projectView([makeBatchState({ sources })], {
      intents: [
        { type: 'toggleSource', sourceId: 'syn-many-1' },
        { type: 'toggleSource', sourceId: 'syn-many-3' },
        { type: 'toggleSource', sourceId: 'syn-many-4' },
        { type: 'toggleSource', sourceId: 'syn-many-5' },
      ],
    })
    const html = renderView(view)

    expect(view.picker.selectedCount).toBe(5)
    for (const idx of [0, 1, 3, 4, 5]) {
      expect(html).toContain(`Profile ${idx}`)
    }
    expect(html).not.toContain('Profile 2')
    expect(html).toContain('Show 1 more profile')
  })

  it('shows pre-start rejection banner inline in picker phase', () => {
    const view = projectView([
      makeBatchState({
        status: 'ready',
        error: {
          code: 'user_interaction_required',
          message: 'Please click Copy to start the import.',
        },
      }),
    ])
    const html = renderView(view)

    expect(view.phase).toBe('picker')
    expect(html).toContain('role="alert"')
    expect(html).toContain('Please click Copy to start the import.')
  })
})

describe('ImportStep — Batch progress, cancellation, summaries, and recovery', () => {
  it('renders multi-profile progress with Profile X of Y, per-source statuses, Cancel -> Cancelling, and zero Keychain', () => {
    const importingState = makeBatchState({
      status: 'importing',
      canStartBatch: false,
      progress: {
        currentSourceId: 'syn-chrome-work-managed',
        currentSourceName: 'Google Chrome - Work',
        currentItem: 'bookmarks',
        completedItems: ['history'],
        totalItems: 2,
        completedSources: 1,
        totalSources: 3,
      },
      results: [
        {
          sourceId: 'syn-chrome-personal',
          displayName: 'Google Chrome - Personal',
          status: 'succeeded',
          destination: { kind: 'current', profileName: 'Personal' },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 12 },
            { item: 'bookmarks', status: 'succeeded', importedCount: 8 },
          ],
        },
        {
          sourceId: 'syn-chrome-work-managed',
          displayName: 'Google Chrome - Work',
          status: 'importing',
          destination: { kind: 'new', profileName: 'Work' },
          items: [
            { item: 'history', status: 'succeeded', importedCount: 4 },
            { item: 'bookmarks', status: 'importing' },
          ],
        },
        {
          sourceId: 'syn-chrome-work-dup',
          displayName: 'Google Chrome - Work',
          status: 'queued',
          destination: { kind: 'new', profileName: 'Work 2' },
          items: [
            { item: 'history', status: 'pending' },
            { item: 'bookmarks', status: 'pending' },
          ],
        },
      ],
    })

    const activeView = projectView([importingState])
    const activeHtml = renderView(activeView)
    expect(activeHtml).toContain('Profile 2 of 3')
    expect(activeHtml).toContain('1 / 2 items')
    expect(activeHtml).toContain('Copied')
    expect(activeHtml).toContain('Importing…')
    expect(activeHtml).toContain('Queued')
    expect(activeHtml).toContain('Work 2')
    expect(buttonMarkupFor(activeHtml, 'Cancel')).not.toContain('disabled=""')
    expect(activeHtml).not.toContain('If macOS asks')
    expect(activeHtml).not.toContain('Skip for now')

    const cancellingView = projectView([importingState], {
      intents: [{ type: 'cancelImport' }],
    })
    const cancellingHtml = renderView(cancellingView)
    expect(buttonMarkupFor(cancellingHtml, 'Cancelling…')).toContain(
      'disabled=""',
    )
  })

  it('renders batch succeeded summary with per-destination items, batch exclusion, and Scenario 17 profile-picker notice', () => {
    const view = projectView([
      makeBatchState({
        status: 'succeeded',
        canStartBatch: false,
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 15 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 6 },
            ],
          },
          {
            sourceId: 'syn-chrome-work-dup',
            displayName: 'Google Chrome - Work',
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 9 },
              { item: 'bookmarks', status: 'empty', importedCount: 0 },
            ],
          },
        ],
      }),
    ])
    const html = renderView(view)

    expect(html).toContain('Copied 2 profiles.')
    expect(html).toContain('this profile')
    expect(html).toContain('new profile')
    expect(html).toContain('History (15), Bookmarks (6)')
    expect(html).toContain('Copied: History (9)')
    expect(html).toContain('Nothing saved: Bookmarks')
    expect(html).toContain(
      'Multi-profile import copies bookmarks and history only.',
    )
    expect(html).toContain(
      'Only this first-run profile opens after setup. Your other profiles live in the profile menu, and the profile picker may appear on a new launch (you can turn it off there).',
    )
    expect(html).toContain('Continue')
    expect(html).not.toContain('Retry failed')
    expect(html).not.toContain('Change selection')
  })

  it('renders truthful neutral copy for all-empty batch succeeded without offering retry', () => {
    const view = projectView([
      makeBatchState({
        status: 'succeeded',
        canStartBatch: false,
        progress: { completedItems: [], totalItems: 2 },
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'succeeded',
            destination: {
              kind: 'new',
              profileName: 'Personal',
              retained: false,
            },
            items: [
              { item: 'history', status: 'empty', importedCount: 0 },
              { item: 'bookmarks', status: 'empty', importedCount: 0 },
            ],
          },
        ],
      }),
    ])
    const html = renderView(view)

    expect(html).toContain('Nothing saved to copy')
    expect(html).toContain('Nothing saved in this profile to copy.')
    expect(html).toContain('No profile was created.')
    expect(html).toContain('not created')
    expect(html).not.toContain('Retry failed')
    expect(html).not.toContain('profile picker may appear')
    expect(html).toContain('Continue')
  })

  it('distinguishes partial failure from partial cancellation, supports subset retry, and respects canStartBatch', () => {
    const partialFailedView = projectView([
      makeBatchState({
        status: 'partial',
        canStartBatch: false,
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 10 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 5 },
            ],
          },
          {
            sourceId: 'syn-edge-side',
            displayName: 'Microsoft Edge - Side',
            status: 'partial',
            destination: { kind: 'new', profileName: 'Side' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
              { item: 'bookmarks', status: 'succeeded', importedCount: 3 },
            ],
          },
        ],
      }),
    ])
    const partialFailedHtml = renderView(partialFailedView)

    expect(partialFailedHtml).toContain('Partially copied')
    expect(partialFailedHtml).toContain(
      'Could not read this browser data file. Close the source browser and try again.',
    )
    expect(buttonMarkupFor(partialFailedHtml, 'Retry failed')).not.toContain(
      'disabled=""',
    )
    expect(partialFailedHtml).toContain('Continue')
    expect(partialFailedHtml).not.toContain('Change selection')

    const partialCancelledView = projectView([
      makeBatchState({
        status: 'partial',
        canStartBatch: false,
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [{ item: 'history', status: 'succeeded', importedCount: 5 }],
          },
          {
            sourceId: 'syn-chrome-work-managed',
            displayName: 'Google Chrome - Work',
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Work' },
            items: [{ item: 'history', status: 'cancelled' }],
          },
          {
            sourceId: 'syn-chrome-work-dup',
            displayName: 'Google Chrome - Work',
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Work 2' },
            items: [{ item: 'history', status: 'cancelled' }],
          },
        ],
      }),
    ])
    const partialCancelledHtml = renderView(partialCancelledView)

    expect(partialCancelledHtml).toContain(
      'Import cancelled — some profiles copied',
    )
    expect(partialCancelledHtml).toContain('Cancelled before copying.')
    expect(partialCancelledHtml).toContain('Include Work (Work) in retry')
    expect(partialCancelledHtml).toContain('Include Work (Work 2) in retry')
    expect(partialCancelledHtml).not.toContain('Change selection')

    const editableFailedView = projectView([
      makeBatchState({
        status: 'failed',
        canStartBatch: true,
        error: {
          code: 'import_failed',
          message: 'No data was written.',
        },
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'failed',
            destination: { kind: 'new', profileName: 'Personal' },
            items: [
              {
                item: 'history',
                status: 'failed',
                reason: 'source_unreadable',
              },
            ],
          },
        ],
      }),
    ])
    const editableFailedHtml = renderView(editableFailedView)

    expect(editableFailedHtml).toContain('Change selection')
    expect(editableFailedHtml).toContain('Refresh profiles')
    expect(editableFailedHtml).toContain('Skip for now')
    expect(editableFailedHtml).not.toContain('>Continue<')
  })

  it('renders binding r4 retained-interrupted summary and 008.msg destination creation failures (policy vs non-policy)', () => {
    const retainedCancelledHtml = renderView(
      projectView([
        makeBatchState({
          status: 'cancelled',
          canStartBatch: false,
          results: [
            {
              sourceId: 'syn-chrome-work-dup',
              displayName: 'Google Chrome - Work',
              status: 'cancelled',
              destination: {
                kind: 'new',
                profileName: 'Work',
                retained: true,
              },
              items: [
                { item: 'history', status: 'cancelled', importedCount: 12 },
              ],
            },
          ],
        }),
      ]),
    )

    expect(retainedCancelledHtml).toContain(
      'Import cancelled — some data was kept',
    )
    expect(retainedCancelledHtml).toContain(
      'Did not finish. Some data was kept: History (12).',
    )
    expect(retainedCancelledHtml).toContain('new profile')
    expect(retainedCancelledHtml).toContain('Continue')
    expect(retainedCancelledHtml).not.toContain('Retry failed')
    expect(retainedCancelledHtml).not.toContain('No profile was created.')

    const policyBlockedHtml = renderView(
      projectView([
        makeBatchState({
          status: 'failed',
          canStartBatch: true,
          error: {
            code: 'import_failed',
            message: 'Could not create destination profile.',
          },
          results: [
            {
              sourceId: 'syn-chrome-work-dup',
              displayName: 'Google Chrome - Work',
              status: 'failed',
              destination: {
                kind: 'new',
                profileName: 'Work',
                retained: false,
              },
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
          ],
        }),
      ]),
    )

    expect(policyBlockedHtml).toContain(
      'Your organization policy does not allow creating new browser profiles.',
    )
    expect(policyBlockedHtml).toContain('No profile was created.')
    expect(policyBlockedHtml).toContain('not created')
    expect(policyBlockedHtml).not.toContain('Retry failed')

    const genericCreationFailHtml = renderView(
      projectView([
        makeBatchState({
          status: 'failed',
          canStartBatch: true,
          error: {
            code: 'import_failed',
            message: 'Could not create a destination profile for this import.',
          },
          results: [
            {
              sourceId: 'syn-chrome-work-dup',
              displayName: 'Google Chrome - Work',
              status: 'failed',
              destination: {
                kind: 'new',
                profileName: 'Work',
                retained: false,
              },
              error: {
                code: 'import_failed',
                message:
                  'Could not create a destination profile for this import.',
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
        }),
      ]),
    )

    expect(genericCreationFailHtml).toContain(
      'Could not create a destination profile for this import.',
    )
    expect(genericCreationFailHtml).toContain('No profile was created.')
    expect(
      buttonMarkupFor(genericCreationFailHtml, 'Retry failed'),
    ).not.toContain('disabled=""')
  })
})

describe('ImportStep — Windows matrix and reload hydration', () => {
  it('shows inline Windows CSV password note in P-new single-profile, hides cookies, and excludes passwords in batch', () => {
    const winSingleView = projectView(
      [makeBatchState({ platform: 'windows' })],
      { platform: 'windows' },
    )
    const winSingleHtml = renderView(winSingleView)

    expect(winSingleView.picker.windowsPasswordsMayBeSkipped).toBe(true)
    expect(winSingleView.picker.keychainNotice.required).toBe(false)
    expect(winSingleHtml).toContain('Saved passwords')
    expect(winSingleHtml).toContain(
      'System-installed Chrome passwords may be skipped by Windows security; you can import them via Chrome CSV export.',
    )
    expect(winSingleHtml).not.toContain('Signed-in sessions (cookies)')
    expect(winSingleHtml).not.toContain('macOS may ask')

    const winBatchView = projectView(
      [makeBatchState({ platform: 'windows' })],
      {
        platform: 'windows',
        intents: [{ type: 'toggleSource', sourceId: 'syn-chrome-work-dup' }],
      },
    )
    const winBatchHtml = renderView(winBatchView)
    expect(winBatchView.picker.windowsPasswordsMayBeSkipped).toBe(false)
    expect(winBatchHtml).not.toContain('Saved passwords')
    expect(winBatchHtml).not.toContain('Chrome CSV export')

    const winOldNativeView = projectView([makeState({ platform: 'windows' })], {
      platform: 'windows',
    })
    const winOldNativeHtml = renderView(winOldNativeView)
    expect(winOldNativeHtml).not.toContain('Saved passwords')
    expect(winOldNativeHtml).not.toContain('Signed-in sessions (cookies)')

    const winSkippedSummaryHtml = renderView(
      projectView(
        [
          makeBatchState({
            platform: 'windows',
            status: 'succeeded',
            results: [
              {
                sourceId: 'syn-chrome-personal',
                displayName: 'Google Chrome - Personal',
                status: 'succeeded',
                items: [
                  { item: 'history', status: 'succeeded', importedCount: 7 },
                  {
                    item: 'passwords',
                    status: 'skipped',
                    reason: 'unsupported',
                  },
                ],
              },
            ],
          }),
        ],
        { platform: 'windows' },
      ),
    )
    expect(winSkippedSummaryHtml).toContain(
      'Skipped — encrypted by Chrome on Windows.',
    )
    expect(winSkippedSummaryHtml).toContain(
      'Sign in to your accounts in BrowserOS.',
    )
  })

  it('hydrates directly into step 1 live batch progress on reload without Keychain reminder', () => {
    const view = projectView([
      makeBatchState({
        status: 'importing',
        canStartBatch: false,
        progress: {
          currentSourceId: 'syn-chrome-work-dup',
          currentSourceName: 'Google Chrome - Work',
          currentItem: 'history',
          completedItems: [],
          totalItems: 2,
          completedSources: 1,
          totalSources: 2,
        },
        results: [
          {
            sourceId: 'syn-chrome-personal',
            displayName: 'Google Chrome - Personal',
            status: 'succeeded',
            destination: { kind: 'current', profileName: 'Personal' },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 5 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 5 },
            ],
          },
          {
            sourceId: 'syn-chrome-work-dup',
            displayName: 'Google Chrome - Work',
            status: 'importing',
            destination: { kind: 'new', profileName: 'Work' },
            items: [
              { item: 'history', status: 'importing' },
              { item: 'bookmarks', status: 'pending' },
            ],
          },
        ],
      }),
    ])

    expect(view.hydratedFromReload).toBe(true)
    expect(effectiveOnboardingStep(0, view.resumeRoute)).toBe(1)
    const html = renderView(view)
    expect(html).toContain('Profile 2 of 2')
    expect(html).toContain('Importing History...')
    expect(html).not.toContain('If macOS asks')
  })

  it('requires visible source and item confirmation on reload onto failed single C (never switching to A) and fresh managed confirmation for B', () => {
    const [sourceA, sourceB, sourceC] = SYNTHETIC_ONBOARDING_SOURCES
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock: createFakeClock(), fallbackPlatform: 'mac' },
      APP_POLICY,
    )
    const unsub = session.subscribe(() => undefined)
    transport.push(
      makeBatchState({
        sources: [sourceA, sourceB, sourceC],
        status: 'failed',
        error: { code: 'import_cancelled', message: 'Import was cancelled.' },
        results: [
          {
            sourceId: sourceC.id,
            displayName: sourceC.displayName,
            status: 'failed',
          },
        ],
      }),
    )

    const hydratedHtml = renderView(session.getView())
    expect(effectiveOnboardingStep(0, session.getView().resumeRoute)).toBe(1)
    expect(hydratedHtml).toContain('Import cancelled')
    expect(hydratedHtml).toContain(
      'Confirm your profile and items before trying again.',
    )
    expect(hydratedHtml).toContain('Review and try again')
    expect(hydratedHtml).not.toContain('>Try again<')
    transport.clearSent()
    expect(session.dispatch({ type: 'submitImport' })).toEqual({
      ok: false,
      reason: 'confirmation_required',
    })
    expect(transport.sent).toEqual([])

    expect(session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    expect(effectiveOnboardingStep(0, session.getView().resumeRoute)).toBe(1)
    const pickerHtml = renderView(session.getView())
    expect(pickerHtml).toContain('What to copy')
    expect(
      session.getView().picker.selectedRows.map((row) => row.sourceId),
    ).toEqual([sourceC.id])
    session.dispatch({
      type: 'toggleItem',
      sourceId: sourceC.id,
      item: 'history',
    })
    expect(session.dispatch({ type: 'submitImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      {
        kind: 'START_IMPORT',
        request: { sourceId: sourceC.id, items: ['bookmarks'] },
      },
    ])
    unsub()

    // Managed B failing on reload opens picker with 0 selected and triggers fresh managed confirmation.
    const managedView = projectView(
      [
        makeBatchState({
          sources: [sourceA, sourceB, sourceC],
          status: 'failed',
          error: { code: 'import_cancelled', message: 'Import was cancelled.' },
          results: [
            {
              sourceId: sourceB.id,
              displayName: sourceB.displayName,
              status: 'failed',
            },
          ],
        }),
      ],
      {
        intents: [
          { type: 'editSelection' },
          { type: 'toggleSource', sourceId: sourceB.id },
        ],
      },
    )
    expect(managedView.picker.selectedRows).toEqual([])
    expect(managedView.picker.pendingManagedConfirmation?.sourceId).toBe(
      sourceB.id,
    )
  })

  it('displays inline rejection beside retained batch results for partial (A/B/C/D nothing_to_retry), cancelled, and failed summaries and clears on accepted action', () => {
    const [sourceA, sourceB, sourceC, sourceD] = SYNTHETIC_ONBOARDING_SOURCES
    const transport = createFakeTransport()
    const session = createOnboardingSession(
      { transport, clock: createFakeClock(), fallbackPlatform: 'mac' },
      APP_POLICY,
    )
    const unsub = session.subscribe(() => undefined)

    // Exact BOSP-5 case: synthetic A/B/C/D partial (D corrupt history) + RETRY_IMPORT [A] -> nothing_to_retry.
    transport.push(
      makeBatchState({
        sources: [sourceA, sourceB, sourceC, sourceD],
        status: 'partial',
        canStartBatch: false,
        error: {
          code: 'nothing_to_retry',
          message: 'No retryable items remain for the selected profile.',
        },
        results: [
          {
            sourceId: sourceA.id,
            displayName: sourceA.displayName,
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
            sourceId: sourceB.id,
            displayName: sourceB.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work', retained: true },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 4 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: sourceC.id,
            displayName: sourceC.displayName,
            status: 'succeeded',
            destination: { kind: 'new', profileName: 'Work 2', retained: true },
            items: [
              { item: 'history', status: 'succeeded', importedCount: 6 },
              { item: 'bookmarks', status: 'succeeded', importedCount: 2 },
            ],
          },
          {
            sourceId: sourceD.id,
            displayName: sourceD.displayName,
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
      }),
    )

    const partialHtml = renderView(session.getView())
    expect(partialHtml).toContain('role="alert"')
    expect(partialHtml).toContain(
      'No retryable items remain for the selected profile.',
    )
    expect(partialHtml).toContain('Personal')
    expect(partialHtml).toContain('Work 2')
    expect(partialHtml).toContain('Side')
    expect(partialHtml).toContain('Copied: Bookmarks (4)')
    expect(buttonMarkupFor(partialHtml, 'Retry failed')).not.toContain(
      'disabled=""',
    )

    // Accepted Retry failed targets only [D] (never broadened to A) and clears stale alert.
    transport.clearSent()
    expect(session.dispatch({ type: 'retryImport' })).toEqual({ ok: true })
    expect(transport.sent).toEqual([
      { kind: 'RETRY_IMPORT', request: { sourceIds: [sourceD.id] } },
    ])
    expect(renderView(session.getView())).not.toContain('role="alert"')

    // Cancelled batch summary + rejected retry renders inline alert alongside retained results and clears on editSelection.
    transport.push(
      makeBatchState({
        sources: [sourceA, sourceB, sourceC, sourceD],
        status: 'cancelled',
        canStartBatch: true,
        error: {
          code: 'user_interaction_required',
          message: 'Click Retry failed to try again.',
        },
        results: [
          {
            sourceId: sourceC.id,
            displayName: sourceC.displayName,
            status: 'cancelled',
            destination: { kind: 'new', profileName: 'Work', retained: false },
            items: [{ item: 'history', status: 'cancelled', importedCount: 0 }],
          },
        ],
      }),
    )
    const cancelledHtml = renderView(session.getView())
    expect(cancelledHtml).toContain('role="alert"')
    expect(cancelledHtml).toContain('Click Retry failed to try again.')
    expect(cancelledHtml).toContain('No profile was created.')
    expect(session.dispatch({ type: 'editSelection' })).toEqual({ ok: true })
    expect(renderView(session.getView())).not.toContain('role="alert"')

    // Applicable failed batch summary + nothing_to_retry renders inline alert alongside retained data and clears on complete.
    transport.push(
      makeBatchState({
        sources: [sourceA, sourceB, sourceC, sourceD],
        status: 'failed',
        canStartBatch: false,
        error: {
          code: 'nothing_to_retry',
          message: 'Nothing left to retry for this batch.',
        },
        results: [
          {
            sourceId: sourceD.id,
            displayName: sourceD.displayName,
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
      }),
    )
    const failedHtml = renderView(session.getView())
    expect(failedHtml).toContain('role="alert"')
    expect(failedHtml).toContain('Nothing left to retry for this batch.')
    expect(failedHtml).toContain(
      'Did not finish. Some data was kept: History (5).',
    )
    expect(session.dispatch({ type: 'complete' })).toEqual({ ok: true })
    expect(session.getView().rejectionError).toBeUndefined()
    unsub()
  })
})
