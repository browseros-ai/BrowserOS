import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'

const assets = new URL(
  '../../crates/browseros-core/src/assets/',
  import.meta.url,
)
const template = readFileSync(
  new URL('agent-overlay.js', assets),
  'utf8',
).replace('__BROWSEROS_OVERLAY_MARK__', () =>
  readFileSync(new URL('neo-mark.svg', assets), 'utf8').trim(),
)
const key = Symbol.for('browseros.agentOverlay')
const show = {
  op: 'show',
  phase: 'working',
  label: 'Clicking "Add to cart"',
  rect: { x: 10, y: 20, width: 100, height: 40 },
  resume: false,
  expiryMs: 35_000,
  finishMs: 3_000,
}

interface Reply {
  status: string
  state?: string
  events: { type: string }[]
}

interface PageOptions {
  frame?: boolean
  mutationObserver?: boolean
  hit?: (x: number, y: number, shadow: Element) => Element | null
  manualRaf?: boolean
  reducedMotion?: boolean
}

/** The overlay script in a page of its own, the way the isolated world runs it. */
function page(options: PageOptions = {}) {
  const { window, document } = parseHTML(
    '<!doctype html><html><head></head><body><button>Add to cart</button></body></html>',
  )
  const shadows: Element[] = []
  const origCreateElement = document.createElement.bind(document)
  document.createElement = ((tag: string) => {
    const el = origCreateElement(tag)
    if (tag.toLowerCase() === 'browseros-agent-overlay') {
      const origAttachShadow = el.attachShadow.bind(el)
      el.attachShadow = ((init: ShadowRootInit) => {
        const shadow = origAttachShadow(init) as unknown as Element & {
          elementFromPoint?: (x: number, y: number) => Element | null
        }
        if (options.hit) {
          shadow.elementFromPoint = (x: number, y: number) =>
            options.hit?.(x, y, shadow) ?? null
        }
        shadows.push(shadow)
        return shadow as unknown as ShadowRoot
      }) as typeof el.attachShadow
    }
    return el
  }) as typeof document.createElement

  const windowCapture: Array<{ type: string; fn: (event: Event) => void }> = []
  let nextRafId = 1
  const rafQueue = new Map<number, () => void>()
  const requestAnimationFrame = options.manualRaf
    ? (run: () => void) => {
        const id = nextRafId++
        rafQueue.set(id, run)
        return id
      }
    : (run: () => void) => setTimeout(run, 0)
  const cancelAnimationFrame = options.manualRaf
    ? (id: number) => {
        rafQueue.delete(id)
      }
    : undefined
  const flushRaf = () => {
    const batch = Array.from(rafQueue.entries())
    rafQueue.clear()
    for (const [, fn] of batch) fn()
  }
  const matchMedia = options.reducedMotion
    ? (query: string) => ({
        matches: query === '(prefers-reduced-motion: reduce)',
      })
    : undefined
  // linkedom's window falls back to the global object, so each page gets a window of its own
  // for the script's state.
  const world: Record<string | symbol, unknown> = {
    addEventListener: (
      type: string,
      fn: (event: Event) => void,
      opts?: boolean | AddEventListenerOptions,
    ) => {
      const capture = typeof opts === 'boolean' ? opts : !!opts?.capture
      if (
        capture &&
        !windowCapture.some((entry) => entry.type === type && entry.fn === fn)
      ) {
        windowCapture.push({ type, fn })
      }
      window.addEventListener(type, fn as EventListener, opts)
    },
    removeEventListener: (
      type: string,
      fn: (event: Event) => void,
      opts?: boolean | EventListenerOptions,
    ) => {
      const capture = typeof opts === 'boolean' ? opts : !!opts?.capture
      if (capture) {
        const index = windowCapture.findIndex(
          (entry) => entry.type === type && entry.fn === fn,
        )
        if (index >= 0) windowCapture.splice(index, 1)
      }
      window.removeEventListener(type, fn as EventListener, opts)
    },
    requestAnimationFrame,
    ...(cancelAnimationFrame ? { cancelAnimationFrame } : {}),
    ...(matchMedia ? { matchMedia } : {}),
  }
  world.top = options.frame ? {} : world
  const run = (command: Record<string, unknown>): Reply =>
    runInNewContext(
      template.replace('__BROWSEROS_OVERLAY_CMD__', () =>
        JSON.stringify(command),
      ),
      {
        window: world,
        document,
        globalThis: world,
        MutationObserver:
          options.mutationObserver === false
            ? undefined
            : window.MutationObserver,
        setTimeout,
        clearTimeout,
        requestAnimationFrame,
        ...(cancelAnimationFrame ? { cancelAnimationFrame } : {}),
      },
    )
  const api = () =>
    world[key] as {
      yieldInput(
        expiryMs: number,
        permit?: { type: string; code?: string },
      ): number | string
      resumeInput(id: number | string): boolean
      hide(): boolean
      reveal(): boolean
    }
  const hosts = () => document.querySelectorAll('browseros-agent-overlay')
  const shadow = () => shadows.at(-1)
  /** The person's Escape: trusted, as a real keyboard's is. */
  const pressEsc = () => {
    const event = new window.Event('keydown', { bubbles: true })
    Object.defineProperty(event, 'key', { value: 'Escape' })
    Object.defineProperty(event, 'isTrusted', { value: true })
    window.dispatchEvent(event)
  }
  const dispatchCapture = (
    type: string,
    init: {
      target?: unknown
      key?: string
      code?: string
      clientX?: number
      clientY?: number
      detail?: number
      button?: number
      pointerId?: number
      isPrimary?: boolean
      onDocument?: (event: Record<string, unknown>) => void
    } = {},
  ) => {
    let stopped = false
    let immediateStopped = false
    let defaultPrevented = false
    const event: Record<string, unknown> = {
      type,
      isTrusted: true,
      cancelable: true,
      target: init.target ?? document.body,
      key: init.key,
      code: init.code,
      clientX: init.clientX ?? 0,
      clientY: init.clientY ?? 0,
      detail: init.detail ?? 1,
      button: init.button ?? 0,
      pointerId: init.pointerId ?? 1,
      isPrimary: init.isPrimary ?? true,
      stopPropagation() {
        stopped = true
      },
      stopImmediatePropagation() {
        stopped = true
        immediateStopped = true
      },
      preventDefault() {
        defaultPrevented = true
      },
    }
    for (const listener of [...windowCapture]) {
      if (listener.type !== type) continue
      listener.fn(event as unknown as Event)
      if (immediateStopped) break
    }
    if (!stopped && init.onDocument) init.onDocument(event)
    return { stopped, immediateStopped, defaultPrevented }
  }
  const clearWindowCapture = () => {
    for (const { type, fn } of windowCapture.splice(0)) {
      window.removeEventListener(type, fn as EventListener, true)
    }
  }
  return {
    window,
    document,
    run,
    api,
    hosts,
    shadow,
    flushRaf,
    pressEsc,
    dispatchCapture,
    clearWindowCapture,
  }
}

describe('working overlay script', () => {
  test('tests that it draws once, hidden from assistive tech and with a closed shadow root', () => {
    const { run, hosts } = page()
    expect(run(show).status).toBe('shown')
    expect(run({ ...show, phase: 'between', rect: null }).state).toBe('between')
    expect(hosts().length).toBe(1)
    const host = hosts()[0]
    expect(host?.getAttribute('aria-hidden')).toBe('true')
    expect(host?.hasAttribute('inert')).toBe(false)
    expect((host as unknown as { shadowRoot: unknown }).shadowRoot).toBeNull()
  })

  test('tests that it stays out of child frames', () => {
    const { run, hosts } = page({ frame: true })
    expect(run(show).status).toBe('skipped')
    expect(hosts().length).toBe(0)
  })

  test('tests that page scripts cannot take the page over with synthetic keys', () => {
    const { window, run } = page()
    run(show)
    const escapeKey = new window.Event('keydown', { bubbles: true })
    Object.defineProperty(escapeKey, 'key', { value: 'Escape' })
    window.dispatchEvent(escapeKey)
    const beat = run({ op: 'beat', expiryMs: 35_000 })
    expect(beat.status).toBe('working')
    expect(beat.events).toEqual([])
  })

  test('tests that neo lowers the shield only while it acts, and never once the person took over', () => {
    const { run, api, pressEsc } = page()
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('absent')
    run(show)
    const id = api().yieldInput(30_000)
    expect(typeof id).toBe('number')
    expect(api().resumeInput(id)).toBe(true)
    pressEsc()
    expect(api().yieldInput(30_000)).toBe('person')
  })

  test('tests that taking over removes the overlay and tells the server', () => {
    const { run, hosts, pressEsc } = page()
    run(show)
    pressEsc()
    expect(hosts().length).toBe(0)
    const beat = run({ op: 'beat', expiryMs: 35_000 })
    expect(beat.status).toBe('person')
    expect(beat.events.map((event) => event.type)).toEqual(['take-over'])
  })

  test('tests that concurrent actions each keep the shield down until the last one ends', () => {
    const { run, api } = page()
    run(show)
    const first = api().yieldInput(30_000)
    const second = api().yieldInput(30_000)
    expect(api().resumeInput(first)).toBe(false)
    expect(api().resumeInput(second)).toBe(true)
  })

  test('tests that a cancelled action stops holding the shield down while neo keeps acting', async () => {
    const { run, api } = page()
    run(show)
    // Never resumed: its action was cancelled.
    api().yieldInput(60)
    for (let action = 0; action < 4; action += 1) {
      const id = api().yieldInput(60)
      await Bun.sleep(30)
      const shieldUp = api().resumeInput(id)
      // The cancelled action lapses 60ms after it started; later actions never extend it.
      if (action === 0) expect(shieldUp).toBe(false)
      if (action >= 2) expect(shieldUp).toBe(true)
    }
  })

  test('tests that nothing is drawn after a take over until the server resumes', () => {
    const { run, hosts, pressEsc } = page()
    run(show)
    pressEsc()
    expect(run(show).status).toBe('person')
    expect(hosts().length).toBe(0)
    const resumed = run({ ...show, resume: true })
    expect(resumed.state).toBe('working')
    expect(hosts().length).toBe(1)
  })

  test('tests that a take over the server already has is not reported again', () => {
    const { run, pressEsc } = page()
    run(show)
    pressEsc()
    // Never drained: the binding call reached the server instead.
    expect(run({ ...show, resume: true }).events).toEqual([])
  })

  test('tests that hiding for a capture is counted and undone', () => {
    const { run, api } = page()
    expect(api()).toBeUndefined()
    run(show)
    expect(api().hide()).toBe(true)
    expect(api().hide()).toBe(true)
    expect(api().reveal()).toBe(true)
    expect(api().reveal()).toBe(true)
  })

  test('tests that it removes itself when the server stops beating', async () => {
    const { run, hosts } = page()
    run({ ...show, expiryMs: 30 })
    expect(hosts().length).toBe(1)
    await Bun.sleep(80)
    expect(hosts().length).toBe(0)
  })

  test('tests that "Finished" fades and removes itself', async () => {
    const { run, hosts } = page()
    run(show)
    run({ ...show, phase: 'finished', label: '', rect: null, finishMs: 20 })
    await Bun.sleep(1_600)
    expect(hosts().length).toBe(0)
  })

  test('tests that quiet removes it at once', () => {
    const { run, hosts } = page()
    run(show)
    expect(run({ ...show, phase: 'quiet' }).status).toBe('disposed')
    expect(hosts().length).toBe(0)
  })

  test('tests that removal during working or between remounts the same host without losing capture or yield state', async () => {
    const { document, run, api, hosts, shadow } = page()
    run(show)
    const original = hosts()[0]
    expect(original).toBeDefined()
    expect(api().hide()).toBe(true)

    original?.remove()
    await Bun.sleep(20)

    expect(hosts().length).toBe(1)
    expect(hosts()[0] === original).toBe(true)
    expect(hosts()[0]?.parentNode === document.documentElement).toBe(true)
    expect(
      shadow()?.querySelector('.layer')?.getAttribute('data-capture'),
    ).toBe('hidden')
    expect(api().reveal()).toBe(true)
    expect(
      shadow()?.querySelector('.layer')?.getAttribute('data-capture'),
    ).toBeNull()

    run({ ...show, phase: 'between', rect: null })
    const yieldId = api().yieldInput(30_000)
    expect(typeof yieldId).toBe('number')
    original?.remove()
    await Bun.sleep(20)

    expect(hosts().length).toBe(1)
    expect(hosts()[0] === original).toBe(true)
    expect(shadow()?.querySelector('.layer')?.getAttribute('data-yield')).toBe(
      'on',
    )
    expect(api().resumeInput(yieldId)).toBe(true)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('between')
  })

  test('tests that reparenting, inert, and sibling covers are repaired while keeping the agent pointer on top', async () => {
    const { document, run, hosts } = page()
    run({ ...show, phase: 'between', rect: null })
    const host = hosts()[0]
    expect(host).toBeDefined()

    const hidden = document.createElement('div')
    hidden.style.display = 'none'
    document.body.appendChild(hidden)
    if (host) hidden.appendChild(host)
    await Bun.sleep(20)
    expect(hosts().length).toBe(1)
    expect(host?.parentNode === document.documentElement).toBe(true)

    host?.setAttribute('inert', '')
    await Bun.sleep(20)
    expect(host?.hasAttribute('inert')).toBe(false)

    const cover = document.createElement('div')
    document.documentElement.appendChild(cover)
    await Bun.sleep(20)
    expect(document.documentElement.lastElementChild === host).toBe(true)

    const pointer = document.createElement('browseros-agent-pointer')
    document.documentElement.appendChild(pointer)
    await Bun.sleep(20)
    expect(document.documentElement.lastElementChild === pointer).toBe(true)
    expect(host?.nextElementSibling === pointer).toBe(true)

    const lateCover = document.createElement('div')
    document.documentElement.appendChild(lateCover)
    await Bun.sleep(20)
    expect(document.documentElement.lastElementChild === pointer).toBe(true)
    expect(host?.nextElementSibling === pointer).toBe(true)
    expect(lateCover.nextElementSibling === host).toBe(true)

    pointer.remove()
    await Bun.sleep(20)
    expect(document.documentElement.lastElementChild === host).toBe(true)
  })

  test('tests that capture hiding skips sibling churn during beat and restores order on reveal', async () => {
    const { document, run, api, hosts } = page()
    run(show)
    const host = hosts()[0]
    expect(api().hide()).toBe(true)

    const captureSibling = document.createElement('div')
    document.documentElement.appendChild(captureSibling)
    await Bun.sleep(20)
    expect(document.documentElement.lastElementChild === captureSibling).toBe(
      true,
    )
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('working')

    expect(api().reveal()).toBe(true)
    expect(document.documentElement.lastElementChild === host).toBe(true)
  })

  test('tests that trusted shield and island events stop at window capture before document capture listeners run, while island buttons activate cleanly', () => {
    const { run, api, hosts, dispatchCapture } = page({
      hit: (x, _y, root) => {
        if (x < 0) return null
        if (x < 500) return root.querySelector('.shield')
        if (x < 600) return root.querySelector('.let')
        return root.querySelector('.main')
      },
    })
    run({ ...show, phase: 'between', rect: null })
    const host = hosts()[0]
    let docCaptureHits = 0
    const onDocument = () => {
      docCaptureHits += 1
      host?.remove()
    }

    const shieldResult = dispatchCapture('pointerdown', {
      target: host,
      clientX: 150,
      clientY: 150,
      onDocument,
    })
    expect(shieldResult.stopped).toBe(true)
    expect(shieldResult.defaultPrevented).toBe(true)
    expect(docCaptureHits).toBe(0)
    expect(hosts().length).toBe(1)
    expect(
      run({ op: 'beat', expiryMs: 35_000 }).events.map((event) => event.type),
    ).toContain('reach-in')

    expect(
      dispatchCapture('pointerdown', {
        target: host,
        clientX: 650,
        clientY: 650,
        button: 2,
        onDocument,
      }).stopped,
    ).toBe(true)
    expect(
      dispatchCapture('pointerup', {
        target: host,
        clientX: 650,
        clientY: 650,
        button: 2,
        onDocument,
      }).stopped,
    ).toBe(true)
    expect(hosts().length).toBe(1)

    dispatchCapture('pointerdown', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    dispatchCapture('pointerup', {
      target: host,
      clientX: 150,
      clientY: 150,
      onDocument,
    })
    expect(hosts().length).toBe(1)

    dispatchCapture('pointerdown', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    dispatchCapture('pointercancel', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    dispatchCapture('pointerup', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    expect(hosts().length).toBe(1)

    dispatchCapture('pointerdown', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    const yieldId = api().yieldInput(30_000)
    expect(api().resumeInput(yieldId)).toBe(true)
    dispatchCapture('pointerup', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    expect(hosts().length).toBe(1)

    expect(
      dispatchCapture('pointerup', {
        target: host,
        clientX: -10,
        clientY: -10,
        onDocument,
      }).stopped,
    ).toBe(true)

    dispatchCapture('pointerdown', {
      target: host,
      clientX: 550,
      clientY: 650,
      onDocument,
    })
    dispatchCapture('pointerup', {
      target: host,
      clientX: 550,
      clientY: 650,
      onDocument,
    })
    const zeroDetailClick = dispatchCapture('click', {
      target: host,
      clientX: 550,
      clientY: 650,
      detail: 0,
      onDocument,
    })
    expect(zeroDetailClick.stopped).toBe(true)
    expect(
      run({ op: 'beat', expiryMs: 35_000 }).events.filter(
        (event) => event.type === 'let-finish',
      ).length,
    ).toBe(1)

    const down = dispatchCapture('pointerdown', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    expect(down.stopped).toBe(true)
    expect(down.defaultPrevented).toBe(true)
    dispatchCapture('pointerup', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument,
    })
    expect(docCaptureHits).toBe(0)
    expect(hosts().length).toBe(0)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('person')
  })

  test('tests that synchronous removal in an earlier window capture listener heals immediately, blocks document capture, and keeps Take over and Escape working', () => {
    const { run, hosts, dispatchCapture } = page({
      hit: (x, _y, root) =>
        x < 500 ? root.querySelector('.shield') : root.querySelector('.main'),
    })
    run({ ...show, phase: 'between', rect: null })
    const host = hosts()[0]
    let docCaptureHits = 0

    host?.remove()
    const result = dispatchCapture('pointerdown', {
      target: host,
      clientX: 150,
      clientY: 150,
      onDocument: () => {
        docCaptureHits += 1
      },
    })
    expect(result.stopped).toBe(true)
    expect(docCaptureHits).toBe(0)
    expect(hosts().length).toBe(1)
    expect(hosts()[0] === host).toBe(true)

    host?.remove()
    dispatchCapture('pointerdown', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument: () => {
        docCaptureHits += 1
      },
    })
    expect(hosts().length).toBe(1)
    dispatchCapture('pointerup', {
      target: host,
      clientX: 650,
      clientY: 650,
      onDocument: () => {
        docCaptureHits += 1
      },
    })
    expect(docCaptureHits).toBe(0)
    expect(hosts().length).toBe(0)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('person')

    run({ ...show, phase: 'between', rect: null, resume: true })
    hosts()[0]?.remove()
    const esc = dispatchCapture('keydown', { key: 'Escape', code: 'Escape' })
    expect(esc.stopped).toBe(true)
    expect(esc.defaultPrevented).toBe(true)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('person')
  })

  test('tests that a hostile removal loop trips the circuit breaker, drops stale key and wheel locks, and recovers on show', async () => {
    const { window, document, run, hosts, dispatchCapture } = page()
    run({ ...show, phase: 'between', rect: null })
    let removals = 0
    const hostile = new window.MutationObserver(() => {
      const current = document.querySelector('browseros-agent-overlay')
      if (current) {
        removals += 1
        current.remove()
      }
    })
    hostile.observe(document.documentElement, { childList: true })
    const first = hosts()[0]
    if (first) {
      removals += 1
      first.remove()
    }
    await Bun.sleep(60)

    expect(removals).toBeGreaterThanOrEqual(2)
    expect(removals).toBeLessThanOrEqual(8)
    expect(hosts().length).toBe(0)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('absent')

    const key = dispatchCapture('keydown', { key: 'x', code: 'KeyX' })
    const wheel = dispatchCapture('wheel', { clientX: 120, clientY: 120 })
    expect(key.defaultPrevented).toBe(false)
    expect(key.stopped).toBe(false)
    expect(wheel.defaultPrevented).toBe(false)

    hostile.disconnect()
    expect(run(show).status).toBe('shown')
    expect(hosts().length).toBe(1)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('working')
  })

  test('tests that intentional dismissals and finished phase stop the mount guard and release window listeners', async () => {
    {
      const { run, hosts, pressEsc, dispatchCapture } = page()
      run(show)
      pressEsc()
      await Bun.sleep(20)
      expect(hosts().length).toBe(0)
      expect(
        dispatchCapture('keydown', { key: 'a', code: 'KeyA' }).defaultPrevented,
      ).toBe(false)
      expect(dispatchCapture('wheel').defaultPrevented).toBe(false)
    }

    {
      const { run, hosts } = page()
      run(show)
      run({ ...show, phase: 'finished', label: '', rect: null, finishMs: 20 })
      hosts()[0]?.remove()
      await Bun.sleep(25)
      expect(hosts().length).toBe(0)
    }

    {
      const { run, hosts, dispatchCapture } = page()
      run(show)
      expect(run({ ...show, phase: 'quiet' }).status).toBe('disposed')
      await Bun.sleep(20)
      expect(hosts().length).toBe(0)
      expect(
        dispatchCapture('keydown', { key: 'a', code: 'KeyA' }).defaultPrevented,
      ).toBe(false)

      run(show)
      expect(run({ op: 'dispose' }).status).toBe('disposed')
      await Bun.sleep(20)
      expect(hosts().length).toBe(0)
      expect(dispatchCapture('wheel').defaultPrevented).toBe(false)
    }

    {
      const { run, hosts } = page()
      run({ ...show, expiryMs: 25 })
      await Bun.sleep(60)
      expect(hosts().length).toBe(0)
    }
  })

  test('tests that ordinary body mutations cause zero documentElement churn', async () => {
    const { window, document, run, hosts } = page()
    run({ ...show, phase: 'between', rect: null })
    let rootMutations = 0
    const spy = new window.MutationObserver(() => {
      rootMutations += 1
    })
    spy.observe(document.documentElement, { childList: true })

    for (let i = 0; i < 200; i += 1) {
      const node = document.createElement('div')
      node.textContent = String(i)
      document.body.appendChild(node)
      node.remove()
    }
    await Bun.sleep(25)
    spy.disconnect()

    expect(rootMutations).toBe(0)
    expect(hosts().length).toBe(1)
  })

  test('tests that beat reports absent and show recovers cleanly when MutationObserver is unavailable', () => {
    const { document, run, hosts } = page({ mutationObserver: false })
    run(show)
    const host = hosts()[0]
    expect(host).toBeDefined()

    const hidden = document.createElement('div')
    document.body.appendChild(hidden)
    if (host) hidden.appendChild(host)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('absent')

    expect(run(show).status).toBe('shown')
    expect(hosts().length).toBe(1)
    expect(hosts()[0] === host).toBe(true)
    expect(hosts()[0]?.parentNode === document.documentElement).toBe(true)

    host?.setAttribute('inert', '')
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('absent')
    expect(run(show).status).toBe('shown')
    expect(host?.hasAttribute('inert')).toBe(false)
  })

  test('tests that replacing documentElement after cleared listeners restores window and shadow handlers while preserving phase, capture depth, and yield', async () => {
    const {
      document,
      run,
      api,
      hosts,
      shadow,
      dispatchCapture,
      clearWindowCapture,
    } = page({
      hit: (x, _y, root) =>
        x < 500 ? root.querySelector('.shield') : root.querySelector('.main'),
    })
    run(show)
    const original = hosts()[0]
    expect(api().hide()).toBe(true)
    const yieldId = api().yieldInput(30_000)
    expect(typeof yieldId).toBe('number')

    clearWindowCapture()
    const mainButton = shadow()?.querySelector('.main') as unknown as {
      onclick?: ((event: { isTrusted: boolean }) => void) | null
    }
    if (mainButton) mainButton.onclick = null
    const replacement = document.createElement('html')
    replacement.appendChild(document.createElement('head'))
    replacement.appendChild(document.createElement('body'))
    document.replaceChild(replacement, document.documentElement)
    await Bun.sleep(25)

    expect(hosts().length).toBe(1)
    expect(hosts()[0] === original).toBe(true)
    expect(hosts()[0]?.parentNode === document.documentElement).toBe(true)
    expect(
      shadow()?.querySelector('.layer')?.getAttribute('data-capture'),
    ).toBe('hidden')
    expect(shadow()?.querySelector('.layer')?.getAttribute('data-yield')).toBe(
      'on',
    )
    expect(typeof mainButton?.onclick).toBe('function')

    expect(api().reveal()).toBe(true)
    expect(api().resumeInput(yieldId)).toBe(true)
    expect(run({ op: 'beat', expiryMs: 35_000 }).status).toBe('working')

    const key = dispatchCapture('keydown', { key: 'x', code: 'KeyX' })
    expect(key.defaultPrevented).toBe(true)
    expect(key.stopped).toBe(true)

    const esc = dispatchCapture('keydown', { key: 'Escape', code: 'Escape' })
    expect(esc.defaultPrevented).toBe(true)
    const after = run({ op: 'beat', expiryMs: 35_000 })
    expect(after.status).toBe('person')
    expect(
      after.events.filter((event) => event.type === 'take-over').length,
    ).toBe(1)
    expect(hosts().length).toBe(0)
  })

  test('tests that rapid status bursts settle to one visible label and stay single-span across later updates', async () => {
    const { run, shadow } = page()
    run({ ...show, phase: 'working', label: 'Clicking "Add to cart"' })
    run({
      ...show,
      phase: 'between',
      label: 'Working out the next step',
      rect: null,
    })
    run({
      ...show,
      phase: 'working',
      label: 'Typing in "Shipping address"',
    })
    await Bun.sleep(650)

    const spansAfterBurst = Array.from(
      shadow()?.querySelectorAll('.what span') ?? [],
    )
    expect(
      spansAfterBurst.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Typing in "Shipping address"', at: null }])

    run({ ...show, phase: 'working', label: 'Clicking "Place order"' })
    await Bun.sleep(650)

    const spansAfterSlow = Array.from(
      shadow()?.querySelectorAll('.what span') ?? [],
    )
    expect(
      spansAfterSlow.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Clicking "Place order"', at: null }])
  })

  test('tests that a rapid A -> B -> A status bounce keeps A instead of revealing stale B', async () => {
    const { run, shadow, flushRaf } = page({ manualRaf: true })
    run({ ...show, phase: 'working', label: 'Opening settings' })
    flushRaf()
    flushRaf()

    run({
      ...show,
      phase: 'between',
      label: 'Working out the next step',
      rect: null,
    })
    run({ ...show, phase: 'working', label: 'Opening settings' })
    flushRaf()
    flushRaf()
    await Bun.sleep(600)

    const spans = Array.from(shadow()?.querySelectorAll('.what span') ?? [])
    expect(
      spans.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Opening settings', at: null }])
  })

  test('tests that superseding an in-flight swap after one animation frame never resurrects the stale label', async () => {
    const { run, shadow, flushRaf } = page({ manualRaf: true })
    run({ ...show, phase: 'working', label: 'First step' })
    flushRaf()
    flushRaf()

    run({
      ...show,
      phase: 'between',
      label: 'Working out the next step',
      rect: null,
    })
    flushRaf()
    run({ ...show, phase: 'working', label: 'Final step' })
    flushRaf()
    flushRaf()
    await Bun.sleep(600)

    const spans = Array.from(shadow()?.querySelectorAll('.what span') ?? [])
    expect(
      spans.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Final step', at: null }])
  })

  test('tests that stalled animation frames recover via timeout without blanking or resurrecting old labels', async () => {
    const { run, shadow, flushRaf } = page({ manualRaf: true })
    run({ ...show, phase: 'working', label: 'Loading summary' })
    run({
      ...show,
      phase: 'between',
      label: 'Working out the next step',
      rect: null,
    })
    run({ ...show, phase: 'working', label: 'Filling "Email"' })

    await Bun.sleep(560)
    const afterTimeout = Array.from(
      shadow()?.querySelectorAll('.what span') ?? [],
    )
    expect(
      afterTimeout.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Filling "Email"', at: null }])

    flushRaf()
    flushRaf()
    const afterLateFlush = Array.from(
      shadow()?.querySelectorAll('.what span') ?? [],
    )
    expect(
      afterLateFlush.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Filling "Email"', at: null }])
  })

  test('tests that repeated mounts preserve a page-owned matching node and dispose cancels pending status swaps', async () => {
    const { document, run, hosts, shadow, flushRaf } = page({ manualRaf: true })
    const pageOwned = document.createElement('browseros-agent-overlay')
    pageOwned.setAttribute('data-browseros-agent-overlay', '')
    const draft = document.createElement('input') as unknown as Element & {
      id: string
      value: string
    }
    draft.id = 'draft'
    draft.value = 'synthetic'
    pageOwned.appendChild(draft)
    document.body.appendChild(pageOwned)

    const readDraft = () =>
      document.querySelector('#draft') as unknown as
        | (Element & { value: string })
        | null

    run({ ...show, phase: 'working', label: 'Step one' })
    expect(hosts().length).toBe(2)
    expect(pageOwned.parentNode === document.body).toBe(true)
    expect(readDraft() === draft).toBe(true)
    expect(readDraft()?.value).toBe('synthetic')
    const firstOwned = Array.from(hosts()).find((node) => node !== pageOwned)
    expect(firstOwned?.parentNode === document.documentElement).toBe(true)

    run({ ...show, phase: 'working', label: 'Step two' })
    expect(run({ op: 'dispose' }).status).toBe('disposed')
    expect(hosts().length).toBe(1)
    expect(hosts()[0] === pageOwned).toBe(true)
    expect(pageOwned.parentNode === document.body).toBe(true)
    expect(readDraft() === draft).toBe(true)
    expect(readDraft()?.value).toBe('synthetic')

    run({ ...show, phase: 'working', label: 'Step three' })
    flushRaf()
    flushRaf()
    await Bun.sleep(560)

    expect(hosts().length).toBe(2)
    expect(pageOwned.parentNode === document.body).toBe(true)
    expect(readDraft() === draft).toBe(true)
    expect(readDraft()?.value).toBe('synthetic')
    const spans = Array.from(shadow()?.querySelectorAll('.what span') ?? [])
    expect(
      spans.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Step three', at: null }])
  })

  test('tests that prefers-reduced-motion swaps status labels immediately in place', () => {
    const { run, shadow } = page({ manualRaf: true, reducedMotion: true })
    run({ ...show, phase: 'working', label: 'First action' })
    run({ ...show, phase: 'working', label: 'Second action' })

    const spans = Array.from(shadow()?.querySelectorAll('.what span') ?? [])
    expect(
      spans.map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
      })),
    ).toEqual([{ text: 'Second action', at: null }])
  })
})
