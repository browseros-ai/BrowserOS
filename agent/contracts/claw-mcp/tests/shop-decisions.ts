/** Use the same sequence of decisions for both desktop entry points. */
import assert from 'node:assert/strict'
import { decisionsPort } from './rust-server'

function choice(id: string) {
  return {
    type: 'choice',
    choice: id,
    confidence: 1,
    probabilities: { [id]: 1, other: 0 },
  }
}

export function shopDecisions(add: boolean) {
  const port = decisionsPort(process.env)
  // Only stop servers the harness started. External calls have no local counter.
  if (port !== undefined)
    return { port, asked: () => undefined, async [Symbol.asyncDispose]() {} }

  let picked = false
  let questionsAsked = 0
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      if (new URL(request.url).pathname !== '/v1/jev/systemone')
        return new Response(null, { status: 404 })
      const { questions } = (await request.json()) as {
        questions: {
          worth_acting_on?: unknown
          target?: { criteria: Record<string, { control?: string }> }
        }
      }
      questionsAsked++
      const reply = (answers: object) =>
        Response.json({
          model: 'jev-1.13.0',
          answers,
          usage: { input_tokens: 10, output_tokens: 0 },
        })
      if (questions.worth_acting_on)
        return reply({ worth_acting_on: { type: 'noul', noul: 1 } })
      if (picked) return reply({ operation: choice('DONE') })
      const label = add ? 'Add to cart' : 'Place order'
      const buttons = Object.entries(questions.target?.criteria ?? {})
        .filter(([, desc]) => desc.control === `button "${label}"`)
        .map(([ref]) => ref)
        .sort((a, b) => a.localeCompare(b, 'en', { numeric: true }))
      // Pick yesterday's second row even after the rotation.
      const ref = buttons[add ? 1 : 0]
      assert(ref, `not offered ${label}`)
      picked = true
      return reply({
        operation: choice('ACT'),
        act_how: choice('CLICK'),
        target: choice(ref),
      })
    },
  })
  assert(server.port)
  return {
    port: server.port,
    asked: () => questionsAsked,
    async [Symbol.asyncDispose]() {
      await server.stop(true)
    },
  }
}
