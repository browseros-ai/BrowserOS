/** Observe native selection and simulate a human choice outside the agent connection. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import type { CaseContext } from './cases'
import { privateBrowserCommand } from './cases-neo-run'

// The SDK caches its page list within a run. Read native state independently
// to distinguish a closed tab from one merely removed from a group.
export async function browserTabs(ctx: CaseContext) {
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

export async function tabInfo(ctx: CaseContext, tabId: number) {
  return (await browserTabs(ctx)).find((tab) => tab.tabId === tabId)
}

// Only the independent client models the person choosing a tab.
export async function selectTab(ctx: CaseContext, tabId: number) {
  await privateBrowserCommand(ctx.browser.cdpPort, 'Browser.activateTab', {
    tabId,
  })
  await expectSelected(ctx, tabId)
}

export async function expectSelected(ctx: CaseContext, tabId: number) {
  expect((await tabInfo(ctx, tabId))?.isActive).toBe(true)
}
