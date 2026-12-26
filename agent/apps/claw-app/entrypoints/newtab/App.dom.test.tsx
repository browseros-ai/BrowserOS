/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterAll, afterEach, describe, expect, it, mock } from 'bun:test'
import { parseHTML } from 'linkedom'
import { act } from 'react'
import { Outlet } from 'react-router'

// Only the route table is under test, so the shell and the page are stand-ins.
mock.module('@/components/layout/AppLayout', () => ({
  AppLayout: () => <Outlet />,
}))
mock.module('@/modules/analytics/Analytics', () => ({ Analytics: () => null }))
mock.module('@/screens/connectors/Connectors', () => ({
  Connectors: () => <p>work@example.test</p>,
}))

const { App } = await import('./App')

const globalNames = ['window', 'document', 'IS_REACT_ACT_ENVIRONMENT'] as const
const globalDescriptors = new Map(
  globalNames.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

afterEach(() => {
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
})
afterAll(() => mock.restore())

describe('the Connectors route', () => {
  it('tests that its whole body is blocked from session recording', async () => {
    const dom = parseHTML(
      '<!doctype html><html><body><div id="root"></div></body></html>',
    )
    const url = new URL('http://127.0.0.1/newtab.html#/connectors')
    // linkedom has no location or history, which the hash router reads.
    Object.defineProperties(dom.window, {
      location: { configurable: true, value: url },
      history: {
        configurable: true,
        value: { state: null, replaceState: () => undefined },
      },
    })
    define('window', dom.window)
    define('document', dom.document)
    Object.defineProperty(dom.document, 'defaultView', {
      configurable: true,
      value: dom.window,
    })
    define('IS_REACT_ACT_ENVIRONMENT', true)
    const { createRoot } = await import('react-dom/client')
    const container = dom.document.getElementById(
      'root',
    ) as unknown as HTMLElement
    const root = createRoot(container)
    await act(async () => root.render(<App />))

    const page = [...container.querySelectorAll('p')].find(
      (element) => element.textContent === 'work@example.test',
    )
    if (!page) throw new Error('the Connectors route did not render')
    expect(page.closest('.ph-no-capture')).not.toBeNull()
    await act(async () => root.unmount())
  })
})
