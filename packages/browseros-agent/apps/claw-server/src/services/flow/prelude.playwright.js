globalThis.__ultrafast = (() => {
  const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor
  const later = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
  if (typeof globalThis.sleep !== 'function') globalThis.sleep = later
  // Writes Playwright can rehearse: `trial: true` runs every actionability check on the
  // target and presses nothing.
  const TRIAL = new Set([
    'click',
    'dblclick',
    'check',
    'uncheck',
    'hover',
    'tap',
    'setChecked',
    'dragTo',
    'dragAndDrop',
  ])
  // Writes with no rehearsal: while verifying, the commit step only waits for the target to
  // be there and ready, and reads it.
  const WAIT_ONLY = new Set([
    'fill',
    'type',
    'press',
    'pressSequentially',
    'selectOption',
    'setInputFiles',
    'clear',
    'focus',
    'blur',
  ])
  // Calls a verified commit step may make as they are: they build locators, wait or read. A
  // call that runs code in the page (waitForFunction, evaluate and its kin) is not one.
  const READS = new Set([
    'locator',
    'getByRole',
    'getByText',
    'getByLabel',
    'getByPlaceholder',
    'getByAltText',
    'getByTitle',
    'getByTestId',
    'getByRef',
    'frameLocator',
    'contentFrame',
    'owner',
    'first',
    'last',
    'nth',
    'filter',
    'and',
    'or',
    'all',
    'count',
    'page',
    'mainFrame',
    'frames',
    'frame',
    'url',
    'title',
    'content',
    'textContent',
    'innerText',
    'innerHTML',
    'inputValue',
    'getAttribute',
    'allTextContents',
    'allInnerTexts',
    'isChecked',
    'isDisabled',
    'isEditable',
    'isEnabled',
    'isHidden',
    'isVisible',
    'boundingBox',
    'ariaSnapshot',
    'ref',
    'waitFor',
    'waitForSelector',
    'waitForURL',
    'waitForLoadState',
    'waitForTimeout',
    'toString',
    'valueOf',
    'toJSON',
  ])
  // Reads whose text a flow would otherwise have sent to the agent: counted for the savings meter.
  const TEXT_READS = new Set([
    'ariaSnapshot',
    'innerText',
    'textContent',
    'allTextContents',
    'allInnerTexts',
    'content',
    'innerHTML',
    'inputValue',
  ])

  const RAW_NATIVES = ['__neo', '__neo_invoke', '__neo_log', '__neo_sleep']

  function HandBack(kind, data) {
    this.kind = kind
    this.data = data || {}
  }

  function build(steps) {
    return steps.map((step) => {
      try {
        return {
          ...step,
          // The SDK's raw natives are realm globals that skip every guard, so each step gets
          // its own empty bindings in their place.
          fn: new AsyncFunction(
            'ctx',
            'page',
            'context',
            'browser',
            'neo',
            ...RAW_NATIVES,
            `return (${step.src})(ctx);`,
          ),
        }
      } catch (error) {
        throw new HandBack('syntax', { step: step.n, message: String(error) })
      }
    })
  }

  function unsafe(name) {
    return new HandBack('unsafe_commit', {
      message: `the commit step calls ${name}, which acts even while the flow is being verified; act only through locators on state.page (click, fill, press, check and similar)`,
    })
  }

  function message(error) {
    if (error && typeof error === 'object' && 'message' in error)
      return String(error.message)
    return String(error)
  }

  function isTimeout(error) {
    return (
      error !== null &&
      typeof error === 'object' &&
      (error.name === 'TimeoutError' ||
        /^Timeout \d+ms exceeded/.test(String(error.message || '')))
    )
  }

  function describe(target) {
    try {
      return String(target)
    } catch (_) {
      return null
    }
  }

  function textLength(value) {
    if (typeof value === 'string') return value.length
    if (Array.isArray(value))
      return value.reduce((sum, item) => sum + textLength(item), 0)
    return 0
  }

  // Every SDK object a step can reach comes through here: methods run bound to the real
  // object (its private fields reject any other receiver), guarded objects passed back as
  // arguments are unwrapped, and returned objects are guarded in turn. While a commit step is
  // verified (st.dryRun), its writes are rehearsed or refused instead of performed.
  function guard(st) {
    const real = new WeakMap()
    const unwrap = (value) =>
      value !== null && typeof value === 'object' && real.has(value)
        ? real.get(value)
        : value
    const isSdkObject = (value) => {
      if (value === null || typeof value !== 'object') return false
      if (real.has(value) || Array.isArray(value)) return false
      if (typeof value.then === 'function') return false
      const proto = Object.getPrototypeOf(value)
      return proto !== null && proto !== Object.prototype
    }
    const wrapResult = (name, value) => {
      if (Array.isArray(value))
        return value.map((item) => wrapResult(name, item))
      if (!isSdkObject(value)) return value
      const wrapped = wrap(value)
      if (name === 'newPage') {
        st.lastPage = wrapped
        if (!st.opened.includes(value)) st.opened.push(value)
      }
      return wrapped
    }
    const rehearse = async (target, name, args) => {
      const isLocator = typeof target.waitFor === 'function'
      const onPage =
        !isLocator &&
        typeof target.locator === 'function' &&
        typeof args[0] === 'string'
      if (!isLocator && !onPage) throw unsafe(name)
      if (TRIAL.has(name)) {
        const last = args[args.length - 1]
        const plain =
          last !== null &&
          typeof last === 'object' &&
          Object.getPrototypeOf(last) === Object.prototype
        const rehearsed = plain
          ? [...args.slice(0, -1), { ...last, trial: true }]
          : [...args, { trial: true }]
        await target[name](...rehearsed.map(unwrap))
      } else {
        const locator = isLocator ? target : target.locator(args[0])
        await locator.waitFor({ state: 'visible' })
        const ready = ['fill', 'type', 'pressSequentially', 'clear'].includes(
          name,
        )
          ? await locator.isEditable()
          : await locator.isEnabled()
        if (!ready)
          throw new HandBack('not_ready', {
            message: `the commit step's ${name} target is not ready to take input`,
          })
      }
      st.dry.push({
        method: name,
        locator: describe(isLocator ? target : args[0]),
      })
      return undefined
    }
    function wrap(object) {
      const proxy = new Proxy(object, {
        get(target, prop) {
          const value = target[prop]
          if (typeof prop !== 'string') return value
          if (typeof value !== 'function') {
            if (st.dryRun && isSdkObject(value)) return wrap(value)
            return isSdkObject(value) ? wrap(value) : value
          }
          return (...args) => {
            if (st.dryRun && !READS.has(prop)) {
              if (TRIAL.has(prop) || WAIT_ONLY.has(prop))
                return rehearse(target, prop, args)
              throw unsafe(prop)
            }
            const result = value.apply(target, args.map(unwrap))
            const count = (out) => {
              if (TEXT_READS.has(prop)) st.readChars += textLength(out)
              return wrapResult(prop, out)
            }
            return result !== null &&
              typeof result === 'object' &&
              typeof result.then === 'function'
              ? result.then(count)
              : count(result)
          }
        },
      })
      real.set(proxy, object)
      return proxy
    }
    return { wrap, unwrap }
  }

  // A step that hangs must still hand back before the run's own budget ends.
  function withinDeadline(promise, deadline, n) {
    const left = deadline - Date.now()
    if (left <= 0) return Promise.reject(new HandBack('time_cap', { step: n }))
    return Promise.race([
      promise,
      later(left).then(() => {
        throw new HandBack('time_cap', { step: n })
      }),
    ])
  }

  async function closeOpened(st) {
    for (const page of st.opened) {
      try {
        await page.close()
      } catch (_) {}
    }
  }

  async function handOver(failure, st, state, o) {
    const last = state.page || st.lastPage
    let page = null
    let view = null
    if (last) {
      try {
        page = {
          tabId: last.tabId ?? null,
          url: last.url(),
          title: await last.title(),
        }
      } catch (_) {}
      try {
        view = String(await last.ariaSnapshot()).slice(0, o.viewBytes)
      } catch (_) {}
    }
    return {
      status: 'needs_agent',
      kind: failure.kind,
      step: failure.data.step ?? null,
      data: failure.data,
      done: st.done,
      committed: st.committed,
      page,
      view,
      dry: [...st.dry],
      readChars: st.readChars,
    }
  }

  function stepFailure(error, n) {
    if (error instanceof HandBack)
      return Object.assign(error, { data: { step: n, ...error.data } })
    if (isTimeout(error))
      return new HandBack('wait_timeout', { step: n, message: message(error) })
    return new HandBack('exception', { step: n, message: message(error) })
  }

  async function run(globals, o) {
    const st = {
      done: [],
      committed: false,
      lastPage: null,
      opened: [],
      dry: [],
      dryRun: false,
      readChars: 0,
    }
    const started = Date.now()
    const deadline = started + o.deadlineMs
    const live = o.mode === 'live'
    let steps
    try {
      steps = build(o.steps)
    } catch (failure) {
      return {
        status: 'needs_agent',
        kind: failure.kind,
        step: failure.data.step,
        data: failure.data,
        done: [],
        committed: false,
        page: null,
        view: null,
        dry: [],
      }
    }
    if (o.mode === 'parse') return { status: 'parsed', steps: steps.length }

    const { wrap } = guard(st)
    const shadowed = {
      page: wrap(globals.page),
      context: wrap(globals.context),
      browser: wrap(globals.browser),
      neo: wrap(globals.neo),
    }
    const state = {}
    const handBack = (kind, data) => {
      throw new HandBack(String(kind), data || {})
    }
    const firstOf = async (...strategies) => {
      for (const strategy of strategies) {
        try {
          const value = await strategy()
          if (value !== undefined && value !== null && value !== false)
            return value
        } catch (error) {
          if (error instanceof HandBack) throw error
        }
      }
      return null
    }
    const ctx = {
      context: shadowed.context,
      inputs: o.inputs,
      state,
      handBack,
      firstOf,
    }
    const call = (step) =>
      step.fn(
        ctx,
        shadowed.page,
        shadowed.context,
        shadowed.browser,
        shadowed.neo,
      )

    let output
    try {
      for (const step of steps) {
        if (o.stopAfter != null && step.n > o.stopAfter) {
          await closeOpened(st)
          return {
            status: 'reached',
            step: o.stopAfter,
            done: st.done,
            dry: [...st.dry],
          }
        }
        if (Date.now() > deadline)
          throw new HandBack('time_cap', { step: step.n })
        const stepStarted = Date.now()
        if (step.commit && !live) {
          if (!state.page) {
            throw new HandBack('commit_outside_page', {
              step: step.n,
              message: 'the commit step needs the working page in state.page',
            })
          }
          // Never cleared: a step that outlives its deadline, or a write it did not await,
          // must still be rehearsed rather than performed after the verification hands back.
          st.dryRun = true
          try {
            await withinDeadline(call(step), deadline, step.n)
          } catch (error) {
            throw stepFailure(error, step.n)
          }
          if (st.dry.length === 0) {
            throw new HandBack('commit_outside_page', {
              step: step.n,
              message: 'the commit step did not act on state.page',
            })
          }
          st.done.push({
            n: step.n,
            ms: Date.now() - stepStarted,
            dryRun: true,
          })
          await closeOpened(st)
          return {
            status: 'verified_to_commit',
            done: st.done,
            dry: [...st.dry],
            durationMs: Date.now() - started,
          }
        }
        if (step.commit) st.committed = 'in_progress'
        try {
          output = await withinDeadline(call(step), deadline, step.n)
        } catch (error) {
          if (step.commit) st.committed = 'unknown'
          throw stepFailure(error, step.n)
        }
        if (step.commit) st.committed = true
        st.done.push({ n: step.n, ms: Date.now() - stepStarted })
      }
      await closeOpened(st)
      return {
        status: 'done',
        output: output ?? null,
        done: st.done,
        durationMs: Date.now() - started,
        readChars: st.readChars,
      }
    } catch (failure) {
      const handed =
        failure instanceof HandBack
          ? failure
          : new HandBack('exception', { message: message(failure) })
      const packet = await handOver(handed, st, state, o)
      if (!live) await closeOpened(st)
      packet.durationMs = Date.now() - started
      return packet
    }
  }

  return { run }
})()
