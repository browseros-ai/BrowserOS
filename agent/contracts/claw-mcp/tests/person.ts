import type { BrowserHandle } from './browser'

interface CdpReply {
  id?: number
  result?: Record<string, unknown>
  error?: { message: string }
}

/** A CDP client attached to one page target, outside the server: the person. */
export class Person {
  #ws: WebSocket
  #next = 1
  #pending = new Map<number, (reply: CdpReply) => void>()

  private constructor(ws: WebSocket) {
    this.#ws = ws
    ws.addEventListener('message', (event) => {
      const reply = JSON.parse(String(event.data)) as CdpReply
      if (reply.id === undefined) return
      this.#pending.get(reply.id)?.(reply)
      this.#pending.delete(reply.id)
    })
  }

  static async on(
    ctx: { browser: BrowserHandle },
    url: string,
    type: 'page' | 'iframe' = 'page',
  ): Promise<Person> {
    const targets = (await (
      await fetch(`http://127.0.0.1:${ctx.browser.cdpPort}/json/list`)
    ).json()) as Array<{
      type: string
      url: string
      webSocketDebuggerUrl: string
    }>
    const target = targets.find(
      (entry) => entry.type === type && entry.url === url,
    )
    if (!target) throw new Error(`no ${type} target for ${url}`)
    const ws = new WebSocket(target.webSocketDebuggerUrl)
    await new Promise<void>((resolve, reject) => {
      ws.addEventListener('open', () => resolve(), { once: true })
      ws.addEventListener(
        'error',
        () => reject(new Error('CDP socket failed')),
        {
          once: true,
        },
      )
    })
    return new Person(ws)
  }

  async send(
    method: string,
    params: Record<string, unknown> = {},
  ): Promise<Record<string, unknown>> {
    const id = this.#next++
    const reply = await new Promise<CdpReply>((resolve, reject) => {
      this.#pending.set(id, resolve)
      this.#ws.send(JSON.stringify({ id, method, params }))
      setTimeout(() => reject(new Error(`CDP ${method} timed out`)), 15_000)
    })
    if (reply.error) throw new Error(`${method}: ${reply.error.message}`)
    return reply.result ?? {}
  }

  /** Reads the page in its own world, which the server never touches. */
  async read<T>(expression: string): Promise<T> {
    const reply = await this.send('Runtime.evaluate', {
      expression,
      returnByValue: true,
    })
    return (reply.result as { value: T }).value
  }

  /** Fault injection only. A page script cannot reach the isolated overlay.
   * Ordinary person gestures still travel over the second CDP connection. */
  async injectOverlayFault(body: string): Promise<void> {
    const { frameTree } = await this.send('Page.getFrameTree')
    const { executionContextId } = await this.send('Page.createIsolatedWorld', {
      frameId: (frameTree as { frame: { id: string } }).frame.id,
      worldName: 'browseros',
    })
    const { exceptionDetails } = await this.send('Runtime.evaluate', {
      contextId: executionContextId,
      expression: `(() => { const api = window[Symbol.for('browseros.agentOverlay')]; ${body} })()`,
    })
    if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails))
  }

  async click(x: number, y: number): Promise<void> {
    for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
      await this.send('Input.dispatchMouseEvent', {
        type,
        x,
        y,
        button: 'left',
        clickCount: 1,
      })
    }
  }

  /** Keep a single gesture across a change to the page or the agent session. */
  async whilePressed(
    point: { x: number; y: number },
    action: () => Promise<void>,
  ): Promise<void> {
    const press = { ...point, button: 'left', clickCount: 1 }
    await this.send('Input.dispatchMouseEvent', {
      ...press,
      type: 'mousePressed',
      buttons: 1,
    })
    try {
      await action()
    } finally {
      await this.send('Input.dispatchMouseEvent', {
        ...press,
        type: 'mouseReleased',
      })
    }
  }

  async press(key: string, code: number): Promise<void> {
    await this.send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key,
      code: key,
      windowsVirtualKeyCode: code,
    })
    await this.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key,
      code: key,
      windowsVirtualKeyCode: code,
    })
  }

  close(): void {
    this.#ws.close()
  }
}
