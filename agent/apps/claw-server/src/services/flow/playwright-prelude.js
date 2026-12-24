// Runs inside one SDK script. The host owns the one-way write barrier and
// checks that the SDK actually refused a write before accepting verification.
async function _runPlaywrightFlow(
  { page, context, neo, setTimeout, clearTimeout, console },
  options,
) {
  const started = Date.now()
  const deadline = started + options.deadlineMs
  const live = options.mode === 'live'
  const beginReadOnly = neo.beginReadOnly?.bind(neo)
  const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor

  class HandBack {
    constructor(kind, data = {}) {
      this.kind = kind
      this.data = data
    }
  }

  function handBack(kind, data) {
    throw new HandBack(String(kind), data)
  }

  async function firstOf(...strategies) {
    for (const strategy of strategies) {
      try {
        const value = await strategy()
        if (value !== undefined && value !== null && value !== false)
          return value
      } catch (error) {
        if (
          error instanceof HandBack ||
          error?.code === 'owner_has_control' ||
          error?.code === 'read_only_run' ||
          error?.code === 'stopped'
        )
          throw error
      }
    }
    return null
  }

  const done = []
  const state = {}
  let step
  let workingPage
  let committed = false
  let dry
  let held = false
  function compile() {
    // Compile the wrapper only. Even an expression that constructs a step
    // function must wait until that step starts, after any write barrier.
    for (step of options.steps) {
      try {
        step.fn = new AsyncFunction(
          'ctx',
          'setTimeout',
          'clearTimeout',
          'console',
          `const { page, context, neo } = ctx; return (${step.src}\n)(ctx)`,
        )
      } catch (error) {
        handBack('syntax', { message: String(error) })
      }
    }
  }

  const normalize = (text) => text.trim().replace(/\s+/g, ' ').toLowerCase()
  const container =
    'self::li or self::tr or self::article or self::fieldset or self::form or self::dialog or @role="listitem" or @role="row" or @role="article" or @role="group" or @role="form" or @role="dialog" or @role="alertdialog"'
  const itemSelector = `xpath=ancestor-or-self::*[${container}][1]`

  // Use handle reads throughout so verification can run under the write barrier.
  async function itemText(element, item) {
    if (item) return item.innerText()
    if (await element.getAttribute('aria-labelledby')) {
      const labels = await element.$$('xpath=id(@aria-labelledby)')
      if (labels.length)
        return (
          await Promise.all(labels.map((label) => label.innerText()))
        ).join(' ')
    }
    return (
      (await element.getAttribute('aria-label')) ||
      (await element.innerText()) ||
      (await element.getAttribute('alt')) ||
      ((await element.$(
        'xpath=self::input[@type="submit" or @type="button" or @type="reset"]',
      )) &&
        (await element.getAttribute('value'))) ||
      (await element.getAttribute('title')) ||
      ''
    )
  }

  // A sibling may be a sold-out item without any controls. Use the
  // selected branch's own text unless it is a cell or a checkout action
  // whose only sibling is the item list.
  async function branchText(node, element) {
    const peers = 'preceding-sibling::* | following-sibling::*'
    const canWiden = `xpath=self::*[self::td or self::th or @role="cell" or @role="gridcell" or not(${peers})]`
    if (await node.$(canWiden)) return null
    const local = normalize(await node.innerText())
    const besideList = `xpath=self::*[count(${peers})=1 and (${peers})[self::ul or self::ol or @role="list"]]`
    if (
      local === normalize(await element.innerText()) &&
      (await node.$(besideList))
    )
      return null
    return local
  }

  // Each sibling on the path to the item is a disjoint subtree. Compare
  // those branches by role, even when every button has the same label.
  async function ambiguousItem(element, identity) {
    const roles = {
      button:
        'self::button or self::input[@type="button" or @type="submit" or @type="image" or @type="reset"]',
      link: '(self::a or self::area) and @href',
      checkbox: 'self::input[@type="checkbox"]',
      radio: 'self::input[@type="radio"]',
      textbox: 'self::textarea or self::input[not(@type) or @type="text"]',
      combobox: 'self::select',
    }
    const explicit = (await element.getAttribute('role'))
      ?.trim()
      .split(/\s+/)[0]
    let role = explicit
    if (!role) {
      for (const [name, predicate] of Object.entries(roles)) {
        if (await element.$(`xpath=self::*[${predicate}]`)) {
          role = name
          break
        }
      }
    }
    // An unclassified clickable element still competes with other controls.
    const native = Object.hasOwn(roles, role) ? roles[role] : 'false()'
    const control =
      role && /^[a-z]+$/.test(role)
        ? `@role="${role}" or (${native})`
        : '@role or self::button or self::input or self::a or self::select or self::textarea'
    const branch = `*[descendant-or-self::*[${control}]]`
    const siblings = `xpath=preceding-sibling::${branch} | following-sibling::${branch}`
    let node = element
    let rowProven = false
    while (node) {
      if (await node.$(`xpath=self::*[${container}]`)) return false
      if (node !== element && !rowProven) {
        const row = await branchText(node, element)
        if (row !== null) {
          if (!identity.every((part) => row.includes(part))) return true
          rowProven = true
        }
      }
      for (const other of await node.$$(siblings)) {
        const text = normalize(await other.innerText())
        const includes = (part) => text.includes(part)
        if (rowProven ? identity.every(includes) : identity.some(includes))
          return true
      }
      node = await node.$('xpath=..')
    }
    return true
  }

  // The author chooses a locator. Only the runner gets the underlying handle
  // and performs the click, after the step has returned without handing back.
  async function runCommit(fn, ctx) {
    const targets = new WeakMap()
    const selectors = new Set([
      'locator',
      'frameLocator',
      'getByRole',
      'getByText',
      'getByLabel',
      'getByPlaceholder',
      'getByAltText',
      'getByTitle',
      'getByTestId',
      'filter',
      'and',
      'or',
      'nth',
      'first',
      'last',
    ])
    const reads = new Set([
      'count',
      'getAttribute',
      'isVisible',
      'isHidden',
      'isEnabled',
      'isDisabled',
      'isChecked',
      'innerText',
      'textContent',
      'inputValue',
      'allTextContents',
      'allInnerTexts',
      'url',
      'title',
      'ariaSnapshot',
    ])
    const invalid = () =>
      handBack('commit_required', {
        message:
          'The commit step must write only through await commit(locator, { identifiedBy }).',
      })
    // Keep raw page and locator methods out of the author's commit step,
    // including locators passed in from preparation through state.
    function selection(value) {
      if (!value || typeof value !== 'object') return value
      const proxy = new Proxy(Object.create(null), {
        get(_, key) {
          if (key === 'then') return undefined
          if (String(key).startsWith('_')) return invalid
          if (typeof value[key] !== 'function') return selection(value[key])
          if (selectors.has(key))
            return (...args) => {
              const mapped = args.map((arg) => targets.get(arg) ?? arg)
              // Locator options are data, but `has` and `hasNot` contain
              // locators too. Copy just that object and unwrap those two
              // one level deep; never hand the author's proxy to the SDK.
              const index = key === 'filter' ? 0 : key === 'locator' ? 1 : -1
              const options = mapped[index]
              if (options && typeof options === 'object') {
                const copy = { ...options }
                for (const nested of ['has', 'hasNot']) {
                  if (copy[nested] !== undefined) {
                    const raw = targets.get(copy[nested])
                    if (!raw) return invalid()
                    copy[nested] = raw
                  }
                }
                mapped[index] = copy
              }
              return selection(value[key](...mapped))
            }
          if (reads.has(key)) return (...args) => value[key](...args)
          return invalid
        },
      })
      targets.set(proxy, value)
      return proxy
    }

    let target
    let identity
    function commit(locator, { identifiedBy } = {}) {
      if (target) invalid()
      const raw = targets.get(locator)
      if (!raw || typeof raw.elementHandles !== 'function') invalid()
      if (
        !Array.isArray(identifiedBy) ||
        !identifiedBy.length ||
        Array.from(identifiedBy).some(
          (s) => typeof s !== 'string' || !normalize(s),
        )
      )
        handBack('target_mismatch', {
          message: 'identifiedBy needs non-empty strings naming this item.',
        })
      identity = identifiedBy.map(normalize)
      target = raw
    }
    let output
    try {
      output = await fn(
        {
          page: selection(ctx.page),
          state: selection(state),
          inputs: options.inputs,
          handBack,
          firstOf,
          commit,
        },
        setTimeout,
        clearTimeout,
        console,
      )
    } catch (error) {
      // Only the runner's own click below can establish a dry run.
      if (error?.code === 'read_only_run') invalid()
      throw error
    }
    if (!target) invalid()

    const matches = await target.elementHandles()
    if (matches.length !== 1)
      handBack('target_ambiguous', {
        message: 'commit() needs exactly one matching control.',
      })
    const element = matches[0]
    const item = await element.$(itemSelector)
    const text = normalize(await itemText(element, item))
    if (!identity.every((part) => text.includes(part)))
      handBack('target_mismatch', {
        message: 'The item containing the control does not match identifiedBy.',
      })
    if (item && (await ambiguousItem(element, identity)))
      handBack('target_ambiguous', {
        message: 'The selected control cannot be tied to one matching item.',
      })
    if (Date.now() >= deadline) handBack('time_cap')
    if (live) committed = 'unknown'
    try {
      await element.click()
    } catch (error) {
      if (error?.delivery === 'not_sent') {
        committed = false
        if (!live && error.code === 'read_only_run') {
          dry = { identifiedBy: identity }
          return
        }
      }
      throw error
    }
    if (!live)
      handBack('commit_required', {
        message: 'The SDK did not refuse the commit() click.',
      })
    return output
  }

  async function runStep(fn, ctx) {
    const remaining = deadline - Date.now()
    if (remaining <= 0) handBack('time_cap')
    let timer
    try {
      const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(new HandBack('time_cap')), remaining)
      })
      return await Promise.race([
        fn(ctx, setTimeout, clearTimeout, console),
        timeout,
      ])
    } finally {
      clearTimeout(timer)
    }
  }

  async function run() {
    // Open the replay tab before any step. The host tracks this first open
    // and closes it after the run, including on cancellation or a write refusal.
    step = options.steps[0]
    workingPage = options.mode === 'triage' ? await context.newPage() : page
    const ctx = {
      page: workingPage,
      context,
      neo,
      inputs: options.inputs,
      state,
      handBack,
      firstOf,
    }
    let output
    for (step of options.steps) {
      if (options.stopAfter != null && step.n > options.stopAfter)
        return { status: 'reached', done }
      const before = Date.now()
      if (step.commit && !live) await beginReadOnly()
      if (options.mode === 'confirm') {
        output = await runStep(step.fn, {
          page,
          context,
          inputs: options.inputs,
        })
      } else if (step.commit) {
        output = await runStep(() => runCommit(step.fn, ctx), ctx)
        if (dry) {
          done.push({ n: step.n, ms: Date.now() - before, dryRun: true })
          return {
            status: 'verified_to_commit',
            dry,
            done,
            durationMs: Date.now() - started,
          }
        }
      } else {
        output = await runStep(step.fn, ctx)
      }
      done.push({ n: step.n, ms: Date.now() - before })
    }
    return {
      status: committed === 'unknown' ? 'submitted' : 'done',
      output: output ?? null,
      done,
      durationMs: Date.now() - started,
    }
  }

  async function handOver(error) {
    held =
      error?.code === 'owner_has_control' || error?.kind === 'owner_has_control'
    const packet = {
      status: 'needs_agent',
      step: step?.n,
      kind: error instanceof HandBack ? error.kind : 'exception',
      data: error instanceof HandBack ? error.data : { message: String(error) },
      committed,
      done,
    }
    if (!held && workingPage) {
      const current = state.page ?? workingPage
      try {
        if (current.tabId != null && !current.isClosed()) {
          packet.page = { pageId: current.tabId, url: current.url() }
          if (packet.kind !== 'time_cap') {
            packet.page.title = await current.title()
            packet.view = (await current.ariaSnapshot()).slice(
              0,
              options.viewBytes,
            )
          }
        }
      } catch (captureError) {
        held = captureError?.code === 'owner_has_control'
      }
    }
    if (held) {
      packet.kind = 'owner_has_control'
      packet.data = { message: 'Wait for the owner to give control back.' }
      packet.page = null
    }
    packet.durationMs = Date.now() - started
    return packet
  }

  try {
    compile()
    if (options.mode === 'parse') return { status: 'parsed' }
    return await run()
  } catch (error) {
    return await handOver(error)
  }
}
