/** Shared overlay checks. A second CDP client observes and uses the page
 * independently of the MCP session driving Neo on the same tab. */
import { expect } from 'bun:test'
import { waitUntil } from './helpers'
import type { Person } from './person'

/** Measure actual delivery from the independent client, including browser editing and compositor scroll. */
export async function exercisePage(person: Person) {
  const counts = '[window.clicks, window.pageClicks]'
  const [cart, page] = await person.read<number[]>(counts)
  await person.click(140, 150)
  expect(await person.read(counts)).toEqual([cart + 1, page + 1])
  await person.click(140, 235)
  expect(await person.read('document.activeElement.id')).toBe('search')
  const key = { key: 'd', code: 'KeyD', windowsVirtualKeyCode: 68 }
  await person.send('Input.dispatchKeyEvent', {
    ...key,
    type: 'keyDown',
    text: 'd',
  })
  await person.send('Input.dispatchKeyEvent', { ...key, type: 'keyUp' })
  expect(
    await person.read('[document.activeElement.value, window.edits]'),
  ).toEqual([
    'd',
    [
      ['beforeinput', true, 'd'],
      ['input', true, 'd'],
    ],
  ])
  await person.send('Input.dispatchMouseEvent', {
    type: 'mouseWheel',
    x: 300,
    y: 300,
    deltaX: 0,
    deltaY: 300,
  })
  await waitUntil(
    () => person.read<boolean>('scrollY > 0'),
    'the page to scroll',
  )
  await person.read('scrollTo(0, 0)')
  expect(
    await person.read("!!document.querySelector('browseros-agent-overlay')"),
  ).toBe(true)
}

/** Only DevTools has access to the native button in the closed shadow tree. */
async function overlayButton(person: Person) {
  type Node = {
    nodeId: number
    nodeName: string
    attributes?: string[]
    children?: Node[]
    shadowRoots?: Node[]
  }
  const { root } = (await person.send('DOM.getDocument', {
    depth: -1,
    pierce: true,
  })) as { root: Node }
  const find = (node: Node, name: string): Node | undefined => {
    if (node.nodeName === name) return node
    for (const child of [
      ...(node.children ?? []),
      ...(node.shadowRoots ?? []),
    ]) {
      const match = find(child, name)
      if (match) return match
    }
  }
  const host = find(root, 'BROWSEROS-AGENT-OVERLAY')
  const button = host && find(host, 'BUTTON')
  if (!button) throw new Error('No overlay button')
  return button
}

export async function waitForClose(person: Person) {
  await waitUntil(async () => {
    const { attributes = [] } = await overlayButton(person)
    return attributes[attributes.indexOf('aria-label') + 1] === 'Close'
  }, 'the working button to become Close')
}

/** Put an identically named page action under the real button to catch both
 * click-through and accidental filtering by label. */
export async function coverPageButton(person: Person) {
  const button = await overlayButton(person)
  const { model } = (await person.send('DOM.getBoxModel', {
    nodeId: button.nodeId,
  })) as { model: { border: number[] } }
  const x = Math.round((model.border[0] + model.border[4]) / 2)
  const y = Math.round((model.border[1] + model.border[5]) / 2)
  await person.read(`(() => {
    const button = document.getElementById('behind') ?? document.createElement('button')
    button.id = 'behind'
    button.textContent = 'Take over'
    button.style = 'position:fixed;left:${x - 12}px;top:${y - 12}px;width:24px;height:24px;padding:0;overflow:hidden'
    window.behind ??= 0
    button.onclick = () => window.behind++
    document.body.append(button)
  })()`)
  // Catalog can still be saving its post-action screenshot when act returns.
  // One sample can land just before the capture starts. Require the hit to
  // remain on the button across two polls, without retrying the actual click.
  let visible = false
  await waitUntil(async () => {
    const wasVisible = visible
    visible = await person.read<boolean>(
      `document.elementFromPoint(${x},${y})?.localName === 'browseros-agent-overlay'`,
    )
    return wasVisible && visible
  }, 'the visible overlay button to receive the hit')
  return { x, y }
}
