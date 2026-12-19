import assert from 'node:assert/strict'
import { mkdtemp, readdir, readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { apiGet, expectError, waitUntil } from '../helpers'
import type { CaseContext, ContractCase } from './cases'
import { handBack, openRequest } from './cases-help'
import { skillServer } from './cases-skills'
import { checkPrivateData, localSourceScan } from './journal-source'

const safe = 'return await page.title()'

async function privacy(ctx: CaseContext, enabled: boolean) {
  const root = await mkdtemp(join(ctx.scratchDir, 'journal-'))
  const visit = skillServer(ctx, root, enabled)
  const completed: Array<string | null> = []
  let owner: string
  const markers: string[] = Array.from({ length: 5 }, () => crypto.randomUUID())
  const [typed, runtime, returned, details, note] = markers
  const pin = 1000 + Math.floor(Math.random() * 9000)
  const text = `Shelf${crypto.randomUUID().slice(0, 4)}`
  const path = `doc${crypto.randomUUID().slice(0, 4)}`
  // Match the PIN in its source context. Four digits alone can occur in timestamps.
  markers.push(`return ${pin}`, text, path)

  async function inspect(requireWal = false, canRetry = true): Promise<void> {
    const scan = await localSourceScan(root, owner, completed, markers)
    const files = await readdir(root, { recursive: true, withFileTypes: true })
    const nonempty = new Set<string>()
    let journals = 0
    for (const file of files) {
      if (!file.isFile()) continue
      let bytes: Buffer
      try {
        bytes = await readFile(join(file.parentPath, file.name))
      } catch (error) {
        if (
          canRetry &&
          error instanceof Error &&
          'code' in error &&
          error.code === 'ENOENT' &&
          file.parentPath === join(root, 'harness-integrations') &&
          /^\.tmp[A-Za-z0-9]{6}$/.test(file.name)
        ) {
          // The writer can rename this file to skills.json after readdir.
          return inspect(requireWal, false)
        }
        throw error
      }
      scan(join(file.parentPath, file.name), bytes)
      if (file.parentPath === join(root, 'claw-sdk') && bytes.length > 0) {
        nonempty.add(file.name)
      }
      if (file.parentPath !== join(root, 'journal')) continue
      journals++
      const entries = bytes
        .toString()
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line))
      assert(
        entries.length === 1 && entries[0].code === safe,
        'Only the safe script belongs in this journal',
      )
      assert(!entries[0].value && !entries[0].logs && !entries[0].error)
    }
    assert(nonempty.has('trace.db'), 'Missing trace database')
    if (requireWal) assert(nonempty.has('trace.db-wal'), 'Missing live WAL')
    assert(journals === Number(enabled), 'Unexpected number of journals')
  }

  await visit('playwright', async (mcp, server) => {
    assert(mcp.sessionId)
    owner = mcp.sessionId
    type DispatchOptions = { timeout?: number; source?: 'stored' | 'absent' }
    // Audit rows are queued on completion. A run during a pending help request
    // finishes before that request, even though its script was submitted later.
    const dispatch = async (
      code: string,
      { timeout, source = 'stored' }: DispatchOptions = {},
    ) => {
      const reply = await mcp.callTool('run', { code, timeout })
      completed.push(source === 'absent' ? null : code)
      return reply
    }
    const run = async (code: string, options?: DispatchOptions) => {
      const reply = await dispatch(code, options)
      assert(!reply.isError, 'Private fixture script failed')
      checkPrivateData(server.logTail(), markers)
      return reply.structuredContent?.value
    }
    if (!enabled) {
      const refused = await dispatch(
        "return await neo.runSkill({ name: 'unavailable' })",
      )
      assert(refused.isError, 'Ultrafast is off')
    }
    const url = ctx.fixture('/form.html')
    // The password setup is ineligible even for the private desktop copy.
    await run(
      `await page.goto(${JSON.stringify(url)})
      await page.evaluate(() => {
        document.body.innerHTML = '<input type="password" id="field" aria-label="Private">'
        document.title = '${returned}'
      })`,
      { source: 'absent' },
    )
    assert((await run(safe)) === returned)
    assert((await run(`return ${pin}`)) === pin)
    assert((await run(`return await page.getByText('${text}').count()`)) === 0)
    assert(
      (await run(
        `return await page.getByRole('button', { name: '${text}' }).count()`,
      )) === 0,
    )
    assert(
      (await run(
        `if (false) await page.goto('${ctx.fixture(`/${path}`)}'); return await page.title()`,
      )) === returned,
    )
    await inspect(true)
    assert((await run(`return '${returned}'`)) === returned)
    assert(
      (await run(
        `await page.fill('#field', '${typed}'); return (await page.locator('#field').inputValue()).length`,
      )) === typed.length,
    )
    const build = `String.fromCharCode(${Array.from(runtime, (ch) => ch.charCodeAt(0))})`
    for (const action of [
      'await field.fill(value)',
      'await field.pressSequentially(value)',
      'await field.type(value)',
      'await page.keyboard.type(value)',
      'await page.keyboard.insertText(value)',
      "await field['fi' + 'll'](value)",
    ]) {
      assert(
        (await run(`
        const field = page.getByLabel('Private')
        await field.fill('')
        const value = ${build}
        ${action}
        return (await field.inputValue()).length
      `)) === runtime.length,
      )
    }
    assert(
      (await run("return await page.getByLabel('Private').inputValue()")) ===
        runtime,
    )
    const failed = await dispatch(
      'const value = await page.title(); console.log(value); throw new Error(value)',
    )
    assert(failed.isError, 'The private diagnostic fixture must fail')
    checkPrivateData(server.logTail(), markers)
    const ask = `return await neo.requestHelp({page, reason: 'Sign in', details: '${details}'})`
    const pending = run(ask)
    const api = `/api/v1/sessions/${mcp.sessionId}`
    await waitUntil(async () => {
      const response = await apiGet(server, '/api/v1/sessions?status=live')
      return (await response.text()).includes(details)
    }, 'help is open')
    if (enabled) {
      const held = await run(
        `try { await neo.runSkill({ name: 'held' }) } catch (e) { return e.message.includes('control') }`,
      )
      assert(held === true, 'A person owns the page during help')
    }
    const first = await openRequest(server, mcp)
    assert(first)
    await handBack(mcp, note)
    assert(
      isDeepStrictEqual(await pending, {
        requestId: first.id,
        status: 'resolved',
        note,
      }),
      'The current help call must receive the matching note',
    )
    if (enabled) {
      const interrupted = await dispatch(ask, { timeout: 3000 })
      assert(expectError(interrupted).includes('run_timeout'))
      const next = await openRequest(server, mcp)
      assert(next && next.id !== first.id)
      const later = crypto.randomUUID()
      markers.push(later)
      await handBack(mcp, later)
      const reply = await run(
        `return await neo.awaitHelp(${JSON.stringify(next.id)})`,
      )
      assert(
        isDeepStrictEqual(reply, {
          requestId: next.id,
          status: 'resolved',
          note: later,
        }),
        'The later run must receive only its own hand-back note',
      )
    }
    const audit = await apiGet(server, api)
    assert(audit.ok)
    checkPrivateData(await audit.text(), markers)
    await inspect(true)
  })
  await inspect()
  await visit('playwright', () => inspect())
  await inspect()
}

export const journalCases: ContractCase[] = [true, false].map((enabled) => ({
  name: `journal: private data absent across restart with Ultrafast ${enabled ? 'on' : 'off'}`,
  run: (ctx) => privacy(ctx, enabled),
}))
