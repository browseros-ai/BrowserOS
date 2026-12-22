/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Quiet first-run cockpit row pointing users at the manual Password Manager
 * import guide. Dismisses for good once closed or once the user opens the
 * guide, while keeping the guide dialog mounted until the user closes it.
 */

import { X } from 'lucide-react'
import { useEffect, useState } from 'react'
import { PasswordImportGuide } from './PasswordImportGuide'

export const PASSWORD_IMPORT_ROW_DISMISS_KEY = 'passwordImportRowDismissed:v1'

function readDismissed(): boolean {
  try {
    return localStorage.getItem(PASSWORD_IMPORT_ROW_DISMISS_KEY) === 'true'
  } catch {
    return false
  }
}

function writeDismissed(): void {
  try {
    localStorage.setItem(PASSWORD_IMPORT_ROW_DISMISS_KEY, 'true')
  } catch {
    // Still hide this tab's row when browser storage is unavailable.
  }
}

export function PasswordImportRow() {
  const [dismissed, setDismissed] = useState(readDismissed)
  const [guideOpen, setGuideOpen] = useState(false)

  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === PASSWORD_IMPORT_ROW_DISMISS_KEY && readDismissed()) {
        setDismissed(true)
      }
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  const dismiss = () => {
    setDismissed(true)
    writeDismissed()
  }

  const openGuide = () => {
    // Opening the guide fulfills the one-time cockpit prompt, so hide the row
    // right away while keeping the dialog mounted below until closed.
    setGuideOpen(true)
    dismiss()
  }

  return (
    <>
      {!dismissed ? (
        <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 pt-1.5 pl-[54px] text-[14px] leading-5">
          <span className="text-ink-2">
            Saved passwords in Chrome? Bring them in with Password Manager.
          </span>
          <button
            type="button"
            onClick={openGuide}
            className="inline-flex shrink-0 cursor-pointer items-center rounded-md font-semibold text-accent hover:underline hover:underline-offset-4 focus-visible:outline-none focus-visible:ring-4 focus-visible:ring-accent/25"
          >
            Show me how
          </button>
          <button
            type="button"
            aria-label="Hide this"
            title="Hide this"
            onClick={dismiss}
            className="inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-ink-3 transition-colors hover:bg-card-tint hover:text-ink-2 focus-visible:outline-none focus-visible:ring-4 focus-visible:ring-accent/25"
          >
            <X aria-hidden className="size-3.5" />
          </button>
        </div>
      ) : null}
      <PasswordImportGuide open={guideOpen} onOpenChange={setGuideOpen} />
    </>
  )
}
