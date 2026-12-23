/** Execute the exact one-line examples returned to cached MCP callers. Only
 * fixture setup and observations belong here. The desktop ledger owns the code. */
import { expect } from 'bun:test'
import { join } from 'node:path'
import ledger from '../../../../resources/skills/browserclaw/run-coverage.json'
import { waitUntil } from '../helpers'
import { McpSession } from '../mcp-client'
import { startRustServer } from '../rust-server'
import type { CaseContext, ContractCase } from './cases'
import { annotatedScreenshot } from './cases-annotated-screenshot'
import { browserScenarios } from './cases-browser'
import { describeCategory, describeSummary } from './cases-describe-task'
import { awaitHelp, requestHelp } from './cases-help'
import { consoleHistory, readMarkdown } from './cases-page-reads'
import { pursue } from './cases-pursue'
import { outputScenarios } from './cases-read-output'
import { savedScenarios } from './cases-saved'
import { markSkillRun, saveSkill } from './cases-skills'
import { tabsFocus } from './cases-tabs-focus'
import { runSkill } from './cases-ultrafast'
import { writeFlowCases } from './cases-write-flows'
import { runValue } from './sdk-helpers'

/** Setup binds variables for the ledger example. The observation can read
 * those bindings and the example's return value as `result`. */
interface Scenario {
  fixture?: string
  prepare?: string
  observe?: string
  expected: unknown
}

const point = `
  const box = await locator.boundingBox()
  const x = box.x + box.width / 2, y = box.y + box.height / 2`
const nameField = "const locator = page.locator('#name')"
const checkbox = "const locator = page.locator('#subscribe')"
const typedValue = {
  observe: 'return await locator.inputValue()',
  expected: 'Ada',
}
const hover = {
  fixture: '/scroll.html',
  prepare: "const locator = page.locator('#hover-target')",
  observe: "return await page.locator('#tooltip').isVisible()",
  expected: true,
}
const drag = {
  fixture: '/sdk-drag.html',
  prepare:
    "const locator = page.locator('#script-source'), target = page.locator('#script-target')",
  observe: 'return await page.evaluate(() => !!window.scriptDrag.drop)',
  expected: true,
}
const delayedButton = `await page.evaluate(() => {
  const button = document.querySelector('#apply')
  button.hidden = true
  setTimeout(() => button.hidden = false, 200)
})`
const confirm = `await page.locator('#trigger-confirm').click()
  return await page.locator('#dialog-result').innerText()`

const scenarios: Record<string, Scenario> = {
  'navigate-url': {
    observe: 'return await page.title()',
    expected: 'Links fixture',
  },
  'navigate-back': {
    prepare: 'await page.goto(url)',
    observe: 'return await page.title()',
    expected: 'Form fixture',
  },
  'navigate-forward': {
    prepare: 'await page.goto(url); await page.goBack()',
    observe: 'return await page.title()',
    expected: 'Links fixture',
  },
  'navigate-reload': {
    prepare: "await page.evaluate(() => document.title = 'changed')",
    observe: 'return await page.title()',
    expected: 'Form fixture',
  },
  'snapshot-interactive': {
    expected: expect.stringContaining('button "Apply" [ref='),
  },
  'snapshot-full': {
    expected: expect.stringContaining('heading "Form fixture"'),
  },
  diff: {
    prepare: `await page.ariaSnapshot()
      await page.locator('h1').evaluate(h => h.textContent = 'Changed heading')`,
    expected: expect.stringContaining('Changed heading'),
  },
  'act-click': {
    prepare: "const locator = page.locator('#apply')",
    observe: "return await page.locator('#result').innerText()",
    expected: 'applied',
  },
  'act-click_at': {
    prepare: `const locator = page.locator('#apply');${point}`,
    observe: "return await page.locator('#result').innerText()",
    expected: 'applied',
  },
  'act-type': {
    prepare: `${nameField}; await locator.focus()`,
    ...typedValue,
  },
  'act-type_at': {
    prepare: `${nameField};${point}`,
    ...typedValue,
  },
  'act-fill': {
    prepare: nameField,
    ...typedValue,
  },
  'act-press': {
    prepare: "await page.locator('#apply').focus()",
    observe: "return await page.locator('#result').innerText()",
    expected: 'applied',
  },
  'act-hover': hover,
  'act-hover_at': { ...hover, prepare: `${hover.prepare};${point}` },
  'act-focus': {
    prepare: nameField,
    observe:
      'return await locator.evaluate(el => el === document.activeElement)',
    expected: true,
  },
  'act-check': {
    prepare: checkbox,
    observe: 'return await locator.isChecked()',
    expected: true,
  },
  'act-uncheck': {
    prepare: `${checkbox}; await locator.check()`,
    observe: 'return await locator.isChecked()',
    expected: false,
  },
  'act-select': {
    prepare: "const locator = page.locator('#color')",
    observe: 'return await locator.inputValue()',
    expected: 'blue',
  },
  'act-scroll': {
    fixture: '/scroll.html',
    observe:
      'await page.waitForFunction(() => scrollY > 0); return await page.evaluate(() => scrollY > 0)',
    expected: true,
  },
  'act-drag': drag,
  'act-drag_at': {
    ...drag,
    prepare: `${drag.prepare}; ${point}
      const end = await target.boundingBox()
      const endX = end.x + end.width / 2, endY = end.y + end.height / 2`,
  },
  'act-dialog_accept': {
    fixture: '/dialog.html',
    observe: confirm,
    expected: 'confirm:true',
  },
  'act-dialog_dismiss': {
    fixture: '/dialog.html',
    observe: confirm,
    expected: 'confirm:false',
  },
  'wait-text': {
    prepare: delayedButton,
    observe: 'return await page.getByText("Apply").isVisible()',
    expected: true,
  },
  'wait-selector': {
    prepare: delayedButton,
    observe: 'return await page.locator("#apply").isVisible()',
    expected: true,
  },
  'wait-time': {
    prepare: 'let elapsed = false; setTimeout(() => elapsed = true, 20)',
    observe: 'return elapsed',
    expected: true,
  },
  'read-text': {
    prepare: "const locator = page.locator('h1')",
    expected: 'Form fixture',
  },
  'read-links': {
    fixture: '/links.html',
    expected: expect.stringContaining('/scroll.html'),
  },
  'grep-ax': { fixture: '/links.html', expected: 'Form page' },
  'grep-content': {
    fixture: '/links.html',
    prepare: "const locator = page.locator('body')",
    expected: 'Plain paragraph',
  },
  download: {
    fixture: '/links.html',
    prepare:
      "const locator = page.getByRole('link', { name: 'Download report' })",
    expected: expect.any(String),
  },
  upload: {
    fixture: '/upload.html',
    prepare: "const locator = page.locator('#single')",
    observe: 'return await locator.evaluate(input => input.files[0].text())',
    expected: 'hello',
  },
  'screenshot-capture': {
    observe: "return result.toString('hex', 0, 8)",
    expected: '89504e470d0a1a0a',
  },
  pdf: { observe: "return result.toString('utf8', 0, 5)", expected: '%PDF-' },
  evaluate_in_page: { expected: 'Form fixture' },
  'tabs-list': {
    observe: 'return result.includes(page.url())',
    expected: true,
  },
  'tabs-new': {
    observe:
      'return result !== page.tabId && context.pages().some(p => p.tabId === result)',
    expected: true,
  },
  'tabs-close': { observe: 'return page.isClosed()', expected: true },
  run: { expected: 'Form fixture' },
  'name_session-name': {
    observe:
      'const task = await neo.task(result); await task.close(); return task.id',
    expected: expect.stringMatching(/^research-notes-/),
  },
  solve_captcha: {
    observe: 'return [result.reason, result.paidTasks]',
    expected: ['no_captcha', 0],
  },
}

// Exercise the provider gate without any real key, challenge or external request.
async function withTestKey(
  ctx: CaseContext,
  check: (session: McpSession) => Promise<void>,
) {
  const key = join(ctx.scratchDir, 'dummy-provider-key')
  await Bun.write(key, 'contract-test-only')
  const server = await startRustServer(ctx.browser.cdpPort, {
    env: {
      BROWSEROS_CAPSOLVER_API_KEY_FILE: key,
      BROWSEROS_CAPSOLVER_API_URL: 'http://127.0.0.1:9',
      BROWSEROS_2CAPTCHA_API_KEY_FILE: '',
    },
  })
  try {
    const mcp = await McpSession.connect(server.baseUrl, 'coverage-key')
    try {
      await waitUntil(
        async () =>
          !(await mcp.callTool('run', { code: 'return true' })).isError,
        'keyed SDK startup',
      )
      await check(mcp)
    } finally {
      await mcp.close()
    }
  } finally {
    await server.stop()
  }
}

const guide = Bun.file(
  join(import.meta.dir, '../../../../resources/skills/browserclaw/SKILL.md'),
)

function protocolName(text: string) {
  // Check all matches so a file upload's Buffer.from cannot mask a later command.
  const protocol =
    /\b(?:neo\.cdp|(?:Browser|History|Target)\.\w+|[A-Z]\w*\.[a-z]\w*)\b/g
  return text.match(protocol)?.find((name) => name !== 'Buffer.from')
}

export const coverageCases: ContractCase[] = [
  ...writeFlowCases,
  {
    name: 'coverage: desktop discovery never teaches protocol commands',
    async run({ mcp }) {
      const discovery = [
        JSON.stringify(await mcp.listTools()),
        mcp.instructions,
        await guide.text(),
        JSON.stringify(ledger),
      ].join('\n')
      expect(protocolName(discovery)).toBeUndefined()
      expect(
        protocolName(
          "neo.createTabGroup({ pages: [page] }); neo.activeTab(); Buffer.from('ok')",
        ),
      ).toBeUndefined()
      expect(protocolName('await neo.cdp()')).toBe('neo.cdp')
      const { default: protocol } = await import(
        '../../../../crates/browseros-cdp/protocol/protocol.json'
      )
      for (const { domain, commands } of protocol.domains) {
        for (const { name } of commands) {
          const command = `${domain}.${name}`
          expect(protocolName(`Buffer.from('ok'); use \`${command}\``)).toBe(
            command,
          )
        }
      }
    },
  },
]

const hostScenarios = new Map([
  ...browserScenarios,
  ['tabs-focus', tabsFocus],
  ['name_session-category', describeCategory],
  ['name_session-summary', describeSummary],
  ['screenshot-annotate', annotatedScreenshot],
  ['read-markdown', readMarkdown],
  ['read-console', consoleHistory],
  ...savedScenarios,
  ...outputScenarios,
  ['request_human_help', requestHelp],
  ['await_human_help', awaitHelp],
  ['pursue', pursue],
  ['save_skill', saveSkill],
  ['mark_skill_run', markSkillRun],
  ['run_skill', runSkill],
])

for (const [tool, rows] of Object.entries(ledger)) {
  for (const row of rows) {
    if (
      !['playwright', 'built-in', 'host-method', 'policy'].includes(
        row.status,
      ) ||
      (row.status === 'policy' && !('reason' in row && row.reason?.trim())) ||
      !row.snippet ||
      !row.method ||
      !row.example
    ) {
      throw new Error(`Incomplete run coverage for ${tool}.${row.action}`)
    }
    const { snippet, method, example } = row
    const host = hostScenarios.get(snippet)
    if (host) {
      coverageCases.push({
        name: `coverage: ${tool} ${row.action} via ${method}`,
        run: (ctx) => host(ctx, example),
      })
      continue
    }
    const scenario = scenarios[snippet]
    if (!Object.hasOwn(scenarios, snippet) || !scenario) {
      throw new Error(
        `Missing run scenario for ${tool}.${row.action} (${snippet})`,
      )
    }
    coverageCases.push({
      name: `coverage: ${tool} ${row.action} via ${method}`,
      async run(ctx) {
        const check = async (mcp: McpSession) => {
          const run = (await mcp.listTools()).find(
            (tool) => tool.name === 'run',
          )
          const instructions = [
            run?.description,
            mcp.instructions,
            await guide.text(),
          ].join('\n')
          expect(instructions).toContain(method)
          const value = await runValue(
            { mcp },
            `
            const url = ${JSON.stringify(ctx.fixture('/links.html'))}
            await page.goto(${JSON.stringify(ctx.fixture(scenario.fixture ?? '/form.html'))})
            ${scenario.prepare ?? ''}
            const result = await (async () => { ${example} })()
            ${scenario.observe ?? 'return result'}`,
          )
          expect(value).toEqual(scenario.expected)
          if (snippet === 'download' && typeof value === 'string') {
            expect(await Bun.file(value).text()).toBe(
              'fixture report contents\n',
            )
          }
        }
        if (tool === 'solve_captcha') return withTestKey(ctx, check)
        await check(ctx.mcp)
      },
    })
  }
}
