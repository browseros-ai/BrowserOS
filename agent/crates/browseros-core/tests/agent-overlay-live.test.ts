/** Live CDP overlay rewrite regressions. Run via `bun run test:browser -- bun test crates/browseros-core/tests/agent-overlay-live.test.ts`. */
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

async function openTab() {
  if (!cdpPort) {
    throw new Error(
      'BROWSEROS_CDP_PORT is required; run via bun run test:browser -- bun test crates/browseros-core/tests/agent-overlay-live.test.ts',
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
    width: 1000,
    height: 700,
    deviceScaleFactor: 1,
    mobile: false,
  })
  const { frameId } = (await send('Page.navigate', {
    url: `data:text/html,${encodeURIComponent(PAGE_HTML)}`,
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
})
