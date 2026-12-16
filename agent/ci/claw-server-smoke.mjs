// Node 22+. Pass the claw-server binary and BrowserOS neo executable, in that order.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import {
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
const root = await mkdtemp(join(tmpdir(), 'neo-smoke-'))
const profile = join(root, 'profile')
const home = join(root, 'home')
const screenshot = join(root, 'shot.png')
const saved = join(home, 'Downloads', 'saved.txt')
const config = join(root, 'sidecar.json')
const title = `Embedded Neo on ${process.platform}`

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

async function checkFiles(request) {
  await writeFile(screenshot, 'old')
  await writeFile(saved, 'old')
  const code = `await page.screenshot({ path: ${JSON.stringify(screenshot)} })
    const waiting = page.waitForEvent('download', { timeout: 10000 })
    await page.locator('a').click()
    const download = await waiting
    await download.saveAs(${JSON.stringify(saved)})
    await page.locator('input').setInputFiles(${JSON.stringify(saved)})
    return await page.locator('input').evaluate(el => el.files[0].text())`
  const result = await request('tools/call', {
    name: 'run',
    arguments: { code },
  })
  assert(!result.isError, JSON.stringify(result.content))
  assert.equal(JSON.parse(result.content[0].text.split('\n')[0]), 'sample')
  assert.equal(await readFile(saved, 'utf8'), 'sample')
  assert.equal(
    (await readFile(screenshot)).toString('hex', 0, 8),
    '89504e470d0a1a0a',
  )
  const outputs = join(env.BROWSERCLAW_DIR, 'claw-sdk', 'outputs')
  const files = await readdir(outputs, { recursive: true })
  const copy = files.find((name) => name.endsWith(join('downloads', '0')))
  assert(copy, 'missing retained download')
  assert.equal(await readFile(join(outputs, copy), 'utf8'), 'sample')
  console.log('Screenshot, download and upload passed')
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
    if (!(Test-Path "$store/trace.db")) { throw 'Missing trace' }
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

async function checkTools(flag, url) {
  const child = spawn(server, ['--stdio', '--config', config], {
    cwd: root,
    env: { ...env, CLAW_PLAYWRIGHT_RUN: flag },
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 90_000,
    killSignal: 'SIGKILL',
  })
  await once(child, 'spawn')
  const exit = once(child, 'exit')
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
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
      assert(names.includes('run'))
      assert(names.includes('navigate') && names.includes('snapshot'))
      return
    }
    assert.deepEqual(names, ['run'])
    assert.match(tools[0].description, /Playwright/)
    assert.match(tools[0].description, /neo\.awaitHelp\(/)
    const code = `await page.goto(${JSON.stringify(url)}); return await page.title()`
    for (let attempt = 0; attempt < 100; attempt++) {
      const result = await request('tools/call', {
        name: 'run',
        arguments: { code },
      })
      const text = result.content[0].text
      if (
        result.isError &&
        text.startsWith('run is unavailable: browser is not connected')
      ) {
        await sleep(200)
        continue
      }
      assert(!result.isError, text)
      assert.equal(JSON.parse(text.split('\n')[0]), title)
      console.log('run returned', title)
      const help = await request('tools/call', {
        name: 'run',
        arguments: { code: "return await neo.awaitHelp('no-open-request')" },
      })
      assert(!help.isError, JSON.stringify(help.content))
      assert.deepEqual(JSON.parse(help.content[0].text.split('\n')[0]), {
        requestId: 'no-open-request',
        status: 'timed_out',
      })
      console.log('neo.awaitHelp confirmed there was no open request')
      await checkFiles(request)
      return
    }
    throw new Error('The embedded SDK never connected to BrowserOS')
  } finally {
    child.stdin.end()
    const timer = setTimeout(() => child.kill('SIGKILL'), 10_000)
    const [status] = await exit
    clearTimeout(timer)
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
    `<title>${title}</title><a href="/report" download>Download</a><input type="file">`,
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
        if (error.code !== 'ENOENT') throw error
        return ''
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
    await checkTools('1', url)
  } finally {
    const timer = setTimeout(() => child.kill('SIGKILL'), 5000)
    if (endpoint && child.exitCode === null) {
      const socket = new WebSocket(endpoint)
      socket.onopen = () => socket.send('{"id":1,"method":"Browser.close"}')
    }
    await exit
    clearTimeout(timer)
  }
} finally {
  fixture.close()
  await rm(root, { recursive: true, force: true, maxRetries: 8 })
}
