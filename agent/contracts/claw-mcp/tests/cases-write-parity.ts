import { pursueWriteCase } from './playwright/cases-pursue-writes'
import { writeFlowCase } from './playwright/cases-write-flows'

const ids = ['delay-250', 'nowrite-rejected'] as const

export const runParityCases = ids.flatMap((id) => [
  { ...pursueWriteCase(id), name: `parity: pursue ${id}` },
  { ...writeFlowCase(id), name: `parity: saved flow ${id}` },
])
