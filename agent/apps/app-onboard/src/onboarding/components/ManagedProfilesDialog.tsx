/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { Dialog } from '@base-ui/react/dialog'
import { Building2, X } from 'lucide-react'
import { type RefObject, useRef } from 'react'
import { Button } from '@/components/ui/button'
import type { CombinableSource } from '../import-combine'

interface ManagedProfilesDialogProps {
  open: boolean
  managed: readonly CombinableSource[]
  onOpenChange: (open: boolean) => void
  onConfirm: () => void
  returnFocus: RefObject<HTMLButtonElement | null>
}

function formatManagedNames(managed: readonly CombinableSource[]): string {
  const labels = managed.map((entry) => entry.label)
  if (labels.length === 0) return ''
  if (labels.length === 1) return labels[0]
  if (labels.length === 2) return `${labels[0]} and ${labels[1]}`
  return `${labels.slice(0, -1).join(', ')}, and ${labels[labels.length - 1]}`
}

/** Builds the confirmation sentence naming each ticked managed profile. */
export function managedProfilesDialogBody(
  managed: readonly CombinableSource[],
): string {
  const names = formatManagedNames(managed)
  if (managed.length === 1) {
    return `${names} is managed by an organization. Bookmarks and history from it will be copied into this profile.`
  }
  return `${names} are managed by an organization. Bookmarks and history from them will be copied into this profile.`
}

/** Asks for explicit confirmation on every start that includes a managed Chrome profile. */
export function ManagedProfilesDialog({
  open,
  managed,
  onOpenChange,
  onConfirm,
  returnFocus,
}: ManagedProfilesDialogProps) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  return (
    <Dialog.Root open={open && managed.length > 0} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-40 bg-ink/25 backdrop-blur-[3px]" />
        <Dialog.Popup
          initialFocus={titleRef}
          finalFocus={returnFocus}
          className="fixed top-1/2 left-1/2 z-50 flex max-h-[calc(100dvh-32px)] w-[520px] max-w-[calc(100vw-32px)] -translate-x-1/2 -translate-y-1/2 flex-col gap-5 overflow-y-auto rounded-[20px] border border-border-2 bg-card p-5 text-ink shadow-[0_24px_70px_#16244a26] outline-none sm:p-7"
        >
          <div className="flex items-center justify-between">
            <span className="flex size-10 items-center justify-center rounded-[13px] bg-accent-tint text-accent">
              <Building2 aria-hidden className="size-5" />
            </span>
            <Dialog.Close
              render={
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label="Back to combine options"
                />
              }
            >
              <X className="size-[18px]" />
            </Dialog.Close>
          </div>
          <div>
            <Dialog.Title
              ref={titleRef}
              tabIndex={-1}
              className="mb-3 font-semibold text-[22px] leading-[30px] tracking-tight outline-none"
            >
              Include managed profiles?
            </Dialog.Title>
            <Dialog.Description className="text-[14.5px] text-ink-2 leading-[22px]">
              {managedProfilesDialogBody(managed)}
            </Dialog.Description>
          </div>
          <div className="flex justify-end gap-2.5 pt-1">
            <Dialog.Close
              render={
                <Button
                  size="lg"
                  variant="outline"
                  className="h-[46px] rounded-lg px-5"
                />
              }
            >
              Back
            </Dialog.Close>
            <Button
              type="button"
              size="lg"
              className="h-[46px] rounded-lg px-5"
              onClick={onConfirm}
            >
              Include and combine
            </Button>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
