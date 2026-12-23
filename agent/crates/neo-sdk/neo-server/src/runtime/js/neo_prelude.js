// Neo's task API, launch-gated CDP, CAPTCHA solver, and Jev helpers, supplied as the agent's
// `neo` parameter. Task handles and per-tab Jev state live for one run; pages are the Playwright
// provider's shared Page objects.

;(() => {
  const { provide, refuse, onReply } = __neo
  const nativeInvoke = __neo.invoke
  const nativeCallSite = __neo.callSite
  const nativeSleep = globalThis.__neo_sleep
  const dateNow = Date.now
  const isArray = Array.isArray
  const FIND_DEFAULT_TIMEOUT_MS = 5000
  const CHECK_DEFAULT_TIMEOUT_MS = 0
  const POLL_INTERVAL_MS = 250
  const JEV_MAX_TOKENS = 250000
  const MAX_LOOKALIKES = 3
  const MAX_CHOOSE_OPTIONS = 255

  provide('neo', (init, { context, page: runPage, NeoError }, internal) => {
    const tasks = new Map()
    const jevEnabled = init?.jev === true
    // Tabs already open before this run started: popup following only follows descendants opened
    // during this run, so a leftover popup from an earlier run never hijacks an explicit tab.
    const initialTabIds = new Set(
      isArray(init?.pages)
        ? init.pages
            .map((fact) => fact?.tab)
            .filter((tab) => typeof tab === 'number')
        : [],
    )
    if (typeof init?.page?.tab === 'number') initialTabIds.add(init.page.tab)
    // Cached tabId -> openerTabId | null for open tabs seen this run, so nested popups (even if
    // an intermediate popup closes) and synchronous `neo.stop` resolve to the active popup tab.
    const openerCache = new Map()
    const picksByTab = new Map()

    // Every task operation settles as the Playwright provider's own operations do: before its
    // promise settles, answered or rejected, the context reads every tree that went stale
    // (`BrowserContext._settleFrames`), the tree of a page this operation handed out or bound
    // the built-in `page` to included. So `frames()` is the page's real tree once the call
    // resolves. A failed read is the settle step's own business and never fails the call.
    const invoke = async (name, input) => {
      try {
        return await nativeInvoke(name, input)
      } finally {
        await context._settleFrames().catch(() => {})
      }
    }

    class Task {
      #id
      #ordered
      #added = []
      #closed = false

      constructor(id, pages) {
        this.#id = id
        this.#ordered = pages
      }

      get id() {
        return this.#id
      }

      pages() {
        if (this.#closed) return []
        // Keep the server's order, then the context's newly learned pages (including popups).
        // Each tab counts once, as the context's Page for it now: when the built-in `page`
        // lands on a tab this task already listed, it takes over that tab's entry.
        const pages = new Map()
        for (const listed of [
          ...this.#ordered,
          ...context._knownPages().filter((page) => page.taskId === this.#id),
          ...this.#added,
        ]) {
          const page = context._pageFromResult(listed) ?? listed
          if (!pages.has(page.tabId)) pages.set(page.tabId, page)
        }
        return [...pages.values()].filter((page) => !page.isClosed())
      }

      page(tabId) {
        this.#requireOpen('task.page')
        const pages = this.pages()
        const page = pages.find((page) => page.tabId === tabId)
        if (page) return page
        throw refuse(
          'task.page',
          'task_page_missing',
          `task ${this.#id} has no tab ${tabId}; its open tab ids: ${pages.map((page) => page.tabId).join(', ') || 'none'}`,
        )
      }

      async newPage() {
        this.#requireOpen('task.newPage')
        const { page } = await invoke('task.newPage', { task: this.#id })
        this.#added.push(page)
        return page
      }

      async close() {
        this.#requireOpen('task.close')
        await invoke('task.close', { task: this.#id })
        this.#closed = true
        this.#ordered = []
        this.#added = []
      }

      static _from({ id, pages }) {
        let task = tasks.get(id)
        if (task) task.#ordered = pages
        else {
          task = new Task(id, pages)
          tasks.set(id, task)
        }
        return task
      }

      #requireOpen(api) {
        if (!this.#closed) return
        throw refuse(
          api,
          'task_not_found',
          `no task \`${this.#id}\` is open in Neo (tasks live in memory and end with \`task.close()\`; a restart keeps only tasks with open tabs). Start one with \`neo.createTask(name)\`, or find your tabs in \`context.pages()\` and read \`page.taskId\`.`,
        )
      }
    }

    function logInfo(line) {
      if (internal?.log) internal.log('info', line)
      else globalThis.__neo_log('info', line)
    }

    function round2(p) {
      return Math.round(Number(p) * 100) / 100
    }

    function fmtP(p) {
      return Number(p).toFixed(2)
    }

    function toLookalikes(items) {
      if (!isArray(items)) return []
      return items.slice(0, MAX_LOOKALIKES).map((item) => ({
        is: String(item?.label ?? ''),
        p: round2(item?.p ?? 0),
        ref: String(item?.ref ?? ''),
      }))
    }

    function nextLine(tab, lookalikes, reused) {
      let line
      if (typeof tab === 'number') {
        const findTab = `const page = context.pages().find(p => p.tabId === ${tab})`
        line =
          lookalikes.length > 0
            ? `Not an error; nothing was undone. Carry on by hand on this tab: ${findTab}. Act on a lookalike with page.getByRef(ref), or look with page.ariaSnapshot().`
            : `Not an error; nothing was undone. Carry on by hand on this tab: ${findTab}. Look with page.ariaSnapshot().`
      } else {
        line =
          'Not an error; nothing was undone. Carry on by hand with page.ariaSnapshot().'
      }
      if (typeof reused === 'string' && reused.length > 0) {
        line += ` Already picked for ${JSON.stringify(reused)}; reuse that locator if you meant the same element.`
      }
      return line
    }

    function raiseStop({
      call,
      ask,
      at,
      why,
      tab,
      url,
      lookalikes,
      reused,
      logSummary,
    }) {
      logInfo(logSummary)
      const log = internal?.recentLogs ? internal.recentLogs() : []
      const record = {
        ask,
        at,
        call,
        log,
        lookalikes,
        next: nextLine(tab, lookalikes, reused),
        tab,
        url,
        why,
      }
      if (internal?.stop) throw internal.stop(record)
      throw refuse(call, 'stopped', why)
    }

    function isPageObject(page) {
      return (
        page !== null &&
        typeof page === 'object' &&
        typeof page.ariaSnapshot === 'function' &&
        typeof page.getByRef === 'function'
      )
    }

    function requirePage(call, page) {
      if (!isPageObject(page)) {
        throw refuse(call, 'invalid_input', `${call}: page must be a Page`)
      }
    }

    function requireText(call, field, value) {
      if (typeof value !== 'string' || value.trim().length === 0) {
        throw refuse(
          call,
          'invalid_input',
          `${call}: ${field} must be a non-empty string`,
        )
      }
    }

    function parseRole(call, options) {
      if (options.role === undefined) return undefined
      if (
        typeof options.role !== 'string' ||
        options.role.trim().length === 0
      ) {
        throw refuse(
          call,
          'invalid_input',
          `${call}: options.role must be a non-empty string`,
        )
      }
      return options.role
    }

    function parseTimeout(call, options, fallback) {
      if (options.timeout === undefined) return fallback
      if (
        typeof options.timeout !== 'number' ||
        !Number.isFinite(options.timeout) ||
        options.timeout < 0
      ) {
        throw refuse(
          call,
          'invalid_input',
          `${call}: options.timeout must be a non-negative finite number`,
        )
      }
      return options.timeout
    }

    function parseOptional(call, options) {
      if (options.optional === undefined) return false
      if (typeof options.optional !== 'boolean') {
        throw refuse(
          call,
          'invalid_input',
          `${call}: options.optional must be a boolean`,
        )
      }
      return options.optional
    }

    function parseOptionsObject(call, options) {
      if (options === undefined || options === null) return {}
      if (typeof options !== 'object' || isArray(options)) {
        throw refuse(
          call,
          'invalid_input',
          `${call}: options must be an object`,
        )
      }
      return options
    }

    function isRunDescendantOf(tabId, rootTabId) {
      if (initialTabIds.has(tabId)) return false
      let current = openerCache.get(tabId)
      const seen = new Set([tabId])
      while (typeof current === 'number' && !seen.has(current)) {
        if (current === rootTabId) return true
        if (initialTabIds.has(current)) return false
        seen.add(current)
        current = openerCache.get(current)
      }
      return false
    }

    function pickNewestDescendant(rootPage, openPages) {
      if (!rootPage || typeof rootPage.tabId !== 'number') return rootPage
      for (let i = openPages.length - 1; i >= 0; i--) {
        const candidate = openPages[i]
        if (
          candidate &&
          typeof candidate.tabId === 'number' &&
          candidate.tabId !== rootPage.tabId &&
          !candidate.isClosed() &&
          isRunDescendantOf(candidate.tabId, rootPage.tabId)
        ) {
          return candidate
        }
      }
      return rootPage
    }

    // Which tab opened which, as this run's `popup` events tell it, so the synchronous `neo.stop`
    // names the popup a click just opened: it cannot await `resolveTargetPage`'s `page.opener`
    // reads. Rust delivers a page's events only to a listener attached before they happened, and
    // holds the click's reply until the pump has handed them over, so the run's page is watched
    // from the run's start (or from the reply that opens its tab), and every page Jev resolves
    // from then on. A popup no helper resolved stays unwatched: a listener marks its page as one
    // the script works on, whose frame reads then hold every statement, even while its renderer
    // is busy.
    const watchedPages = new WeakSet()

    function watchPopups(page) {
      if (
        !jevEnabled ||
        !isPageObject(page) ||
        typeof page.tabId !== 'number' ||
        page.isClosed() ||
        watchedPages.has(page)
      ) {
        return
      }
      watchedPages.add(page)
      const openerTab = page.tabId
      page.on('popup', (popup) => {
        // Only a tab the context knows from Rust's facts and that was not open before the run.
        // The first opener recorded, by this event or by `page.opener`, stays.
        if (
          isPageObject(popup) &&
          typeof popup.tabId === 'number' &&
          popup.tabId !== openerTab &&
          !initialTabIds.has(popup.tabId) &&
          !openerCache.has(popup.tabId) &&
          context._knownPages().includes(popup)
        ) {
          openerCache.set(popup.tabId, openerTab)
        }
      })
    }

    if (jevEnabled && isPageObject(runPage)) {
      if (typeof runPage.tabId === 'number') {
        watchPopups(runPage)
      } else {
        // Listening on the run's page before it has a tab would open one. The reply that gives
        // it a tab (`defaultPage`, or a task pick's `pickedPage`) binds it in the Playwright
        // prelude's reply listener, which runs before this one, registered later.
        onReply(() => {
          try {
            watchPopups(runPage)
          } catch {
            // This runs inside another op's reply, which a failed watch must not fail.
          }
        })
      }
    }

    async function resolveTargetPage(rootPage) {
      if (!rootPage || typeof rootPage.tabId !== 'number') return rootPage
      watchPopups(rootPage)
      let openPages = null
      try {
        // Empty site: prelude discovery must not move the task's acted_on tab.
        const listed = await nativeInvoke('context.pages', {}, { site: '' })
        if (isArray(listed?.pages)) {
          openPages = []
          for (const entry of listed.pages) {
            const p =
              (typeof context._pageFromResult === 'function'
                ? context._pageFromResult(entry?.page, entry?.url)
                : null) ?? entry?.page
            if (!p || typeof p.tabId !== 'number') continue
            if (!p.isClosed()) openPages.push(p)
          }
        }
      } catch {
        // Synthetic test harnesses may not register `context.pages`.
      }
      if (openPages === null) {
        openPages = context
          ._knownPages()
          .filter((p) => typeof p.tabId === 'number' && !p.isClosed())
      }
      const unknown = openPages.filter(
        (p) =>
          p.tabId !== rootPage.tabId &&
          !initialTabIds.has(p.tabId) &&
          !openerCache.has(p.tabId),
      )
      if (unknown.length > 0) {
        await Promise.all(
          unknown.map(async (candidate) => {
            try {
              const reply = await nativeInvoke(
                'page.opener',
                { page: candidate },
                { site: '' },
              )
              const opener = reply?.opener
              openerCache.set(
                candidate.tabId,
                opener && typeof opener.tabId === 'number'
                  ? opener.tabId
                  : null,
              )
            } catch {
              // Ignore an unreadable or closed sibling tab rather than failing the target page.
            }
          }),
        )
      }
      const targetPage = pickNewestDescendant(rootPage, openPages)
      // Jev acts in this popup now, so a popup it opens is followed as this one was.
      watchPopups(targetPage)
      return targetPage
    }

    function resolveTargetPageSync(rootPage) {
      if (!rootPage || typeof rootPage.tabId !== 'number') return rootPage
      return pickNewestDescendant(rootPage, context._knownPages())
    }

    async function capturePage(targetPage, includeText) {
      const options = includeText
        ? { text: true, maxTokens: JEV_MAX_TOKENS }
        : { maxTokens: JEV_MAX_TOKENS }
      const snapshot = await targetPage.ariaSnapshot(options)
      const url =
        typeof targetPage.url === 'function' ? String(targetPage.url()) : ''
      const title =
        typeof targetPage._title === 'string' ? targetPage._title : ''
      return { url, title, snapshot: String(snapshot) }
    }

    function tabPicks(tabId, url) {
      if (typeof tabId !== 'number') return []
      const entry = picksByTab.get(tabId)
      if (!entry || entry.url !== url) return []
      return entry.picks
    }

    function recordPick(tabId, url, ref, ask) {
      if (typeof tabId !== 'number') return
      let entry = picksByTab.get(tabId)
      if (!entry || entry.url !== url) {
        entry = { url, picks: [] }
        picksByTab.set(tabId, entry)
      }
      entry.picks.push({ ref, ask })
    }

    async function invokeJev(call, input, site, ask, targetPage, url) {
      try {
        return await nativeInvoke(call, input, { site })
      } catch (error) {
        if (
          error instanceof NeoError &&
          (error.code === 'jev_down' || error.code === 'too_big')
        ) {
          const why = error.code
          const tab =
            typeof targetPage?.tabId === 'number' ? targetPage.tabId : null
          raiseStop({
            call,
            ask,
            at: site,
            why,
            tab,
            url,
            lookalikes: [],
            reused: null,
            logSummary: `${call} ${JSON.stringify(ask)} -> stopped: ${why}`,
          })
        }
        throw error
      }
    }

    function formatLookalikeTrail(lookalikes) {
      if (lookalikes.length === 0) return ''
      return ` · ${lookalikes.map((item) => `${item.ref} ${fmtP(item.p)}`).join(' · ')}`
    }

    function samePage(prev, tab, pageText) {
      return (
        prev !== null &&
        prev.tab === tab &&
        prev.url === pageText.url &&
        prev.title === pageText.title &&
        prev.snapshot === pageText.snapshot
      )
    }

    async function jevFind(page, ask, options) {
      const site = nativeCallSite()
      if (!jevEnabled) {
        return await nativeInvoke(
          'neo.jevFind',
          {
            page: { url: '', title: '', snapshot: '' },
            ask: typeof ask === 'string' ? ask : '',
          },
          { site },
        )
      }
      requirePage('neo.jevFind', page)
      requireText('neo.jevFind', 'ask', ask)
      const opts = parseOptionsObject('neo.jevFind', options)
      const role = parseRole('neo.jevFind', opts)
      const timeout = parseTimeout('neo.jevFind', opts, FIND_DEFAULT_TIMEOUT_MS)
      const optional = parseOptional('neo.jevFind', opts)
      const deadline = dateNow() + timeout
      let lastLook = null

      for (;;) {
        const targetPage = await resolveTargetPage(page)
        const pageText = await capturePage(targetPage, false)
        const tab =
          typeof targetPage.tabId === 'number' ? targetPage.tabId : null
        let verdict
        if (samePage(lastLook, tab, pageText)) {
          verdict = lastLook.verdict
        } else {
          const picked = tabPicks(tab, pageText.url)
          const payload = {
            page: pageText,
            ask,
            ...(role === undefined ? {} : { role }),
            ...(picked.length === 0 ? {} : { picked }),
          }
          verdict = await invokeJev(
            'neo.jevFind',
            payload,
            site,
            ask,
            targetPage,
            pageText.url,
          )
          lastLook = {
            tab,
            url: pageText.url,
            title: pageText.title,
            snapshot: pageText.snapshot,
            verdict,
          }
        }
        if (verdict.outcome === 'found' && verdict.pick) {
          const pick = verdict.pick
          recordPick(tab, pageText.url, pick.ref, ask)
          logInfo(
            `neo.jevFind ${JSON.stringify(ask)} -> ${pick.ref} ${pick.label} p${fmtP(pick.p)}`,
          )
          return targetPage.getByRef(pick.ref)
        }
        if (verdict.outcome === 'ambiguous') {
          const lookalikes = toLookalikes(verdict.lookalikes)
          if (optional) {
            logInfo(
              `neo.jevFind ${JSON.stringify(ask)} -> null (ambiguous${formatLookalikeTrail(lookalikes)})`,
            )
            return null
          }
          const reused = verdict.flags?.reused ?? null
          raiseStop({
            call: 'neo.jevFind',
            ask,
            at: site,
            why: 'ambiguous',
            tab,
            url: pageText.url,
            lookalikes,
            reused,
            logSummary: `neo.jevFind ${JSON.stringify(ask)} -> stopped: ambiguous${formatLookalikeTrail(lookalikes)}`,
          })
        }
        const remaining = deadline - dateNow()
        if (remaining > 0) {
          await nativeSleep(Math.min(POLL_INTERVAL_MS, remaining))
          continue
        }
        if (optional) {
          logInfo(`neo.jevFind ${JSON.stringify(ask)} -> null (not_found)`)
          return null
        }
        const lookalikes = toLookalikes(verdict.lookalikes)
        raiseStop({
          call: 'neo.jevFind',
          ask,
          at: site,
          why: 'not_found',
          tab,
          url: pageText.url,
          lookalikes,
          reused: null,
          logSummary: `neo.jevFind ${JSON.stringify(ask)} -> stopped: not_found${formatLookalikeTrail(lookalikes)}`,
        })
      }
    }

    async function jevFindAll(page, ask, options) {
      const site = nativeCallSite()
      if (!jevEnabled) {
        return await nativeInvoke(
          'neo.jevFindAll',
          {
            page: { url: '', title: '', snapshot: '' },
            ask: typeof ask === 'string' ? ask : '',
          },
          { site },
        )
      }
      requirePage('neo.jevFindAll', page)
      requireText('neo.jevFindAll', 'ask', ask)
      const opts = parseOptionsObject('neo.jevFindAll', options)
      const role = parseRole('neo.jevFindAll', opts)
      const targetPage = await resolveTargetPage(page)
      const pageText = await capturePage(targetPage, false)
      const tab = typeof targetPage.tabId === 'number' ? targetPage.tabId : null
      const payload = {
        page: pageText,
        ask,
        ...(role === undefined ? {} : { role }),
      }
      const verdict = await invokeJev(
        'neo.jevFindAll',
        payload,
        site,
        ask,
        targetPage,
        pageText.url,
      )
      if (isArray(verdict.unsure) && verdict.unsure.length > 0) {
        const lookalikes = toLookalikes(verdict.unsure)
        raiseStop({
          call: 'neo.jevFindAll',
          ask,
          at: site,
          why: 'unsure',
          tab,
          url: pageText.url,
          lookalikes,
          reused: null,
          logSummary: `neo.jevFindAll ${JSON.stringify(ask)} -> stopped: unsure${formatLookalikeTrail(lookalikes)}`,
        })
      }
      const picks = isArray(verdict.picks) ? verdict.picks : []
      const refs =
        picks.length === 0
          ? ''
          : `: ${picks
              .slice(0, 5)
              .map((pick) => pick.ref)
              .join(', ')}${picks.length > 5 ? ', …' : ''}`
      logInfo(
        `neo.jevFindAll ${JSON.stringify(ask)} -> ${picks.length} match${picks.length === 1 ? '' : 'es'}${refs}`,
      )
      return picks.map((pick) => targetPage.getByRef(pick.ref))
    }

    async function jevCheck(page, claim, options) {
      const site = nativeCallSite()
      if (!jevEnabled) {
        return await nativeInvoke(
          'neo.jevCheck',
          {
            page: { url: '', title: '', snapshot: '' },
            claim: typeof claim === 'string' ? claim : '',
          },
          { site },
        )
      }
      requirePage('neo.jevCheck', page)
      requireText('neo.jevCheck', 'claim', claim)
      const opts = parseOptionsObject('neo.jevCheck', options)
      const timeout = parseTimeout(
        'neo.jevCheck',
        opts,
        CHECK_DEFAULT_TIMEOUT_MS,
      )
      const deadline = dateNow() + timeout
      let lastLook = null

      for (;;) {
        const targetPage = await resolveTargetPage(page)
        const pageText = await capturePage(targetPage, true)
        const tab =
          typeof targetPage.tabId === 'number' ? targetPage.tabId : null
        let verdict
        if (samePage(lastLook, tab, pageText)) {
          verdict = lastLook.verdict
        } else {
          verdict = await invokeJev(
            'neo.jevCheck',
            { page: pageText, claim },
            site,
            claim,
            targetPage,
            pageText.url,
          )
          lastLook = {
            tab,
            url: pageText.url,
            title: pageText.title,
            snapshot: pageText.snapshot,
            verdict,
          }
        }
        if (!verdict.unsure && verdict.yes === true) {
          logInfo(
            `neo.jevCheck ${JSON.stringify(claim)} -> true p${fmtP(verdict.p)}`,
          )
          return true
        }
        const remaining = deadline - dateNow()
        if (remaining > 0) {
          await nativeSleep(Math.min(POLL_INTERVAL_MS, remaining))
          continue
        }
        if (verdict.unsure) {
          raiseStop({
            call: 'neo.jevCheck',
            ask: claim,
            at: site,
            why: 'unsure',
            tab,
            url: pageText.url,
            lookalikes: [],
            reused: null,
            logSummary: `neo.jevCheck ${JSON.stringify(claim)} -> stopped: unsure p${fmtP(verdict.p)}`,
          })
        }
        logInfo(
          `neo.jevCheck ${JSON.stringify(claim)} -> false p${fmtP(verdict.p)}`,
        )
        return false
      }
    }

    async function jevChoose(page, question, options) {
      const site = nativeCallSite()
      if (!jevEnabled) {
        return await nativeInvoke(
          'neo.jevChoose',
          {
            page: { url: '', title: '', snapshot: '' },
            question: typeof question === 'string' ? question : '',
            options: isArray(options) ? options.map(String) : [],
          },
          { site },
        )
      }
      requirePage('neo.jevChoose', page)
      requireText('neo.jevChoose', 'question', question)
      if (
        !isArray(options) ||
        options.length === 0 ||
        options.length > MAX_CHOOSE_OPTIONS ||
        !options.every((item) => typeof item === 'string')
      ) {
        throw refuse(
          'neo.jevChoose',
          'invalid_input',
          `neo.jevChoose: options must be an array of 1 to ${MAX_CHOOSE_OPTIONS} strings`,
        )
      }
      const targetPage = await resolveTargetPage(page)
      const pageText = await capturePage(targetPage, true)
      const tab = typeof targetPage.tabId === 'number' ? targetPage.tabId : null
      const verdict = await invokeJev(
        'neo.jevChoose',
        { page: pageText, question, options },
        site,
        question,
        targetPage,
        pageText.url,
      )
      if (verdict.clear === true) {
        logInfo(
          `neo.jevChoose ${JSON.stringify(question)} -> ${JSON.stringify(verdict.choice)} p${fmtP(verdict.p)}`,
        )
        return verdict.choice
      }
      const ranked = isArray(verdict.ranked)
        ? verdict.ranked
            .slice(0, MAX_LOOKALIKES)
            .map(([option, p]) => `${JSON.stringify(option)} ${fmtP(p)}`)
            .join(' · ')
        : ''
      raiseStop({
        call: 'neo.jevChoose',
        ask: question,
        at: site,
        why: 'unsure',
        tab,
        url: pageText.url,
        lookalikes: [],
        reused: null,
        logSummary: `neo.jevChoose ${JSON.stringify(question)} -> stopped: unsure${ranked ? ` · ${ranked}` : ''}`,
      })
    }

    function stop(page, why) {
      const site = nativeCallSite()
      if (!jevEnabled) {
        if (internal?.failSync) {
          throw internal.failSync('neo.stop', {}, site, {
            code: 'jev_unavailable',
            owner: 'host',
            message:
              'Jev helpers are off: set NEO_JEV_ENABLED=1 and a readable NEO_JEV_KEY_FILE',
          })
        }
        throw refuse(
          'neo.stop',
          'method_unavailable',
          'Jev helpers are off: set NEO_JEV_ENABLED=1 and a readable NEO_JEV_KEY_FILE',
        )
      }
      const targetPage = isPageObject(page) ? resolveTargetPageSync(page) : page
      const ask = why === undefined || why === null ? '' : String(why)
      const tab =
        typeof targetPage?.tabId === 'number' ? targetPage.tabId : null
      const url =
        typeof targetPage?.url === 'function' ? String(targetPage.url()) : ''
      raiseStop({
        call: 'neo.stop',
        ask,
        at: site,
        why: 'script',
        tab,
        url,
        lookalikes: [],
        reused: null,
        logSummary: `neo.stop ${JSON.stringify(ask)} -> stopped: script`,
      })
    }

    function hostCall(name, input, pages) {
      if (!isArray(pages) || pages.length === 0) {
        throw refuse(
          name,
          'invalid_input',
          `${name}: expected a nonempty Page array`,
        )
      }
      // Copy exactly the handles we checked. An array getter may change its answer.
      const known = new Set(context._knownPages())
      const checked = []
      for (const page of pages) {
        if (page !== runPage && !known.has(page)) {
          throw refuse(name, 'invalid_input', `${name}: expected a Page`)
        }
        checked.push(page)
      }
      return invoke(name, { pages: checked, input })
    }

    const host = {}
    const unavailable = []
    for (const [name, { kind, field }] of init?.hostMethods ?? []) {
      if (kind === 'unavailable') {
        unavailable.push(name)
        continue
      }
      host[name.slice('neo.'.length)] = async (first = null, second = null) => {
        switch (kind) {
          case 'value':
            return invoke(name, { pages: [], input: first })
          case 'pair':
            return invoke(name, { pages: [], input: [first, second] })
          case 'page':
            return hostCall(name, null, [first])
          case 'pages':
            return hostCall(name, null, first)
          case 'valuePages':
            return hostCall(name, first, second)
          case 'optionalPageField': {
            if (first === null || typeof first !== 'object' || isArray(first)) {
              throw refuse(name, 'invalid_input', 'Expected an options object')
            }
            if (!(field in first)) {
              return invoke(name, { pages: [], input: first })
            }
            const { [field]: value, ...input } = first
            return hostCall(name, input, [value])
          }
          case 'pageField':
          case 'pagesField': {
            const { [field]: value, ...input } = first ?? {}
            return hostCall(name, input, kind === 'pageField' ? [value] : value)
          }
        }
      }
    }
    const neo = {
      ...host,
      createTask: async (name) =>
        Task._from(
          await invoke('neo.createTask', name === undefined ? {} : { name }),
        ),
      task: async (id) => Task._from(await invoke('neo.task', { id })),
      // Raw CDP bypasses the page model. Do not settle frames after a refused command,
      // because that could send browser work even when this permission is off.
      cdp: async (method, params = {}, { page } = {}) =>
        // CDP results are JSON data, even when a site returns keys that look like SDK handles.
        JSON.parse(
          await nativeInvoke('neo.cdp', {
            method,
            params,
            ...(page === undefined ? {} : { page }),
          }),
        ),
      // Every completed CAPTCHA solve returns a factual result object describing what Neo did.
      solveCaptcha: (page) => invoke('neo.solveCaptcha', { page }),
      jevFind,
      jevFindAll,
      jevCheck,
      jevChoose,
      stop,
    }
    // Keep cached scripts actionable without advertising missing native
    // features or serializing any private inputs for an unavailable call.
    for (const name of unavailable) {
      Object.defineProperty(neo, name.slice('neo.'.length), {
        value: async () => invoke(name, { pages: [], input: null }),
      })
    }
    return Object.freeze(neo)
  })
})()
