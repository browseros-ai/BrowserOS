/** Playwright reference flow for the synthetic shop. The cart is a separate
 * record list, independent of the results page and its success message. */
import { PRODUCTS } from '../fixtures/ultrafast-shop-state'
import { engines, items, page } from '../fixtures/write-safety-cases.json'

export const cartSkill = {
  name: 'shop-cart',
  description: 'Add a named product to the cart',
  steps: [
    'Open the product list and wait for the cards.',
    'Add the named product to the cart.',
    'Check the quantity on the cart page.',
  ],
}

export function cartFlow(origin: string) {
  return {
    name: cartSkill.name,
    effects: 'write',
    inputs: { title: 'string' },
    output: { added: 'string' },
    examples: [
      { title: engines.flow.identifiedBy[0] },
      { title: items.other.title },
      { title: PRODUCTS.find((p) => p.id === 'dove')?.title.split(',')[0] },
    ],
    flow: [
      {
        step: 1,
        fn: `async ({ page }) => {
          await page.goto('${origin}/s?k=toothpaste+soap')
          await page.getByRole('article').first().waitFor()
        }`,
      },
      {
        step: 2,
        commit: true,
        fn: `async ({ page, inputs, commit }) => {
          const card = page.getByRole('article').filter({ hasText: inputs.title })
          const button = card.getByRole('button', { name: '${page.addControl}' })
          await commit(button, { identifiedBy: [inputs.title] })
          return { added: inputs.title }
        }`,
      },
      {
        step: 3,
        confirm: true,
        fn: `async ({ context, inputs }) => {
          const cart = await context.newPage()
          try {
            await cart.goto('${origin}/cart')
            await cart.getByRole('heading', { name: 'Your cart' }).waitFor()
            const lines = await cart.locator('#cart-summary > div').allInnerTexts()
            return lines.filter(line => line.startsWith('In cart: ' + inputs.title + ' x'))
          } finally { await cart.close() }
        }`,
      },
    ],
  }
}
