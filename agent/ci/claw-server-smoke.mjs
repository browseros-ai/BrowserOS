// Node 22+. Pass the claw-server binary and BrowserOS neo executable, in that order.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import {
  access,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { setTimeout as sleep } from 'node:timers/promises'

const server = resolve(process.argv[2])
const browser = resolve(process.argv[3])
// Keep this browser's DevTools endpoint, downloads and trace in a private
// profile and home, separate from the installed user's browser.
const root = await mkdtemp(join(tmpdir(), 'neo-smoke-'))
const profile = join(root, 'profile')
const home = join(root, 'home')
const screenshot = join(root, 'shot.png')
const saved = join(home, 'Downloads', 'saved.txt')
const config = join(root, 'sidecar.json')
const title = `Embedded Neo on ${process.platform}`

const legacyTools = [
  'act',
  'await_human_help',
  'diff',
  'download',
  'evaluate_in_page',
  'grep',
  'history',
  'mark_skill_run',
  'name_session',
  'navigate',
  'pdf',
  'read',
  'read_output',
  'request_human_help',
  'run',
  'save_skill',
  'screenshot',
  'snapshot',
  'tab_groups',
  'tabs',
  'upload',
  'wait',
  'windows',
]

const env = {
  ...Object.fromEntries(
    Object.entries(process.env).filter(([name]) =>
      ['PATH', 'SYSTEMROOT', 'WINDIR'].includes(name.toUpperCase()),
    ),
  ),
  HOME: home,
  USERPROFILE: home,
  CFFIXED_USER_HOME: home,
  APPDATA: join(home, 'Roaming'),
  LOCALAPPDATA: join(home, 'Local'),
  XDG_CONFIG_HOME: join(home, '.config'),
  TMP: root,
  TEMP: root,
  TMPDIR: root,
  CLAW_PROFILE_DIR: profile,
  BROWSERCLAW_DIR: join(root, 'state'),
  BROWSEROS_DIR: join(root, 'browseros'),
  CLAW_ANALYTICS_ENABLED: 'false',
}

async function checkFiles(run) {
  await writeFile(screenshot, 'old')
  await writeFile(saved, 'old')
  const code = `await page.screenshot({ path: ${JSON.stringify(screenshot)} })
    const waiting = page.waitForEvent('download', { timeout: 10000 })
    await page.locator('a').click()
    const download = await waiting
    await download.saveAs(${JSON.stringify(saved)})
    await page.locator('input').setInputFiles(${JSON.stringify(saved)})
    return await page.locator('input').evaluate(el => el.files[0].text())`
  assert.equal(await run(code), 'sample')
  assert.equal(await readFile(saved, 'utf8'), 'sample')
  assert.equal(
    (await readFile(screenshot)).toString('hex', 0, 8),
    '89504e470d0a1a0a',
  )
  const store = join(env.BROWSERCLAW_DIR, 'claw-sdk')
  await access(join(store, 'trace.db'))
  const outputs = join(store, 'outputs')
  const entries = await readdir(outputs, {
    recursive: true,
    withFileTypes: true,
  }).catch((error) => {
    if (error.code !== 'ENOENT' || error.path !== outputs) throw error
    return []
  })
  assert.deepEqual(
    entries.filter((entry) => !entry.isDirectory()),
    [],
    'Metadata-only desktop traces must not retain download or blob files',
  )
  console.log('Screenshot, download and upload passed with no retained copy')
  if (process.platform !== 'win32') return

  // Inspect the files before shutdown, while SQLite still has its journals open.
  execFileSync(
    'pwsh',
    [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      `
    $ErrorActionPreference = 'Stop'
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $store = 'state/claw-sdk'
    $files = @(Get-Item shot.png, home/Downloads/saved.txt)
    $files += Get-ChildItem $store -File -Recurse -Force
    foreach ($file in $files) {
      $acl = Get-Acl -LiteralPath $file.FullName
      $rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
      if ($rules.Count -ne 1 -or $rules[0].IdentityReference -ne $user -or
          $rules[0].AccessControlType -ne 'Allow') {
        throw "Expected a user-only ACL on $file"
      }
    }
    Write-Output "Verified user-only ACLs on $($files.Count) files"
  `,
    ],
    { cwd: root, stdio: 'inherit' },
  )
}

// If EOF or Browser.close leaves a child running, terminate only that child.
function waitForExit(child, exit, timeout) {
  const timer = setTimeout(() => child.kill('SIGKILL'), timeout)
  return exit.finally(() => clearTimeout(timer))
}

async function checkTools(flag, url) {
  const child = spawn(server, ['--stdio', '--config', config], {
    cwd: root,
    env: flag === undefined ? env : { ...env, CLAW_PLAYWRIGHT_RUN: flag },
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 90_000,
    killSignal: 'SIGKILL',
  })
  await once(child, 'spawn')
  const exit = once(child, 'exit')
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  // One request is in flight at a time. Notifications can precede its reply,
  // so consume lines until the server echoes that request's ID.
  let next = 0
  async function request(method, params) {
    const id = ++next
    child.stdin.write(
      `${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`,
    )
    while (true) {
      const line = await lines.next()
      assert(!line.done, `claw-server closed stdio during ${method}`)
      const message = JSON.parse(line.value)
      if (message.id !== id) continue
      assert(!message.error, JSON.stringify(message.error))
      return message.result
    }
  }
  async function call(name, args) {
    for (let attempt = 0; attempt < 100; attempt++) {
      const result = await request('tools/call', { name, arguments: args })
      const text = result.content
        .filter((item) => item.type === 'text')
        .map((item) => item.text)
        .join('\n')
      if (!result.isError) return text
      assert(
        text.startsWith('no link to the browser yet') ||
          text.startsWith('run is unavailable: browser is not connected'),
        text,
      )
      await sleep(200)
    }
    throw new Error(`${name} never connected to BrowserOS`)
  }
  async function run(code) {
    const text = await call('run', { code })
    return JSON.parse(text.split('\n', 1)[0])
  }
  try {
    await request('initialize', {
      protocolVersion: '2025-03-26',
      clientInfo: { name: 'neo-smoke', version: '1' },
      capabilities: {},
    })
    child.stdin.write(
      '{"jsonrpc":"2.0","method":"notifications/initialized"}\n',
    )
    const { tools } = await request('tools/list', {})
    const names = tools.map((tool) => tool.name)
    console.log(`CLAW_PLAYWRIGHT_RUN=${flag} tools/list`, names)
    if (flag === '0') {
      assert.deepEqual(names.sort(), legacyTools)
      const page = await call('tabs', { action: 'new', url })
      assert.match(page, /\[Page \d+ snapshot\]/)
      assert(page.includes('Download smoke sample'), page)
      console.log('Legacy tabs opened the local page and returned its snapshot')
      return
    }
    assert.deepEqual(names, ['run'])
    assert.match(tools[0].description, /Playwright/)
    assert.match(tools[0].description, /neo\.awaitHelp\(/)
    const code = `await page.goto(${JSON.stringify(url)}); return await page.title()`
    assert.equal(await run(code), title)
    console.log('run returned', title)
    const help = await run("return await neo.awaitHelp('no-open-request')")
    assert.deepEqual(help, {
      requestId: 'no-open-request',
      status: 'timed_out',
    })
    console.log('neo.awaitHelp confirmed there was no open request')
    await checkFiles(run)
  } finally {
    child.stdin.end()
    const [status] = await waitForExit(child, exit, 10_000)
    assert.equal(status, 0, 'claw-server shutdown')
  }
}

const fixture = createServer((req, res) => {
  if (req.url === '/report') {
    res.setHeader('Content-Disposition', 'attachment; filename="report.txt"')
    res.end('sample')
    return
  }
  res.setHeader('Content-Type', 'text/html')
  res.end(
    `<title>${title}</title><a href="/report" download>Download smoke sample</a><input type="file">`,
  )
})

try {
  await mkdir(join(profile, 'Default'), { recursive: true })
  const downloads = join(home, 'Downloads')
  await mkdir(downloads, { recursive: true })
  await mkdir(join(root, 'resources'))
  await writeFile(
    join(profile, 'Default', 'Preferences'),
    JSON.stringify({
      download: { default_directory: downloads, prompt_for_download: false },
    }),
  )
  fixture.listen(0, '127.0.0.1')
  await once(fixture, 'listening')
  const url = `http://127.0.0.1:${fixture.address().port}/`
  const child = spawn(
    browser,
    [
      '--headless=new',
      '--disable-browseros-server',
      '--disable-browseros-server-updater',
      '--disable-browseros-extensions',
      '--no-first-run',
      '--no-default-browser-check',
      '--use-mock-keychain',
      '--remote-debugging-port=0',
      `--user-data-dir=${profile}`,
      'about:blank',
    ],
    { cwd: root, env, stdio: 'ignore' },
  )
  await once(child, 'spawn')
  const exit = once(child, 'exit')
  let endpoint
  try {
    const deadline = Date.now() + 30_000
    while (!endpoint) {
      assert.equal(child.exitCode, null, 'BrowserOS exited during startup')
      assert(
        Date.now() < deadline,
        'BrowserOS did not publish DevToolsActivePort',
      )
      await sleep(100)
      const contents = await readFile(
        join(profile, 'DevToolsActivePort'),
        'utf8',
      ).catch((error) => {
        if (error.code === 'ENOENT') return ''
        // Windows can lock the file while Chromium writes the endpoint.
        if (
          process.platform === 'win32' &&
          error.code === 'EBUSY' &&
          error.syscall === 'open'
        ) {
          return ''
        }
        throw error
      })
      const [port, path] = contents.split(/\r?\n/)
      if (!path) continue
      endpoint = `ws://127.0.0.1:${port}${path}`
      await writeFile(
        config,
        JSON.stringify({
          ports: { cdp: Number(port) },
          flags: { devMode: true },
        }),
      )
    }
    await checkTools('0', url)
    await assert.rejects(
      access(join(env.BROWSERCLAW_DIR, 'claw-sdk', 'trace.db')),
      { code: 'ENOENT' },
    )
    await checkTools(undefined, url)
  } finally {
    if (endpoint && child.exitCode === null) {
      const socket = new WebSocket(endpoint)
      socket.onopen = () => socket.send('{"id":1,"method":"Browser.close"}')
    }
    await waitForExit(child, exit, 5000)
  }
} finally {
  fixture.close()
  await rm(root, { recursive: true, force: true, maxRetries: 8 })
}
