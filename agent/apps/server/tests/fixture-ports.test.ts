/**
 * @license
 * Copyright 2026 BrowserOS
 */

import { afterEach, expect, test } from 'bun:test'
import { resolveRuntimePorts } from './__helpers__/test-runtime'

const originalPort = process.env.BROWSEROS_TEST_SERVER_PORT

afterEach(() => {
  if (originalPort === undefined) {
    delete process.env.BROWSEROS_TEST_SERVER_PORT
  } else {
    process.env.BROWSEROS_TEST_SERVER_PORT = originalPort
  }
})

test('rejects an explicit port zero', async () => {
  process.env.BROWSEROS_TEST_SERVER_PORT = '0'
  await expect(resolveRuntimePorts()).rejects.toThrow(/invalid/i)
})

for (const hostname of ['127.0.0.1', '0.0.0.0']) {
  test(`rejects a busy server port on ${hostname} and leaves its listener serving`, async () => {
    const listener = Bun.serve({
      hostname,
      port: 0,
      fetch: () => new Response('still here'),
    })
    try {
      process.env.BROWSEROS_TEST_SERVER_PORT = String(listener.port)
      await expect(resolveRuntimePorts()).rejects.toThrow(/in use/i)
      expect(
        await fetch(`http://127.0.0.1:${listener.port}`).then((r) => r.text()),
      ).toBe('still here')
    } finally {
      await listener.stop(true)
    }
  })
}
