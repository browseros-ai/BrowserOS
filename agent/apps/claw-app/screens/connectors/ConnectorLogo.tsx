/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import type { Connector } from '@browseros/claw-api'
import { useState } from 'react'
import { cn } from '@/lib/utils'

/** An app's logo, or its first letter when it has none or it can't be loaded. */
export function ConnectorLogo({ connector }: { connector: Connector }) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null)
  const url = connector.logoUrl
  const showsLogo = url !== undefined && url !== failedUrl
  return (
    <span
      aria-hidden
      className={cn(
        'grid size-9 shrink-0 place-items-center rounded-md border border-border-2 font-bold text-[15px] text-cyanotype-ink',
        // Logos are drawn for a light page, so their tile stays light in both themes.
        showsLogo ? 'bg-white' : 'bg-card-tint',
      )}
    >
      {showsLogo ? (
        <img
          src={url}
          alt=""
          loading="lazy"
          referrerPolicy="no-referrer"
          className="size-5 object-contain"
          onError={() => setFailedUrl(url)}
        />
      ) : (
        connector.name.charAt(0).toUpperCase()
      )}
    </span>
  )
}
