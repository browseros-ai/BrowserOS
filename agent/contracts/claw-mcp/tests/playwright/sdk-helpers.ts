/** Wire assertions for the SDK's Playwright `run`. The SDK returns the script's
 * JSON value directly, without the retired browser SDK's `ok` envelope. */

import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { readdir, readFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { apiGet, expectOk } from '../helpers'
import type { McpSession } from '../mcp-client'
import type { ContractServer } from '../rust-server'
import type { CaseContext } from './cases'

export async function runValue(
  ctx: Pick<CaseContext, 'mcp'>,
  code: string,
): Promise<unknown> {
  const result = await ctx.mcp.callTool('run', { code })
  expectOk(result, 'Playwright run')
  if (!result.structuredContent || !('value' in result.structuredContent)) {
    throw new Error('Playwright run omitted structuredContent.value')
  }
  return result.structuredContent.value
}

/** The same default page must be available to the next script and to the cockpit. */
export async function openHostPage(mcp: McpSession, url: string) {
  const tab = await runValue(
    { mcp },
    `await page.goto(${JSON.stringify(url)}); return page.tabId`,
  )
  assert(typeof tab === 'number')
  return tab
}

export async function checkTrace(
  ctx: Pick<CaseContext, 'server'>,
  markers: string[],
) {
  const root = resolve(ctx.server.homeDir, '../browserclaw/claw-sdk')
  const files = await readdir(root, { recursive: true, withFileTypes: true })
  assert(files.some((file) => file.name === 'trace.db'))
  assert(files.some((file) => file.name === 'trace.db-wal'))
  for (const file of files) {
    if (!file.isFile()) continue
    const bytes = await readFile(join(file.parentPath, file.name))
    assert(
      !markers.some((marker) => bytes.includes(marker)),
      'private content reached a trace file',
    )
  }
}

/** Check the cockpit wire view, including the association to the parent script. */
export async function checkHostChild(
  server: ContractServer,
  mcp: McpSession,
  tool: string,
  privateValues: string[],
  outcome?: 'ok' | 'error',
) {
  const response = await apiGet(server, `/api/v1/sessions/${mcp.sessionId}`)
  assert(response.ok)
  const body: unknown = await response.json()
  assert(
    body &&
      typeof body === 'object' &&
      'dispatches' in body &&
      Array.isArray(body.dispatches),
  )
  const children = body.dispatches.filter((row) => row.toolName === tool)
  expect(children).toHaveLength(1)
  const child = children[0]
  expect(child.sessionId).toBe(mcp.sessionId)
  expect(child.argsJson).toContain('[redacted]')
  if (outcome) {
    expect(JSON.parse(child.resultMeta)).toMatchObject({
      isError: outcome === 'error',
      cancelled: false,
    })
  }
  assert(typeof child.parentDispatchId === 'string')
  const parent = body.dispatches.find(
    (row) => row.dispatchKey === child.parentDispatchId,
  )
  expect(parent).toMatchObject({ toolName: 'run', sessionId: mcp.sessionId })
  for (const value of privateValues) {
    expect(JSON.stringify([child, parent])).not.toContain(value)
  }
  return body
}
