/** Stand in for a browser or server and expose the child's launch arguments over loopback. */
import { readFileSync } from 'node:fs'

const args = process.argv.slice(2)
const config = args.indexOf('--config')
const port =
  config === -1
    ? Number(
        args
          .find((arg) => arg.startsWith('--remote-debugging-port='))
          ?.split('=')[1],
      )
    : JSON.parse(readFileSync(args[config + 1], 'utf8')).ports.server

Bun.serve({
  hostname: '127.0.0.1',
  port,
  fetch: () => Response.json(args),
})
setTimeout(() => process.exit(1), 30_000)
