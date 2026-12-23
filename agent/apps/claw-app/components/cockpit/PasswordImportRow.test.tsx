/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import {
  PASSWORD_IMPORT_GUIDE,
  PASSWORD_MANAGER_SETTINGS_URL,
} from '@browseros/shared/constants/password-import'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { parseHTML } from 'linkedom'
import { act, type ReactNode } from 'react'
import type { Root } from 'react-dom/client'
import { MemoryRouter } from 'react-router'

const storage: Record<string, string> = {}
let storageUnavailable = false

const globalNames = [
  'chrome',
  'window',
  'document',
  'navigator',
  'HTMLElement',
  'Node',
  'Event',
  'localStorage',
  'requestAnimationFrame',
  'cancelAnimationFrame',
  'ResizeObserver',
  'getComputedStyle',
] as const

const globalDescriptors = new Map(
  globalNames.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

const { CockpitOnboarding } = await import('./CockpitOnboarding')
const { PASSWORD_IMPORT_ROW_DISMISS_KEY, PasswordImportRow } = await import(
  './PasswordImportRow'
)
const { HelpSettings } = await import('@/screens/settings/HelpSettings')

let root: Root
let container: HTMLElement
let client: QueryClient
let tabsCreated: Array<{ url?: string }>

function define(name: string, value: unknown) {
  Object.defineProperty(globalThis, name, {
    configurable: true,
    writable: true,
    value,
  })
}

beforeEach(async () => {
  storageUnavailable = false
  tabsCreated = []
  for (const key of Object.keys(storage)) delete storage[key]

  const dom = parseHTML(
    '<!doctype html><html><body><div id="root"></div></body></html>',
  )
  Object.defineProperty(dom.window, 'matchMedia', {
    configurable: true,
    value: () => ({ matches: true }),
  })

  define('window', dom.window)
  define('document', dom.document)
  define('navigator', dom.window.navigator)
  define('HTMLElement', dom.window.HTMLElement)
  define('Node', dom.window.Node)
  define('Event', dom.window.Event)
  define('requestAnimationFrame', (cb: FrameRequestCallback) =>
    setTimeout(() => cb(performance.now()), 16),
  )
  define('cancelAnimationFrame', (id: number) => clearTimeout(id))
  define(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    },
  )
  define('getComputedStyle', () => ({ getPropertyValue: () => '' }))
  define('localStorage', {
    getItem: (key: string) => {
      if (storageUnavailable) throw new Error('Storage unavailable')
      return storage[key] ?? null
    },
    setItem: (key: string, value: string) => {
      if (storageUnavailable) throw new Error('Storage unavailable')
      storage[key] = value
    },
    removeItem: (key: string) => {
      delete storage[key]
    },
  })
  define('chrome', {
    tabs: {
      create: (props: { url?: string }) => {
        tabsCreated.push(props)
      },
    },
  })
  define('IS_REACT_ACT_ENVIRONMENT', true)

  container = dom.document.getElementById('root') as unknown as HTMLElement
  client = new QueryClient({
    defaultOptions: { queries: { retry: false, enabled: false } },
  })
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  client.clear()
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

async function renderNode(node: ReactNode) {
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter>{node}</MemoryRouter>
      </QueryClientProvider>,
    )
  })
}

async function click(element: Element | null) {
  if (!element) throw new Error('Expected element to click')
  await act(async () => {
    element.dispatchEvent(new window.Event('click', { bubbles: true }))
  })
}

function buttonWithText(label: string): Element | null {
  return (
    [...container.querySelectorAll('button')].find(
      (button) => (button.textContent ?? '').trim() === label,
    ) ?? null
  )
}

function activeDialog(): Element | null {
  return (
    [...container.querySelectorAll('[role="dialog"]')].find(
      (dialog) => !dialog.closest('[inert]'),
    ) ?? null
  )
}

describe('PasswordImportRow and HelpSettings password handoff (P3)', () => {
  it('renders the password import row on the first-run cockpit', async () => {
    await renderNode(<CockpitOnboarding />)

    expect(container.textContent).toContain(
      'Saved passwords in Chrome? Bring them in with Password Manager.',
    )
    expect(buttonWithText('Show me how')).not.toBeNull()
    expect(
      container.querySelector('button[aria-label="Hide this"]'),
    ).not.toBeNull()
  })

  it('disappears on dismiss, persists across remount, and respects cross-tab dismissal', async () => {
    await renderNode(<PasswordImportRow key="first" />)

    await click(container.querySelector('button[aria-label="Hide this"]'))

    expect(storage[PASSWORD_IMPORT_ROW_DISMISS_KEY]).toBe('true')
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')

    await renderNode(<PasswordImportRow key="remount" />)
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')

    delete storage[PASSWORD_IMPORT_ROW_DISMISS_KEY]
    await renderNode(<PasswordImportRow key="other-tab" />)
    expect(container.textContent).toContain('Saved passwords in Chrome?')

    storage[PASSWORD_IMPORT_ROW_DISMISS_KEY] = 'true'
    await act(async () => {
      const event = new window.Event('storage')
      Object.defineProperty(event, 'key', {
        value: PASSWORD_IMPORT_ROW_DISMISS_KEY,
      })
      window.dispatchEvent(event)
    })
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')
  })

  it('handles unavailable localStorage safely', async () => {
    storageUnavailable = true
    await renderNode(<PasswordImportRow />)

    expect(container.textContent).toContain('Saved passwords in Chrome?')
    await click(container.querySelector('button[aria-label="Hide this"]'))
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')
  })

  it('hides the row when Show me how is clicked, keeps the guide open, and opens Password Manager settings', async () => {
    await renderNode(<PasswordImportRow key="open-guide" />)

    await click(buttonWithText('Show me how'))

    expect(storage[PASSWORD_IMPORT_ROW_DISMISS_KEY]).toBe('true')
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')

    const dialog = activeDialog()
    expect(dialog).not.toBeNull()
    expect(dialog?.textContent).toContain(PASSWORD_IMPORT_GUIDE.title)
    expect(dialog?.textContent).toContain(PASSWORD_IMPORT_GUIDE.intro)
    for (const step of PASSWORD_IMPORT_GUIDE.steps) {
      expect(dialog?.textContent).toContain(step)
    }
    for (const note of PASSWORD_IMPORT_GUIDE.notes) {
      expect(dialog?.textContent).toContain(note)
    }

    await click(buttonWithText(PASSWORD_IMPORT_GUIDE.action))
    expect(tabsCreated).toEqual([{ url: PASSWORD_MANAGER_SETTINGS_URL }])

    await click(buttonWithText('Close'))
    expect(activeDialog()).toBeNull()

    await renderNode(<PasswordImportRow key="after-open" />)
    expect(container.textContent).not.toContain('Saved passwords in Chrome?')
    expect(activeDialog()).toBeNull()
  })

  it('opens the password guide from HelpSettings and calls chrome.tabs.create with the settings URL', async () => {
    await renderNode(<HelpSettings />)

    expect(container.textContent).toContain('Bring saved passwords')
    expect(activeDialog()).toBeNull()

    await click(buttonWithText('Show me how'))

    const dialog = activeDialog()
    expect(dialog).not.toBeNull()
    expect(dialog?.textContent).toContain(PASSWORD_IMPORT_GUIDE.title)
    expect(dialog?.textContent).toContain(PASSWORD_IMPORT_GUIDE.intro)

    await click(buttonWithText(PASSWORD_IMPORT_GUIDE.action))
    expect(tabsCreated).toEqual([{ url: PASSWORD_MANAGER_SETTINGS_URL }])
  })
})
