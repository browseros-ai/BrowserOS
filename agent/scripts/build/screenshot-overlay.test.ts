import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import { parseHTML } from 'linkedom'

const overlay = readFileSync(
  new URL(
    '../../crates/browseros-core/src/assets/screenshot-overlay.js',
    import.meta.url,
  ),
  'utf8',
)

test('viewport labels keep their numbers and positions on a scrolled page', () => {
  const { document } = parseHTML('<html><body></body></html>')
  const window = { scrollX: 40, scrollY: 800, devicePixelRatio: 2 }
  // Off-screen controls can leave gaps in the snapshot numbering.
  const items = [
    { number: 3, x: 32, y: 0, width: 55, height: 20 },
    { number: 12, x: 50, y: 80, width: 100, height: 28 },
  ]
  runInNewContext(overlay, {
    document,
    window,
    __BROWSEROS_ITEMS__: items,
    __BROWSEROS_ATTR__: 'data-browseros-screenshot-annotation',
    __BROWSEROS_TOKEN__: 'fixture',
    __BROWSEROS_FULL_PAGE__: false,
    __BROWSEROS_SCROLL__: null,
  })
  const boxes = document.querySelectorAll<HTMLElement>(
    '[data-browseros-screenshot-annotation="fixture"] > div',
  )
  expect(
    Array.from(boxes, (box) => ({
      number: Number(box.textContent),
      x: parseFloat(box.style.left) - window.scrollX,
      y: parseFloat(box.style.top) - window.scrollY,
      width: parseFloat(box.style.width),
      height: parseFloat(box.style.height),
    })),
  ).toEqual(items)
})
