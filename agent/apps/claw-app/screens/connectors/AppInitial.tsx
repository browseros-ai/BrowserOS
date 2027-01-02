/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

/**
 * Stands in for an app's logo with the first letter of its name.
 *
 * The server does send a `logoUrl`, and this ignores it on purpose. It is an
 * address on somebody else's host, so loading it from the page would go around
 * the proxy and show that host this computer's IP address.
 */
export function AppInitial({ name }: { name: string }) {
  return (
    <span
      aria-hidden
      className="grid size-9 shrink-0 place-items-center rounded-md border border-border-2 bg-card-tint font-bold text-[15px] text-cyanotype-ink"
    >
      {name.charAt(0).toUpperCase()}
    </span>
  )
}
