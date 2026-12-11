/**
 * A pi-durable run that can be killed in the middle of a script and opened again.
 *
 * Imported, `openRun` starts the run on a journal, or picks up the one a dead process left there.
 * Started as a process (`bun killed-run.ts <journal> <marker>`), this file is that process: its script
 * writes the marker and then hangs until someone kills it.
 */

import { writeFile } from 'node:fs/promises'
import { BACKGROUND_CONTEXT } from '@earendil-works/chord/context'
import type { AssistantMessage } from '@earendil-works/pi-ai'
import { createModels } from '@earendil-works/pi-ai/models'
import {
  fauxAssistantMessage,
  fauxProvider,
  fauxToolCall,
} from '@earendil-works/pi-ai/providers/faux'
import {
  createRegistry,
  defineExtension,
  defineTool,
  Harness,
} from '@earendil-works/pi-durable'
import { openNodeSqliteStorage } from '@earendil-works/pi-durable/storage/sqlite/node'
import { obj, str } from '@earendil-works/pi-schema'

export async function openRun(
  journal: string,
  reply: AssistantMessage,
  script: () => Promise<string>,
) {
  const faux = fauxProvider()
  faux.setResponses([reply])
  const models = createModels()
  models.setProvider(faux.provider)
  const registry = createRegistry()
  registry.install(
    defineExtension({
      name: 'killed-run',
      tools: [
        defineTool({
          name: 'neo_run',
          description: 'Runs a script in the browser.',
          parameters: obj({ code: str() }),
          execute: async () => ({
            output: [{ type: 'text', text: await script() }],
          }),
        }),
      ],
    }),
  )
  const harness = await Harness.open(
    await openNodeSqliteStorage(journal),
    { models, registry },
    BACKGROUND_CONTEXT,
  )
  const { provider, id: modelId } = faux.getModel()
  const root = await harness.root(BACKGROUND_CONTEXT, {
    agent: { model: { provider, modelId } },
  })
  // The same request ID again hands back the run the journal already holds.
  const run = await root.submit(
    { type: 'input', content: 'Do the task.', requestId: 'the-task' },
    BACKGROUND_CONTEXT,
  )
  return { harness, root, run }
}

if (import.meta.main) {
  const [journal = '', marker = ''] = process.argv.slice(2)
  const callsTheTool = fauxAssistantMessage(
    fauxToolCall('neo_run', { code: 'hang()' }),
    { stopReason: 'toolUse' },
  )
  const { run } = await openRun(journal, callsTheTool, async () => {
    await writeFile(marker, '')
    return new Promise<never>(() => {})
  })
  await run.wait(BACKGROUND_CONTEXT)
}
