/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { Dialog } from '@base-ui/react/dialog'
import { Building2, X } from 'lucide-react'
import { useRef } from 'react'
import { Button } from '@/components/ui/button'
import type { PickerView } from '../import-session/model'

export interface ManagedSourceDialogProps {
  pending: PickerView['pendingManagedConfirmation']
  onConfirm: (sourceId: string) => void
  onDismiss: () => void
}

/** Confirms explicit user consent before adding an organization-managed profile. */
export function ManagedSourceDialog({
  pending,
  onConfirm,
  onDismiss,
}: ManagedSourceDialogProps) {
  const titleRef = useRef<HTMLHeadingElement>(null)

  return (
    <Dialog.Root
      open={pending !== null}
      onOpenChange={(open) => {
        if (!open) onDismiss()
      }}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-40 bg-ink/25 backdrop-blur-[3px]" />
        <Dialog.Popup
          initialFocus={titleRef}
          className="fixed top-1/2 left-1/2 z-50 flex max-h-[calc(100dvh-32px)] w-[520px] max-w-[calc(100vw-32px)] -translate-x-1/2 -translate-y-1/2 flex-col gap-5 overflow-y-auto rounded-[20px] border border-border-2 bg-card p-5 text-ink shadow-[0_24px_70px_#16244a26] outline-none sm:p-7"
        >
          <div className="flex items-center justify-between">
            <span className="flex size-10 items-center justify-center rounded-[13px] bg-amber-tint text-amber">
              <Building2 aria-hidden="true" className="size-5" />
            </span>
            <Dialog.Close
              render={
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label="Close managed profile confirmation"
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
              className="mb-2.5 font-semibold text-[22px] leading-[30px] tracking-tight outline-none"
            >
              Include managed profile?
            </Dialog.Title>
            <Dialog.Description className="text-[14.5px] text-ink-2 leading-[22px]">
              This profile is managed by an organization. Only include it if
              your organization allows copying browser data into BrowserOS.
            </Dialog.Description>
          </div>
          {pending && (
            <div className="rounded-xl border border-border-2 bg-bg-sunken/60 px-4 py-3">
              <div className="font-bold text-[13.5px] text-ink">
                {pending.label}
              </div>
              {pending.displayName && pending.displayName !== pending.label && (
                <div className="text-[12px] text-ink-2">
                  {pending.displayName}
                </div>
              )}
              {pending.accountName && (
                <div className="text-[12px] text-ink-3">
                  {pending.accountName}
                </div>
              )}
            </div>
          )}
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
              Cancel
            </Dialog.Close>
            <Button
              type="button"
              size="lg"
              className="h-[46px] rounded-lg px-5"
              onClick={() => {
                if (pending) onConfirm(pending.sourceId)
              }}
            >
              Include profile
            </Button>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
