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
  let readOnly = false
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
    // A replay must not navigate away from the page handed back to the agent.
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
      if (step.commit && !live) {
        await beginReadOnly()
        readOnly = true
      } else if (step.commit) committed = 'unknown'
      try {
        output = await runStep(step.fn, ctx)
      } catch (error) {
        if (
          readOnly &&
          error?.code === 'read_only_run' &&
          error.delivery === 'not_sent'
        ) {
          done.push({ n: step.n, ms: Date.now() - before, dryRun: true })
          return {
            status: 'verified_to_commit',
            done,
            durationMs: Date.now() - started,
          }
        }
        throw error
      }
      if (readOnly)
        handBack('commit_outside_page', {
          message:
            'The commit step must await a write and let its refusal propagate.',
        })
      if (step.commit) committed = true
      done.push({ n: step.n, ms: Date.now() - before })
    }
    return {
      status: 'done',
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
  } finally {
    if (options.mode === 'triage' && workingPage && !held && !readOnly)
      await workingPage.close()
  }
}
