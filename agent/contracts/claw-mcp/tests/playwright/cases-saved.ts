/** Only the contract suite's disposable profile and local forms. Never inspect
 * a filled field. Native acknowledgements are the completion signal. */
import { expect } from 'bun:test'
import assert from 'node:assert/strict'
import { waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { startRustServer } from '../rust-server'
import type { CaseContext } from './cases'
import { checkTrace, runValue } from './sdk-helpers'

type Family = 'credentials' | 'payment_cards'
type Action = 'list' | 'add' | 'fill'

interface Protocol {
  domains: { domain: string; commands?: { name: string }[] }[]
}

export function supportsSavedActions(protocol: Protocol, family: Family) {
  const login = family === 'credentials'
  const domain = login ? 'Passwords' : 'Payments'
  const commands = protocol.domains.find((d) => d.domain === domain)?.commands
  if (!commands) return false
  const noun = login ? 'Credential' : 'Card'
  const names = new Set(commands.map(({ name }) => name))
  return [
    'getContext',
    'cancelOperation',
    `list${noun}s`,
    `add${noun}`,
    `fill${noun}`,
  ].every((name) => names.has(name))
}

// The shared sidecar has no stamped version. Confirm the actual native
// feature before starting an isolated server with its minimum version.
async function available(ctx: CaseContext, family: Family) {
  const response = await fetch(
    `http://127.0.0.1:${ctx.browser.cdpPort}/json/protocol`,
  )
  assert(response.ok)
  const protocol: Protocol = await response.json()
  if (supportsSavedActions(protocol, family)) return true
  console.warn(`SKIPPED saved ${family} contract, native support missing`)
  return false
}

function saved(family: Family, action: Action) {
  return async (ctx: CaseContext, example: string) => {
    if (!(await available(ctx, family))) return
    const server = await startRustServer(ctx.browser.cdpPort, {
      env: { CLAW_NATIVE_BROWSEROS_VERSION: '0.51.2.7' },
    })
    try {
      const mcp = await McpSession.connect(server.baseUrl, 'saved-forms')
      try {
        await waitUntil(async () => {
          const reply = await mcp.callTool('run', { code: 'return true' })
          return reply.structuredContent?.value === true
        }, 'native form server')
        const description = (await mcp.listTools()).find(
          (tool) => tool.name === 'run',
        )?.description
        const login = family === 'credentials'
        const method = login ? 'Credential' : 'PaymentCard'
        expect(description).toContain(`neo.${action}${method}`)
        const url = ctx.fixture(login ? '/saved-login.html' : '/checkout.html')
        const input = login
          ? "const username = 'fixture@example.test', password = 'synthetic-login-only'"
          : "const card = { number: '4111111111111111', name: 'Fixture', expiryMonth: 12, expiryYear: 2030 }"
        const seed = login
          ? 'const { credential: { credentialId } } = await neo.addCredential({ page, username, password })'
          : 'const { card: { cardId } } = await neo.addPaymentCard({ page, card })'
        const result = await runValue(
          { mcp },
          `await page.goto(${JSON.stringify(url)})
           ${input}
           ${action === 'add' ? '' : seed}
           const result = await (async () => { ${example} })()
           if (result.status === 'error') throw Error(result.error.code)
           const id = ${login ? "'credentialId'" : "'cardId'"}
           const entries = result.credentials ?? result.cards ?? []
           const safe = entries.every(entry => !('password' in entry || 'number' in entry || 'cvc' in entry))
           return { action: result.action, safe, status: result.status, source: result.source,
             matched: ${action === 'list' ? `entries.some(entry => entry[id] === ${login ? 'credentialId' : 'cardId'})` : 'true'},
             field: result.filledFields?.includes(${login ? "'password'" : "'number'"}) }`,
        )
        expect(result).toMatchObject({ action, safe: true, matched: true })
        if (action === 'fill') {
          expect(result).toMatchObject({
            status: 'filled',
            source: 'saved',
            field: true,
          })
        }
        if (action === 'add') {
          expect(result).toMatchObject({
            status: expect.stringMatching(/^(saved|unchanged)$/),
          })
        }
        await checkTrace({ server }, [
          'synthetic-login-only',
          '4111111111111111',
        ])
      } finally {
        await mcp.close()
      }
    } finally {
      await server.stop()
    }
  }
}

export const savedScenarios = new Map<string, ReturnType<typeof saved>>()
for (const family of ['credentials', 'payment_cards'] as const) {
  for (const action of ['list', 'add', 'fill'] as const) {
    savedScenarios.set(`${family}-${action}`, saved(family, action))
  }
}
