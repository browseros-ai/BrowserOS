/**
 * @license
 * Copyright 2025 BrowserOS
 */

import { afterEach, describe, expect, it } from 'bun:test'
import { createTestRuntimePlan } from './__helpers__/test-runtime'

const originalHeadless = process.env.BROWSEROS_TEST_HEADLESS

afterEach(() => {
  if (originalHeadless === undefined) {
    delete process.env.BROWSEROS_TEST_HEADLESS
  } else {
    process.env.BROWSEROS_TEST_HEADLESS = originalHeadless
  }
})

async function resolveHeadless(value: string | undefined): Promise<boolean> {
  if (value === undefined) {
    delete process.env.BROWSEROS_TEST_HEADLESS
  } else {
    process.env.BROWSEROS_TEST_HEADLESS = value
  }

  const plan = await createTestRuntimePlan()
  return plan.headless
}

describe('createTestRuntimePlan headless mode', () => {
  it('defaults to headless when the flag is absent', async () => {
    expect(await resolveHeadless(undefined)).toBe(true)
  })

  it('uses headless mode when the flag is true', async () => {
    expect(await resolveHeadless('true')).toBe(true)
  })

  it('uses headed mode when the flag is false', async () => {
    expect(await resolveHeadless('false')).toBe(false)
  })
})
