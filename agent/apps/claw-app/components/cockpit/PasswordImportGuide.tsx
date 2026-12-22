/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Manual step-by-step guide for bringing saved passwords from Chrome profiles
 * through the built-in Password Manager. Lives under `components/cockpit/`
 * with zero imports from `screens/settings/` so both the first-run cockpit row
 * and `HelpSettings` can open it without introducing a circular dependency.
 */

import {
  PASSWORD_IMPORT_GUIDE,
  PASSWORD_MANAGER_SETTINGS_URL,
} from '@browseros/shared/constants/password-import'
import { ArrowUpRight, X } from 'lucide-react'
import { Button } from '@/components/motion/button/base'
import { MorphingModal } from '@/components/motion/morphing-modal'

interface PasswordImportGuideProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

/**
 * Opens the browser's built-in Password Manager settings in a new tab of the
 * current window so any CSV import lands in this browsing profile.
 */
export function openPasswordManagerSettings(): void {
  chrome.tabs.create({ url: PASSWORD_MANAGER_SETTINGS_URL })
}

export function PasswordImportGuide({
  open,
  onOpenChange,
}: PasswordImportGuideProps) {
  const close = () => onOpenChange(false)

  return (
    <MorphingModal
      viewId={open ? 'password-import-guide' : null}
      onClose={close}
      placement="center"
      ariaLabel={PASSWORD_IMPORT_GUIDE.title}
      className="max-h-[calc(100dvh-32px)] max-w-[540px] overflow-y-auto border-border-2 bg-card"
    >
      <div className="flex flex-col gap-5">
        <div className="flex items-start justify-between gap-4">
          <div className="flex flex-col gap-1.5">
            <h2 className="font-bold text-[20px] text-cyanotype-ink tracking-[-0.015em]">
              {PASSWORD_IMPORT_GUIDE.title}
            </h2>
            <p className="text-[14px] text-ink-2 leading-relaxed">
              {PASSWORD_IMPORT_GUIDE.intro}
            </p>
          </div>
          <button
            type="button"
            aria-label="Close"
            onClick={close}
            className="grid size-8 shrink-0 cursor-pointer place-items-center rounded-md text-ink-3 transition-colors hover:bg-card-tint hover:text-ink focus-visible:outline-none focus-visible:ring-4 focus-visible:ring-accent/25"
          >
            <X aria-hidden className="size-4" />
          </button>
        </div>

        <ol className="list-decimal space-y-2 pl-5 text-[14px] text-ink leading-relaxed">
          {PASSWORD_IMPORT_GUIDE.steps.map((step) => (
            <li key={step}>{step}</li>
          ))}
        </ol>

        <ul className="list-disc space-y-1.5 border-border-2 border-t pt-4 pl-5 text-[13px] text-ink-2 leading-relaxed">
          {PASSWORD_IMPORT_GUIDE.notes.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>

        <div className="flex items-center justify-end gap-2">
          <Button variant="ghost" size="sm" onClick={close}>
            Close
          </Button>
          <Button
            size="sm"
            onClick={openPasswordManagerSettings}
            className="font-semibold"
          >
            {PASSWORD_IMPORT_GUIDE.action}
            <ArrowUpRight aria-hidden className="size-4" />
          </Button>
        </div>
      </div>
    </MorphingModal>
  )
}
