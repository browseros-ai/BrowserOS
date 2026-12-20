/** Live CDP overlay rewrite regressions. Run via `bun run test:browser -- bun test ./crates/browseros-core/tests/agent-overlay.live.ts`. */
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'

const cdpPort = process.env.BROWSEROS_CDP_PORT
const assets = new URL('../src/assets/', import.meta.url)
const template = readFileSync(
  new URL('agent-overlay.js', assets),
  'utf8',
).replace('__BROWSEROS_OVERLAY_MARK__', () =>
  readFileSync(new URL('neo-mark.svg', assets), 'utf8').trim(),
)

const PAGE_HTML = `<!doctype html>
<html>
  <head>
    <style>
      body { margin: 0; height: 3000px; }
      #page-btn { position: fixed; inset: 0; width: 100%; height: 100%; }
    </style>
  </head>
  <body>
    <button id="page-btn" type="button">Page</button>
  </body>
</html>`

const WATCH_INPUT = `
  window.__seen = [];
  for (const type of ['keydown', 'pointerdown', 'pointerup', 'mousedown', 'mouseup', 'click', 'wheel']) {
    document.addEventListener(type, (event) => window.__seen.push(event.type), true);
  }
`

const OVERLAY_API = "window[Symbol.for('browseros.agentOverlay')]"

interface OverlayReply {
  status: string
  state?: string
  events: Array<{ type: string; via?: string; at?: number }>
}

interface CdpResponse {
  id?: number
  result?: Record<string, unknown>
  error?: { message: string }
}

interface TabOptions {
  html?: string
  width?: number
  height?: number
  deviceScaleFactor?: number
  captureShadow?: boolean
}

interface Box {
  left: number
  top: number
  right: number
  bottom: number
  width: number
  height: number
}

function overlapArea(a: Box, b: Box): number {
  const x = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left))
  const y = Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top))
  return x * y
}

async function openTab(options: TabOptions = {}) {
  const html = options.html ?? PAGE_HTML
  const width = options.width ?? 1000
  const height = options.height ?? 700
  const deviceScaleFactor = options.deviceScaleFactor ?? 1
  if (!cdpPort) {
    throw new Error(
      'BROWSEROS_CDP_PORT is required; run via bun run test:browser -- bun test ./crates/browseros-core/tests/agent-overlay.live.ts',
    )
  }
  const created = (await (
    await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, {
      method: 'PUT',
    })
  ).json()) as { id: string; webSocketDebuggerUrl: string }
  const ws = new WebSocket(created.webSocketDebuggerUrl)
  await new Promise<void>((resolve, reject) => {
    ws.addEventListener('open', () => resolve(), { once: true })
    ws.addEventListener('error', () => reject(new Error('CDP socket failed')), {
      once: true,
    })
  })
  let nextId = 1
  const pending = new Map<
    number,
    {
      method: string
      resolve: (value: Record<string, unknown>) => void
      reject: (error: Error) => void
    }
  >()
  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(String(event.data)) as CdpResponse
    if (msg.id === undefined) return
    const entry = pending.get(msg.id)
    if (!entry) return
    pending.delete(msg.id)
    if (msg.error) {
      entry.reject(new Error(`${entry.method}: ${msg.error.message}`))
    } else {
      entry.resolve(msg.result ?? {})
    }
  })

  const send = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++
    return new Promise<Record<string, unknown>>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error(`CDP timeout: ${method}`)),
        15_000,
      )
      pending.set(id, {
        method,
        resolve: (value) => {
          clearTimeout(timer)
          resolve(value)
        },
        reject: (error) => {
          clearTimeout(timer)
          reject(error)
        },
      })
      ws.send(JSON.stringify({ id, method, params }))
    })
  }

  await send('Page.enable')
  await send('Runtime.enable')
  await send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor,
    mobile: false,
  })
  const { frameId } = (await send('Page.navigate', {
    url: `data:text/html,${encodeURIComponent(html)}`,
  })) as { frameId: string }

  const evalIn = async <T>(
    expression: string,
    contextId?: number,
  ): Promise<T> => {
    const reply = await send('Runtime.evaluate', {
      expression,
      contextId,
      returnByValue: true,
      awaitPromise: true,
    })
    if (reply.exceptionDetails) {
      throw new Error(
        `Runtime.evaluate failed: ${JSON.stringify(reply.exceptionDetails)}`,
      )
    }
    return (reply.result as { value: T }).value
  }

  for (let i = 0; i < 60; i += 1) {
    const ready = await evalIn<boolean>(
      "document.readyState === 'complete' && !!document.getElementById('page-btn')",
    ).catch(() => false)
    if (ready) break
    await Bun.sleep(15)
  }

  const createWorld = async (worldName: string) =>
    (
      (await send('Page.createIsolatedWorld', {
        frameId,
        worldName,
      })) as { executionContextId: number }
    ).executionContextId

  const isoContext = await createWorld('browseros')
  if (options.captureShadow) {
    await evalIn(
      `(() => {
        const orig = Element.prototype.attachShadow;
        Element.prototype.attachShadow = function (init) {
          const root = orig.call(this, init);
          if (this.tagName.toLowerCase() === 'browseros-agent-overlay') {
            window.__overlayTestShadow = root;
          }
          return root;
        };
      })()`,
      isoContext,
    )
  }
  await evalIn(WATCH_INPUT)

  const evalMain = <T>(expression: string) => evalIn<T>(expression)
  const evalIso = <T>(expression: string) => evalIn<T>(expression, isoContext)
  const runOverlay = (cmd: Record<string, unknown>) =>
    evalIso<OverlayReply>(
      template.replace('__BROWSEROS_OVERLAY_CMD__', () => JSON.stringify(cmd)),
    )

  const rewriteLikeSetContent = async () => {
    const engineContext = await createWorld('browseros-engine')
    await evalIn(
      `document.open(); try { document.write(${JSON.stringify(PAGE_HTML)}); } finally { document.close(); }`,
      engineContext,
    )
    await evalMain(WATCH_INPUT)
  }

  const click = async (x: number, y: number) => {
    await send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x,
      y,
      button: 'none',
    })
    await send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x,
      y,
      button: 'left',
      clickCount: 1,
    })
    await send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x,
      y,
      button: 'left',
      clickCount: 1,
    })
  }

  const wheel = async (x: number, y: number, deltaY = 120) => {
    await send('Input.dispatchMouseEvent', {
      type: 'mouseWheel',
      x,
      y,
      deltaX: 0,
      deltaY,
    })
  }

  const pressKey = async (key: string, code: string, vk: number) => {
    await send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key,
      code,
      windowsVirtualKeyCode: vk,
    })
    await send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key,
      code,
      windowsVirtualKeyCode: vk,
    })
  }

  const close = async () => {
    ws.close()
    await fetch(`http://127.0.0.1:${cdpPort}/json/close/${created.id}`).catch(
      () => {},
    )
  }

  return {
    evalMain,
    evalIso,
    runOverlay,
    rewriteLikeSetContent,
    click,
    wheel,
    pressKey,
    close,
  }
}

const SHOW_WORKING = {
  op: 'show',
  phase: 'working',
  label: 'Working',
  rect: null,
  resume: false,
  expiryMs: 35_000,
  finishMs: 3_000,
}

const SHOW_BETWEEN = {
  ...SHOW_WORKING,
  phase: 'between',
  label: 'Working out the next step',
}

describe('working overlay live browser regressions', () => {
  test('tests that Take over and Escape each fire once after document.open rewrite, block held input, and restore page input after teardown', async () => {
    for (const route of ['button', 'esc'] as const) {
      const tab = await openTab()
      try {
        expect((await tab.runOverlay(SHOW_WORKING)).status).toBe('shown')
        expect((await tab.runOverlay(SHOW_BETWEEN)).state).toBe('between')

        await tab.rewriteLikeSetContent()
        await Bun.sleep(60)

        const heldBeat = await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })
        expect(heldBeat.status).toBe('between')
        expect(
          await tab.evalMain<{ hosts: number; hit: string | undefined }>(
            `({ hosts: document.querySelectorAll('browseros-agent-overlay').length, hit: document.elementFromPoint(180, 120)?.tagName })`,
          ),
        ).toEqual({ hosts: 1, hit: 'BROWSEROS-AGENT-OVERLAY' })

        await tab.pressKey('x', 'KeyX', 88)
        await tab.wheel(180, 120, 120)
        await Bun.sleep(80)
        expect(
          await tab.evalMain<{ seen: string[]; scrollY: number }>(
            '({ seen: window.__seen, scrollY: window.scrollY })',
          ),
        ).toEqual({ seen: [], scrollY: 0 })

        if (route === 'button') {
          await tab.click(665, 654)
        } else {
          await tab.pressKey('Escape', 'Escape', 27)
        }
        await Bun.sleep(80)

        const dismissed = await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })
        expect(dismissed.status).toBe('person')
        expect(
          dismissed.events.filter((event) => event.type === 'take-over'),
        ).toEqual([{ type: 'take-over', via: route, at: expect.any(Number) }])
        expect(
          await tab.evalMain<{
            hosts: number
            seen: string[]
            scrollY: number
          }>(
            `({ hosts: document.querySelectorAll('browseros-agent-overlay').length, seen: window.__seen, scrollY: window.scrollY })`,
          ),
        ).toEqual({ hosts: 0, seen: [], scrollY: 0 })

        await tab.click(180, 120)
        await tab.pressKey('x', 'KeyX', 88)
        await tab.wheel(180, 120, 120)
        await Bun.sleep(80)
        const restored = await tab.evalMain<{
          seen: string[]
          scrollY: number
        }>('({ seen: window.__seen, scrollY: window.scrollY })')
        expect(restored.seen).toEqual([
          'pointerdown',
          'mousedown',
          'pointerup',
          'mouseup',
          'click',
          'keydown',
          'wheel',
        ])
        expect(restored.scrollY).toBeGreaterThan(0)
      } finally {
        await tab.close()
      }
    }
  })

  test('tests that document.open rewrite preserves working phase, capture depth, pending yield, inert repair, and finished Close', async () => {
    const tab = await openTab()
    try {
      expect((await tab.runOverlay(SHOW_WORKING)).status).toBe('shown')
      expect(await tab.evalIso<boolean>(`${OVERLAY_API}.hide()`)).toBe(true)
      const yieldId = await tab.evalIso<number>(
        `${OVERLAY_API}.yieldInput(30000)`,
      )
      expect(typeof yieldId).toBe('number')

      await tab.rewriteLikeSetContent()
      await Bun.sleep(60)

      expect(
        (await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })).status,
      ).toBe('working')
      expect(
        await tab.evalMain<number>(
          "document.querySelectorAll('browseros-agent-overlay').length",
        ),
      ).toBe(1)

      await tab.click(180, 120)
      await tab.pressKey('x', 'KeyX', 88)
      await Bun.sleep(40)
      expect(await tab.evalMain<string[]>('window.__seen')).toEqual([
        'pointerdown',
        'mousedown',
        'pointerup',
        'mouseup',
        'click',
        'keydown',
      ])

      expect(await tab.evalIso<boolean>(`${OVERLAY_API}.reveal()`)).toBe(true)
      expect(
        await tab.evalIso<boolean>(`${OVERLAY_API}.resumeInput(${yieldId})`),
      ).toBe(true)
      await tab.evalMain('window.__seen = []')

      await tab.evalMain(
        "document.querySelector('browseros-agent-overlay').inert = true",
      )
      await Bun.sleep(40)
      expect(
        await tab.evalMain<boolean>(
          "document.querySelector('browseros-agent-overlay').hasAttribute('inert')",
        ),
      ).toBe(false)

      await tab.click(180, 120)
      await tab.pressKey('x', 'KeyX', 88)
      await Bun.sleep(40)
      expect(await tab.evalMain<string[]>('window.__seen')).toEqual([])

      expect(
        (
          await tab.runOverlay({
            ...SHOW_WORKING,
            phase: 'finished',
            resume: true,
          })
        ).state,
      ).toBe('finished')
      await Bun.sleep(550)
      await tab.click(665, 654)
      await Bun.sleep(60)
      expect(
        (await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })).status,
      ).toBe('absent')
      expect(
        await tab.evalMain<number>(
          "document.querySelectorAll('browseros-agent-overlay').length",
        ),
      ).toBe(0)
    } finally {
      await tab.close()
    }
  })

  test('tests that replacing documentElement without clearing listeners keeps Take over and Escape single-fire', async () => {
    for (const route of ['button', 'esc'] as const) {
      const tab = await openTab()
      try {
        expect((await tab.runOverlay(SHOW_BETWEEN)).status).toBe('shown')
        await tab.evalMain(`
          const next = document.createElement('html');
          next.innerHTML = '<head></head><body style="margin:0;height:3000px"><button style="position:fixed;inset:0;width:100%;height:100%">Page</button></body>';
          document.documentElement.replaceWith(next);
        `)
        await Bun.sleep(60)

        if (route === 'button') {
          await tab.click(665, 654)
        } else {
          await tab.pressKey('Escape', 'Escape', 27)
        }
        await Bun.sleep(60)

        const reply = await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })
        expect(reply.status).toBe('person')
        expect(
          reply.events.filter((event) => event.type === 'take-over'),
        ).toHaveLength(1)
        expect(
          await tab.evalMain<number>(
            "document.querySelectorAll('browseros-agent-overlay').length",
          ),
        ).toBe(0)
      } finally {
        await tab.close()
      }
    }
  })

  test('tests that rapid status bursts render one non-overlapping label above Take over and Let neo finish while preserving controls and isolation', async () => {
    const tab = await openTab({ captureShadow: true })
    try {
      expect(
        (
          await tab.runOverlay({
            ...SHOW_WORKING,
            label: 'Clicking "Add to cart"',
          })
        ).status,
      ).toBe('shown')
      await Bun.sleep(80)

      await tab.runOverlay(SHOW_BETWEEN)
      await tab.runOverlay({
        ...SHOW_WORKING,
        label: 'Typing in "Shipping address"',
      })
      await Bun.sleep(650)

      await tab.click(180, 120)
      await Bun.sleep(300)

      const snapshot = await tab.evalIso<{
        touch: string | null
        spans: Array<{
          text: string | null
          at: string | null
          opacity: string
          rect: Box
        }>
        what: { clientHeight: number; scrollHeight: number; rect: Box }
        take: { opacity: string; rect: Box }
        letBtn: { opacity: string; rect: Box }
        hostShadowRootNull: boolean
      }>(`(() => {
        const box = (el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
        };
        const root = window.__overlayTestShadow;
        const layer = root.querySelector('.layer');
        const what = root.querySelector('.what');
        const take = root.querySelector('.take');
        const letBtn = root.querySelector('.let');
        const host = document.querySelector('browseros-agent-overlay');
        return {
          touch: layer.getAttribute('data-touch'),
          spans: Array.from(what.querySelectorAll('span')).map((span) => ({
            text: span.textContent,
            at: span.getAttribute('data-at'),
            opacity: getComputedStyle(span).opacity,
            rect: box(span),
          })),
          what: { clientHeight: what.clientHeight, scrollHeight: what.scrollHeight, rect: box(what) },
          take: { opacity: getComputedStyle(take).opacity, rect: box(take) },
          letBtn: { opacity: getComputedStyle(letBtn).opacity, rect: box(letBtn) },
          hostShadowRootNull: host.shadowRoot === null,
        };
      })()`)

      expect(snapshot.touch).toBe('on')
      expect(snapshot.hostShadowRootNull).toBe(true)
      expect(snapshot.spans).toHaveLength(1)
      expect(snapshot.spans[0]?.text).toBe('Typing in "Shipping address"')
      expect(snapshot.spans[0]?.at).toBeNull()
      expect(Number(snapshot.spans[0]?.opacity)).toBe(1)
      expect(snapshot.what.scrollHeight).toBeLessThanOrEqual(
        snapshot.what.clientHeight,
      )
      expect(snapshot.take.rect.width).toBeGreaterThan(60)
      expect(snapshot.take.rect.height).toBeGreaterThan(24)
      expect(snapshot.letBtn.rect.width).toBeGreaterThan(60)
      expect(snapshot.letBtn.rect.height).toBeGreaterThan(24)
      expect(overlapArea(snapshot.what.rect, snapshot.take.rect)).toBe(0)
      expect(overlapArea(snapshot.what.rect, snapshot.letBtn.rect)).toBe(0)
      expect(overlapArea(snapshot.take.rect, snapshot.letBtn.rect)).toBe(0)

      expect(
        await tab.evalMain<{ hasApi: boolean; shadowRootNull: boolean }>(
          `({ hasApi: ${OVERLAY_API} !== undefined, shadowRootNull: document.querySelector('browseros-agent-overlay')?.shadowRoot === null })`,
        ),
      ).toEqual({ hasApi: false, shadowRootNull: true })

      await tab.click(
        Math.round(
          (snapshot.letBtn.rect.left + snapshot.letBtn.rect.right) / 2,
        ),
        Math.round(
          (snapshot.letBtn.rect.top + snapshot.letBtn.rect.bottom) / 2,
        ),
      )
      await Bun.sleep(80)
      const afterLet = await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })
      expect(afterLet.status).toBe('working')
      expect(afterLet.events.map((event) => event.type)).toContain('let-finish')

      await tab.runOverlay({
        ...SHOW_WORKING,
        label: 'Clicking "Place order"',
      })
      await Bun.sleep(650)
      const afterSlow = await tab.evalIso<
        Array<{ text: string | null; at: string | null; opacity: string }>
      >(`Array.from(window.__overlayTestShadow.querySelectorAll('.what span')).map((span) => ({
        text: span.textContent,
        at: span.getAttribute('data-at'),
        opacity: getComputedStyle(span).opacity,
      }))`)
      expect(afterSlow).toEqual([
        { text: 'Clicking "Place order"', at: null, opacity: '1' },
      ])

      await tab.click(180, 120)
      await Bun.sleep(300)
      const takeBox = await tab.evalIso<Box>(`(() => {
        const r = window.__overlayTestShadow.querySelector('.take').getBoundingClientRect();
        return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
      })()`)
      await tab.click(
        Math.round((takeBox.left + takeBox.right) / 2),
        Math.round((takeBox.top + takeBox.bottom) / 2),
      )
      await Bun.sleep(80)
      const afterTake = await tab.runOverlay({ op: 'beat', expiryMs: 35_000 })
      expect(afterTake.status).toBe('person')
      expect(afterTake.events.map((event) => event.type)).toContain('take-over')
      expect(
        await tab.evalMain<number>(
          "document.querySelectorAll('browseros-agent-overlay').length",
        ),
      ).toBe(0)
    } finally {
      await tab.close()
    }
  })

  test('tests that RTL hostile page styles and tall glyphs stay LTR, single-span, and unclipped', async () => {
    const hostileHtml = `<!doctype html>
<html dir="rtl" style="direction: rtl; unicode-bidi: bidi-override; font-size: 32px; line-height: 2.5; white-space: pre-wrap;">
  <head><style>body { margin: 0; height: 2000px; direction: rtl; font-size: 32px; line-height: 2.5; }</style></head>
  <body><button id="page-btn" type="button">RTL page</button></body>
</html>`
    const tab = await openTab({ html: hostileHtml, captureShadow: true })
    try {
      await tab.runOverlay({
        ...SHOW_WORKING,
        label: 'Clicking "Deploy gjpqy 日本語 🚀"',
      })
      await tab.runOverlay(SHOW_BETWEEN)
      await tab.runOverlay({
        ...SHOW_WORKING,
        label: 'Reviewing "Billing gjpqy 日本語 ✅"',
      })
      await Bun.sleep(650)

      const metrics = await tab.evalIso<{
        hostDir: string
        layerDir: string
        spans: Array<{ text: string | null; opacity: string; rect: Box }>
        what: { clientHeight: number; scrollHeight: number; rect: Box }
        whoRect: Box
        mainRect: Box
      }>(`(() => {
        const box = (el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
        };
        const host = document.querySelector('browseros-agent-overlay');
        const root = window.__overlayTestShadow;
        const layer = root.querySelector('.layer');
        const what = root.querySelector('.what');
        return {
          hostDir: getComputedStyle(host).direction,
          layerDir: getComputedStyle(layer).direction,
          spans: Array.from(what.querySelectorAll('span')).map((span) => ({
            text: span.textContent,
            opacity: getComputedStyle(span).opacity,
            rect: box(span),
          })),
          what: { clientHeight: what.clientHeight, scrollHeight: what.scrollHeight, rect: box(what) },
          whoRect: box(root.querySelector('.who')),
          mainRect: box(root.querySelector('.main')),
        };
      })()`)

      expect(metrics.hostDir).toBe('ltr')
      expect(metrics.layerDir).toBe('ltr')
      expect(metrics.spans).toHaveLength(1)
      expect(metrics.spans[0]?.text).toBe('Reviewing "Billing gjpqy 日本語 ✅"')
      expect(Number(metrics.spans[0]?.opacity)).toBe(1)
      expect(metrics.what.scrollHeight).toBeLessThanOrEqual(
        metrics.what.clientHeight,
      )
      expect(overlapArea(metrics.what.rect, metrics.whoRect)).toBe(0)
      expect(overlapArea(metrics.what.rect, metrics.mainRect)).toBe(0)
    } finally {
      await tab.close()
    }
  })

  test('tests that narrow high-DPI viewports with long unbreakable labels and rapid bursts keep text ellipsized and buttons legible', async () => {
    const tab = await openTab({
      width: 360,
      height: 640,
      deviceScaleFactor: 2,
      captureShadow: true,
    })
    try {
      const longLabel =
        'Uploading "https://example.invalid/very-long-unbreakable-status-segment-1234567890-abcdefghij"'
      await tab.runOverlay({ ...SHOW_WORKING, label: 'Opening uploader' })
      await tab.runOverlay(SHOW_BETWEEN)
      await tab.runOverlay({ ...SHOW_WORKING, label: longLabel })
      await Bun.sleep(650)

      await tab.click(120, 120)
      await Bun.sleep(300)

      const metrics = await tab.evalIso<{
        spans: Array<{ text: string | null; opacity: string; rect: Box }>
        what: { clientHeight: number; scrollHeight: number; rect: Box }
        takeRect: Box
        letRect: Box
      }>(`(() => {
        const box = (el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
        };
        const root = window.__overlayTestShadow;
        const what = root.querySelector('.what');
        return {
          spans: Array.from(what.querySelectorAll('span')).map((span) => ({
            text: span.textContent,
            opacity: getComputedStyle(span).opacity,
            rect: box(span),
          })),
          what: { clientHeight: what.clientHeight, scrollHeight: what.scrollHeight, rect: box(what) },
          takeRect: box(root.querySelector('.take')),
          letRect: box(root.querySelector('.let')),
        };
      })()`)

      expect(metrics.spans).toHaveLength(1)
      expect(metrics.spans[0]?.text).toBe(longLabel)
      expect(Number(metrics.spans[0]?.opacity)).toBe(1)
      expect(metrics.spans[0]?.rect.width ?? 0).toBeLessThanOrEqual(
        metrics.what.rect.width + 1,
      )
      expect(metrics.what.scrollHeight).toBeLessThanOrEqual(
        metrics.what.clientHeight,
      )
      expect(metrics.takeRect.left).toBeGreaterThanOrEqual(0)
      expect(metrics.takeRect.right).toBeLessThanOrEqual(360)
      expect(metrics.letRect.left).toBeGreaterThanOrEqual(0)
      expect(metrics.letRect.right).toBeLessThanOrEqual(360)
      expect(overlapArea(metrics.what.rect, metrics.takeRect)).toBe(0)
      expect(overlapArea(metrics.what.rect, metrics.letRect)).toBe(0)
      expect(overlapArea(metrics.takeRect, metrics.letRect)).toBe(0)

      await tab.evalMain("document.documentElement.style.zoom = '1.5'")
      await tab.runOverlay(SHOW_BETWEEN)
      await tab.runOverlay({ ...SHOW_WORKING, label: 'Confirming zoomed view' })
      await Bun.sleep(650)
      const zoomed = await tab.evalIso<{
        spans: Array<{ text: string | null; opacity: string; rect: Box }>
        what: { clientHeight: number; scrollHeight: number; rect: Box }
        takeRect: Box
        letRect: Box
      }>(`(() => {
        const box = (el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
        };
        const root = window.__overlayTestShadow;
        const what = root.querySelector('.what');
        return {
          spans: Array.from(what.querySelectorAll('span')).map((span) => ({
            text: span.textContent,
            opacity: getComputedStyle(span).opacity,
            rect: box(span),
          })),
          what: { clientHeight: what.clientHeight, scrollHeight: what.scrollHeight, rect: box(what) },
          takeRect: box(root.querySelector('.take')),
          letRect: box(root.querySelector('.let')),
        };
      })()`)
      expect(zoomed.spans).toHaveLength(1)
      expect(zoomed.spans[0]?.text).toBe('Confirming zoomed view')
      expect(Number(zoomed.spans[0]?.opacity)).toBe(1)
      expect(zoomed.what.scrollHeight).toBeLessThanOrEqual(
        zoomed.what.clientHeight,
      )
      expect(overlapArea(zoomed.what.rect, zoomed.takeRect)).toBe(0)
      expect(overlapArea(zoomed.what.rect, zoomed.letRect)).toBe(0)
      expect(overlapArea(zoomed.takeRect, zoomed.letRect)).toBe(0)
    } finally {
      await tab.close()
    }
  })
})
