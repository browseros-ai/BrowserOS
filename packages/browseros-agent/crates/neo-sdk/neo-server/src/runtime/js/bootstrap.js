// URL, URLSearchParams and QuickJS-ng's checked atob/btoa are realm globals, installed
// before this bootstrap. Keep them out of the agent function's parameters so scripts can shadow them.
// claw-sdk's bootstrap, evaluated first in every run's fresh QuickJS realm (run_script.rs).
//
// The bridge's three natives take and return strings only. This file turns them into the agent
// API's plumbing: NeoError and TimeoutError, the input codec, reply envelopes, call sites,
// handle brands, a prelude's refusals as door calls, aborts of calls in flight, console, timers,
// and the run itself. After it and the preludes run, the realm's globals are QuickJS's own plus
// __neo_invoke, __neo_log, __neo_sleep and __neo (pinned by runtime/tests.rs): the agent's API
// reaches its code as the parameters of its function, never as globals.

;(() => {
  /**
   * Owns text crossing between this realm and Rust. Existing codecs serialize values first;
   * this boundary repairs only UTF-16 units that Rust's scalar strings cannot represent.
   * Raw log text stays opaque, including any literal JSON or selector escapes it contains.
   */
  const wire = (() => {
    const rawInvoke = globalThis.__neo_invoke // (name, inputJson, site) => Promise<string>
    const rawLog = globalThis.__neo_log // (level, text) => undefined
    const parseJson = JSON.parse
    const { charCodeAt, includes, slice, toWellFormed } = String.prototype
    const join = Array.prototype.join
    const apply = Reflect.apply
    const setPrototypeOf = Object.setPrototypeOf

    // Preserve the native bindings' type errors for direct calls with non-string arguments.
    function scalarText(text) {
      return typeof text === 'string' ? apply(toWellFormed, text, []) : text
    }

    // A complete JSON unicode escape, or -1. Grammar errors belong to the existing parser.
    function escapeUnit(text, at) {
      if (
        at + 5 >= text.length ||
        apply(charCodeAt, text, [at]) !== 0x5c ||
        apply(charCodeAt, text, [at + 1]) !== 0x75
      )
        return -1
      let unit = 0
      for (let index = at + 2; index < at + 6; index++) {
        const code = apply(charCodeAt, text, [index])
        let digit
        if (code >= 0x30 && code <= 0x39) digit = code - 0x30
        else if (code >= 0x41 && code <= 0x46) digit = code - 0x41 + 10
        else if (code >= 0x61 && code <= 0x66) digit = code - 0x61 + 10
        else return -1
        unit = unit * 16 + digit
      }
      return unit
    }

    // Shared token descriptions avoid allocating for each escape in a large JSON string.
    const shortEscape = { width: 2, replace: false }
    const scalarEscape = { width: 6, replace: false }
    const pairedEscape = { width: 12, replace: false }
    const loneEscape = { width: 6, replace: true }

    /**
     * Owns escape consumption inside a string token. Only complete adjacent high/low escapes
     * form a pair; unknown or incomplete escapes retain their spelling for the strict parser.
     */
    function jsonEscape(text, at) {
      const unit = escapeUnit(text, at)
      if (unit === -1) return shortEscape
      if (unit < 0xd800 || unit > 0xdfff) return scalarEscape
      if (unit <= 0xdbff) {
        const low = escapeUnit(text, at + 6)
        if (low >= 0xdc00 && low <= 0xdfff) return pairedEscape
      }
      return loneEscape
    }

    /**
     * Repairs string tokens, including keys, without another object walk or JSON round trip.
     * Escapes are consumed atomically so literal backslash-u text and valid pairs keep their
     * exact spelling. The scan is iterative because codec inputs can exceed the JS stack depth.
     */
    function jsonText(text) {
      if (typeof text !== 'string') return text
      text = scalarText(text)
      // Native string search keeps large base64 payloads out of the JS character loop.
      if (!apply(includes, text, ['\\u'])) return text
      let insideString = false
      let cursor = 0
      let unchangedStart = 0
      let chunks
      while (cursor < text.length) {
        const code = apply(charCodeAt, text, [cursor])
        if (code === 0x22) {
          insideString = !insideString
          cursor++
          continue
        }
        if (!insideString || code !== 0x5c) {
          cursor++
          continue
        }
        const token = jsonEscape(text, cursor)
        if (token.replace) {
          // No inherited setters or script-mutable methods run between repair and native entry.
          chunks ??= setPrototypeOf([], null)
          chunks[chunks.length] = apply(slice, text, [unchangedStart, cursor])
          chunks[chunks.length] = '�'
          unchangedStart = cursor + token.width
        }
        cursor += token.width
      }
      if (chunks === undefined) return text
      chunks[chunks.length] = apply(slice, text, [unchangedStart])
      return apply(join, chunks, [''])
    }

    return Object.freeze({
      invoke(name, inputJson, site) {
        // Submit synchronously so an abort can find its registration before the next yield.
        return rawInvoke(
          scalarText(name),
          jsonText(inputJson),
          scalarText(site),
        )
      },
      log(level, text) {
        return rawLog(scalarText(level), scalarText(text))
      },
      result(settledJson) {
        return jsonText(settledJson)
      },
      read(jsonFromRust) {
        return parseJson(jsonText(jsonFromRust))
      },
    })
  })()

  // Direct calls to the existing native globals share the SDK's boundary. The raw Rust
  // functions remain private, and captured intrinsics keep later script mutations out of it.
  const nativeInvoke = wire.invoke
  globalThis.__neo_invoke = nativeInvoke
  const nativeLog = wire.log
  globalThis.__neo_log = nativeLog
  const nativeSleep = globalThis.__neo_sleep // (ms) => Promise<undefined>, cut short by the run's stop

  // How much of a thrown error's stack crosses to Rust, which reads only the agent's first frame
  // from it. The name and message cross whole: Rust masks known secrets before it clips them,
  // since a clip through a secret would leave a prefix no mask recognizes.
  const STACK_CHARS = 4096

  // Every NeoError this file built, with the op it came from: its id, or, for a refusal whose
  // door call has not answered yet, a promise of the id (`refuse`). An error the script made or
  // edited itself is not here, so it can never pass for an op's failure as the run's error: Rust
  // looks the op up and reports the failure the door decided.
  const genuine = new WeakMap()

  // Every Jev / neo.stop error this file branded, mapped to its immutable JSON snapshot taken
  // when the stop was raised. A script that forges a NeoError with `code: 'stopped'` is absent
  // from this map (settles as a normal script error), and a script that edits `error.stop` before
  // rethrowing still settles with the pristine snapshot recorded here.
  const genuineStops = new WeakMap()

  /**
   * Every SDK failure. The fields are the trace's, so the agent and the record agree. A script
   * may construct one with a plain message, as Playwright's own `new TimeoutError('...')`.
   */
  class NeoError extends Error {
    constructor(errOrMessage) {
      const err =
        typeof errOrMessage === 'string'
          ? { message: errOrMessage }
          : errOrMessage
      super(String(err.message))
      this.name = 'NeoError'
      this.code = err.code // e.g. "page_closed"
      if (err.diagnosticCode !== undefined)
        this.diagnosticCode = err.diagnosticCode
      this.owner = err.owner // "neo" | "script" | "website" | "host"
      this.delivery = err.delivery // "not_sent" | "done" | "unknown"
      this.retryable = err.retryable
      this.operationId = err.operationId
      // A failed `expect` matcher's facts (neo-playwright's expect op); the expect prelude
      // completes them into Playwright's `matcherResult` before the script can catch the error.
      if (err.matcher !== undefined) this.matcherResult = err.matcher
      // A covered pointer action's cover (neo-playwright's action/cover.rs); the prelude renders
      // its snapshot into the message and leaves the script the rest as `cover`.
      if (err.cover !== undefined) this.cover = err.cover
    }
  }

  /** Thrown when the operation's error says it timed out, as Playwright does. */
  class TimeoutError extends NeoError {
    constructor(err) {
      super(err)
      this.name = 'TimeoutError'
    }
  }

  const BASE64 =
    'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

  // QuickJS-ng's own `Uint8Array.prototype.toBase64` (TC39's), taken before the agent's code
  // runs. A JS encoder that kept one string per three bytes held about 50 bytes of heap per three
  // bytes encoded, so returning a multi-megabyte screenshot ran the realm's 64 MiB heap out
  // before the reply's size was ever checked.
  const encodeBase64 = Uint8Array.prototype.toBase64

  function toBase64(bytes) {
    return encodeBase64.call(bytes)
  }

  function fromBase64(text) {
    const digits = String(text).replace(/[^A-Za-z0-9+/]/g, '')
    const bytes = new Uint8Array(Math.floor((digits.length * 3) / 4))
    let bits = 0
    let buffer = 0
    let length = 0
    for (const char of digits) {
      buffer = ((buffer << 6) | BASE64.indexOf(char)) & 0xffffff
      bits += 6
      if (bits >= 8) {
        bits -= 8
        bytes[length++] = (buffer >> bits) & 255
      }
    }
    return bytes.subarray(0, length)
  }

  // "$neo" brand -> reviver, for handles inside results. Preludes add their own, such as the
  // Playwright prelude's "page" and "element".
  const brands = new Map([['bytes', (json) => fromBase64(json.base64)]])

  // Revives every brand in a reply's value, in place. It walks with a stack of its own, never the
  // run's: neo-playwright carries results 297 JSON levels deep, and recursion on the run's
  // 512 KiB stack overflowed past about 50 in a debug build. The walk keeps recursion's order,
  // depth first and in each object's key order, because the page and element revivers make a
  // Page for each tab they meet, so that order is context.pages()'s. A brand goes to its reviver
  // whole, and what comes back takes its place. Every object here came from JSON.parse, so a
  // "__proto__" key is an own data property and assigning to it never reaches the prototype.
  function revive(value) {
    const root = { value }
    // One frame per object on the path walked so far: its keys as they were when it was reached,
    // and the next one to visit.
    const frames = [{ holder: root, keys: ['value'], next: 0 }]
    while (frames.length > 0) {
      const frame = frames[frames.length - 1]
      if (frame.next === frame.keys.length) {
        frames.pop()
        continue
      }
      const key = frame.keys[frame.next++]
      const item = frame.holder[key]
      if (item === null || typeof item !== 'object') continue
      if (typeof item.$neo === 'string' && brands.has(item.$neo)) {
        frame.holder[key] = brands.get(item.$neo)(item)
        continue
      }
      frames.push({ holder: item, keys: Object.keys(item), next: 0 })
    }
    return root.value
  }

  class CodecError extends Error {}

  function className(value) {
    try {
      return value.constructor?.name || 'class instance'
    } catch {
      return 'class instance'
    }
  }

  // `beginCopy`'s answer for an object or an array: its frame is on the stack and its children
  // come next, so what it becomes is known only once they are made plain.
  const OPENED = Symbol('opened')

  // Plain data only. A handle (or a Date) serializes through its toJSON, bytes become the bytes
  // brand, and a function, symbol, bigint, cycle or class instance is refused with its path. It
  // walks with a stack of its own, as `revive` does: recursion on the run's 512 KiB stack
  // overflowed past 17 nested arrays in a debug build, and a locator's parsed selector with
  // `:scope` inside `:has()` nests 28 levels. It reads each value when recursion read it, depth
  // first and in each object's key order, so a getter or a toJSON sees the same walk.
  function plain(input) {
    // One frame per object on the path down to the value being made plain, and those objects as a
    // set, recursion's ancestors: a cycle is one of them met again, while two fields may share an
    // object off the path. A set, so a deep input costs its depth and not its depth squared.
    const frames = []
    const ancestors = new Set()
    let copy = beginCopy(input, frames, ancestors)
    for (;;) {
      const frame = frames[frames.length - 1]
      if (copy !== OPENED) {
        if (frame === undefined) return copy
        keepChild(frame, copy)
      }
      if (hasChild(frame)) {
        copy = beginCopy(childOf(frame), frames, ancestors)
      } else {
        frames.pop()
        ancestors.delete(frame.value)
        copy = frame.copy
      }
    }
  }

  // `value` made plain when nothing below it needs a walk. An object or an array gets a frame on
  // `frames` and a place among `ancestors` instead, and the answer OPENED. Every frame counts its
  // children in `length` and stands at the one in `index`.
  function beginCopy(value, frames, ancestors) {
    switch (typeof value) {
      case 'string':
      case 'boolean':
      case 'number':
      case 'undefined':
        return value
      case 'bigint':
      case 'function':
      case 'symbol':
        throw new CodecError(
          `${pathOf(frames)} is a ${typeof value}; SDK calls take plain data`,
        )
    }
    if (value === null) return null
    if (ancestors.has(value)) {
      throw new CodecError(
        `${pathOf(frames)} refers back to itself; SDK calls take plain data`,
      )
    }
    if (value instanceof Uint8Array)
      return { $neo: 'bytes', base64: toBase64(value) }
    let frame
    if (typeof value.toJSON === 'function') {
      // Its one child is what toJSON answers, at its own path, and it becomes that.
      const answer = value.toJSON()
      frame = { kind: 'json', value, answer, length: 1, index: 0 }
    } else if (Array.isArray(value)) {
      const length = lengthOf(value)
      frame = {
        kind: 'array',
        value,
        length,
        index: 0,
        copy: new Array(length),
      }
    } else {
      const prototype = Object.getPrototypeOf(value)
      if (prototype !== Object.prototype && prototype !== null) {
        throw new CodecError(
          `${pathOf(frames)} is a ${className(value)}; SDK calls take plain data`,
        )
      }
      const keys = Object.keys(value)
      frame = {
        kind: 'object',
        value,
        keys,
        length: keys.length,
        index: 0,
        copy: {},
      }
    }
    frames.push(frame)
    ancestors.add(value)
    return OPENED
  }

  // An array's length read once, as `map` read it (ToLength): a Proxy around an array may answer
  // any value, and `new Array` would take a lone non-number as its one item, or throw on a
  // fraction. Unary plus, not `Number`, so a bigint length throws as it did in `map`.
  function lengthOf(array) {
    const length = Math.trunc(+array.length)
    return length > 0 ? Math.min(length, Number.MAX_SAFE_INTEGER) : 0
  }

  // Whether the frame has a child left to make plain. An array's hole is skipped, as `map` skips
  // it: the copy keeps the hole, which JSON writes as null.
  function hasChild(frame) {
    if (frame.kind === 'array') {
      while (frame.index < frame.length && !(frame.index in frame.value))
        frame.index++
    }
    return frame.index < frame.length
  }

  // The frame's current child, read now.
  function childOf(frame) {
    switch (frame.kind) {
      case 'json':
        return frame.answer
      case 'array':
        return frame.value[frame.index]
      case 'object':
        return frame.value[frame.keys[frame.index]]
    }
  }

  // Puts `copy`, the plain form of the frame's current child, into the frame's own copy, and
  // moves to the next child: an array's undefined item becomes null, and an object's undefined
  // field is left out.
  function keepChild(frame, copy) {
    switch (frame.kind) {
      case 'json':
        frame.copy = copy
        break
      case 'array':
        frame.copy[frame.index] = copy === undefined ? null : copy
        break
      case 'object':
        // Defined, not assigned: assigning a "__proto__" key would set the copy's prototype.
        if (copy !== undefined) {
          Object.defineProperty(frame.copy, frame.keys[frame.index], {
            value: copy,
            enumerable: true,
            writable: true,
            configurable: true,
          })
        }
        break
    }
    frame.index++
  }

  // Where the value being made plain sits in the input, as a refusal names it: `input`, then a
  // `.key` or `[index]` for each object or array on the way down, while a toJSON keeps its
  // holder's path. Built only for a refusal: a path held for every level at once would cost a
  // deep input its depth squared.
  function pathOf(frames) {
    let path = 'input'
    for (const frame of frames) {
      if (frame.kind === 'array') path += `[${frame.index}]`
      if (frame.kind === 'object') path += `.${frame.keys[frame.index]}`
    }
    return path
  }

  // Always valid JSON. Input the codec refuses still reaches the door as the invalid brand, so
  // the call is recorded and refused there as script / invalid_input (dispatch/registry.rs).
  function encode(input) {
    try {
      return JSON.stringify(plain(input) ?? {})
    } catch (error) {
      const reason =
        error instanceof CodecError
          ? error.message
          : `the input could not be encoded: ${textOf(() => error.message)}`
      return JSON.stringify({ $neo: 'invalid', reason })
    }
  }

  // "run:LINE:COL" of the innermost frame in the agent's code, or "" for a call from elsewhere.
  // run_script.rs compiles the agent's function under the file name "run", with its body
  // starting on line 3, so LINE counts from the first line of the agent's code.
  function callSite() {
    const match = /[ (]run:(\d+):(\d+)/.exec(String(new Error().stack))
    return match === null ? '' : `run:${Number(match[1]) - 2}:${match[2]}`
  }

  // An abortable call (`options.signal`, an AbortSignal) is keyed by the realm, which learns its
  // op id only from the reply: the bridge registers the key when the call is submitted, and
  // `$neo.abort` names the op by it (runtime/bridge.rs). The op fails as its own timeout would,
  // with code `aborted`, and the Playwright prelude names that error `AbortError`.
  let nextAbortKey = 1

  function abortOp(key, signal) {
    const reason = textOf(() => {
      const given = signal.reason
      return given instanceof Error ? given.message : String(given)
    })
    // Not awaited: the bridge answers an abort at once, and the native never rejects.
    nativeInvoke('$neo.abort', JSON.stringify({ key, reason }), '')
  }

  // Calls `abort` when `signal` fires, or at once if it already has; returns the detach.
  function whenAborted(signal, abort) {
    if (signal.aborted) {
      abort()
      return () => {}
    }
    signal.addEventListener('abort', abort, { once: true })
    return () => signal.removeEventListener('abort', abort)
  }

  const replyListeners = []
  async function invoke(name, input, options) {
    // The prelude captured at public entry, before preparing arguments with its own awaits.
    // Direct bridge calls still capture here; an explicit empty site marks prelude work.
    const site = options?.site ?? callSite()
    const signal = options?.signal
    const key = signal === undefined ? undefined : String(nextAbortKey++)
    const encoded = encode(input)
    // Submitted now, so the bridge knows the key before the signal can fire.
    const answer = nativeInvoke(
      String(name),
      key === undefined
        ? encoded
        : `{"$neo":"abortable","key":"${key}","input":${encoded}}`,
      site,
    )
    const detach =
      key === undefined
        ? undefined
        : whenAborted(signal, () => abortOp(key, signal))
    let text
    try {
      text = await answer
    } finally {
      detach?.()
    }
    const envelope = wire.read(text)
    for (const listener of replyListeners) listener(envelope)
    if (envelope.err !== undefined) {
      const error = envelope.err.timeout
        ? new TimeoutError(envelope.err)
        : new NeoError(envelope.err)
      genuine.set(error, envelope.err.operationId)
      throw error
    }
    const value = revive(envelope.ok)
    // A consumer may reserve ordered delivery before any awaiting continuation runs.
    options?.onResult?.(value, envelope.observed ?? null)
    return options?.observed === true
      ? { value, observed: envelope.observed ?? null }
      : value
  }

  // Refusals whose answer has not reached the realm yet. The door records a refusal at the call
  // (run_script.rs `install`), but the realm learns its op id only once `nativeInvoke` resolves,
  // which takes a yield to Rust. `run` waits on this set before serializing the value, so a
  // refusal the script returns carries its op id; a thrown one waits on its own id in
  // `settleThrown`.
  const refusing = new Set()

  /**
   * A prelude's refusal as a door call: `throw __neo.refuse('page.route', 'method_unavailable',
   * 'page.route: network interception is not available in Neo')`. Synchronous, so a getter or a
   * sync method can throw what it returns. The door records the call under `api` and refuses it
   * (dispatch/refusal_brand.rs); its answer then sets the error's code, owner, delivery and op,
   * which the door decides and the prelude only proposes. The message stays `reason`, the
   * realm's own text.
   */
  function refuse(api, code, reason) {
    // Before anything async, while the agent's frame is still on the stack.
    const site = callSite()
    const error = new NeoError({
      code,
      owner: 'script',
      delivery: 'not_sent',
      retryable: true,
      operationId: undefined,
      message: reason,
    })
    const brand = JSON.stringify({
      $neo: 'refused',
      code: String(code),
      reason: String(reason),
    })
    // Never rejects: `settleThrown` awaits it, and a rejection there would end the run as Neo's
    // internal error. An answer the realm cannot take, a reply listener's throw included, leaves
    // the op id unset, so the error settles as the script's own throw, never as a claim on an op.
    const recorded = nativeInvoke(String(api), brand, site).then(
      (text) => {
        try {
          const envelope = wire.read(text)
          for (const listener of replyListeners) listener(envelope)
          const decided = envelope.err
          if (decided === undefined) return undefined
          error.code = decided.code
          error.owner = decided.owner
          error.delivery = decided.delivery
          error.retryable = decided.retryable
          error.operationId = decided.operationId
          return decided.operationId
        } catch {
          return undefined
        }
      },
      () => undefined,
    )
    genuine.set(error, recorded)
    refusing.add(recorded)
    recorded.then(() => refusing.delete(recorded))
    return error
  }

  // Resolves once the realm has the answer to every refusal raised so far, and to any raised
  // while it waits.
  async function allAnswered() {
    while (refusing.size > 0) await Promise.allSettled([...refusing])
  }

  // Brands a Jev helper or `neo.stop` hand-back so leaving it uncaught settles the run as a
  // normal `{ stopped: Stop }` result, while recording a `stopped` refusal op in the trace.
  // Only handed to preludes registered before the agent script starts, never exposed on `__neo`.
  function stopError(record) {
    const saved = JSON.stringify(record)
    const snapshot = JSON.parse(saved)
    const call = typeof snapshot.call === 'string' ? snapshot.call : 'neo.stop'
    const why = typeof snapshot.why === 'string' ? snapshot.why : 'script'
    const at = typeof snapshot.at === 'string' ? snapshot.at : ''
    const ask = typeof snapshot.ask === 'string' ? snapshot.ask : ''
    const message = ask
      ? `${call}: stopped (${why}): ${ask}`
      : `${call}: stopped (${why})`
    const error = new NeoError({
      code: 'stopped',
      owner: 'script',
      delivery: 'not_sent',
      retryable: true,
      operationId: undefined,
      message,
    })
    error.stop = JSON.parse(saved)
    const brand = JSON.stringify({
      $neo: 'refused',
      code: 'stopped',
      reason: why,
      stop: snapshot,
    })
    const recorded = nativeInvoke(call, brand, at).then(
      (text) => {
        try {
          const envelope = wire.read(text)
          for (const listener of replyListeners) listener(envelope)
          const decided = envelope.err
          if (decided === undefined) return undefined
          error.operationId = decided.operationId
          return decided.operationId
        } catch {
          return undefined
        }
      },
      () => undefined,
    )
    genuineStops.set(error, saved)
    refusing.add(recorded)
    recorded.then(() => refusing.delete(recorded))
    return error
  }

  // Synchronous failure backed by a real door call (used by synchronous `neo.stop` when Jev is
  // disabled): the error is thrown at once while the door's own decision supplies the op id and
  // authoritative fields before the run settles.
  function failSync(api, input, site, fallback) {
    const error = new NeoError({
      code: fallback.code,
      owner: fallback.owner,
      delivery: 'not_sent',
      retryable: true,
      operationId: undefined,
      message: fallback.message,
    })
    const recorded = nativeInvoke(String(api), encode(input), site).then(
      (text) => {
        try {
          const envelope = wire.read(text)
          for (const listener of replyListeners) listener(envelope)
          const decided = envelope.err
          if (decided === undefined) return undefined
          error.code = decided.code
          error.owner = decided.owner
          error.delivery = decided.delivery
          error.retryable = decided.retryable
          error.operationId = decided.operationId
          error.message = decided.message
          return decided.operationId
        } catch {
          return undefined
        }
      },
      () => undefined,
    )
    genuine.set(error, recorded)
    refusing.add(recorded)
    recorded.then(() => refusing.delete(recorded))
    return error
  }

  function textOf(read) {
    try {
      const text = read()
      return text === undefined || text === null ? '' : String(text)
    } catch {
      return '[unprintable]'
    }
  }

  // JSON-safe conversion of a value the agent returns or logs: bigints as strings, functions and
  // symbols dropped, bytes as their brand, a cycle as "[Circular]". JSON.stringify applies toJSON
  // (handles) before this sees a value.
  function jsonSafe() {
    const holders = []
    return function (_key, value) {
      if (typeof value === 'bigint') return value.toString()
      if (typeof value === 'function' || typeof value === 'symbol')
        return undefined
      if (value instanceof Uint8Array)
        return { $neo: 'bytes', base64: toBase64(value) }
      if (value !== null && typeof value === 'object') {
        while (holders.length > 0 && holders[holders.length - 1] !== this)
          holders.pop()
        if (holders.includes(value)) return '[Circular]'
        holders.push(value)
      }
      return value
    }
  }

  function format(args) {
    return args
      .map((arg) => {
        if (typeof arg === 'string') return arg
        if (arg instanceof Error)
          return `${textOf(() => arg.name)}: ${textOf(() => arg.message)}`
        try {
          return JSON.stringify(arg, jsonSafe()) ?? textOf(() => arg)
        } catch {
          return textOf(() => arg)
        }
      })
      .join(' ')
  }

  // Recent formatted console lines for `stopped.log` (newest 40 lines / 4,000 characters),
  // matching `mcp/run_tool.rs::log_line` so hosts that read only `structuredContent` see the same
  // trail as the reply's console section.
  const STOP_LOG_MAX_LINES = 40
  const STOP_LOG_MAX_CHARS = 4000
  const recentConsole = []

  function formatConsoleLine(level, text) {
    const body = String(text)
    switch (level) {
      case 'info':
        return `[info] ${body}`
      case 'warn':
        return `[warn] ${body}`
      case 'error':
        return `[error] ${body}`
      case 'debug':
        return `[debug] ${body}`
      default:
        return body
    }
  }

  function recordLog(level, text) {
    nativeLog(level, text)
    const line = formatConsoleLine(level, text)
    recentConsole.push(
      line.length > STOP_LOG_MAX_CHARS
        ? line.slice(0, STOP_LOG_MAX_CHARS)
        : line,
    )
    if (recentConsole.length > STOP_LOG_MAX_LINES) recentConsole.shift()
  }

  function recentLogs() {
    const kept = []
    let chars = 0
    for (
      let i = recentConsole.length - 1;
      i >= 0 && kept.length < STOP_LOG_MAX_LINES;
      i--
    ) {
      const line = recentConsole[i]
      if (chars + line.length > STOP_LOG_MAX_CHARS) {
        if (kept.length === 0) kept.push(line.slice(0, STOP_LOG_MAX_CHARS))
        break
      }
      kept.push(line)
      chars += line.length
    }
    kept.reverse()
    return kept
  }

  const console = Object.freeze({
    log: (...args) => recordLog('log', format(args)),
    info: (...args) => recordLog('info', format(args)),
    warn: (...args) => recordLog('warn', format(args)),
    error: (...args) => recordLog('error', format(args)),
    debug: (...args) => recordLog('debug', format(args)),
  })

  // Timers ride on __neo_sleep, which the run's deadline caps and its stop cuts short, so a
  // pending timer never outlives the run.
  let nextTimer = 1
  const liveTimers = new Set()

  function setTimeout(callback, ms, ...args) {
    const id = nextTimer++
    liveTimers.add(id)
    nativeSleep(Number(ms) || 0).then(() => {
      if (liveTimers.delete(id) && typeof callback === 'function')
        callback(...args)
    })
    return id
  }

  function clearTimeout(id) {
    liveTimers.delete(id)
  }

  // Parameter name -> (init) => value: the agent's API, in the order the preludes provide it. A
  // later prelude that provides a name again replaces it in place.
  const provided = new Map([
    ['console', () => console],
    ['setTimeout', () => setTimeout],
    ['clearTimeout', () => clearTimeout],
    ['NeoError', () => NeoError],
    ['TimeoutError', () => TimeoutError],
  ])
  // Only prelude builders registered before `run` starts receive the private `internal` object
  // (stop branding and log capture), so script code cannot forge a stop by calling `__neo.provide`.
  let runStarted = false
  const trustedProviders = new WeakSet()
  const internal = Object.freeze({
    log: recordLog,
    recentLogs,
    stop: stopError,
    failSync,
  })

  function clip(text) {
    return text.length > STACK_CHARS ? text.slice(0, STACK_CHARS) : text
  }

  // Async because a refusal's op id is a promise until its door call answers.
  async function settleThrown(error) {
    const stopped =
      error !== null && typeof error === 'object'
        ? genuineStops.get(error)
        : undefined
    if (stopped !== undefined) {
      await allAnswered()
      return `{"ok":{"stopped":${stopped}}}`
    }
    const operationId =
      error !== null && typeof error === 'object'
        ? await genuine.get(error)
        : undefined
    if (operationId !== undefined) {
      return JSON.stringify({ thrown: { kind: 'operation', operationId } })
    }
    const isError = error instanceof Error
    return JSON.stringify({
      thrown: {
        kind: 'error',
        name: isError ? textOf(() => error.name) : '',
        message: textOf(() => (isError ? error.message : error)),
        stack: isError ? clip(textOf(() => error.stack)) : '',
        // QuickJS throws `null` when its heap is too full to build even its out-of-memory
        // error; run_script.rs reads this as running out of memory.
        ...(error === null ? { thrownNull: true } : {}),
      },
    })
  }

  // Called once per run by run_script.rs with the agent's compiled function. Resolves to one
  // JSON string, {"ok": value} or {"thrown": …}: every throw is caught here, in JS, so only
  // QuickJS stopping the script (its interrupt, its heap) makes the promise reject.
  async function run(main, initJson) {
    runStarted = true
    recentConsole.length = 0
    let settledJson
    try {
      const init = wire.read(initJson)
      // Each awaited, in order: a provider may build its parameter with an op before the agent's
      // first statement, as the Playwright prelude's `page` reads its frame tree.
      const args = []
      // Later preludes can use earlier providers without another context or page cache.
      const built = Object.create(null)
      for (const [name, build] of provided) {
        const value = trustedProviders.has(build)
          ? await build(init, built, internal)
          : await build(init, built)
        built[name] = value
        args.push(value)
      }
      const value = await main(...args)
      // Before serializing, so a caught refusal returned as the value carries its op id.
      await allAnswered()
      const json = JSON.stringify(
        value === undefined ? null : value,
        jsonSafe(),
      )
      settledJson = `{"ok":${json ?? 'null'}}`
    } catch (error) {
      settledJson = await settleThrown(error)
    }
    // Both settlements cross here after their own codec, including thrown names and stacks.
    return wire.result(settledJson)
  }

  globalThis.__neo = Object.freeze({
    invoke,
    callSite,
    refuse,
    // Local wait deadlines share the script's TimeoutError constructor. They have no
    // operation identity: only errors received from the dispatcher enter `genuine`.
    timeoutError(message) {
      return new TimeoutError({ message })
    },
    brands: Object.freeze({
      register(brand, fromJson) {
        brands.set(String(brand), fromJson)
      },
    }),
    onReply(listener) {
      replyListeners.push(listener)
    },
    provide(name, build) {
      if (!runStarted && typeof build === 'function')
        trustedProviders.add(build)
      provided.set(String(name), build)
    },
    // The agent function's parameter list, in the order `run` passes them.
    parameters() {
      return [...provided.keys()].join(', ')
    },
    run,
  })
})()
