/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

/** The name scripts use for an account, set apart as something to type exactly. */
export function AccountLabel({ children }: { children: string }) {
  return (
    <span className="wrap-anywhere rounded-sm border border-border-2 bg-card-tint px-1.5 py-px font-mono text-[13px] text-cyanotype-ink">
      {children}
    </span>
  )
}
