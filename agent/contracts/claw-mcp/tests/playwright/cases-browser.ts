/** The public examples live in the coverage ledger. Observe their effects in the
 * suite's private browser, including changes visible only on the next run. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import {
  describeStep,
  isBehindTheScenes,
} from '../../../../apps/claw-app/lib/step-sentences'
import { expectError, expectOk, waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { Person } from '../person'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { privateBrowserCommand } from './cases-neo-run'
import { checkHostChild, openHostPage, runValue } from './sdk-helpers'

type BrowserCheck = (ctx: CaseContext, example: string) => Promise<void>

// The SDK caches its page list within a run. Read native state independently
// to distinguish a closed tab from one merely removed from a group.
async function browserTabs(ctx: CaseContext) {
  const result = await privateBrowserCommand(
    ctx.browser.cdpPort,
    'Browser.getTabs',
  )
  assert(
    result &&
      typeof result === 'object' &&
      'tabs' in result &&
      Array.isArray(result.tabs),
  )
  return result.tabs
}

async function tabInfo(ctx: CaseContext, tabId: number) {
  return (await browserTabs(ctx)).find((tab) => tab.tabId === tabId)
}

// Only the independent client models the person choosing a tab.
async function selectTab(ctx: CaseContext, tabId: number) {
  await privateBrowserCommand(ctx.browser.cdpPort, 'Browser.activateTab', {
    tabId,
  })
  expect((await tabInfo(ctx, tabId)).isActive).toBe(true)
}

function groupCheck(prepare: string, verify: string): BrowserCheck {
  return async (ctx, example) => {
    const id = await runValue(
      ctx,
      `
      const task = await neo.createTask('group check')
      const page = await task.newPage()
      const other = await task.newPage()
      ${prepare}
      const result = await (async () => { ${example} })()
      const { groups } = await neo.listTabGroups()
      ${verify}
      return page.tabId`,
    )
    assert(typeof id === 'number')
  }
}

const existing = `const { group: { groupId } } = await neo.createTabGroup({ pages: [page], title: 'before' })`

function profileCheck(method: string): BrowserCheck {
  return async (ctx, example) => {
    // The generic sidecar has no native identity. Probe the real browser with
    // targeting enabled, since older fixtures lack the profile methods.
    const server = await startRustServer(ctx.browser.cdpPort, {
      env: {
        CLAW_NATIVE_BROWSEROS_VERSION: '0.51.1.3',
        CLAW_SERVER_ULTRAFAST: '1',
      },
    })
    try {
      const mcp = await McpSession.connect(server.baseUrl, 'browser-profiles')
      try {
        await waitUntil(async () => {
          const response = await mcp.callTool('run', { code: 'return true' })
          return !response.isError && response.structuredContent?.value === true
        }, 'profile browser attachment')
        const probe = await mcp.callTool('run', {
          code: 'return await neo.listProfiles()',
        })
        await checkHostChild(server, mcp, 'browser_profiles', [
          'browserProfileId',
          'browserContextId',
        ])
        if (probe.isError) {
          // A host regression must not pass as a browser missing the command.
          await assert.rejects(
            privateBrowserCommand(ctx.browser.cdpPort, 'Browser.getProfiles'),
            /"code":-32601/,
          )
          if (method === 'neo.loadProfile') {
            await assert.rejects(
              privateBrowserCommand(
                ctx.browser.cdpPort,
                'Browser.loadProfile',
                {
                  browserProfileId: 'unsupported-profile-probe',
                },
              ),
              /"code":-32601/,
            )
          }
          expect(expectError(probe)).toContain(
            'neo.listProfiles is unavailable in this browser',
          )
          const unsupported = await mcp.callTool('run', {
            code: `const browserProfileId = 'unsupported-profile-probe'; ${example}`,
          })
          expect(expectError(unsupported)).toContain(
            `${method} is unavailable in this browser`,
          )
          expect(await runValue({ mcp }, 'return true')).toBe(true)
          return
        }
        const value = probe.structuredContent?.value
        assert(
          value &&
            typeof value === 'object' &&
            'profiles' in value &&
            Array.isArray(value.profiles),
        )
        const id: unknown = value.profiles.find(
          (profile) => profile.loaded,
        )?.browserProfileId
        assert(typeof id === 'string')
        const result = await runValue(
          { mcp },
          `const browserProfileId = ${JSON.stringify(id)}; ${example}`,
        )
        if (method === 'neo.listProfiles') {
          expect(result).toMatchObject({
            profiles: expect.arrayContaining([
              expect.objectContaining({ browserProfileId: id }),
            ]),
          })
        } else {
          expect(result).toMatchObject({
            profile: {
              browserProfileId: id,
              loaded: true,
              browserContextId: expect.any(String),
            },
          })
        }
      } finally {
        await mcp.close()
      }
    } finally {
      await server.stop()
    }
  }
}

export const browserScenarios = new Map<string, BrowserCheck>([
  [
    'list-groups',
    groupCheck(
      existing,
      'expect(result.groups.some(g => g.groupId === groupId)).toBe(true)',
    ),
  ],
  [
    'create-group',
    groupCheck(
      '',
      `
    expect(result.group.title).toBe('research')
    expect(result.group.tabIds).toEqual([page.tabId])
    expect(groups.some(g => g.groupId === result.group.groupId)).toBe(true)`,
    ),
  ],
  [
    'update-group',
    groupCheck(
      existing,
      `
    const group = groups.find(g => g.groupId === groupId)
    expect(group.title).toBe('research notes')
    expect(group.color).toBe('blue')
    expect(group.collapsed).toBe(false)
    expect(group.tabIds).toEqual([page.tabId])`,
    ),
  ],
  [
    'add-to-group',
    groupCheck(
      `const { group: { groupId } } = await neo.createTabGroup({pages: [other], title: 'adding'})`,
      `
    const group = groups.find(g => g.groupId === groupId)
    expect(group.tabIds.includes(other.tabId)).toBe(true)
    expect(group.tabIds.includes(page.tabId)).toBe(true)`,
    ),
  ],
  [
    'remove-from-group',
    async (ctx, example) => {
      const id = await runValue(
        ctx,
        `
      const page = await context.newPage(), other = await context.newPage()
      const {group: {groupId}} = await neo.createTabGroup({ pages: [page, other], title: 'remove' })
      await (async () => { ${example} })()
      const {groups} = await neo.listTabGroups()
      expect(groups.find(g => g.groupId === groupId).tabIds).toEqual([other.tabId])
      return page.tabId`,
      )
      assert(typeof id === 'number')
      const tab = await tabInfo(ctx, id)
      expect(tab).toBeDefined()
      expect(tab.groupId).toBeFalsy()
    },
  ],
  [
    'close-group',
    async (ctx, example) => {
      const id = await runValue(
        ctx,
        `
      const page = await context.newPage()
      ${existing}
      await (async () => { ${example} })()
      const {groups} = await neo.listTabGroups()
      expect(groups.some(g => g.groupId === groupId)).toBe(false)
      return page.tabId`,
      )
      assert(typeof id === 'number')
      expect(await tabInfo(ctx, id)).toBeUndefined()
    },
  ],
  [
    'list-windows',
    async (ctx, example) => {
      const id = await ctx.openPage(ctx.fixture('/form.html'))
      const tab = await tabInfo(ctx, id)
      expect(await runValue(ctx, example)).toMatchObject({
        windows: expect.arrayContaining([
          expect.objectContaining({ windowId: tab.windowId }),
        ]),
      })
    },
  ],
  [
    'open-window',
    async (ctx, example) => {
      expect(
        await runValue(
          ctx,
          `
      const result = await (async () => { ${example} })()
      const id = result.window.windowId
      try { return (await neo.listWindows()).windows.some(w => w.windowId === id) }
      finally { await neo.closeWindow(id) }`,
        ),
      ).toBe(true)
    },
  ],
  [
    'close-window',
    async (ctx, example) => {
      expect(
        await runValue(
          ctx,
          `
      const {window: {windowId}} = await neo.openWindow()
      await (async () => { ${example} })()
      return (await neo.listWindows()).windows.some(w => w.windowId === windowId)`,
        ),
      ).toBe(false)
    },
  ],
  [
    'open-tab-in-window',
    async (ctx, example) => {
      const windowId = await runValue(
        ctx,
        'return (await neo.openWindow()).window.windowId',
      )
      assert(typeof windowId === 'number')
      try {
        const result = await runValue(
          ctx,
          `
        const windowId = ${windowId}, url = ${JSON.stringify(ctx.fixture('/form.html'))}
        ${example}`,
        )
        assert(
          result &&
            typeof result === 'object' &&
            'tabId' in result &&
            typeof result.tabId === 'number',
        )
        expect((await tabInfo(ctx, result.tabId)).windowId).toBe(windowId)
        expect(
          await runValue(
            ctx,
            `return await context.pages().find(p => p.tabId === ${result.tabId}).title()`,
          ),
        ).toBe('Form fixture')
      } finally {
        expectOk(
          await ctx.mcp.callTool('run', {
            code: `await neo.closeWindow(${windowId})`,
          }),
        )
      }
    },
  ],
  ['list-profiles', profileCheck('neo.listProfiles')],
  ['load-profile', profileCheck('neo.loadProfile')],
  [
    'recent-history',
    async (ctx, example) => {
      const url = ctx.fixture('/form.html?history=private-contract')
      await ctx.openPage(url)
      const result = await runValue(ctx, example)
      assert(
        result &&
          typeof result === 'object' &&
          'entries' in result &&
          Array.isArray(result.entries),
      )
      expect(result.entries.length).toBeLessThanOrEqual(20)
      expect(result.entries.some((entry) => entry.url === url)).toBe(true)
    },
  ],
  [
    'active-tab',
    async (ctx, example) => {
      const tabId = await ctx.openPage(ctx.fixture('/form.html'))
      await selectTab(ctx, tabId)
      expect(await runValue(ctx, example)).toMatchObject({ tab: { tabId } })
    },
  ],
])

function membershipCase(scope: 'foreign' | 'mixed'): ContractCase {
  return {
    name: `browser: writes leave ${scope} groups and windows untouched`,
    async run(ctx) {
      const mcp = await ctx.openSession('caller')
      const other = await ctx.openSession('other-task')
      const owner = scope === 'mixed' ? mcp : other
      const source = await runValue(
        { mcp },
        `
        const own = await context.newPage()
        const { group } = await neo.createTabGroup({ pages: [own], title: 'source' })
        return [own.tabId, group.groupId]`,
      )
      assert(Array.isArray(source))
      const [candidate, sourceId] = source
      const guests =
        scope === 'mixed'
          ? await runValue(
              { mcp: other },
              `
        const pages = [await context.newPage(), await context.newPage()]
        await neo.createTabGroup({ pages, title: 'guests' })
        return pages.map(p => p.tabId)`,
            )
          : []
      assert(Array.isArray(guests))
      const target = await runValue(
        { mcp: owner },
        `
        const member = await context.newPage()
        const { group } = await neo.createTabGroup({ pages: [member], title: 'destination' })
        const { window } = await neo.openWindow()
        return [member.tabId, group.groupId, window.windowId]`,
      )
      assert(Array.isArray(target))
      const [member, groupId, windowId] = target
      if (scope === 'mixed') {
        // A different browser client can place another task's tab in a
        // container the caller created, without transferring ownership.
        await privateBrowserCommand(
          ctx.browser.cdpPort,
          'Browser.addTabsToGroup',
          {
            groupId,
            tabIds: [guests[0]],
          },
        )
        await privateBrowserCommand(ctx.browser.cdpPort, 'Browser.moveTab', {
          tabId: guests[1],
          windowId,
        })
        expect((await tabInfo(ctx, guests[0])).groupId).toBe(groupId)
        expect((await tabInfo(ctx, guests[1])).windowId).toBe(windowId)
      }
      const windowTabs = async () =>
        (await browserTabs(ctx))
          .filter((tab) => tab.windowId === windowId)
          .map((tab) => tab.tabId)
      const before = await windowTabs()
      expect(before.length).toBeGreaterThan(scope === 'mixed' ? 1 : 0)
      const attempts = await runValue(
        { mcp },
        `
        const [candidate, sourceId] = ${JSON.stringify(source)}
        const [member, groupId, windowId] = ${JSON.stringify(target)}
        const page = id => context.pages().find(p => p.tabId === id)
        const attempt = async f => {
          try { await f(); return 'accepted' } catch (e) { return [e.code, e.delivery] }
        }
        return {
          update: await attempt(() => neo.updateTabGroup(groupId, { title: 'changed' })),
          add: await attempt(() => neo.addToTabGroup(groupId, [page(candidate)])),
          remove: await attempt(() => neo.removeFromTabGroup([page(member)])),
          move: await attempt(() => neo.addToTabGroup(sourceId, [page(member)])),
          regroup: await attempt(() => neo.createTabGroup({ pages: [page(member)], title: 'moved' })),
          close: await attempt(() => neo.closeTabGroup(groupId)),
          openTab: await attempt(() => neo.openTabInWindow(windowId, ${JSON.stringify(ctx.fixture('/form.html'))})),
          closeWindow: await attempt(() => neo.closeWindow(windowId)),
        }`,
      )
      const denied = ['page_not_in_task', 'not_sent']
      expect(attempts).toEqual({
        update: denied,
        add: denied,
        remove: denied,
        move: denied,
        regroup: denied,
        close: denied,
        openTab: denied,
        closeWindow: denied,
      })
      const groups = await runValue(
        { mcp: owner },
        'return (await neo.listTabGroups()).groups',
      )
      assert(Array.isArray(groups))
      const group = groups.find((g) => g.groupId === groupId)
      expect(group?.title).toBe('destination')
      expect(group.tabIds.sort()).toEqual(
        [member, ...guests.slice(0, 1)].sort(),
      )
      expect((await tabInfo(ctx, candidate)).groupId).toBe(sourceId)
      expect(await windowTabs()).toEqual(before)
      if (scope === 'mixed') {
        await privateBrowserCommand(
          ctx.browser.cdpPort,
          'Browser.closeWindow',
          { windowId },
        )
      } else {
        const id = await runValue(
          { mcp: owner },
          `return (await neo.openTabInWindow(${windowId}, ${JSON.stringify(ctx.fixture('/form.html'))})).tabId`,
        )
        assert(typeof id === 'number')
        expect((await tabInfo(ctx, id)).windowId).toBe(windowId)
        await runValue(
          { mcp: owner },
          `await neo.closeWindow(${windowId}); return true`,
        )
        expect(await windowTabs()).toEqual([])
      }
    },
  }
}

export const browserCases: ContractCase[] = [
  {
    name: 'browser: background work preserves the user’s latest tab',
    smoke: true,
    async run(ctx) {
      const mcp = await ctx.openSession('background')
      const first = await ctx.openPage(ctx.fixture('/links.html'))
      const second = await ctx.openPage(ctx.fixture('/form.html?second'))
      await selectTab(ctx, first)
      const worker = await runValue(
        { mcp },
        'return (await context.newPage()).tabId',
      )
      assert(
        typeof worker === 'number' && worker !== first && worker !== second,
      )
      const work = (code: string) =>
        runValue(
          { mcp },
          `const p = context.pages().find(p => p.tabId === ${worker}); ${code}`,
        )
      const selected = async (id: number) =>
        expect((await tabInfo(ctx, id)).isActive).toBe(true)
      await selected(first)
      const url = ctx.fixture('/form.html?background')
      expect(
        await work(
          `await p.goto(${JSON.stringify(url)}); return await p.title()`,
        ),
      ).toBe('Form fixture')
      await selected(first)
      expect(
        await work(`const name = p.locator('#name')
        await name.focus()
        return await name.evaluate(e => e.ownerDocument.activeElement === e)`),
      ).toBe(true)
      await selected(first)
      expect(
        await work(`const name = p.locator('#name')
        await name.fill('Ada')
        return await name.inputValue()`),
      ).toBe('Ada')
      await selected(first)
      expect(
        await work(`await p.keyboard.type('!')
        return await p.locator('#name').inputValue()`),
      ).toBe('Ada!')
      await selected(first)
      expect(await work('return (await p.screenshot()).length > 0')).toBe(true)
      await selected(first)

      expect(
        await work(
          "return (await p.locator('#apply').screenshot()).length > 0",
        ),
      ).toBe(true)
      await selected(first)

      // Hold a real click until the independent client changes selection. Restoring
      // the tab seen at run start would overwrite this more recent user choice.
      const person = await Person.on(ctx, url)
      try {
        const pending =
          work(`await p.evaluate(() => { document.title = 'waiting' })
          await p.locator('#ready').click({ timeout: 10000 })
          return await p.locator('#result').innerText()`)
        await waitUntil(
          () => person.read<boolean>("document.title === 'waiting'"),
          'click to start',
        )
        await selectTab(ctx, second)
        await person.read("document.querySelector('#apply').id = 'ready'")
        expect(await pending).toBe('applied')
        await selected(second)
        expect(
          await work(`if (typeof neo.focusTab !== 'undefined') return false
          try { await neo.focusTab(p); return false } catch { return true }`),
        ).toBe(true)
        await selected(second)
      } finally {
        person.close()
      }
    },
  },
  {
    name: 'browser: background PDF opens and repeated captures respect human selection',
    async run(ctx) {
      const mcp = await ctx.openSession('background-pdf')
      const owner = await ctx.openPage(ctx.fixture('/form.html'))
      await selectTab(ctx, owner)
      const worker = await openHostPage(mcp, ctx.fixture('/links.html'))
      // Generate the PDF from the local fixture so this exercises the native
      // inline viewer, including its renderer, without shipping a binary file.
      const data = await runValue(
        { mcp },
        "return (await page.pdf()).toString('base64')",
      )
      assert(typeof data === 'string')
      const pdf = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        fetch: () =>
          new Response(Buffer.from(data, 'base64'), {
            headers: { 'Content-Type': 'application/pdf' },
          }),
      })
      try {
        const url = `http://127.0.0.1:${pdf.port}/sample.pdf`
        expect(
          await runValue(
            { mcp },
            `
          await page.evaluate(url => {
            const link = document.createElement('a')
            link.id = 'pdf'
            link.href = url
            link.textContent = 'Open PDF'
            document.body.prepend(link)
          }, ${JSON.stringify(url)})
          await page.locator('#pdf').click()
          await page.waitForURL(${JSON.stringify(url)})
          return await page.evaluate(() => document.contentType)`,
          ),
        ).toBe('application/pdf')
        expect((await tabInfo(ctx, owner)).isActive).toBe(true)
        await runValue(
          { mcp },
          "await page.mouse.wheel(0, 380); await page.keyboard.press('PageDown'); return true",
        )
        expect((await tabInfo(ctx, owner)).isActive).toBe(true)
        for (let i = 0; i < 2; i++) {
          await selectTab(ctx, worker)
          await selectTab(ctx, owner)
          expect(
            await runValue(
              { mcp },
              'return (await page.screenshot()).length > 0',
            ),
          ).toBe(true)
          expect((await tabInfo(ctx, owner)).isActive).toBe(true)
        }
        // A known URL can be opened directly, even from a selected source.
        // A site's own popup has a separate browser-controlled disposition.
        await selectTab(ctx, worker)
        const opened = await runValue(
          { mcp },
          `
          const pdf = await context.newPage()
          await pdf.goto(${JSON.stringify(url)})
          return { tab: pdf.tabId, type: await pdf.evaluate(() => document.contentType) }`,
        )
        expect(opened).toMatchObject({
          type: 'application/pdf',
          tab: expect.any(Number),
        })
        expect((await tabInfo(ctx, worker)).isActive).toBe(true)
      } finally {
        await pdf.stop(true)
      }
    },
  },
  {
    name: 'browser: script CDP is disabled',
    smoke: true,
    async run(ctx) {
      const reply = await ctx.mcp.callTool('run', {
        code: "return await neo.cdp('Browser.getWindows')",
      })
      expect(expectError(reply)).toContain('neo.cdp is off')
    },
  },
  {
    name: 'browser: window closure protects the SDK blank tab',
    async run(ctx) {
      const windows = await runValue(
        ctx,
        'return (await neo.listWindows()).windows',
      )
      assert(Array.isArray(windows) && windows.length === 1)
      const id: unknown = windows[0].windowId
      assert(typeof id === 'number')
      const reply = await ctx.mcp.callTool('run', {
        code: `await neo.closeWindow(${id})`,
      })
      expect(expectError(reply)).toContain("Neo's reserved blank tab")
      expect(
        await runValue(
          ctx,
          'return (await neo.listWindows()).windows[0].windowId',
        ),
      ).toBe(id)
    },
  },
  {
    name: 'browser: explicit placement survives automatic grouping and later runs',
    async run(ctx) {
      const mcp = await ctx.openSession('codex')
      const ids = await runValue(
        { mcp },
        `
        const first = await context.newPage(), second = await context.newPage()
        const removed = await context.newPage(), automatic = await context.newPage()
        const { group } = await neo.createTabGroup({ pages: [first, removed], title: 'explicit' })
        await neo.addToTabGroup(group.groupId, [second])
        await neo.removeFromTabGroup([removed])
        return [group.groupId, first.tabId, second.tabId, removed.tabId, automatic.tabId]`,
      )
      assert(Array.isArray(ids))
      const [groupId, first, second, removed, automatic] = ids
      // The last page is a positive control for asynchronous first-claim grouping.
      await waitUntil(
        async () => !!(await tabInfo(ctx, automatic))?.groupId,
        'automatic grouping of the untouched page',
      )
      const groups = await runValue(
        { mcp },
        'return (await neo.listTabGroups()).groups',
      )
      assert(Array.isArray(groups))
      const explicit = groups.find((group) => group.groupId === groupId)
      expect(explicit?.title).toBe('explicit')
      expect(explicit.tabIds.sort()).toEqual([first, second].sort())
      expect((await tabInfo(ctx, removed)).groupId).toBeFalsy()
      expect(
        groups.some(
          (group) =>
            group.groupId !== groupId && group.tabIds.includes(automatic),
        ),
      ).toBe(true)
    },
  },
  {
    name: 'browser: writes check each Page before moving any tabs',
    async run(ctx) {
      const owner = await ctx.openSession('tab-owner')
      const mcp = await ctx.openSession('other-task')
      const foreign = await openHostPage(owner, ctx.fixture('/links.html'))
      const attempts = await runValue(
        { mcp },
        `
        const foreign = context.pages().find(p => p.tabId === ${foreign})
        const own = await context.newPage()
        const { group } = await neo.createTabGroup({ pages: [own], title: 'ours' })
        const attempt = async f => {
          try { await f(); return 'accepted' } catch (e) { return [e.code, e.delivery] }
        }
        const attempts = [
          await attempt(() => neo.createTabGroup({pages:[own,foreign], title:'foreign'})),
          await attempt(() => neo.addToTabGroup(group.groupId, [own,foreign])),
          await attempt(() => neo.removeFromTabGroup([own,foreign])),
          await attempt(() => neo.removeFromTabGroup([own.tabId])),
        ]
        const { groups } = await neo.listTabGroups()
        expect(groups.find(g => g.groupId === group.groupId).tabIds).toEqual([own.tabId])
        return attempts`,
      )
      expect(attempts).toEqual([
        ['page_not_in_task', 'not_sent'],
        ['page_not_in_task', 'not_sent'],
        ['page_not_in_task', 'not_sent'],
        ['invalid_input', 'not_sent'],
      ])
    },
  },
  {
    name: 'browser: invalid options are script errors before dispatch',
    async run(ctx) {
      const result = await runValue(
        ctx,
        `
        const tab = await context.newPage()
        const { group } = await neo.createTabGroup({ pages: [tab], title: 'before' })
        try { await neo.updateTabGroup(group.groupId, { title: 42 }) }
        catch (e) {
          const { groups } = await neo.listTabGroups()
          return [e.owner, e.code, e.delivery, groups.find(g => g.groupId === group.groupId).title]
        }
        return 'accepted'`,
      )
      expect(result).toEqual(['script', 'invalid_input', 'not_sent', 'before'])
    },
  },
  membershipCase('foreign'),
  membershipCase('mixed'),
  {
    name: 'browser: replay keeps file selection and clearing private and distinguishes same-tab navigation',
    async run(ctx) {
      const mcp = await ctx.openSession('file-replay')
      const name = 'private-fixture.txt'
      const contents = 'private-buffer-contents'
      const result = await runValue(
        { mcp },
        `await page.goto(${JSON.stringify(ctx.fixture('/upload.html'))})
        const tab = page.tabId
        const input = page.locator('#single')
        await input.setInputFiles({ name: '${name}', mimeType: 'text/plain', buffer: Buffer.from('${contents}') })
        const selected = Boolean(await input.inputValue())
        await input.setInputFiles([])
        const cleared = (await input.inputValue()) === ''
        await page.goto(${JSON.stringify(ctx.fixture('/form.html'))})
        return { selected, cleared, sameTab: tab === page.tabId }`,
      )
      expect(result).toEqual({ selected: true, cleared: true, sameTab: true })
      const { dispatches } = await checkHostChild(
        ctx.server,
        mcp,
        'pages.newPage',
        [],
      )
      assert(Array.isArray(dispatches))
      const audit = JSON.stringify(dispatches)
      for (const value of [
        name,
        contents,
        'fakepath',
        Buffer.from(contents).toString('base64'),
      ]) {
        assert(!audit.includes(value))
      }
      for (const row of dispatches.filter((row) => row.toolName === 'upload')) {
        expect(JSON.parse(row.argsJson)).toEqual(['[redacted]'])
      }
      const captions = (tool: string) =>
        dispatches.filter((row) => row.toolName === tool).map(describeStep)
      expect(captions('upload')).toEqual([
        'Changed the file selection',
        'Changed the file selection',
      ])
      expect(captions('pages.newPage')).toEqual(['Opened a new page'])
      expect(captions('nav.goto')).toEqual([
        'Navigated in the current tab',
        'Navigated in the current tab',
      ])
    },
  },
  {
    name: 'browser: cockpit records redacted children under the old tool names',
    async run(ctx) {
      const mcp = await ctx.openSession('browser-audit')
      const title = 'private contract group'
      const url = ctx.fixture('/form.html?audit=private')
      const code = `
        const tab = await context.newPage()
        await tab.goto(${JSON.stringify(url)})
        await neo.createTabGroup({pages:[tab], title:${JSON.stringify(title)}})
        await neo.activeTab()
        await neo.listWindows()
        await neo.recentHistory()
        return true`
      expect(await runValue({ mcp }, code)).toBe(true)
      for (const [tool, sentence, hidden] of [
        ['tab_groups', 'Created a tab group', false],
        ['tabs', 'Checked the active tab', true],
        ['windows', 'Checked the open windows', true],
        ['history', 'Looked through your browsing history', false],
      ] as const) {
        const { dispatches } = await checkHostChild(ctx.server, mcp, tool, [
          title,
          url,
        ])
        assert(Array.isArray(dispatches))
        const child = dispatches.find((row) => row.toolName === tool)
        expect(describeStep(child)).toBe(sentence)
        expect(isBehindTheScenes(child)).toBe(hidden)
      }
    },
  },
]
