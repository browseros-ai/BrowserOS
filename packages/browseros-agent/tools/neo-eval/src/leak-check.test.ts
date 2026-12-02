import { describe, expect, test } from 'bun:test'
import { findLeaks } from './leak-check'

const quoted =
  'The final result names the animal "Bactrian camel" and cites the reverting edit'
const plain =
  'The trajectory shows the revision history was read on Wikipedia itself'

describe('findLeaks', () => {
  test('finds a quoted requirement echoed in a JSON tool reply', () => {
    const items = [
      {
        type: 'function_call_output',
        call_id: 'c1',
        output: JSON.stringify({ text: `Note: ${quoted}.` }),
      },
    ]
    expect(findLeaks([quoted], items)).toEqual({ probes: 1, found: 1 })
  })

  test('finds a requirement inside tool-call arguments, a clipped reply included', () => {
    const call = {
      type: 'function_call',
      name: 'run',
      arguments: JSON.stringify({ code: `return ${JSON.stringify(quoted)}` }),
    }
    const clipped = {
      type: 'function_call_output',
      output: `${JSON.stringify({ a: JSON.stringify({ b: quoted }) }).slice(0, -3)}…[cut by the harness]`,
    }
    expect(findLeaks([quoted], [call])).toEqual({ probes: 1, found: 1 })
    expect(findLeaks([quoted], [clipped])).toEqual({ probes: 1, found: 1 })
  })

  test('finds a requirement a page re-wrapped across lines', () => {
    const wrapped = plain.replace(' history ', ' history\n  ')
    expect(findLeaks([plain], ['system', 'user', [{ text: wrapped }]])).toEqual(
      { probes: 1, found: 1 },
    )
  })

  test('counts each probe once and passes a clean conversation', () => {
    const items = [{ type: 'message', content: [{ text: quoted }] }]
    expect(findLeaks([quoted, plain], items)).toEqual({ probes: 2, found: 1 })
    expect(findLeaks([quoted, plain], [{ text: 'nothing here' }])).toEqual({
      probes: 2,
      found: 0,
    })
  })
})
