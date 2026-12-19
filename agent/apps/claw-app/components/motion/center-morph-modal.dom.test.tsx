/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { parseHTML } from 'linkedom'
import { act, useState } from 'react'
import type { Root } from 'react-dom/client'
import { UltrafastTour } from '@/components/pro/UltrafastTour'

const globalNames = [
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
] as const

const globalDescriptors = new Map(
  globalNames.map((name) => [
    name,
    Object.getOwnPropertyDescriptor(globalThis, name),
  ]),
)

let root: Root
let container: HTMLElement
let restorePrototypeFocus: (() => void) | undefined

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
  let activeElement: unknown = dom.document.body
  Object.defineProperty(dom.document, 'activeElement', {
    configurable: true,
    get: () => activeElement,
  })
  const focusDescriptor = Object.getOwnPropertyDescriptor(
    dom.window.HTMLElement.prototype,
    'focus',
  )
  const originalFocus = dom.window.HTMLElement.prototype.focus
  Object.defineProperty(dom.window.HTMLElement.prototype, 'focus', {
    configurable: true,
    writable: true,
    value(this: HTMLElement) {
      activeElement = this
      originalFocus?.call(this)
    },
  })
  restorePrototypeFocus = () => {
    if (focusDescriptor) {
      Object.defineProperty(
        dom.window.HTMLElement.prototype,
        'focus',
        focusDescriptor,
      )
    }
  }
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  restorePrototypeFocus?.()
  restorePrototypeFocus = undefined
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

function findButton(label: string): HTMLElement {
  const found = Array.from(document.querySelectorAll('button')).find(
    (element) => element.textContent?.trim() === label,
  )
  if (!found) throw new Error(`missing button "${label}"`)
  return found as unknown as HTMLElement
}

async function click(element: HTMLElement) {
  await act(async () => {
    element.focus()
    element.dispatchEvent(
      new globalThis.window.Event('click', { bubbles: true }),
    )
  })
}

async function settleFrames() {
  for (let i = 0; i < 3; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 15))
    })
  }
}

describe('CenterMorphModal focus stability on open rerenders', () => {
  it('keeps focus inside UltrafastTour across Next clicks and restores it only on Skip', async () => {
    function Harness() {
      const [open, setOpen] = useState(false)
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Tour opener
          </button>
          <UltrafastTour
            key={Number(open)}
            open={open}
            onClose={() => setOpen(false)}
          />
        </>
      )
    }

    await act(async () => root.render(<Harness />))
    const opener = findButton('Tour opener')
    await click(opener)
    await settleFrames()

    const dialog = document.querySelector('[role="dialog"]')
    expect(dialog?.contains(document.activeElement)).toBe(true)

    let openerFocusCalls = 0
    const protoFocus = globalThis.HTMLElement.prototype.focus
    Object.defineProperty(opener, 'focus', {
      configurable: true,
      writable: true,
      value() {
        openerFocusCalls += 1
        protoFocus.call(opener)
      },
    })

    // Advancing steps recreates UltrafastTour's inline onOpenChange callback;
    // focus must never jump back to the background opener while the modal stays open.
    await click(findButton('Next'))
    expect(findButton('Back')).toBeDefined()
    expect(openerFocusCalls).toBe(0)
    await settleFrames()
    expect(openerFocusCalls).toBe(0)
    expect(
      document
        .querySelector('[role="dialog"]')
        ?.contains(document.activeElement),
    ).toBe(true)

    // Closing restores focus to the opener once.
    await click(findButton('Skip'))
    await settleFrames()
    expect(openerFocusCalls).toBe(1)
    expect(document.activeElement === opener).toBe(true)
  })
})
