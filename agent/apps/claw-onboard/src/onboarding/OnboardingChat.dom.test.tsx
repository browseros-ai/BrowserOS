import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { BrowserOSOnboardingMessage } from './browseros-onboarding-api'
import { isDockVisible, OnboardingChat } from './OnboardingChat'
import { buildOnboardingChat, initialChatChoices } from './onboarding-chat'
import {
  COMBINE_FIXTURE,
  COMBINE_FIXTURE_SCRIPT,
  COMBINE_FIXTURE_SOURCES,
  createFakeNative,
  type FakeNative,
} from './tests/fake-native'

interface ScheduledTimer {
  id: number
  at: number
  fn: () => void
  cleared: boolean
}

function createFakeClock() {
  let now = 0
  let nextId = 1
  const timers: ScheduledTimer[] = []

  return {
    setTimeout(fn: () => void, ms = 0): number {
      const id = nextId
      nextId += 1
      timers.push({ id, at: now + ms, fn, cleared: false })
      return id
    },
    clearTimeout(id: number): void {
      const match = timers.find((timer) => timer.id === id)
      if (match) match.cleared = true
    },
    advance(ms: number): number {
      const target = now + ms
      let ran = 0
      while (true) {
        const next = timers
          .filter((timer) => !timer.cleared && timer.at <= target)
          .sort((a, b) => a.at - b.at || a.id - b.id)[0]
        if (!next) break
        next.cleared = true
        now = next.at
        next.fn()
        ran += 1
      }
      now = target
      return ran
    },
    pendingCount(): number {
      return timers.filter((timer) => !timer.cleared).length
    },
  }
}

const GLOBAL_KEYS = [
  'window',
  'document',
  'navigator',
  'HTMLElement',
  'Node',
  'Event',
  'KeyboardEvent',
  'ResizeObserver',
  'requestAnimationFrame',
  'cancelAnimationFrame',
  'chrome',
  'IS_REACT_ACT_ENVIRONMENT',
] as const

const savedGlobals = new Map(
  GLOBAL_KEYS.map((key) => [
    key,
    Object.getOwnPropertyDescriptor(globalThis, key),
  ]),
)

let root: Root | null = null
let container: HTMLElement
let clock: ReturnType<typeof createFakeClock>

function installDom(fake: FakeNative) {
  clock = createFakeClock()
  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  const storage = new Map<string, string>()
  Object.defineProperties(dom.window, {
    matchMedia: {
      configurable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        addEventListener: () => undefined,
        removeEventListener: () => undefined,
      }),
    },
    setTimeout: {
      configurable: true,
      value: (fn: () => void, ms?: number) => clock.setTimeout(fn, ms),
    },
    clearTimeout: {
      configurable: true,
      value: (id: number) => clock.clearTimeout(id),
    },
    sessionStorage: {
      configurable: true,
      value: {
        getItem: (key: string) => storage.get(key) ?? null,
        setItem: (key: string, value: string) => {
          storage.set(key, value)
        },
        removeItem: (key: string) => {
          storage.delete(key)
        },
      },
    },
  })
  // ChatThread scrolls the transcript element on resize.
  Object.defineProperty(dom.window.HTMLElement.prototype, 'scrollTo', {
    configurable: true,
    value: () => undefined,
  })
  // Track focus with real disconnect semantics (linkedom leaves activeElement undefined).
  let activeEl: Element | null = null
  const origFocus = dom.window.HTMLElement.prototype.focus
  Object.defineProperty(dom.window.HTMLElement.prototype, 'focus', {
    configurable: true,
    value(this: Element) {
      if (this.isConnected) activeEl = this
      origFocus?.call(this)
    },
  })
  const origBlur = dom.window.HTMLElement.prototype.blur
  Object.defineProperty(dom.window.HTMLElement.prototype, 'blur', {
    configurable: true,
    value(this: Element) {
      if (activeEl === this) activeEl = null
      origBlur?.call(this)
    },
  })
  Object.defineProperty(dom.document, 'activeElement', {
    configurable: true,
    get: () => (activeEl?.isConnected ? activeEl : dom.document.body),
  })

  const globals: Record<string, unknown> = {
    window: dom.window,
    document: dom.document,
    navigator: { platform: 'MacIntel' },
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Event: dom.window.Event,
    KeyboardEvent: dom.window.KeyboardEvent ?? dom.window.Event,
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    requestAnimationFrame: () => 0,
    cancelAnimationFrame: () => undefined,
    chrome: fake.chrome,
    IS_REACT_ACT_ENVIRONMENT: true,
  }
  for (const [key, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, key, {
      configurable: true,
      writable: true,
      value,
    })
  }
  container = dom.document.getElementById('root') as unknown as HTMLElement
}

beforeEach(() => {
  root = null
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  for (const [key, descriptor] of savedGlobals) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor)
    else Reflect.deleteProperty(globalThis, key)
  }
})

async function mountChat(): Promise<void> {
  root = createRoot(container)
  await act(async () => {
    root?.render(<OnboardingChat />)
  })
}

async function unmountChat(): Promise<void> {
  if (!root) return
  await act(async () => {
    root?.unmount()
  })
  root = null
}

async function advanceReveal(ms: number): Promise<void> {
  await act(async () => {
    clock.advance(ms)
  })
}

async function settleTranscript(): Promise<void> {
  for (let i = 0; i < 12; i += 1) {
    if (clock.pendingCount() === 0) break
    await advanceReveal(900)
  }
}

function findButton(label: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll('button')].find(
    (button) => button.textContent?.trim() === label,
  ) as HTMLButtonElement | undefined
}

function findButtonContaining(text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll('button')].find((button) =>
    button.textContent?.includes(text),
  ) as HTMLButtonElement | undefined
}

function findOption(label: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll('button[role="option"]')].find(
    (button) => button.textContent?.includes(label),
  ) as HTMLButtonElement | undefined
}

async function click(element: Element | undefined): Promise<void> {
  if (!element) throw new Error('Expected clickable element to exist')
  await act(async () => {
    element.dispatchEvent(new window.Event('click', { bubbles: true }))
  })
}

async function enterCombineFromMenu(): Promise<void> {
  await settleTranscript()
  await click(findButton('Set me up'))
  await settleTranscript()
  const chip = container.querySelector('button[aria-haspopup="listbox"]')
  await click(chip ?? undefined)
  await click(findButton('Combine Chrome profiles'))
}

describe('OnboardingChat mounted dock gate and motion regressions', () => {
  it('isDockVisible keeps Stop and active combine picker visible when reveal is unsettled, while hiding initial Hi dock', () => {
    const hiChat = buildOnboardingChat({
      state: {
        apiVersion: 1,
        status: 'ready',
        sources: COMBINE_FIXTURE_SOURCES,
      },
      choices: initialChatChoices,
      platform: 'mac',
    })
    expect(isDockVisible(hiChat, { settled: false })).toBe(false)
    expect(isDockVisible(hiChat, { settled: true })).toBe(true)

    const runningChat = buildOnboardingChat({
      state: {
        apiVersion: 1,
        status: 'importing',
        sources: COMBINE_FIXTURE_SOURCES,
        capabilities: [
          'cancelImport',
          'combineImport',
          'retryImport',
          'itemOutcomes',
        ],
        canStartBatch: false,
        batchLimits: { maxEntries: 8, items: ['bookmarks', 'history'] },
        results: [
          {
            sourceId: COMBINE_FIXTURE.A.id,
            displayName: COMBINE_FIXTURE.A.displayName,
            status: 'importing',
            destination: {
              kind: 'current',
              profileName: 'Profile 1',
              retained: false,
            },
            items: [{ item: 'history', status: 'importing', importedCount: 0 }],
          },
          {
            sourceId: COMBINE_FIXTURE.D.id,
            displayName: COMBINE_FIXTURE.D.displayName,
            status: 'queued',
            destination: {
              kind: 'current',
              profileName: 'Profile 1',
              retained: false,
            },
            items: [{ item: 'history', status: 'pending', importedCount: 0 }],
          },
        ],
      },
      choices: { ...initialChatChoices, step: 'logins' },
      platform: 'mac',
    })
    expect(isDockVisible(runningChat, { settled: false })).toBe(true)

    const combinePickerChat = buildOnboardingChat({
      state: {
        apiVersion: 1,
        status: 'ready',
        sources: COMBINE_FIXTURE_SOURCES,
        capabilities: [
          'cancelImport',
          'combineImport',
          'retryImport',
          'itemOutcomes',
        ],
        canStartBatch: true,
        batchLimits: { maxEntries: 8, items: ['bookmarks', 'history'] },
      },
      choices: {
        ...initialChatChoices,
        step: 'logins',
        combine: { sourceIds: [COMBINE_FIXTURE.A.id], items: null },
      },
      platform: 'mac',
    })
    expect(isDockVisible(combinePickerChat, { settled: false })).toBe(true)
  })

  it('keeps the combine profile menu mounted and open while ticking the 2nd and 3rd profiles under normal motion', async () => {
    const fake = createFakeNative({ sources: COMBINE_FIXTURE_SOURCES })
    installDom(fake)
    await mountChat()

    // Initial Hi page still waits for reveal timers before showing Set me up.
    expect(findButton('Set me up')).toBeUndefined()

    await enterCombineFromMenu()

    // Menu stayed open after entering combine mode (0 ms elapsed).
    expect(container.querySelector('[role="listbox"]')).not.toBeNull()
    expect(findOption('Personal')?.getAttribute('aria-selected')).toBe('true')
    expect(container.textContent).not.toContain("I'll go in the order shown.")

    // Tick 2nd profile (Side): combine-order appears immediately AND menu stays open without reopening.
    await click(findOption('Side'))
    expect(container.textContent).toContain("I'll go in the order shown.")
    expect(container.querySelector('[role="listbox"]')).not.toBeNull()
    const chipAfterTwo = container.querySelector(
      'button[aria-haspopup="listbox"]',
    )
    expect(chipAfterTwo?.getAttribute('aria-expanded')).toBe('true')
    expect(chipAfterTwo?.textContent).toContain('2 Chrome profiles')

    // Tick 3rd profile (Work, unmanaged C) directly without reopening the menu.
    const workOptions = [
      ...container.querySelectorAll('button[role="option"]'),
    ].filter((el) => el.textContent?.includes('Work'))
    const unmanagedWork = workOptions.find(
      (el) => !el.textContent?.includes('Managed'),
    )
    await click(unmanagedWork)
    expect(container.querySelector('[role="listbox"]')).not.toBeNull()
    expect(unmanagedWork?.getAttribute('aria-selected')).toBe('true')
    expect(
      container.querySelector('button[aria-haspopup="listbox"]')?.textContent,
    ).toContain('3 Chrome profiles')
  })

  it('exposes Stop immediately at 0 ms on combine start, retry, and reload under normal motion', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      script: COMBINE_FIXTURE_SCRIPT,
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()

    // Tick Side so A + D are selected, then click Bring them over.
    await click(findOption('Side'))
    await click(findButton('Bring them over'))

    // 0 ms after start (zero timer advances!): Stop is immediately visible and enabled.
    const stopOnStart = findButton('Stop')
    expect(stopOnStart).toBeDefined()
    expect(stopOnStart?.disabled).toBe(false)
    expect(container.textContent).toContain(
      'Bringing them over… profile 1 of 2',
    )

    // Finish to partial (D history unreadable), repair, and click Try again.
    await act(async () => {
      fake.finish()
    })
    expect(container.textContent).toContain("Some things didn't come over.")
    fake.repair(COMBINE_FIXTURE.D.id, 'history')
    await click(findButton('Try again'))

    // 0 ms after retry (zero timer advances!): Stop is immediately visible and enabled.
    const stopOnRetry = findButton('Stop')
    expect(stopOnRetry).toBeDefined()
    expect(stopOnRetry?.disabled).toBe(false)

    // Reload onto the still-running retry (fresh mount, empty typed state, normal motion).
    await unmountChat()
    await mountChat()

    // 0 ms after reload (zero timer advances!): Stop is immediately visible, enabled, and cancels!
    const stopOnReload = findButton('Stop')
    expect(stopOnReload).toBeDefined()
    expect(stopOnReload?.disabled).toBe(false)
    expect(container.textContent).toContain('Bringing them over…')

    await click(stopOnReload)
    expect(
      fake.sent.some(
        ([message]) => message === BrowserOSOnboardingMessage.CANCEL_IMPORT,
      ),
    ).toBe(true)
    expect(findButton('Stop')).toBeUndefined()
  })

  it('shows accurate history-only wording in mounted combine picker and completion under history-only policy', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      allowedItems: ['history'],
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()

    expect(container.textContent).toContain("I'll bring history from each one.")
    expect(container.textContent).not.toMatch(/bookmarks/i)

    await click(findOption('Side'))
    expect(container.textContent).not.toContain("I'll go in the order shown.")

    await click(findButton('Bring them over'))
    expect(findButton('Stop')?.disabled).toBe(false)

    await act(async () => {
      fake.finish()
    })
    expect(container.textContent).toContain(
      'Done. History from 2 profiles is here.',
    )
    expect(container.textContent).not.toMatch(/bookmarks/i)
  })

  it('shows accurate bookmarks-only wording in mounted combine picker and completion under bookmarks-only policy', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      allowedItems: ['bookmarks'],
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()

    expect(container.textContent).toContain(
      "I'll bring bookmarks from each one.",
    )
    expect(container.textContent).not.toMatch(/history/i)

    await click(findOption('Side'))
    expect(container.textContent).toContain("I'll go in the order shown.")

    await click(findButton('Bring them over'))
    expect(findButton('Stop')?.disabled).toBe(false)

    await act(async () => {
      fake.finish()
    })
    expect(container.textContent).toContain(
      'Done. Bookmarks from 2 profiles are here.',
    )
    expect(container.textContent).not.toMatch(/history/i)
  })

  it('updates picker and completion wording accurately when the user deselects bookmarks or history', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      allowedItems: ['bookmarks', 'history'],
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()
    await click(findOption('Side'))

    // Deselect Bookmarks -> picker switches to history-only copy and drops order note.
    await click(findButtonContaining('Bookmarks'))
    expect(container.textContent).toContain("I'll bring history from each one.")
    expect(container.textContent).not.toContain("I'll go in the order shown.")

    // Also deselect History -> neutral prompt, Bring them over disabled.
    await click(findButtonContaining('History'))
    expect(container.textContent).toContain('Pick what to bring from each one.')
    expect(findButton('Bring them over')?.disabled).toBe(true)

    // Re-enable History only and run -> history-only completion wording.
    await click(findButtonContaining('History'))
    await click(findButton('Bring them over'))
    await act(async () => {
      fake.finish()
    })
    expect(container.textContent).toContain(
      'Done. History from 2 profiles is here.',
    )
    expect(container.textContent).not.toContain(
      'Done. Bookmarks and history from 2 profiles are here.',
    )
  })

  it('omits profile counts in mounted completion copy when one profile is empty or contributions split', async () => {
    const cases: Array<{
      allowedItems: Array<'bookmarks' | 'history'>
      script: Record<string, Partial<Record<'bookmarks' | 'history', 'empty'>>>
      expected: string
    }> = [
      {
        allowedItems: ['history'],
        script: { [COMBINE_FIXTURE.D.id]: { history: 'empty' } },
        expected: 'Done. History is here.',
      },
      {
        allowedItems: ['bookmarks'],
        script: { [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' } },
        expected: 'Done. Bookmarks are here.',
      },
      {
        allowedItems: ['bookmarks', 'history'],
        script: {
          [COMBINE_FIXTURE.A.id]: { history: 'empty' },
          [COMBINE_FIXTURE.D.id]: { bookmarks: 'empty' },
        },
        expected: 'Done. Bookmarks and history are here.',
      },
    ]

    for (const scenario of cases) {
      const fake = createFakeNative({
        sources: COMBINE_FIXTURE_SOURCES,
        allowedItems: scenario.allowedItems,
        script: scenario.script,
      })
      installDom(fake)
      await mountChat()
      await enterCombineFromMenu()
      await click(findOption('Side'))
      await click(findButton('Bring them over'))
      await act(async () => {
        fake.finish()
      })

      expect(container.textContent).toContain(scenario.expected)
      expect(container.textContent).not.toMatch(/from \d+ profiles/i)
      await unmountChat()
    }
  })

  it('surfaces maxEntries immediately on over-selection, clears on deselect, and keeps the picker open and focused under normal motion', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      maxEntries: 3,
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()

    // Tick 2nd and 3rd profiles (up to maxEntries = 3).
    const allOptions = () =>
      Array.from(
        container.querySelectorAll('button[role="option"]'),
      ) as HTMLButtonElement[]
    const optionFor = (name: string) =>
      allOptions().find((btn) => btn.textContent?.includes(name))

    const listboxBefore = container.querySelector('[role="listbox"]')
    expect(listboxBefore).not.toBeNull()

    await click(optionFor('Side'))
    // Two profiles named Work exist (managed B, unmanaged C); select C first then B to go over limit.
    const workOptions = allOptions().filter((btn) =>
      btn.textContent?.includes('Work'),
    )
    expect(workOptions).toHaveLength(2)
    const managedWork = workOptions.find((btn) =>
      btn.textContent?.includes('Managed'),
    )
    const unmanagedWork = workOptions.find(
      (btn) => !btn.textContent?.includes('Managed'),
    )
    expect(managedWork).toBeDefined()
    expect(unmanagedWork).toBeDefined()

    await click(unmanagedWork)
    expect(findButton('Bring them over')?.disabled).toBe(false)
    expect(container.textContent).not.toContain(
      'Pick up to 3 profiles to combine at once.',
    )

    // Focus and tick the 4th profile (over maxEntries=3) with zero timer ticks.
    managedWork?.focus()
    await click(managedWork)

    expect(findButton('Bring them over')?.disabled).toBe(true)
    expect(container.textContent).toContain(
      'Pick up to 3 profiles to combine at once.',
    )
    expect(container.querySelector('[role="status"]')?.textContent).toBe(
      'Pick up to 3 profiles to combine at once.',
    )
    // Picker stayed open, mounted, and kept the same listbox + focused option DOM node.
    expect(container.querySelector('[role="listbox"]') === listboxBefore).toBe(
      true,
    )
    const managedWorkAfterOver = allOptions().find((btn) =>
      btn.textContent?.includes('Managed'),
    )
    expect(managedWorkAfterOver === managedWork).toBe(true)
    expect(document.activeElement === managedWork).toBe(true)

    // Untick the 4th profile -> guidance clears immediately, submit re-enables, picker stays open and focused.
    await click(managedWorkAfterOver)

    expect(findButton('Bring them over')?.disabled).toBe(false)
    expect(container.textContent).not.toContain(
      'Pick up to 3 profiles to combine at once.',
    )
    expect(container.querySelector('[role="status"]')).toBeNull()
    expect(container.querySelector('[role="listbox"]') === listboxBefore).toBe(
      true,
    )
    expect(document.activeElement === managedWork).toBe(true)
  })

  it('shows non-contradictory copy in mounted chat when a combine run fails after retaining records', async () => {
    const fake = createFakeNative({
      sources: COMBINE_FIXTURE_SOURCES,
      allowedItems: ['history'],
      script: {
        [COMBINE_FIXTURE.A.id]: { history: 'crash-after-records' },
        [COMBINE_FIXTURE.D.id]: { history: 'crash-before-records' },
      },
    })
    installDom(fake)
    await mountChat()
    await enterCombineFromMenu()
    await click(findOption('Side'))
    await click(findButton('Bring them over'))
    await act(async () => {
      fake.finish()
    })

    expect(container.textContent).toContain("Some things didn't come over.")
    expect(container.textContent).toContain('What I already brought stays.')
    expect(container.textContent).not.toContain("I couldn't bring them over.")
  })
})
