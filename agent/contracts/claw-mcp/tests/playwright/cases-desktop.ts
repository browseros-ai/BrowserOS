import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { expectOk, waitUntil } from '../helpers'
import type { ContractCase } from './cases'
import { openHostPage, runValue } from './sdk-helpers'

export const desktopCases: ContractCase[] = [
  {
    name: 'desktop: same-client sessions keep separate pages and ownership through foreign writes',
    smoke: true,
    async run(ctx) {
      const owner = await ctx.openSession('same-client')
      const guest = await ctx.openSession('same-client')
      expect(owner.sessionId).not.toBe(guest.sessionId)
      const url = ctx.fixture('/form.html')
      const first = await openHostPage(owner, url)
      const second = await openHostPage(guest, url)
      expect(first).not.toBe(second)

      const read = `const value = await page.locator('#name').inputValue()
        return { tab: page.tabId, task: page.taskId, value }`
      const before = await runValue({ mcp: owner }, read)
      assert(before && typeof before === 'object' && 'task' in before)
      assert(typeof before.task === 'string')
      expect(before).toMatchObject({ tab: first, value: '' })

      const borrowed = `context.pages().find(p => p.tabId === ${first})`
      const write = await guest.callTool('run', {
        code: `await ${borrowed}.locator('#name').fill('guest edit')
          ${read}`,
      })
      expect(expectOk(write)).toContain(
        `tab ${first} belongs to your earlier session`,
      )
      const after = write.structuredContent?.value
      expect(after).toEqual({
        tab: second,
        task: expect.any(String),
        value: '',
      })
      assert(after && typeof after === 'object' && 'task' in after)
      expect(after.task).not.toBe(before.task)
      expect(await runValue({ mcp: owner }, read)).toEqual({
        ...before,
        value: 'guest edit',
      })

      await runValue({ mcp: guest }, `await ${borrowed}.close(); return true`)
      await waitUntil(
        async () =>
          !(await runValue({ mcp: owner }, `return Boolean(${borrowed})`)),
        'the owner to see the closed tab disappear',
      )
    },
  },
  {
    name: 'desktop: snapshot reads stay isolated while evaluate reaches the page world',
    async run(ctx) {
      const result = await runValue(
        ctx,
        String.raw`await page.goto(${JSON.stringify(ctx.fixture('/script-isolation.html'))})
          await page.evaluate(() => window.isolationProbe.reset())
          const snapshot = await page.ariaSnapshot()
          const refs = snapshot.split('\n').filter(line => line.includes('[ref='))
          const probe = () => page.evaluate(() => JSON.parse(window.isolationProbe.report()))
          const unseen = await probe()
          const secret = await page.evaluate(() => document.querySelectorAll('div').length + ':' + window.pageSecret)
          const seen = await probe()
          await page.getByText('Card delete control', { exact: true }).click()
          return { unseen, secret, calls: seen.calls, refs, clicked: await page.locator('#result').innerText() }`,
      )
      expect(result).toEqual({
        unseen: { calls: [], mutations: [] },
        secret: '4:main-world-only',
        calls: expect.arrayContaining(['querySelectorAll']),
        refs: expect.arrayContaining([
          expect.stringContaining('Assigned onclick control'),
          expect.stringContaining('Listener control'),
          expect.stringContaining('Shadow control'),
        ]),
        clicked: 'card delete clicked',
      })
    },
  },
  {
    name: 'desktop: labels resolve to the right fields and toggle a hidden checkbox',
    async run(ctx) {
      expect(
        await runValue(
          ctx,
          String.raw`await page.goto(${JSON.stringify(ctx.fixture('/labels.html'))})
            const lines = (await page.ariaSnapshot()).split('\n')
            const fields = []
            for (const label of ['Email address', 'Wrapped name', 'Pointer label']) {
              const line = lines.find(line => line.includes('textbox "' + label + '"'))
              const ref = line?.match(/\[ref=([^\]]+)\]/)?.[1]
              if (!ref) throw new Error('No textbox ref for ' + label)
              fields.push(await page.getByRef(ref).getAttribute('id'))
            }
            await page.getByText('Remember me', { exact: true }).click()
            return { fields, checked: await page.locator('#remember').isChecked() }`,
        ),
      ).toEqual({ fields: ['email', 'wrapped', 'pointer'], checked: true })
    },
  },
  {
    name: 'desktop: fill replaces and clears fields through trusted input',
    async run(ctx) {
      const replacements = {
        text: 'new text 😀',
        multiline: 'line one\nline two',
        rich: 'new rich\ntext',
        email: 'new@example.com',
        number: '123',
        password: 'synthetic test value',
      }
      expect(
        await runValue(
          ctx,
          `await page.goto(${JSON.stringify(ctx.fixture('/fill.html'))})
            const values = ${JSON.stringify(replacements)}
            const read = ids => page.evaluate(ids => Object.fromEntries(ids.map(id => {
              const field = document.getElementById(id)
              return [id, field.value ?? (field.textContent ? field.innerText : '')]
            })), ids)
            for (const [id, value] of Object.entries(values)) await page.locator('#' + id).fill(value)
            const replaced = await read(Object.keys(values))
            const trusted = await page.evaluate(() => window.fillEvents.filter(e => e.trusted).map(e => e.id))
            const clear = ['text', 'multiline', 'rich']
            for (const id of clear) await page.locator('#' + id).fill('')
            return { replaced, trusted, cleared: await read(clear) }`,
        ),
      ).toEqual({
        replaced: replacements,
        trusted: expect.arrayContaining(Object.keys(replacements)),
        cleared: { text: '', multiline: '', rich: '' },
      })
    },
  },
  {
    name: 'desktop: fill reads back masked and reverted values and refuses redirected input',
    async run(ctx) {
      expect(
        await runValue(
          ctx,
          `await page.goto(${JSON.stringify(ctx.fixture('/fill.html'))})
            const values = {}
            for (const [id, value] of Object.entries({
              phone: '5551234567', code: '440212', reject: 'new', revert: 'new', text: 'Ada'
            })) {
              const field = page.locator('#' + id)
              await field.fill(value)
              values[id] = await field.inputValue()
            }
            const errors = {}
            for (const id of ['readonly', 'disabled', 'redirect']) {
              const field = page.locator('#' + id)
              try { await field.fill('refused', { timeout: 1000 }) } catch (e) { errors[id] = e.code }
              values[id] = await field.inputValue()
            }
            return { errors, values, other: await page.locator('#other').inputValue() }`,
        ),
      ).toEqual({
        errors: {
          readonly: 'not_actionable',
          disabled: 'not_actionable',
          redirect: 'not_focused',
        },
        values: {
          phone: '(555) 123-4567',
          code: '440 212',
          reject: 'original',
          revert: 'original',
          text: 'Ada',
          readonly: 'original',
          disabled: 'original',
          redirect: 'original',
        },
        other: 'untouched',
      })
    },
  },
  {
    name: 'desktop: fill targets the referenced frame and the shadow field independently',
    async run(ctx) {
      expect(
        await runValue(
          ctx,
          `await page.goto(${JSON.stringify(ctx.fixture('/fill.html'))})
            await page.evaluate(url => new Promise(resolve => {
              const frame = document.createElement('iframe')
              frame.onload = () => resolve(true)
              frame.src = url
              document.body.prepend(frame)
            }), ${JSON.stringify(ctx.fixture2('/fill.html'))})
            const frame = page.frameLocator('iframe')
            const ref = await frame.getByLabel('Text field', { exact: true }).ref()
            await page.getByRef(ref).fill('frame text')
            await page.getByLabel('Shadow field', { exact: true }).fill('shadow text')
            return {
              frame: await frame.locator('#text').inputValue(),
              parent: await page.locator('#text').inputValue(),
              shadow: await page.evaluate(() => document.getElementById('shadow-host').shadowRoot.querySelector('input').value)
            }`,
        ),
      ).toEqual({
        frame: 'frame text',
        parent: 'original',
        shadow: 'shadow text',
      })
    },
  },
]
