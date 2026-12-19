import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { waitUntil } from '../helpers'
import { Person } from '../person'
import type { ContractCase } from './cases'
import { waitForTakeover } from './cases-overlay'
import { selectTab } from './native-tabs'
import { runValue } from './sdk-helpers'

const target = (tab: number) => `context.pages().find(p => p.tabId === ${tab})`

export const browserTakeover: ContractCase = {
  name: 'playwright overlay: a held second tab protects its group and window until hand-back',
  async run(ctx) {
    const mcp = await ctx.openSession('indirect-takeover')
    const url = ctx.fixture(`/overlay-hold.html?group=${crypto.randomUUID()}`)
    const ids = await runValue(
      { mcp },
      `const { window: { windowId } } = await neo.openWindow()
       const first = await neo.openTabInWindow(windowId, ${JSON.stringify(ctx.fixture('/form.html'))})
       const held = await neo.openTabInWindow(windowId, ${JSON.stringify(url)})
       return [windowId, first.tabId, held.tabId]`,
    )
    assert(
      Array.isArray(ids) && ids.length === 3 && ids.every(Number.isInteger),
    )
    const [windowId, first, held] = ids
    await selectTab(ctx, held)
    const groupId = await runValue(
      { mcp },
      `const held = ${target(held)}
       const { group } = await neo.createTabGroup({ pages: [${target(first)}, held], title: 'shared' })
       await held.locator('#cart').click()
       return group.groupId`,
    )
    assert(typeof groupId === 'string')
    const group = JSON.stringify(groupId)
    const person = await Person.on(ctx, url)
    let handBack: Response
    try {
      await person.press('Escape', 27)
      await waitForTakeover(ctx, mcp, held)
      const result = await runValue(
        { mcp },
        `const attempt = async f => {
           try { await f(); return 'accepted' }
           catch (e) { return [e.owner, e.code, e.delivery] }
         }
         const remove = await attempt(() => neo.removeFromTabGroup([${target(first)}]))
         const rename = await attempt(() => neo.updateTabGroup(${group}, { title: 'changed' }))
         const closeGroup = await attempt(() => neo.closeTabGroup(${group}))
         const openTab = await attempt(() => neo.openTabInWindow(${windowId}, 'about:blank'))
         const closeWindow = await attempt(() => neo.closeWindow(${windowId}))
         const g = (await neo.listTabGroups()).groups.find(g => g.groupId === ${group})
         const w = (await neo.listWindows()).windows.find(w => w.windowId === ${windowId})
         return { remove, rename, closeGroup, openTab, closeWindow,
                  title: g.title, members: [...g.tabIds].sort(), window: g.windowId, count: w.tabCount }`,
      )
      const denied = ['host', 'owner_has_control', 'not_sent']
      expect(result).toEqual({
        remove: denied,
        rename: denied,
        closeGroup: denied,
        openTab: denied,
        closeWindow: denied,
        title: 'shared',
        members: [first, held].sort(),
        window: windowId,
        count: 3,
      })
    } finally {
      person.close()
      handBack = await fetch(
        `${mcp.baseUrl}/api/v1/sessions/${mcp.sessionId}/help/resolve`,
        { method: 'POST' },
      )
    }
    expect(await handBack.json()).toMatchObject({ resolved: true })
    await runValue(
      { mcp },
      `await neo.removeFromTabGroup([${target(first)}])
       await neo.closeTabGroup(${group})
       await neo.closeWindow(${windowId})
       return true`,
    )
    // The close acknowledgement can precede native window destruction.
    // Retry only the observation, never the writes released by hand-back.
    await waitUntil(async () => {
      const present = await runValue(
        { mcp },
        `return (await neo.listWindows()).windows.some(w => w.windowId === ${windowId})`,
      )
      return present === false
    }, 'the window to close after hand-back')
  },
}
