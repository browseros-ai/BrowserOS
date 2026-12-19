/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { formatCode } from '@browseros/neo-viewer/code-format'
import { useMemo } from 'react'
import { CodeBlock } from '@/components/agents/code-block'

export default function FormattedRunScript({ source }: { source: string }) {
  const display = useMemo(
    () => (source.trim().includes('\n') ? source : formatCode(source).text),
    [source],
  )
  return (
    <CodeBlock
      filename="Browser script"
      code={display}
      language="text"
      wrap
      className="wrap-anywhere [&_pre]:min-w-0"
      copyLabel="Copy script"
      onCopy={() => navigator.clipboard?.writeText(source)}
    />
  )
}
