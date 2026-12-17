/**
 * A POSIX launcher can exit before the browser it started. This detached
 * group leader keeps its own PID reserved until the final group signal.
 */
import { spawn } from 'bun'

if (!process.send) throw new Error('Expected a fixture supervisor IPC channel')

let stopping = false

function stop() {
  if (stopping) return
  stopping = true
  process.kill(-process.pid, 'SIGTERM')
  setTimeout(() => process.kill(-process.pid, 'SIGKILL'), 1500)
}

process.on('SIGTERM', stop)
process.on('disconnect', stop)

let child: Bun.Subprocess
try {
  child = spawn(process.argv.slice(2), {
    // Keep a copy of the lifetime pipe on fd 3 across shell redirections.
    stdio: ['ignore', 'inherit', 'inherit', 1],
  })
} catch (error) {
  process.send(String(error))
  process.exit(1)
}

const code = await child.exited
if (!stopping) {
  stop()
  if (process.connected) {
    process.send(`Process exited (${child.signalCode ?? code})`)
  }
}
