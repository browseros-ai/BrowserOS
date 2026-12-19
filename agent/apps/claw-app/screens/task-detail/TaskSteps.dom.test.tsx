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
import { StepLogDialog } from '@/components/audit/StepLogDialog'
import { describeSteps } from '@/lib/step-sentences'
import { type ToolDispatchRow, useRunSource } from '@/modules/api/audit.hooks'
import { TaskSteps } from './TaskSteps'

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
  // linkedom lays nothing out, so it has no scrolling; the list scrolls to the current step.
  Object.defineProperty(dom.window.HTMLElement.prototype, 'scrollTo', {
    configurable: true,
    value: () => undefined,
  })
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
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
  it('formats the script only in All steps, copies the original and redacts bulk copies', async () => {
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
    await click(
      dialog.querySelector<HTMLButtonElement>('[aria-label="Copy code"]'),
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
