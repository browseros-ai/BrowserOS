---
name: "neo-save-book"
flowVersion: 1
effects: write
hosts: ["127.0.0.1"]
inputs: {"query":"string"}
output: {"saved":"string"}
examples:
  - {"input":{"query":"Emma"},"source":"original","expect":"done"}
  - {"input":{"query":"Beloved"},"source":"agent","expect":"done"}
  - {"input":{"query":"Hamlet"},"source":"agent","expect":"done"}
---

### step 1

```js
async ({ browser, state, inputs }) => {
  state.page = await browser.open('{{origin}}/book?title=' + encodeURIComponent(inputs.query))
}
```

### step 2

```js
async ({ state, handBack }) => {
  const ready = await state.page.waitForSelector('button')
  if (!ready.matched) handBack('not_found')
  const snapshot = await state.page.snapshot()
  state.ref = snapshot.text.match(/button "Save" \[ref=(e\d+)\]/)[1]
}
```

### step 3 (commit)

```js
async ({ state }) => { await state.page.click(state.ref) }
```

### step 4

```js
async ({ state, inputs, handBack }) => {
  const done = await state.page.waitForSelector('output')
  if (!done.matched) handBack('wait_timeout')
  return { saved: inputs.query }
}
```
