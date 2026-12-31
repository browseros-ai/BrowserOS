/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Renders the human-help takeover bar on the exact tab an agent is blocked on,
 * so the human can hand control back without leaving the page. The content
 * script never reaches the claw server directly (a page-origin fetch would be
 * cross-origin); it asks the background, which holds host permissions, whether
 * its own tab is the blocked one and relays the hand-back.
 *
 * The UI is mounted lazily only while a takeover is active, and the background
 * pushes state changes to blocked tabs; idle pages keep only a rare fallback
 * poll instead of a timer and a shadow-root DOM on every tab.
 */

import { createShadowRootUi } from 'wxt/utils/content-script-ui/shadow-root'
import { defineContentScript } from 'wxt/utils/define-content-script'
import type {
  TakeoverContext,
  TakeoverPollResponse,
  TakeoverUpdateMessage,
} from '@/modules/takeover/takeover.types'
import {
  createTakeoverBar,
  TAKEOVER_BAR_CSS,
  type TakeoverBar,
} from '@/modules/takeover/takeover-bar'
import {
  nextIdleAttempt,
  takeoverPollDelayMs,
} from '@/modules/takeover/takeover-schedule'

type TakeoverUi = Awaited<ReturnType<typeof createShadowRootUi<TakeoverBar>>>

export default defineContentScript({
  matches: ['<all_urls>'],
  runAt: 'document_idle',
  allFrames: false,
  async main(ctx) {
    let currentContext: TakeoverContext | null = null
    let ui: TakeoverUi | null = null
    let mounting: Promise<TakeoverUi | undefined> | null = null
    let timer: ReturnType<typeof setTimeout> | null = null
    let polling = false
    let idleAttempt = 0
    // Bumped whenever a push changes the tab state, so an older in-flight poll
    // cannot overwrite the newer pushed state.
    let stateVersion = 0

    const clearTimer = () => {
      if (timer === null) return
      clearTimeout(timer)
      timer = null
    }

    const disposeUi = () => {
      if (!ui) return
      const existing = ui
      ui = null
      try {
        existing.remove()
      } catch {
        // The page may have navigated or torn the host down already.
      }
    }

    const hideBar = () => {
      currentContext = null
      disposeUi()
    }

    const ensureUi = (): Promise<TakeoverUi | undefined> => {
      if (ui) return Promise.resolve(ui)
      if (mounting) return mounting
      const creating = (async (): Promise<TakeoverUi | undefined> => {
        let created: TakeoverUi | undefined
        try {
          created = await createShadowRootUi<TakeoverBar>(ctx, {
            name: 'browseros-neo-takeover',
            position: 'overlay',
            alignment: 'bottom-left',
            zIndex: 2147483000,
            anchor: 'body',
            css: TAKEOVER_BAR_CSS,
            onMount(container) {
              return createTakeoverBar(container, {
                onHandBack(note) {
                  if (!currentContext) return
                  void chrome.runtime
                    .sendMessage({
                      type: 'takeover-resolve',
                      sessionId: currentContext.sessionId,
                      note: note || undefined,
                    })
                    .then((response: { ok?: boolean } | undefined) => {
                      if (response?.ok) hideBar()
                    })
                    .catch(() => {})
                },
              })
            },
            onRemove(mounted) {
              mounted?.destroy()
            },
          })
          // State can clear or the tab can hide while the shadow UI is created.
          if (
            ctx.isInvalid ||
            !currentContext ||
            document.visibilityState !== 'visible'
          ) {
            created.remove()
            return undefined
          }
          created.mount()
          ui = created
          return created
        } catch {
          try {
            created?.remove()
          } catch {
            // ignore teardown errors after a failed mount
          }
          return undefined
        }
      })()
      mounting = creating.finally(() => {
        mounting = null
      })
      return mounting
    }

    const renderContext = async () => {
      const context = currentContext
      if (!context || document.visibilityState !== 'visible') {
        disposeUi()
        return
      }
      const mounted = await ensureUi()
      if (ctx.isInvalid || !mounted) return
      // The context can change or clear while the shadow root loads.
      if (!currentContext || document.visibilityState !== 'visible') {
        disposeUi()
        return
      }
      mounted.mounted?.update(currentContext)
    }

    const applyResponse = async (
      response: TakeoverPollResponse | undefined,
      version: number,
    ) => {
      if (ctx.isInvalid || version !== stateVersion) return
      currentContext = response?.active ? response.context : null
      await renderContext()
    }

    const scheduleNext = (active: boolean) => {
      clearTimer()
      if (ctx.isInvalid || document.visibilityState !== 'visible') return
      const delay = takeoverPollDelayMs(active, idleAttempt)
      idleAttempt = nextIdleAttempt(active, idleAttempt)
      timer = setTimeout(() => {
        timer = null
        void runPoll()
      }, delay)
    }

    const runPoll = async () => {
      if (ctx.isInvalid) return
      if (document.visibilityState !== 'visible') {
        clearTimer()
        return
      }
      clearTimer()
      if (polling) return
      polling = true
      const version = stateVersion
      try {
        let response: TakeoverPollResponse | undefined
        try {
          response = (await chrome.runtime.sendMessage({
            type: 'takeover-poll',
          })) as TakeoverPollResponse | undefined
        } catch {
          response = undefined
        }
        await applyResponse(response, version)
      } finally {
        polling = false
      }
      scheduleNext(currentContext !== null)
    }

    const onVisibilityChange = () => {
      if (document.visibilityState === 'visible') {
        idleAttempt = 0
        void runPoll()
      } else {
        clearTimer()
        disposeUi()
      }
    }

    const onRuntimeMessage = (message: unknown) => {
      const update = message as Partial<TakeoverUpdateMessage> | undefined
      if (update?.type !== 'takeover-update' || !update.response) return false
      if (ctx.isInvalid) return false
      stateVersion += 1
      currentContext = update.response.active ? update.response.context : null
      void renderContext().then(() => {
        if (!ctx.isInvalid) scheduleNext(currentContext !== null)
      })
      return false
    }

    chrome.runtime.onMessage.addListener(onRuntimeMessage)
    ctx.addEventListener(document, 'visibilitychange', onVisibilityChange)
    ctx.onInvalidated(() => {
      clearTimer()
      currentContext = null
      chrome.runtime.onMessage.removeListener(onRuntimeMessage)
      disposeUi()
    })
    void runPoll()
  },
})
