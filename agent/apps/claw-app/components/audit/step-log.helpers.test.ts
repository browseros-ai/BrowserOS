import { describe, expect, it } from 'bun:test'
import type { ToolDispatchRow } from '@/modules/api/audit.hooks'
import { ApiResponseError } from '@/modules/api/client'
import {
  describeChildScriptLink,
  dispatchOutcome,
  formatStepDuration,
  indexParentRuns,
  isRedactedArgsPlaceholder,
  isTopLevelRun,
  logEntryText,
  otherRunArgs,
  preciseOffset,
  runSourceErrorMessage,
} from './step-log.helpers'

function makeRow(overrides: Partial<ToolDispatchRow>): ToolDispatchRow {
  return {
    dispatchId: 1,
    createdAt: 1_000,
    slug: 'agent',
    label: 'Agent',
    sessionId: 'sess-1',
    toolName: 'input.click',
    ...overrides,
  }
}

describe('preciseOffset', () => {
  it('formats minutes, seconds and hundredths from the task start', () => {
    expect(preciseOffset(1_000, 1_000)).toBe('0:00.00')
    expect(preciseOffset(1_000 + 65_427, 1_000)).toBe('1:05.42')
    expect(preciseOffset(500, 1_000)).toBe('0:00.00')
  })
})

describe('formatStepDuration', () => {
  it('uses ms below a second, seconds above, and nothing when unknown', () => {
    expect(formatStepDuration(260)).toBe('260 ms')
    expect(formatStepDuration(1_240)).toBe('1.2 s')
    expect(formatStepDuration(undefined)).toBe('')
  })
})

describe('isTopLevelRun', () => {
  it('matches only top-level run dispatches', () => {
    expect(isTopLevelRun(makeRow({ toolName: 'run' }))).toBe(true)
    expect(
      isTopLevelRun(makeRow({ toolName: 'run', parentDispatchId: 'parent-1' })),
    ).toBe(false)
    expect(isTopLevelRun(makeRow({ toolName: 'input.click' }))).toBe(false)
  })
})

describe('isRedactedArgsPlaceholder', () => {
  it('matches only the exact single-element placeholder array', () => {
    expect(isRedactedArgsPlaceholder('["[redacted]"]')).toBe(true)
    expect(isRedactedArgsPlaceholder('[\n  "[redacted]"\n]')).toBe(true)
    expect(isRedactedArgsPlaceholder('[3, "e12"]')).toBe(false)
    expect(
      isRedactedArgsPlaceholder('["Payments.fillCard", "[redacted]"]'),
    ).toBe(false)
    expect(isRedactedArgsPlaceholder('{"code":"[redacted]"}')).toBe(false)
    expect(isRedactedArgsPlaceholder('[]')).toBe(false)
    expect(isRedactedArgsPlaceholder('["[redacted]", "[redacted]"]')).toBe(
      false,
    )
    expect(isRedactedArgsPlaceholder('not-json')).toBe(false)
    expect(isRedactedArgsPlaceholder(undefined)).toBe(false)
  })
})

describe('indexParentRuns and describeChildScriptLink', () => {
  it('links an SDK child to its unique same-session parent regardless of order', () => {
    const child = makeRow({
      dispatchId: 10,
      toolName: 'input.click',
      parentDispatchId: 'run-a',
      argsJson: '["[redacted]"]',
    })
    const parent = makeRow({
      dispatchId: 20,
      toolName: 'run',
      dispatchKey: 'run-a',
      resultMeta: '{"sdkRunId":"r1"}',
    })
    const parents = indexParentRuns([child, parent])
    const notice = describeChildScriptLink(child, parents)
    expect(notice?.kind).toBe('linked')
    if (notice?.kind === 'linked') {
      expect(notice.parent).toBe(parent)
    }
  })

  it('refuses to link when parent is missing, cross-session, or duplicated', () => {
    const dupA = makeRow({
      dispatchId: 1,
      toolName: 'run',
      dispatchKey: 'dup',
      resultMeta: '{"sdkRunId":"a"}',
    })
    const dupB = makeRow({
      dispatchId: 2,
      toolName: 'run',
      dispatchKey: 'dup',
      resultMeta: '{"sdkRunId":"b"}',
    })
    const otherSessionParent = makeRow({
      dispatchId: 3,
      sessionId: 'sess-other',
      toolName: 'run',
      dispatchKey: 'cross',
      resultMeta: '{"sdkRunId":"c"}',
    })
    const parents = indexParentRuns([dupA, dupB, otherSessionParent])

    const dupNotice = describeChildScriptLink(
      makeRow({ parentDispatchId: 'dup', argsJson: '["[redacted]"]' }),
      parents,
    )
    expect(dupNotice).toEqual({
      kind: 'unavailable',
      reason: 'ambiguous',
      message: expect.any(String),
    })

    const missingNotice = describeChildScriptLink(
      makeRow({ parentDispatchId: 'nope', argsJson: '["[redacted]"]' }),
      parents,
    )
    expect(missingNotice).toEqual({
      kind: 'unavailable',
      reason: 'missing',
      message: expect.any(String),
    })

    const crossNotice = describeChildScriptLink(
      makeRow({
        sessionId: 'sess-1',
        parentDispatchId: 'cross',
        argsJson: '["[redacted]"]',
      }),
      parents,
    )
    expect(crossNotice).toEqual({
      kind: 'unavailable',
      reason: 'missing',
      message: expect.any(String),
    })
  })

  it('returns null for catalog runs and non-placeholder argument arrays', () => {
    const catalogParent = makeRow({
      dispatchId: 5,
      toolName: 'run',
      dispatchKey: 'cat-1',
      resultMeta: '{"isError":false}',
    })
    const sdkParent = makeRow({
      dispatchId: 6,
      toolName: 'run',
      dispatchKey: 'sdk-1',
      resultMeta: '{"sdkRunId":"s1"}',
    })
    const parents = indexParentRuns([catalogParent, sdkParent])

    expect(
      describeChildScriptLink(
        makeRow({ parentDispatchId: 'cat-1', argsJson: '["[redacted]"]' }),
        parents,
      ),
    ).toBeNull()
    expect(
      describeChildScriptLink(
        makeRow({ parentDispatchId: 'sdk-1', argsJson: '[3,"e12"]' }),
        parents,
      ),
    ).toBeNull()
    expect(
      describeChildScriptLink(
        makeRow({
          parentDispatchId: 'sdk-1',
          argsJson: '["Payments.fillCard","[redacted]"]',
        }),
        parents,
      ),
    ).toBeNull()
  })
})

describe('otherRunArgs', () => {
  it('strips only the redacted code field while keeping other options', () => {
    expect(otherRunArgs('{"code":"[redacted]"}')).toBeUndefined()
    expect(otherRunArgs('{"code":"[redacted]","timeout":5000}')).toBe(
      '{"timeout":5000}',
    )
    expect(otherRunArgs('{"timeout":5000}')).toBe('{"timeout":5000}')
    expect(otherRunArgs('["[redacted]"]')).toBe('["[redacted]"]')
    expect(otherRunArgs(undefined)).toBeUndefined()
  })
})

describe('dispatchOutcome', () => {
  it('classifies ok, failed, and cancelled dispatches', () => {
    expect(dispatchOutcome(makeRow({ resultMeta: '{"isError":false}' }))).toBe(
      'ok',
    )
    expect(dispatchOutcome(makeRow({ resultMeta: '{"isError":true}' }))).toBe(
      'failed',
    )
    expect(
      dispatchOutcome(
        makeRow({ resultMeta: '{"isError":true,"cancelled":true}' }),
      ),
    ).toBe('cancelled')
    expect(
      dispatchOutcome(
        makeRow({
          resultMeta: '{"cancellationKind":"cockpit.operator-cancelled"}',
        }),
      ),
    ).toBe('cancelled')
    expect(dispatchOutcome(makeRow({ resultMeta: 'bad-json' }))).toBe('ok')
  })
})

describe('runSourceErrorMessage', () => {
  it('distinguishes 404, 403, and generic load failures', () => {
    expect(
      runSourceErrorMessage(
        new ApiResponseError(new Response(null, { status: 404 })),
      ),
    ).toMatch(/server|restart/i)
    expect(
      runSourceErrorMessage(
        new ApiResponseError(new Response(null, { status: 403 })),
      ),
    ).toMatch(/local/i)
    expect(
      runSourceErrorMessage(
        new ApiResponseError(new Response(null, { status: 500 })),
      ),
    ).toBe('Could not load the script.')
    expect(runSourceErrorMessage(new Error('network'))).toBe(
      'Could not load the script.',
    )
  })
})

describe('copying script failures', () => {
  it('copies the same fixed explanation and rejects unexpected diagnostic values', () => {
    const row = makeRow({
      toolName: 'run',
      argsJson: '{"code":"[redacted]"}',
      resultMeta: JSON.stringify({
        sdkRunId: 'r',
        isError: true,
        scriptFailure: 'eventTimeout',
      }),
    })
    expect(logEntryText(row, 0)).toContain('waiting for a browser event')
    const malformed = {
      ...row,
      resultMeta: JSON.stringify({
        sdkRunId: 'r',
        isError: true,
        scriptFailure: { message: 'secret-canary' },
      }),
    }
    expect(logEntryText(malformed, 0)).not.toContain('secret-canary')
    const truncated = {
      ...malformed,
      resultMeta: malformed.resultMeta.slice(0, -1),
    }
    expect(logEntryText(truncated, 0)).not.toContain('secret-canary')
    expect(logEntryText(malformed, 0)).toContain('Something went wrong')
  })
})
