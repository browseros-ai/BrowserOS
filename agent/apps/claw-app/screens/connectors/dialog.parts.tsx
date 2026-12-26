/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * What the page's dialogs share: the panel itself, the label field and the
 * access choice.
 */

import type { ConnectorAccess } from '@browseros/claw-api'
import { type ReactNode, type Ref, useId } from 'react'
import { createPortal } from 'react-dom'
import { Button, type ButtonProps } from '@/components/motion/button/base'
import { MorphingModal } from '@/components/motion/morphing-modal'
import { cn } from '@/lib/utils'
import { ACCESS_LABEL } from './connectors.helpers'

interface DialogPanelProps {
  /** Which view is showing, or null while the dialog is closed. */
  viewId: string | null
  /** Escape and a click outside. */
  onClose: () => void
  /** What just changed, said once by screen readers. */
  announcement?: string
  children: ReactNode
}

/**
 * Drawn on the body, because the page's enter transition would otherwise move
 * a dialog that is open from the start. That is outside the route's recording
 * block, so the panel carries its own: it names accounts.
 */
export function DialogPanel({
  viewId,
  onClose,
  announcement,
  children,
}: DialogPanelProps) {
  return createPortal(
    <div className="ph-no-capture contents">
      <MorphingModal
        viewId={viewId}
        onClose={onClose}
        announcement={announcement}
        placement="center"
        className="max-h-full max-w-[480px] overflow-y-auto border-border-2 bg-card"
      >
        {children}
      </MorphingModal>
    </div>,
    document.body,
  )
}

/** Focusable from code only, for a dialog that opens without a click. */
export function DialogTitle({
  ref,
  children,
}: {
  ref?: Ref<HTMLHeadingElement>
  children: ReactNode
}) {
  return (
    <h2
      ref={ref}
      tabIndex={-1}
      className="wrap-anywhere font-bold text-[20px] text-cyanotype-ink tracking-[-0.015em] outline-none"
    >
      {children}
    </h2>
  )
}

export function DialogActions({ children }: { children: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      {children}
    </div>
  )
}

/** A dialog's button. While a call is on its way it stays in the Tab order. */
export function ActionButton({
  isBusy = false,
  className,
  ...props
}: ButtonProps & { isBusy?: boolean }) {
  return (
    <Button
      {...props}
      aria-disabled={isBusy || undefined}
      className={cn(
        'font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-card aria-disabled:opacity-50',
        className,
      )}
    />
  )
}

/** Why the last button didn't work. */
export function FailureLine({ children }: { children: string | undefined }) {
  return children ? (
    <p role="alert" className="text-[13.5px] text-red-ink">
      {children}
    </p>
  ) : null
}

interface LabelFieldProps {
  ref?: Ref<HTMLInputElement>
  value: string
  onChange?: (label: string) => void
  problem?: string | null
  hint?: string
  readOnly?: boolean
}

/** The short name scripts use for an account. */
export function LabelField({
  ref,
  value,
  onChange,
  problem,
  hint,
  readOnly = false,
}: LabelFieldProps) {
  const id = useId()
  const described = [hint && `${id}-hint`, problem && `${id}-problem`]
    .filter(Boolean)
    .join(' ')
  return (
    <div className="flex flex-col gap-1.5">
      <label
        htmlFor={id}
        className="font-semibold text-[14px] text-cyanotype-ink"
      >
        Label
      </label>
      <input
        ref={ref}
        id={id}
        type="text"
        value={value}
        onChange={(event) => onChange?.(event.currentTarget.value)}
        readOnly={readOnly}
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        aria-invalid={problem ? true : undefined}
        aria-describedby={described || undefined}
        className={cn(
          'h-11 w-full rounded-lg border bg-card px-3.5 font-mono text-[14.5px] text-cyanotype-ink outline-none read-only:bg-card-tint focus-visible:border-primary focus-visible:ring-3 focus-visible:ring-primary/20',
          problem ? 'border-destructive' : 'border-border-strong',
        )}
      />
      {problem ? (
        <p
          id={`${id}-problem`}
          role="alert"
          className="text-[13.5px] text-red-ink"
        >
          {problem}
        </p>
      ) : null}
      {hint ? (
        <p id={`${id}-hint`} className="text-[13.5px] text-ink-3">
          {hint}
        </p>
      ) : null}
    </div>
  )
}

const ACCESS_DETAIL: Record<ConnectorAccess, string> = {
  read_and_change:
    'Agents can read, send, edit and delete. Neo won’t ask each time.',
  read: 'Neo blocks anything that isn’t a known read.',
}

interface AccessChoiceProps {
  legend: string
  /** Null while nothing is chosen, which is how an identity question starts. */
  value: ConnectorAccess | null
  onChange: (access: ConnectorAccess) => void
  problem?: string | null
}

/** Two native radios, so the arrow keys and what is announced come for free. */
export function AccessChoice({
  legend,
  value,
  onChange,
  problem,
}: AccessChoiceProps) {
  const id = useId()
  return (
    <fieldset
      aria-describedby={problem ? `${id}-problem` : undefined}
      className="flex min-w-0 flex-col gap-2"
    >
      <legend className="mb-1.5 font-semibold text-[14px] text-cyanotype-ink">
        {legend}
      </legend>
      {(['read_and_change', 'read'] as const).map((access) => (
        <label
          key={access}
          className="flex cursor-pointer items-start gap-3 rounded-lg border border-border-2 px-3.5 py-3 has-checked:border-primary has-checked:bg-accent-tint/50 has-focus-visible:ring-3 has-focus-visible:ring-primary/20"
        >
          <input
            type="radio"
            name={id}
            value={access}
            checked={value === access}
            onChange={() => onChange(access)}
            aria-describedby={`${id}-${access}`}
            className="mt-[3px] size-4 shrink-0 accent-primary outline-none"
          />
          <span className="flex min-w-0 flex-col gap-0.5">
            <span className="font-semibold text-[14.5px] text-cyanotype-ink">
              {ACCESS_LABEL[access]}
            </span>
            <span
              id={`${id}-${access}`}
              className="text-[13.5px] text-ink-2 leading-snug"
            >
              {ACCESS_DETAIL[access]}
            </span>
          </span>
        </label>
      ))}
      {problem ? (
        <p
          id={`${id}-problem`}
          role="alert"
          className="text-[13.5px] text-red-ink"
        >
          {problem}
        </p>
      ) : null}
    </fieldset>
  )
}
