import { describe, expect, it } from 'bun:test'
import type { ToolDispatchRow } from '@/modules/api/audit.hooks'
import { mapDispatchToFrame } from '@/screens/replay/replay.data'
import { connectorStepOf, describeConnectorStep } from './connector-sentences'
import { describeStep, describeSteps, verbForCall } from './step-sentences'

/** A connector row's fields, as design section 11 fixes them. */
type Fields = Partial<
  Record<
    | 'method'
    | 'connector'
    | 'connectorName'
    | 'action'
    | 'actionTitle'
    | 'label'
    | 'class'
    | 'status'
    | 'reason',
    string
  >
>

const GMAIL = {
  connector: 'gmail',
  connectorName: 'Gmail',
  action: 'GMAIL_FETCH_EMAILS',
  actionTitle: 'Fetch emails',
  label: 'personal',
  class: 'read',
}
const SLACK = {
  connector: 'slack',
  connectorName: 'Slack',
  action: 'SLACK_LIST_CHANNELS',
  actionTitle: 'List channels',
  label: 'work',
  class: 'unreviewed_read',
}
const CALENDAR = {
  connector: 'googlecalendar',
  connectorName: 'Google Calendar',
  action: 'GOOGLECALENDAR_CREATE_EVENT',
  actionTitle: 'Create event',
  label: 'work',
  class: 'change',
}
const ASK = {
  method: 'neo.connectAccount',
  connector: 'googlecalendar',
  connectorName: 'Google Calendar',
  label: 'work',
}

let nextId = 1

/** A child row of a run, as the server projects one. */
function row(meta: Record<string, unknown>): ToolDispatchRow {
  const dispatchId = nextId++
  return {
    dispatchId,
    createdAt: 1_000 + dispatchId,
    slug: 'agent',
    label: 'Agent',
    sessionId: 'session-1',
    toolName: 'connectors',
    argsJson: '["[redacted]"]',
    resultMeta: JSON.stringify(meta),
  }
}

const call = (fields: Fields) =>
  row({ method: 'neo.callConnector', durationMs: 120, ...fields })
const connect = (status: string) => row({ ...ASK, status })

describe('a connector call in History', () => {
  it.each<[string, Fields, string]>([
    ['a finished read', { ...GMAIL, status: 'done' }, 'Read Gmail as personal'],
    [
      'a finished unreviewed read',
      { ...SLACK, status: 'done' },
      'Used Slack as work: List channels',
    ],
    [
      'a finished change',
      { ...CALENDAR, status: 'done' },
      'Changed Google Calendar as work: Create event',
    ],
    [
      'a change answered from the record',
      { ...CALENDAR, status: 'already_done' },
      'Already done in Google Calendar as work',
    ],
    [
      'an account that is not connected',
      { ...CALENDAR, status: 'needs_account', reason: 'not_connected' },
      'Google Calendar as work needs connecting',
    ],
    [
      'an account whose sign-in expired',
      { ...CALENDAR, status: 'needs_account', reason: 'expired' },
      'Google Calendar as work needs connecting',
    ],
    [
      'an account that allows reads only',
      { ...CALENDAR, status: 'needs_account', reason: 'changes_off' },
      'Google Calendar as work is read only',
    ],
    [
      'a change with an unresolved earlier send',
      { ...CALENDAR, status: 'write_unresolved' },
      'Could not confirm a change in Google Calendar as work',
    ],
    [
      'a change with no certain outcome',
      { ...CALENDAR, status: 'unknown' },
      'Could not confirm a change in Google Calendar as work',
    ],
    [
      'an unreviewed read with no certain outcome',
      { ...SLACK, status: 'unknown' },
      'Could not confirm what happened in Slack as work',
    ],
    [
      'a refused read',
      { ...GMAIL, status: 'refused' },
      'Could not read Gmail as personal',
    ],
    [
      'a failed read',
      { ...GMAIL, status: 'failed' },
      'Could not read Gmail as personal',
    ],
    [
      'a refused unreviewed read',
      { ...SLACK, status: 'refused' },
      'Could not use Slack as work',
    ],
    [
      'a failed unreviewed read',
      { ...SLACK, status: 'failed' },
      'Could not use Slack as work',
    ],
    [
      'a refused change',
      { ...CALENDAR, status: 'refused' },
      'Did not change Google Calendar as work',
    ],
    [
      'a failed change',
      { ...CALENDAR, status: 'failed' },
      'Did not change Google Calendar as work',
    ],
  ])('describes %s', (_name, fields, sentence) => {
    expect(describeStep(call(fields))).toBe(sentence)
  })

  it('does without the action title when the row has none', () => {
    const { actionTitle: _, ...untitled } = CALENDAR
    expect(describeStep(call({ ...untitled, status: 'done' }))).toBe(
      'Changed Google Calendar as work',
    )
  })

  it.each(['label', 'class'] as const)(
    'names nothing when the call was refused before its %s was known',
    (field) => {
      const { [field]: _, ...fields } = CALENDAR
      expect(describeStep(call({ ...fields, status: 'refused' }))).toBe(
        'Could not use a connector',
      )
    },
  )

  it('says "Changed" only for a finished change', () => {
    const statuses = [
      'done',
      'already_done',
      'needs_account',
      'write_unresolved',
      'refused',
      'failed',
      'unknown',
      'a_status_added_later',
    ]
    const claims = [GMAIL, SLACK, CALENDAR].flatMap((fields) =>
      statuses
        .filter((status) =>
          /^(Changed|Created|Sent)\b/.test(
            describeStep(call({ ...fields, status })),
          ),
        )
        .map((status) => `${fields.class} ${status}`),
    )
    expect(claims).toEqual(['change done'])
  })

  it('never falls through to a line that hides the app', () => {
    for (const fields of [GMAIL, SLACK, CALENDAR]) {
      for (const status of ['refused', 'failed', 'unknown']) {
        // The server may mark the row as an error as well.
        const sentence = describeStep(
          row({
            method: 'neo.callConnector',
            ...fields,
            status,
            isError: true,
          }),
        )
        expect(sentence).toContain(`${fields.connectorName} as ${fields.label}`)
        expect(sentence).not.toContain('Something went wrong')
        expect(sentence).not.toContain('Worked in the browser')
      }
    }
  })

  it('still says when the person stopped the task mid-call', () => {
    expect(
      describeStep(
        row({
          method: 'neo.callConnector',
          ...CALENDAR,
          status: 'unknown',
          cancellationKind: 'cockpit.operator-cancelled',
        }),
      ),
    ).toBe('You stopped the task')
  })
})

describe('a connect ask in History', () => {
  it.each([
    ['waiting', 'Asked you to connect Google Calendar as work'],
    ['connected', 'Connected Google Calendar as work'],
    ['cancelled', 'You declined to connect Google Calendar as work'],
    ['timed_out', 'The sign-in didn’t finish'],
    ['failed', 'The sign-in didn’t finish'],
    ['busy', 'Could not ask you to connect: another request is open'],
  ])('describes %s', (status, sentence) => {
    expect(describeStep(connect(status))).toBe(sentence)
  })

  it('blames the person only for a request they ended', () => {
    const declined = [
      'waiting',
      'connected',
      'cancelled',
      'timed_out',
      'failed',
      'busy',
      'refused',
    ].filter((status) =>
      describeStep(connect(status)).startsWith('You declined'),
    )
    expect(declined).toEqual(['cancelled'])
  })
})

describe('an action search in History', () => {
  it.each([
    ['done', 'Looked up app actions'],
    ['failed', 'Could not look up app actions'],
    ['refused', 'Could not look up app actions'],
  ])('describes %s', (status, sentence) => {
    expect(describeStep(row({ method: 'neo.searchConnectors', status }))).toBe(
      sentence,
    )
  })
})

describe('what a connector sentence is made from', () => {
  it('reads only the allowed fields, so nothing else can reach a sentence', () => {
    const read = new Set<string>()
    const canaries = {
      address: 'canary-address@example.test',
      input: 'canary-input',
      data: 'canary-result',
      accountId: 'canary-id',
      url: 'https://canary.example.test',
    }
    for (const method of [
      'neo.callConnector',
      'neo.connectAccount',
      'neo.searchConnectors',
    ]) {
      for (const status of [
        'done',
        'already_done',
        'needs_account',
        'write_unresolved',
        'refused',
        'failed',
        'unknown',
        'waiting',
        'connected',
        'cancelled',
        'timed_out',
        'busy',
      ]) {
        const meta = { ...CALENDAR, ...canaries, method, status }
        const watched = new Proxy<Record<string, unknown>>(meta, {
          get(target, key) {
            read.add(String(key))
            return target[String(key)]
          },
          ownKeys() {
            throw new Error('the row must not be copied whole')
          },
        })
        const step = connectorStepOf(watched)
        expect(step && describeConnectorStep(step)).not.toContain('canary')
        expect(describeStep(row(meta))).not.toContain('canary')
      }
    }
    expect([...read].sort()).toEqual([
      'actionTitle',
      'class',
      'connectorName',
      'label',
      'method',
      'reason',
      'status',
    ])
  })

  it('leaves every other step to the existing sentences', () => {
    expect(connectorStepOf({ method: 'neo.pursue' })).toBeUndefined()
    expect(connectorStepOf({ browserMethod: 'neo.openWindow' })).toBeUndefined()
  })
})

describe('how a connector step is shown', () => {
  it('marks what went wrong, and keeps an answer the script can act on calm', () => {
    const failed = (fields: Fields) =>
      describeSteps([call(fields)]).steps[0]?.isError
    expect(failed({ ...GMAIL, status: 'failed' })).toBe(true)
    expect(failed({ ...CALENDAR, status: 'unknown' })).toBe(true)
    expect(failed({ ...CALENDAR, status: 'refused' })).toBe(true)
    expect(failed({ ...CALENDAR, status: 'done' })).toBe(false)
    expect(failed({ ...CALENDAR, status: 'already_done' })).toBe(false)
    expect(failed({ ...CALENDAR, status: 'needs_account' })).toBe(false)

    const frame = mapDispatchToFrame(
      call({ ...GMAIL, status: 'failed' }),
      0,
      new Map(),
    )
    expect(frame).toMatchObject({
      kind: 'block',
      note: 'Errored',
      caption: 'Could not read Gmail as personal',
    })
  })

  it('draws only a finished change as something sent', () => {
    expect(verbForCall(call({ ...CALENDAR, status: 'done' }))).toBe('submit')
    expect(verbForCall(call({ ...CALENDAR, status: 'refused' }))).toBe('read')
    expect(verbForCall(call({ ...SLACK, status: 'done' }))).toBe('read')
    expect(verbForCall(connect('waiting'))).toBe('read')
  })

  it('keeps two changes in one run as two steps', () => {
    const run: ToolDispatchRow = {
      ...row({ sdkRunId: 'run-1' }),
      toolName: 'run',
      dispatchKey: 'run-1',
    }
    const child = () => ({
      ...call({ ...CALENDAR, status: 'done' }),
      parentDispatchId: 'run-1',
    })
    const { steps, hiddenCount } = describeSteps([run, child(), child()])
    expect(steps.map((step) => step.sentence)).toEqual([
      'Changed Google Calendar as work: Create event',
      'Changed Google Calendar as work: Create event',
    ])
    expect(hiddenCount).toBe(1)
  })

  it('renders a full mixed-flow run naming personal and work per Design section 11', () => {
    const run: ToolDispatchRow = {
      ...row({ sdkRunId: 'run-mixed-14', taskName: 'movie night' }),
      toolName: 'run',
      dispatchKey: 'run-mixed-14',
    }
    const child = (meta: Record<string, unknown>): ToolDispatchRow => ({
      ...row(meta),
      parentDispatchId: 'run-mixed-14',
    })
    const dispatches: ToolDispatchRow[] = [
      run,
      child({ method: 'neo.searchConnectors', status: 'done', durationMs: 12 }),
      child({ ...ASK, status: 'waiting', durationMs: 80 }),
      child({ ...ASK, status: 'connected', durationMs: 25 }),
      child({
        method: 'neo.callConnector',
        ...GMAIL,
        status: 'done',
        durationMs: 30,
      }),
      child({
        method: 'neo.callConnector',
        connector: 'gmail',
        connectorName: 'Gmail',
        action: 'GMAIL_GET_ATTACHMENT',
        actionTitle: 'Get attachment',
        label: 'personal',
        class: 'read',
        status: 'done',
        durationMs: 45,
      }),
      child({
        method: 'neo.callConnector',
        ...CALENDAR,
        status: 'done',
        durationMs: 55,
      }),
      child({
        method: 'neo.callConnector',
        ...CALENDAR,
        status: 'already_done',
        durationMs: 4,
      }),
    ]
    const { steps, hiddenCount } = describeSteps(dispatches)
    expect(hiddenCount).toBe(1)
    expect(steps.map((step) => step.sentence)).toEqual([
      'Looked up app actions',
      'Asked you to connect Google Calendar as work',
      'Connected Google Calendar as work',
      'Read Gmail as personal',
      'Read Gmail as personal',
      'Changed Google Calendar as work: Create event',
      'Already done in Google Calendar as work',
    ])
  })
})
