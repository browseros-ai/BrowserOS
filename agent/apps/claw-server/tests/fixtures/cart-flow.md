---
name: neo-shop-add
dialect: playwright
flowVersion: 1
effects: write
hosts: [www.shop.test]
inputs: {query: string}
examples:
  - {input: {query: Mint}, source: original, expect: done}
  - {input: {query: Soap}, source: agent, expect: done}
  - {input: {query: Brush}, source: agent, expect: done}
---

### step 1

```js
async ({ page }) => page.goto('https://shop.test/')
```

### step 2 (commit)

```js
async ({ page, inputs, commit }) => {
  const item = page.getByRole('article').filter({ hasText: inputs.query })
  await commit(item.getByRole('button', { name: 'Add to cart' }), { identifiedBy: [inputs.query] })
}
```

### step 3 (confirm)

```js
async ({ context, inputs }) => {
  const cart = await context.newPage()
  try {
    await cart.goto('https://shop.test/cart')
    return await cart.getByRole('listitem').filter({ hasText: inputs.query }).allInnerTexts()
  } finally {
    await cart.close()
  }
}
```
