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
let restorePrototypeOverrides: (() => void) | undefined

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
  let activeElement: HTMLElement | null = dom.document
    .body as unknown as HTMLElement
  Object.defineProperty(dom.document, 'activeElement', {
    configurable: true,
    get: () =>
      activeElement?.isConnected ? activeElement : dom.document.body,
  })
  const focusDescriptor = Object.getOwnPropertyDescriptor(
    dom.window.HTMLElement.prototype,
    'focus',
  )
  const tabIndexDescriptor = Object.getOwnPropertyDescriptor(
    dom.window.HTMLElement.prototype,
    'tabIndex',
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
  // linkedom defaults native buttons to tabIndex -1; match browser tab order.
  Object.defineProperty(dom.window.HTMLElement.prototype, 'tabIndex', {
    configurable: true,
    get(this: HTMLElement) {
      if (this.tagName === 'BUTTON' && !this.hasAttribute('tabindex')) return 0
      return tabIndexDescriptor?.get?.call(this) ?? -1
    },
    set(this: HTMLElement, value: number) {
      this.setAttribute('tabindex', String(value))
    },
  })
  restorePrototypeOverrides = () => {
    if (focusDescriptor) {
      Object.defineProperty(
        dom.window.HTMLElement.prototype,
        'focus',
        focusDescriptor,
      )
    }
    if (tabIndexDescriptor) {
      Object.defineProperty(
        dom.window.HTMLElement.prototype,
        'tabIndex',
        tabIndexDescriptor,
      )
    }
  }
  container = dom.document.getElementById('root') as unknown as HTMLElement
  const { createRoot } = await import('react-dom/client')
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  restorePrototypeOverrides?.()
  restorePrototypeOverrides = undefined
  for (const [name, descriptor] of globalDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    else Reflect.deleteProperty(globalThis, name)
  }
  Reflect.deleteProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT')
})

function findButton(label: string): HTMLElement {
  const found = Array.from(document.querySelectorAll('button')).find(
    (element) =>
      element.getAttribute('aria-label') === label ||
      element.textContent?.trim() === label,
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

async function pressArrow(key: 'ArrowLeft' | 'ArrowRight') {
  const target = document.activeElement
  if (!target) throw new Error('no activeElement for arrow key')
  await act(async () => {
    const event = new globalThis.window.Event('keydown', {
      bubbles: true,
      cancelable: true,
    })
    Object.defineProperty(event, 'key', { value: key })
    target.dispatchEvent(event)
  })
}

async function settleFrames() {
  for (let i = 0; i < 3; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 15))
    })
  }
}

function currentStepLabel(): string | null {
  return (
    document
      .querySelector('[role="dialog"] [aria-current="step"]')
      ?.getAttribute('aria-label') ?? null
  )
}

function spyFocus(element: HTMLElement): () => number {
  let count = 0
  const protoFocus = globalThis.HTMLElement.prototype.focus
  Object.defineProperty(element, 'focus', {
    configurable: true,
    writable: true,
    value() {
      count += 1
      protoFocus.call(element)
    },
  })
  return () => count
}

function TourHarness() {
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

describe('CenterMorphModal focus stability on open rerenders', () => {
  it('preserves focus on surviving controls across Next and restores opener focus only on Skip', async () => {
    await act(async () => root.render(<TourHarness />))
    const opener = findButton('Tour opener')
    await click(opener)
    await settleFrames()

    const dialog = document.querySelector('[role="dialog"]')
    expect(dialog?.contains(document.activeElement)).toBe(true)

    const openerFocusCalls = spyFocus(opener)

    // First Next survives on step 2: focus stays on Next with zero background jumps.
    const nextButton = findButton('Next')
    await click(nextButton)
    expect(findButton('Back')).toBeDefined()
    expect(openerFocusCalls()).toBe(0)
    expect(document.activeElement === nextButton).toBe(true)
    await settleFrames()
    expect(openerFocusCalls()).toBe(0)
    expect(document.activeElement === nextButton).toBe(true)

    // Surviving step dot keeps focus when chosen.
    const dot1 = findButton('Step 1 of 3')
    await click(dot1)
    await settleFrames()
    expect(openerFocusCalls()).toBe(0)
    expect(document.activeElement === dot1).toBe(true)

    // Closing restores focus to the opener once.
    await click(findButton('Skip'))
    await settleFrames()
    expect(openerFocusCalls()).toBe(1)
    expect(document.activeElement === opener).toBe(true)
  })

  it('recovers focus onto the finish action after the second Next so ArrowLeft returns to step 2', async () => {
    await act(async () => root.render(<TourHarness />))
    const opener = findButton('Tour opener')
    await click(opener)
    await settleFrames()

    const openerFocusCalls = spyFocus(opener)

    await click(findButton('Next'))
    await settleFrames()
    const secondNext = findButton('Next')
    await click(secondNext)
    await settleFrames()

    expect(currentStepLabel()).toBe('Step 3 of 3')
    expect(secondNext.isConnected).toBe(false)
    expect(openerFocusCalls()).toBe(0)
    const finishButton = findButton('Start using ultrafast')
    expect(document.activeElement === finishButton).toBe(true)

    await pressArrow('ArrowLeft')
    await settleFrames()
    expect(currentStepLabel()).toBe('Step 2 of 3')
    expect(openerFocusCalls()).toBe(0)
  })

  it('recovers focus onto Next after Back disappears on step 1 so ArrowRight returns to step 2', async () => {
    await act(async () => root.render(<TourHarness />))
    const opener = findButton('Tour opener')
    await click(opener)
    await settleFrames()

    const openerFocusCalls = spyFocus(opener)

    await click(findButton('Next'))
    await settleFrames()
    const backButton = findButton('Back')
    await click(backButton)
    await settleFrames()

    expect(currentStepLabel()).toBe('Step 1 of 3')
    expect(backButton.isConnected).toBe(false)
    expect(openerFocusCalls()).toBe(0)
    const nextButton = findButton('Next')
    expect(document.activeElement === nextButton).toBe(true)

    await pressArrow('ArrowRight')
    await settleFrames()
    expect(currentStepLabel()).toBe('Step 2 of 3')
    expect(openerFocusCalls()).toBe(0)
  })

  it('does not grab focus globally when focus is already outside the tour', async () => {
    await act(async () => root.render(<TourHarness />))
    const opener = findButton('Tour opener')
    await click(opener)
    await settleFrames()

    await click(findButton('Next'))
    await settleFrames()

    // Simulate focus outside the tour when the second Next triggers without focusing it.
    opener.focus()
    expect(document.activeElement === opener).toBe(true)
    const secondNext = findButton('Next')
    await act(async () => {
      secondNext.dispatchEvent(
        new globalThis.window.Event('click', { bubbles: true }),
      )
    })
    await settleFrames()

    expect(currentStepLabel()).toBe('Step 3 of 3')
    expect(document.activeElement === opener).toBe(true)
  })
})
