/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter, Route, Routes } from 'react-router'
import { StepLogDialog } from '@/components/audit/StepLogDialog'
import { describeSteps } from '@/lib/step-sentences'
import { type ToolDispatchRow, useRunSource } from '@/modules/api/audit.hooks'
import { apiClientForBaseUrl } from '@/modules/api/client'
import { TaskDetailPage } from './TaskDetailPage'
import { TaskSteps } from './TaskSteps'

const originalFetch = globalThis.fetch

function createSessionSummary(
  sessionId: string,
  dispatches: readonly ToolDispatchRow[],
) {
  return {
    sessionId,
    slug: 'agent',
    label: 'Agent',
    name: `Task ${sessionId}`,
    startedAt: 0,
    durationMs: 2_000,
    dispatchCount: dispatches.length,
    toolSequence: dispatches.map((row) => row.toolName),
    status: 'done' as const,
    errorCount: 0,
  }
}

async function flushQueries(ticks = 6) {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

function mockTransport(
  handler: (url: URL, init?: RequestInit) => Response | Promise<Response>,
) {
  // Invalidate the cached client so the next apiClient() binds to this test's fetch.
  apiClientForBaseUrl('http://127.0.0.1:1')
  const requests: { path: string; credentials?: RequestCredentials }[] = []
  const mockedFetch = Object.assign(
    async (
      input: Parameters<typeof globalThis.fetch>[0],
      init?: Parameters<typeof globalThis.fetch>[1],
    ): Promise<Response> => {
      const url = new URL(
        typeof input === 'string'
          ? input
          : input instanceof URL
            ? input.toString()
            : input.url,
      )
      requests.push({
        path: url.pathname,
        credentials: init?.credentials,
      })
      return handler(url, init)
    },
    { preconnect: originalFetch.preconnect },
  )
  globalThis.fetch = mockedFetch
  return requests
}

const globalDescriptors = new Map(
  [
    'window',
    'document',
    'navigator',
    'HTMLElement',
    'Element',
    'Node',
    'requestAnimationFrame',
    'cancelAnimationFrame',
    'ResizeObserver',
    'getComputedStyle',
  ].map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)]),
)

let root: Root
let container: HTMLElement

beforeEach(async () => {
  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  const globals = {
    window: dom.window,
    document: dom.document,
    navigator: dom.window.navigator,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    requestAnimationFrame: (callback: FrameRequestCallback) =>
      setTimeout(() => callback(performance.now()), 16),
    cancelAnimationFrame: clearTimeout,
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    getComputedStyle: () => ({ direction: 'ltr' }),
  }
  for (const [name, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      writable: true,
      value,
    })
  }
  Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', {
    configurable: true,
    writable: true,
    value: true,
  })
  Object.defineProperty(dom.window, 'location', {
    configurable: true,
    writable: true,
    value: { search: '' },
  })
  let activeElement: unknown = dom.document.body
  Object.defineProperty(dom.document, 'activeElement', {
    configurable: true,
    get: () => activeElement,
  })
  const originalFocus = dom.window.HTMLElement.prototype.focus
  Object.defineProperty(dom.window.HTMLElement.prototype, 'focus', {
    configurable: true,
    writable: true,
    value(this: HTMLElement) {
      activeElement = this
      originalFocus?.call(this)
    },
  })
  // linkedom lays nothing out, so it has no scrolling; the list scrolls to the current step.
  Object.defineProperty(dom.window.HTMLElement.prototype, 'scrollTo', {
    configurable: true,
    value: () => undefined,
  })
  Object.defineProperty(dom.window.HTMLElement.prototype, 'scrollIntoView', {
    configurable: true,
    writable: true,
    value: () => undefined,
  })
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  globalThis.fetch = originalFetch
  apiClientForBaseUrl('http://127.0.0.1:1')
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

const STORE = 'https://shop.example.com/item/2-pack'
let nextId = 1

function call(
  toolName: string,
  at: number,
  options: {
    args?: Record<string, unknown>
    meta?: Record<string, unknown>
    durationMs?: number
  } = {},
): ToolDispatchRow {
  return {
    dispatchId: nextId++,
    createdAt: at,
    slug: 'agent',
    label: 'Agent',
    sessionId: 'session-1',
    toolName,
    argsJson: options.args ? JSON.stringify(options.args) : undefined,
    resultMeta: JSON.stringify({ isError: false, ...options.meta }),
    durationMs: options.durationMs,
    url: STORE,
  }
}

function pursue(outcome: string, meta: Record<string, unknown> = {}) {
  return call('pursue', 1_000, {
    args: { page: 1, goal: 'Add the 2-pack to the cart' },
    meta: { outcome, ...meta },
    durationMs: 4_000,
  })
}

async function renderSteps(
  dispatches: ToolDispatchRow[],
  props: Partial<Parameters<typeof TaskSteps>[0]> = {},
) {
  const { steps, hiddenCount } = describeSteps(dispatches)
  await act(async () =>
    root.render(
      <TaskSteps
        steps={steps}
        activeIndex={-1}
        startedAt={0}
        hiddenCount={hiddenCount}
        showHidden={false}
        onShowHiddenChange={() => undefined}
        onSelect={() => undefined}
        agent="Claude"
        {...props}
      />,
    ),
  )
  return steps
}

/** The rows of the "What happened" list, as a person reads them. */
function rows(): string[] {
  return Array.from(container.querySelectorAll('ol > li')).map((li) =>
    (li.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )
}

function button(name: string): HTMLElement | undefined {
  return Array.from(container.querySelectorAll('button')).find((element) =>
    (element.textContent ?? '').includes(name),
  ) as HTMLElement | undefined
}

async function click(element: HTMLElement | null | undefined) {
  await act(async () => {
    element?.dispatchEvent(
      new globalThis.window.Event('click', { bubbles: true }),
    )
  })
}

/** neo's run with `count` clicks, each 0.4s apart, then the agent typing. */
function longRun(count: number) {
  return [
    pursue('handed_back'),
    ...Array.from({ length: count }, (_, index) =>
      call(index % 2 ? 'act' : 'navigate', 1_100 + index * 400, {
        args: index % 2 ? { kind: 'click' } : { url: `${STORE}?p=${index}` },
      }),
    ),
    call('act', 6_000, { args: { kind: 'fill' } }),
  ]
}

describe('neo’s run in What happened', () => {
  it('opens with the takeover and goal, times neo’s steps, and closes with the hand back', async () => {
    await renderSteps([
      pursue('handed_back', { pagesRead: 4, pageTokens: 12_310 }),
      call('act', 2_000, { args: { kind: 'click' } }),
      call('act', 6_000, { args: { kind: 'fill' } }),
    ])

    expect(rows()).toEqual([
      'ultrafastneo took over the clicking“Add the 2-pack to the cart”0:01',
      'Clicked on shop.example.com+1.0s',
      'neo handed the page back to ClaudeSteps1Time4 secPages read4Tokens saved12kClaude carried on at 0:06',
      'Typed into shop.example.com0:06',
    ])
    expect(container.textContent).not.toContain('Back to your agent')
    expect(container.textContent).not.toContain('Something went wrong')
  })

  it('closes a run neo finished as finished', async () => {
    await renderSteps([
      pursue('completed'),
      call('act', 2_000, { args: { kind: 'click' } }),
    ])

    expect(container.textContent).toContain('neo finished it')
    expect(container.textContent).not.toContain('handed')
  })

  it('plays from a step neo took when it is chosen', async () => {
    const chosen: string[] = []
    await renderSteps(
      [pursue('handed_back'), call('act', 2_000, { args: { kind: 'click' } })],
      { onSelect: (step) => chosen.push(step.sentence) },
    )

    await click(button('Clicked on shop.example.com'))
    expect(chosen).toEqual(['Clicked on shop.example.com'])
  })

  it('chooses the run’s ending and marks it as the current row', async () => {
    const ends: number[] = []
    await renderSteps(
      [pursue('handed_back'), call('act', 2_000, { args: { kind: 'click' } })],
      { onSelectRunEnd: (takeover) => ends.push(takeover) },
    )
    await click(button('neo handed the page back'))
    expect(ends).toEqual([0])

    await renderSteps(
      [pursue('handed_back'), call('act', 2_000, { args: { kind: 'click' } })],
      { activeIndex: 1, chosenRunEnd: 0 },
    )
    const current = container.querySelector('[aria-current="step"]')
    expect(current?.textContent).toContain('neo handed the page back')
  })

  it('folds a long run to one row and opens it on click', async () => {
    await renderSteps(longRun(8))

    expect(container.textContent).toContain('8 steps by neo in 4 sec')
    expect(container.textContent).not.toContain('+0.1s')
    await click(button('Show them'))
    expect(container.textContent).toContain('+0.1s')
    expect(container.textContent).toContain('Fold neo’s 8 steps')
  })

  it('opens a folded run when the playing or chosen step is inside it', async () => {
    await renderSteps(longRun(8), { activeIndex: 3 })

    expect(container.textContent).toContain('+0.9s')
    expect(container.textContent).not.toContain('steps by neo')
  })

  it('keeps a short run open', async () => {
    await renderSteps(longRun(6))

    expect(container.textContent).not.toContain('Show them')
  })

  it('draws an ordinary task as before', async () => {
    await renderSteps([
      call('act', 2_000, { args: { kind: 'click' } }),
      call('act', 6_000, { args: { kind: 'fill' } }),
    ])

    expect(rows()).toEqual([
      'Clicked on shop.example.com0:02',
      'Typed into shop.example.com0:06',
    ])
    expect(container.textContent).not.toContain('ultrafast')
  })
})

describe('TaskSteps with SDK runs', () => {
  it('formats the script in All steps and Scripts, keeps Main steps raw, copies the original and redacts bulk copies', async () => {
    const source = '  const title="<b>sample</b>;ok";return title;\n'
    const copies: string[] = []
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => copies.push(text) },
    })
    const sessionId = 'session-1'
    const dispatches = ['new', 'old'].map((id) =>
      call('run', 1000, {
        args: { code: '[redacted]', timeout: 5000 },
        meta: { sdkRunId: id },
      }),
    )
    const client = new QueryClient({
      defaultOptions: { queries: { staleTime: Infinity } },
    })
    for (const [i, { dispatchId }] of dispatches.entries()) {
      client.setQueryData(
        useRunSource.getKey({ sessionId, dispatchId }),
        i === 0 ? source : null,
      )
    }
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <StepLogDialog
            session={{
              sessionId,
              slug: 'agent',
              label: 'Agent',
              name: 'Example',
              startedAt: 0,
              durationMs: 2000,
              dispatchCount: 2,
              toolSequence: ['run', 'run'],
              status: 'done',
              errorCount: 0,
            }}
            dispatches={dispatches}
          />
        </QueryClientProvider>,
      ),
    )
    await click(button('Show the full step log'))
    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    expect(dialog.classList.contains('ph-no-capture')).toBe(true)
    expect(dialog.textContent).not.toContain('<b>sample</b>')
    const triggers = dialog.querySelectorAll<HTMLButtonElement>(
      '[data-slot="collapsible-trigger"]',
    )
    await click(triggers[0])
    await act(() => import('@/components/audit/FormattedRunScript'))
    const scriptLines = () =>
      Array.from(
        dialog.querySelector('pre code')?.children ?? [],
        (line) => line.lastElementChild?.textContent,
      )
    expect(scriptLines()).toEqual([
      'const title = "<b>sample</b>;ok";',
      'return title;',
    ])
    expect(dialog.querySelector('b')).toBeNull()
    expect(dialog.textContent).toContain('sdkRunId')
    expect(dialog.textContent).toContain('timeout')
    expect(dialog.querySelector('[aria-label="Copy details"]')).not.toBeNull()
    await click(
      dialog.querySelector<HTMLButtonElement>('[aria-label="Copy script"]'),
    )
    expect(copies).toEqual([source])
    await click(
      Array.from(dialog.querySelectorAll('button')).find((b) =>
        b.textContent?.includes('Copy all'),
      ),
    )
    expect(copies[1]).toContain('[redacted]')
    expect(copies[1]).not.toContain('sample')
    const tabs = dialog.querySelectorAll<HTMLButtonElement>('[role="tab"]')
    await click(tabs[1])
    expect(scriptLines()).toEqual(source.split('\n'))
    await click(tabs[2])
    expect(scriptLines()).toEqual([
      'const title = "<b>sample</b>;ok";',
      'return title;',
    ])
    await click(
      dialog.querySelector<HTMLButtonElement>('[aria-label="Copy script"]'),
    )
    expect(copies[2]).toBe(source)
    await click(tabs[0])
    await click(triggers[0])
    await click(triggers[1])
    expect(dialog.textContent).not.toContain('sample')
    expect(dialog.textContent).toContain('Script source was not saved')
  })

  it('keeps a failed run before its successful children and marks it as failed', async () => {
    await renderSteps([
      {
        ...call('run', 1_000, {
          meta: { isError: true, sdkRunId: 'sdk-run-1' },
        }),
        dispatchKey: 'run-1',
        url: undefined,
        argsJson: '{"code":"[redacted]"}',
      },
      {
        ...call('observe.snapshot', 1_010),
        parentDispatchId: 'run-1',
        tabId: 42,
        url: undefined,
        argsJson: '["[redacted]"]',
      },
    ])

    expect(rows()).toEqual(['Something went wrong0:01', 'Read the page0:01'])
    const failed = container.querySelector('[data-step-index="0"]')
    expect(failed?.querySelector('.text-red-ink')).not.toBeNull()
    expect(failed?.querySelector('.lucide-triangle-alert')).not.toBeNull()
  })
})

describe('TaskSteps with catalog scripts', () => {
  it('shows the child in place of a failed catalog run', async () => {
    await renderSteps([
      {
        ...call('run', 1_000, { meta: { isError: true } }),
        dispatchKey: 'run-1',
      },
      {
        ...call('observe.snapshot', 1_010),
        parentDispatchId: 'run-1',
        tabId: 42,
        argsJson: '[1]',
      },
    ])

    expect(rows()).toEqual(['Read shop.example.com0:01'])
  })
})

describe('StepLogDialog SDK child links, copy labels, errors, and state reset', () => {
  it('links interleaved SDK children to their exact parent run without showing placeholder arrays', async () => {
    const sessionId = 'sess-interleaved'
    const scriptA = '  const label = "café — <ok>"\n  await page.click("#a")\n'
    const scriptB = 'await page.click("#b")\n'
    const copies: string[] = []
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => copies.push(text) },
    })

    const dispatches: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'sdk-a' },
          durationMs: 300,
        }),
        dispatchId: 100,
        sessionId,
        dispatchKey: 'run-a',
        url: undefined,
      },
      {
        ...call('input.click', 1_050, {
          meta: { cancelled: false, isError: false, siteHost: 'alpha.test' },
          durationMs: 45,
        }),
        dispatchId: 101,
        sessionId,
        parentDispatchId: 'run-a',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('input.fill', 1_100, {
          meta: { cancelled: false, isError: false, siteHost: 'alpha.test' },
          durationMs: 30,
        }),
        dispatchId: 102,
        sessionId,
        parentDispatchId: 'run-a',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('run', 2_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'sdk-b' },
          durationMs: 420,
        }),
        dispatchId: 200,
        sessionId,
        dispatchKey: 'run-b',
        url: undefined,
      },
      {
        ...call('read', 2_040, {
          meta: { cancelled: false, isError: false, siteHost: 'beta.test' },
          durationMs: 25,
        }),
        dispatchId: 201,
        sessionId,
        parentDispatchId: 'run-b',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('input.click', 2_080, {
          meta: { cancelled: false, isError: false, siteHost: 'beta.test' },
          durationMs: 40,
        }),
        dispatchId: 202,
        sessionId,
        parentDispatchId: 'run-b',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('screenshot', 2_120, {
          meta: { cancelled: false, isError: false, siteHost: 'beta.test' },
          durationMs: 18,
        }),
        dispatchId: 203,
        sessionId,
        parentDispatchId: 'run-b',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
    ]

    const requests = mockTransport((url) => {
      if (url.pathname === `/api/v1/sessions/${sessionId}/run-source/100`) {
        return new Response(JSON.stringify(scriptA), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (url.pathname === `/api/v1/sessions/${sessionId}/run-source/200`) {
        return new Response(JSON.stringify(scriptB), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      return new Response(
        JSON.stringify({ code: 'not_found', message: 'missing' }),
        {
          status: 404,
          headers: { 'Content-Type': 'application/json' },
        },
      )
    })

    const scrolled: HTMLElement[] = []
    Object.defineProperty(globalThis.HTMLElement.prototype, 'scrollIntoView', {
      configurable: true,
      writable: true,
      value(this: HTMLElement) {
        scrolled.push(this)
      },
    })

    const client = new QueryClient()
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <StepLogDialog
            session={createSessionSummary(sessionId, dispatches)}
            dispatches={dispatches}
          />
        </QueryClientProvider>,
      ),
    )

    expect(requests).toEqual([])
    await click(button('Show the full step log'))
    await flushQueries()
    expect(requests).toEqual([])

    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    expect(dialog.classList.contains('ph-no-capture')).toBe(true)
    expect(dialog.textContent).toContain('Scripts · 2')

    const triggers = Array.from(
      dialog.querySelectorAll<HTMLButtonElement>(
        '[data-slot="collapsible-trigger"]',
      ),
    )
    // Expand children: input.click (index 5 -> 202), read (index 4 -> 201), screenshot (index 6 -> 203), input.fill (index 2 -> 102)
    await click(triggers[5])
    await click(triggers[4])
    await click(triggers[6])
    await click(triggers[2])
    await flushQueries()

    // Expanding any number of SDK children makes zero script fetches.
    expect(requests).toEqual([])
    // Raw placeholder array is never printed inside expanded SDK child JSON blocks.
    expect(dialog.textContent).not.toContain('"[redacted]"')
    expect(dialog.textContent).toContain('beta.test')

    // Child metadata copy button is labeled Copy details (not Copy code) and copies only metadata.
    const childB2Region = triggers[5].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    const childDetailsCopy = childB2Region.querySelector<HTMLButtonElement>(
      '[aria-label="Copy details"]',
    )
    expect(childDetailsCopy).not.toBeNull()
    expect(dialog.querySelector('[aria-label="Copy code"]')).toBeNull()
    await click(childDetailsCopy ?? undefined)
    expect(copies[0]).toContain('"siteHost"')
    expect(copies[0]).toContain('"beta.test"')
    expect(copies[0]).not.toContain('[redacted]')

    // Jump from child 202 (input.click under run-b) to parent 200.
    const jumpFromB2 = Array.from(
      childB2Region.querySelectorAll('button'),
    ).find((b) => b.textContent?.includes('View run script'))
    expect(jumpFromB2).toBeDefined()
    await click(jumpFromB2)
    await flushQueries()

    expect(requests).toEqual([
      {
        path: `/api/v1/sessions/${sessionId}/run-source/200`,
        credentials: 'omit',
      },
    ])
    expect(triggers[3].getAttribute('aria-expanded')).toBe('true')
    expect(triggers[0].getAttribute('aria-expanded')).toBe('false')
    expect(document.activeElement === triggers[3]).toBe(true)
    expect(scrolled.includes(triggers[3])).toBe(true)
    expect(dialog.textContent).toContain('await page.click("#b")')

    // Jump again from hidden screenshot child 203 while parent 200 is already open: keeps open and refocuses parent 200.
    scrolled.length = 0
    const childB3Region = triggers[6].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    const jumpFromB3 = Array.from(
      childB3Region.querySelectorAll('button'),
    ).find((b) => b.textContent?.includes('View run script'))
    await click(jumpFromB3)
    await flushQueries()
    expect(triggers[3].getAttribute('aria-expanded')).toBe('true')
    expect(document.activeElement === triggers[3]).toBe(true)
    expect(scrolled.includes(triggers[3])).toBe(true)
    expect(requests).toHaveLength(1)

    // Jump from child 102 (input.fill under run-a) to parent 100 and copy exact Unicode/whitespace script.
    const childA2Region = triggers[2].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    const jumpFromA2 = Array.from(
      childA2Region.querySelectorAll('button'),
    ).find((b) => b.textContent?.includes('View run script'))
    await click(jumpFromA2)
    await flushQueries()

    expect(requests.map((r) => r.path)).toEqual([
      `/api/v1/sessions/${sessionId}/run-source/200`,
      `/api/v1/sessions/${sessionId}/run-source/100`,
    ])
    expect(triggers[0].getAttribute('aria-expanded')).toBe('true')
    expect(document.activeElement === triggers[0]).toBe(true)
    const parentARegion = triggers[0].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    const copyScriptA = parentARegion.querySelector<HTMLButtonElement>(
      '[aria-label="Copy script"]',
    )
    expect(copyScriptA).not.toBeNull()
    await click(copyScriptA ?? undefined)
    expect(copies[1]).toBe(scriptA)

    // Copy all stays redacted and omits script bodies.
    const copyAll = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Copy all'),
    )
    await click(copyAll)
    expect(copies[2]).toContain('{"code":"[redacted]"}')
    expect(copies[2]).toContain('["[redacted]"]')
    expect(copies[2]).not.toContain('café')
    expect(copies[2]).not.toContain('#b')
  })

  it('handles missing/duplicate parents without guessing and preserves real catalog arrays', async () => {
    const sessionId = 'sess-edge'
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('input.click', 1_000, {
          meta: { cancelled: false, isError: false, siteHost: 'orphan.test' },
        }),
        dispatchId: 301,
        sessionId,
        parentDispatchId: 'missing-parent',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('run', 2_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'dup-1' },
        }),
        dispatchId: 302,
        sessionId,
        dispatchKey: 'dup-key',
        url: undefined,
      },
      {
        ...call('run', 2_010, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'dup-2' },
        }),
        dispatchId: 303,
        sessionId,
        dispatchKey: 'dup-key',
        url: undefined,
      },
      {
        ...call('input.click', 2_020, {
          meta: { cancelled: false, isError: false, siteHost: 'dup.test' },
        }),
        dispatchId: 304,
        sessionId,
        parentDispatchId: 'dup-key',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('run', 2_500, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'other-sess' },
        }),
        dispatchId: 305,
        sessionId: 'other-session',
        dispatchKey: 'cross-key',
        url: undefined,
      },
      {
        ...call('input.click', 2_510, {
          meta: { cancelled: false, isError: false, siteHost: 'cross.test' },
        }),
        dispatchId: 306,
        sessionId,
        parentDispatchId: 'cross-key',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
      {
        ...call('input.click', 3_000, {
          meta: { isError: false },
        }),
        dispatchId: 307,
        sessionId,
        parentDispatchId: 'catalog-run',
        argsJson: '[3,"e12"]',
        url: undefined,
      },
      {
        ...call('input.fill', 3_010, {
          meta: { isError: false },
        }),
        dispatchId: 308,
        sessionId,
        parentDispatchId: 'catalog-run',
        argsJson: '["Payments.fillCard","[redacted]"]',
        url: undefined,
      },
    ]

    const requests = mockTransport(
      () =>
        new Response('null', {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
    )

    const client = new QueryClient()
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <StepLogDialog
            session={createSessionSummary(sessionId, dispatches)}
            dispatches={dispatches}
          />
        </QueryClientProvider>,
      ),
    )

    await click(button('Show the full step log'))
    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    const triggers = Array.from(
      dialog.querySelectorAll<HTMLButtonElement>(
        '[data-slot="collapsible-trigger"]',
      ),
    )

    // Expand missing parent child (0), duplicate parent child (3), cross-session child (5), catalog real args (6), partial redacted args (7).
    await click(triggers[0])
    await click(triggers[3])
    await click(triggers[5])
    await click(triggers[6])
    await click(triggers[7])
    await flushQueries()

    expect(requests).toEqual([])

    const orphanRegion = triggers[0].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(orphanRegion.textContent).not.toContain('View run script')
    expect(orphanRegion.textContent).not.toContain('"[redacted]"')
    expect(orphanRegion.textContent).toContain('orphan.test')

    const dupRegion = triggers[3].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(dupRegion.textContent).not.toContain('View run script')
    expect(dupRegion.textContent).not.toContain('"[redacted]"')
    expect(dupRegion.textContent).toContain('dup.test')

    const crossRegion = triggers[5].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(crossRegion.textContent).not.toContain('View run script')
    expect(crossRegion.textContent).not.toContain('"[redacted]"')
    expect(crossRegion.textContent).toContain('cross.test')

    const catalogRegion = triggers[6].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(catalogRegion.textContent).toContain('"e12"')

    const partialRegion = triggers[7].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(partialRegion.textContent).toContain('"Payments.fillCard"')
    expect(partialRegion.textContent).toContain('"[redacted]"')
  })

  it('distinguishes 200 null, 403, and 404 responses and retries on click', async () => {
    const sessionId = 'sess-errors'
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { sdkRunId: 'r-null' },
        }),
        dispatchId: 401,
        sessionId,
        dispatchKey: 'r-null',
      },
      {
        ...call('run', 2_000, {
          args: { code: '[redacted]' },
          meta: { sdkRunId: 'r-403' },
        }),
        dispatchId: 402,
        sessionId,
        dispatchKey: 'r-403',
      },
      {
        ...call('run', 3_000, {
          args: { code: '[redacted]' },
          meta: { sdkRunId: 'r-404' },
        }),
        dispatchId: 403,
        sessionId,
        dispatchKey: 'r-404',
      },
    ]

    let attempts404 = 0
    mockTransport((url) => {
      if (url.pathname.endsWith('/401')) {
        return new Response('null', {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (url.pathname.endsWith('/402')) {
        return new Response(
          JSON.stringify({ code: 'forbidden', message: 'restricted' }),
          { status: 403, headers: { 'Content-Type': 'application/json' } },
        )
      }
      if (url.pathname.endsWith('/403')) {
        attempts404 += 1
        if (attempts404 === 1) {
          return new Response(
            JSON.stringify({ code: 'not_found', message: 'missing route' }),
            { status: 404, headers: { 'Content-Type': 'application/json' } },
          )
        }
        return new Response(JSON.stringify('await page.reload()'), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      return new Response('null', { status: 200 })
    })

    const client = new QueryClient()
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <StepLogDialog
            session={createSessionSummary(sessionId, dispatches)}
            dispatches={dispatches}
          />
        </QueryClientProvider>,
      ),
    )

    await click(button('Show the full step log'))
    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    const triggers = Array.from(
      dialog.querySelectorAll<HTMLButtonElement>(
        '[data-slot="collapsible-trigger"]',
      ),
    )

    await click(triggers[0])
    await click(triggers[1])
    await click(triggers[2])
    await flushQueries()

    const nullRegion = triggers[0].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(nullRegion.textContent).toContain('Script source was not saved')
    expect(nullRegion.textContent).not.toContain('Retry')

    const forbiddenRegion = triggers[1].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(forbiddenRegion.textContent).toContain('local')
    expect(forbiddenRegion.textContent).toContain('Retry')

    const missingRouteRegion = triggers[2].closest(
      '[data-slot="collapsible"]',
    ) as HTMLElement
    expect(missingRouteRegion.textContent).toMatch(/server|version|restart/i)
    const retryButton = Array.from(
      missingRouteRegion.querySelectorAll('button'),
    ).find((b) => b.textContent?.trim() === 'Retry')
    expect(retryButton).toBeDefined()
    await click(retryButton)
    await flushQueries()

    expect(attempts404).toBe(2)
    expect(missingRouteRegion.textContent).toContain('await page.reload()')
  })

  it('clears stale script and exposes Retry when a refresh is denied, then recovers on Retry', async () => {
    const sessionId = 'sess-revalidate'
    const copies: string[] = []
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => copies.push(text) },
    })
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'sdk-revalidate' },
        }),
        dispatchId: 451,
        sessionId,
        dispatchKey: 'run-revalidate',
      },
    ]

    let attempt = 0
    mockTransport(() => {
      attempt += 1
      if (attempt === 1) {
        return new Response(JSON.stringify('const initial = "stale-v1"'), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (attempt === 2) {
        return new Response(
          JSON.stringify({ code: 'forbidden', message: 'restricted' }),
          { status: 403, headers: { 'Content-Type': 'application/json' } },
        )
      }
      return new Response(JSON.stringify('const fresh = "recovered-v2"'), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      })
    })

    const client = new QueryClient()
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <StepLogDialog
            session={createSessionSummary(sessionId, dispatches)}
            dispatches={dispatches}
          />
        </QueryClientProvider>,
      ),
    )

    await click(button('Show the full step log'))
    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    const trigger = dialog.querySelector<HTMLButtonElement>(
      '[data-slot="collapsible-trigger"]',
    )
    await click(trigger ?? undefined)
    await flushQueries()

    expect(dialog.textContent).toContain('stale-v1')
    expect(dialog.querySelector('[aria-label="Copy script"]')).not.toBeNull()

    // Denied refresh clears access to retained script and exposes Retry.
    await act(async () => {
      await client.refetchQueries({
        queryKey: useRunSource.getKey({ sessionId, dispatchId: 451 }),
      })
    })
    await flushQueries()

    expect(attempt).toBe(2)
    expect(dialog.textContent).not.toContain('stale-v1')
    expect(dialog.querySelector('[aria-label="Copy script"]')).toBeNull()
    expect(dialog.textContent).toContain('local')
    const retryButton = Array.from(dialog.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === 'Retry',
    )
    expect(retryButton).toBeDefined()

    // Retry recovers with fresh source.
    await click(retryButton)
    await flushQueries()

    expect(attempt).toBe(3)
    expect(dialog.textContent).toContain('recovered-v2')
    const copyButton = dialog.querySelector<HTMLButtonElement>(
      '[aria-label="Copy script"]',
    )
    expect(copyButton).not.toBeNull()
    await click(copyButton ?? undefined)
    expect(copies).toEqual(['const fresh = "recovered-v2"'])
  })

  it('clears expanded rows and script text on modal close and session switch without refetching', async () => {
    const dispatchesA: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { sdkRunId: 'a' },
        }),
        dispatchId: 500,
        sessionId: 'session-A',
        dispatchKey: 'run-a',
      },
    ]
    const dispatchesB: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { sdkRunId: 'b' },
        }),
        dispatchId: 500,
        sessionId: 'session-B',
        dispatchKey: 'run-b',
      },
    ]

    const requests = mockTransport((url) => {
      if (url.pathname === '/api/v1/sessions/session-A/run-source/500') {
        return new Response(
          JSON.stringify('const secretA = "session-A-only"'),
          {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          },
        )
      }
      return new Response(JSON.stringify('const secretB = "session-B-only"'), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      })
    })

    const client = new QueryClient()
    const renderFor = async (sessionId: string, rows: ToolDispatchRow[]) => {
      await act(async () =>
        root.render(
          <QueryClientProvider client={client}>
            <StepLogDialog
              session={createSessionSummary(sessionId, rows)}
              dispatches={rows}
            />
          </QueryClientProvider>,
        ),
      )
    }

    await renderFor('session-A', dispatchesA)
    await click(button('Show the full step log'))
    let dialog = document.querySelector('[role="dialog"]') as HTMLElement
    let trigger = dialog.querySelector<HTMLButtonElement>(
      '[data-slot="collapsible-trigger"]',
    )
    await click(trigger ?? undefined)
    await flushQueries()
    expect(dialog.textContent).toContain('session-A-only')
    expect(requests.map((r) => r.path)).toEqual([
      '/api/v1/sessions/session-A/run-source/500',
    ])

    // Close modal: script text disappears and reopening does not keep row expanded or refetch.
    await click(
      dialog.querySelector<HTMLButtonElement>('[aria-label="Close modal"]') ??
        undefined,
    )
    await flushQueries()
    expect(document.body.textContent).not.toContain('session-A-only')

    await click(button('Show the full step log'))
    await flushQueries()
    dialog = document.querySelector('[role="dialog"]') as HTMLElement
    trigger = dialog.querySelector<HTMLButtonElement>(
      '[data-slot="collapsible-trigger"]',
    )
    expect(trigger?.getAttribute('aria-expanded')).toBe('false')
    expect(requests).toHaveLength(1)

    // Re-expand session-A, then switch session prop to session-B (same dispatchId 500):
    // must clear session-A script immediately and must NOT eagerly fetch session-B.
    await click(trigger ?? undefined)
    await flushQueries()
    expect(dialog.textContent).toContain('session-A-only')
    expect(requests).toHaveLength(2)

    await renderFor('session-B', dispatchesB)
    await flushQueries()
    expect(document.body.textContent).not.toContain('session-A-only')
    expect(document.body.textContent).not.toContain('session-B-only')
    expect(requests.some((r) => r.path.includes('session-B'))).toBe(false)
    const afterSwitchTrigger = document.querySelector<HTMLButtonElement>(
      '[role="dialog"] [data-slot="collapsible-trigger"]',
    )
    if (afterSwitchTrigger) {
      expect(afterSwitchTrigger.getAttribute('aria-expanded')).toBe('false')
    }
  })
})

describe('TaskDetailPage direct script entry point', () => {
  function mockTaskPageTransport(
    sessionId: string,
    dispatches: readonly ToolDispatchRow[],
    scripts: Record<number, string | null>,
  ) {
    return mockTransport((url) => {
      if (url.pathname === `/api/v1/sessions/${sessionId}`) {
        return new Response(
          JSON.stringify({
            session: createSessionSummary(sessionId, dispatches),
            dispatches,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        )
      }
      if (url.pathname === `/api/v1/sessions/${sessionId}/screenshots`) {
        return new Response(JSON.stringify({ items: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (url.pathname === `/api/v1/sessions/${sessionId}/recording`) {
        return new Response(
          JSON.stringify({ code: 'not_found', message: 'no recording' }),
          { status: 404, headers: { 'Content-Type': 'application/json' } },
        )
      }
      if (url.pathname === `/api/v1/sessions/${sessionId}/skill-draft`) {
        return new Response(
          JSON.stringify({ status: 'none', eligible: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        )
      }
      if (url.pathname === '/api/v1/settings/agent') {
        return new Response(JSON.stringify({ humanHelpEnabled: true }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      const match = url.pathname.match(
        new RegExp(`^/api/v1/sessions/${sessionId}/run-source/(\\d+)$`),
      )
      if (match) {
        const id = Number(match[1])
        return new Response(JSON.stringify(scripts[id] ?? null), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      return new Response(JSON.stringify({}), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      })
    })
  }

  async function renderTaskPage(sessionId: string) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <MemoryRouter initialEntries={[`/audit/${sessionId}`]}>
            <Routes>
              <Route path="/audit/:sessionId" element={<TaskDetailPage />} />
            </Routes>
          </MemoryRouter>
        </QueryClientProvider>,
      ),
    )
    await flushQueries(10)
  }

  it('opens a single hidden SDK run via View script, focuses it, and shares one dialog with Technical details', async () => {
    const sessionId = 'sess-single'
    const script = 'await page.locator("#submit").click()\n'
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'sdk-only' },
          durationMs: 250,
        }),
        dispatchId: 601,
        sessionId,
        dispatchKey: 'run-only',
        url: undefined,
      },
      {
        ...call('input.click', 1_050, {
          meta: { cancelled: false, isError: false, siteHost: 'single.test' },
          durationMs: 45,
        }),
        dispatchId: 602,
        sessionId,
        parentDispatchId: 'run-only',
        argsJson: '["[redacted]"]',
        url: undefined,
      },
    ]

    const requests = mockTaskPageTransport(sessionId, dispatches, {
      601: script,
    })
    await renderTaskPage(sessionId)

    // Default timeline hides successful parent run and triggers zero run-source fetches on load.
    expect(rows()).toEqual(['Clicked on the page0:01'])
    expect(requests.filter((r) => r.path.includes('/run-source/'))).toEqual([])

    const viewScriptButton = button('View script')
    expect(viewScriptButton).toBeDefined()
    viewScriptButton?.focus()
    await click(viewScriptButton)
    await flushQueries()
    // Let CenterMorphModalContent's requestAnimationFrame settle to confirm it does not steal focus.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25))
    })

    const sourceRequests = requests.filter((r) =>
      r.path.includes('/run-source/'),
    )
    expect(sourceRequests).toEqual([
      {
        path: `/api/v1/sessions/${sessionId}/run-source/601`,
        credentials: 'omit',
      },
    ])

    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    expect(dialog.classList.contains('ph-no-capture')).toBe(true)
    const scriptsTab = dialog.querySelector<HTMLButtonElement>(
      '[role="tab"][data-tabs-value="scripts"]',
    )
    expect(scriptsTab?.getAttribute('aria-selected')).toBe('true')
    const runTrigger = dialog.querySelector<HTMLButtonElement>(
      '[data-slot="collapsible-trigger"]',
    )
    expect(runTrigger?.getAttribute('aria-expanded')).toBe('true')
    expect(document.activeElement === runTrigger).toBe(true)
    expect(dialog.textContent).toContain('page.locator("#submit").click()')

    // Close modal: script clears immediately and focus returns to View script.
    await click(
      dialog.querySelector<HTMLButtonElement>('[aria-label="Close modal"]') ??
        undefined,
    )
    await flushQueries()
    expect(document.body.textContent).not.toContain('#submit')
    expect(document.activeElement === viewScriptButton).toBe(true)

    // Opening via Technical details -> Show the full step log lands on All steps collapsed with 0 new fetches.
    await click(button('Technical details'))
    await click(button('Show the full step log'))
    await flushQueries()
    const fullDialog = document.querySelector('[role="dialog"]') as HTMLElement
    const allTab = fullDialog.querySelector<HTMLButtonElement>(
      '[role="tab"][data-tabs-value="all"]',
    )
    expect(allTab?.getAttribute('aria-selected')).toBe('true')
    const triggers = Array.from(
      fullDialog.querySelectorAll<HTMLButtonElement>(
        '[data-slot="collapsible-trigger"]',
      ),
    )
    expect(
      triggers.every((t) => t.getAttribute('aria-expanded') === 'false'),
    ).toBe(true)
    expect(
      requests.filter((r) => r.path.includes('/run-source/')),
    ).toHaveLength(1)
  })

  it('lists multiple runs collapsed with outcome via View scripts without eager fetching', async () => {
    const sessionId = 'sess-multi'
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('run', 1_000, {
          args: { code: '[redacted]' },
          meta: { isError: false, sdkRunId: 'sdk-1' },
          durationMs: 120,
        }),
        dispatchId: 701,
        sessionId,
        dispatchKey: 'run-1',
        url: undefined,
      },
      {
        ...call('run', 2_000, {
          args: { code: '[redacted]' },
          meta: { isError: true, sdkRunId: 'sdk-2' },
          durationMs: 310,
        }),
        dispatchId: 702,
        sessionId,
        dispatchKey: 'run-2',
        url: undefined,
      },
    ]

    const requests = mockTaskPageTransport(sessionId, dispatches, {
      701: 'await page.click("#first")',
      702: 'await page.click("#failed")',
    })
    await renderTaskPage(sessionId)

    const viewScriptsButton = button('View scripts')
    expect(viewScriptsButton).toBeDefined()
    await click(viewScriptsButton)
    await flushQueries()

    // Multi-run View scripts opens Scripts tab with all rows collapsed and 0 fetches.
    expect(requests.filter((r) => r.path.includes('/run-source/'))).toEqual([])
    const dialog = document.querySelector('[role="dialog"]') as HTMLElement
    const triggers = Array.from(
      dialog.querySelectorAll<HTMLButtonElement>(
        '[data-slot="collapsible-trigger"]',
      ),
    )
    expect(triggers).toHaveLength(2)
    expect(
      triggers.every((t) => t.getAttribute('aria-expanded') === 'false'),
    ).toBe(true)
    expect(triggers[0].textContent).toContain('0:01.00')
    expect(triggers[1].textContent).toContain('0:02.00')
    expect(triggers[1].textContent).toContain('Failed')

    // Expanding the failed run fetches only that run.
    await click(triggers[1])
    await flushQueries()
    expect(
      requests
        .filter((r) => r.path.includes('/run-source/'))
        .map((r) => r.path),
    ).toEqual([`/api/v1/sessions/${sessionId}/run-source/702`])
    expect(dialog.textContent).toContain('#failed')
    expect(dialog.textContent).not.toContain('#first')
  })

  it('omits View scripts on tasks without top-level run dispatches', async () => {
    const sessionId = 'sess-plain'
    const dispatches: ToolDispatchRow[] = [
      {
        ...call('act', 1_000, { args: { kind: 'click' } }),
        dispatchId: 801,
        sessionId,
      },
    ]

    mockTaskPageTransport(sessionId, dispatches, {})
    await renderTaskPage(sessionId)

    expect(button('View script')).toBeUndefined()
    expect(button('View scripts')).toBeUndefined()
  })
})
